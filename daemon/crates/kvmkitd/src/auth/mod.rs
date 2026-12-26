//! In-memory credentials and principal lifetimes. Only the TOTP counter is writable.
mod crypto;
mod files;
mod limiter;

#[cfg(test)]
mod tests;

use std::{
    collections::{HashMap, VecDeque},
    fmt,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant, UNIX_EPOCH},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use kvmkit_core::{
    auth_schema::{ZeroizingString, parse_api_token},
    config::AuthConfig,
    protocol::AuthScope,
    traits::Clock,
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::{Semaphore, broadcast};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

pub use crypto::{hash_password, verify_totp_code};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PrincipalId {
    Session(String),
    Token(String),
}

impl fmt::Display for PrincipalId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Session(id) => write!(f, "session:{id}"),
            Self::Token(id) => write!(f, "token:{id}"),
        }
    }
}

impl PrincipalId {
    pub fn short_id(&self) -> String {
        match self {
            Self::Session(id) => format!("sess:{id:.8}"),
            Self::Token(id) => format!("tok:{id:.8}"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct AuthIdentity {
    pub principal: PrincipalId,
    pub scope: AuthScope,
    pub cancel: CancellationToken,
}

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("authentication not configured")]
    NotConfigured,
    #[error("invalid credentials")]
    InvalidCredentials,
    #[error("TOTP required")]
    TotpRequired,
    #[error("rate limited")]
    RateLimited,
    #[error("forbidden")]
    Forbidden,
    #[error("invalid authentication configuration: {0}")]
    ConfigInvalid(String),
    #[error("authentication error: {0}")]
    Internal(String),
}

struct Token {
    digest: [u8; 32],
    scope: AuthScope,
    expires: Option<i64>,
    cancel: CancellationToken,
}

#[derive(Default)]
struct Credentials {
    password: Option<crypto::Password>,
    seed: Option<Zeroizing<Vec<u8>>>,
    tokens: HashMap<String, Token>,
}

struct Session {
    identity: AuthIdentity,
    created: Instant,
    last_active: Instant,
}

#[derive(Default)]
struct State {
    creds: Credentials,
    last_step: Option<u64>,
    sessions: VecDeque<Session>,
    generation: u64,
    limiter: limiter::Limiter,
}

fn cancel(tx: &broadcast::Sender<PrincipalId>, id: PrincipalId, token: &CancellationToken) {
    if !token.is_cancelled() {
        token.cancel();
        let _ = tx.send(id);
    }
}

impl State {
    fn configured(&self) -> bool {
        self.creds.password.is_some() || !self.creds.tokens.is_empty()
    }

    fn clear_sessions(&mut self, tx: &broadcast::Sender<PrincipalId>) {
        self.generation += 1;
        for session in self.sessions.drain(..) {
            cancel(tx, session.identity.principal, &session.identity.cancel);
        }
    }

    fn replace(
        &mut self,
        mut next: Credentials,
        all: bool,
        revoke: Option<&str>,
        tx: &broadcast::Sender<PrincipalId>,
    ) {
        if all || self.creds.password != next.password || self.creds.seed != next.seed {
            self.clear_sessions(tx);
        }
        for (id, old) in self.creds.tokens.drain() {
            if let Some(new) = next.tokens.get_mut(&id)
                && old.digest == new.digest
                && old.scope == new.scope
                && old.expires == new.expires
            {
                new.cancel = old.cancel;
            } else {
                cancel(tx, PrincipalId::Token(id), &old.cancel);
            }
        }
        self.creds = next;
        if let Some(id) = revoke {
            self.revoke(&PrincipalId::Token(id.into()), tx);
        }
    }

    fn revoke(&mut self, id: &PrincipalId, tx: &broadcast::Sender<PrincipalId>) {
        match id {
            PrincipalId::Session(_) => {
                if let Some(i) = self
                    .sessions
                    .iter()
                    .position(|s| &s.identity.principal == id)
                {
                    let session = self.sessions.remove(i).unwrap();
                    cancel(tx, id.clone(), &session.identity.cancel);
                }
            }
            PrincipalId::Token(key) => {
                if let Some(token) = self.creds.tokens.get(key) {
                    cancel(tx, id.clone(), &token.cancel);
                }
            }
        }
    }

    fn sweep(&mut self, cfg: &AuthConfig, clock: &dyn Clock, tx: &broadcast::Sender<PrincipalId>) {
        let now = clock.now_monotonic();
        self.sessions.retain(|s| {
            let valid = now.saturating_duration_since(s.created).as_secs()
                < cfg.session_max_age_secs
                && now.saturating_duration_since(s.last_active).as_secs() < cfg.session_idle_secs
                && !s.identity.cancel.is_cancelled();
            if !valid {
                cancel(tx, s.identity.principal.clone(), &s.identity.cancel);
            }
            valid
        });
        let unix = unix_secs(clock);
        for (id, token) in &self.creds.tokens {
            if token.expires.is_some_and(|expiry| unix >= expiry) && !token.cancel.is_cancelled() {
                cancel(tx, PrincipalId::Token(id.clone()), &token.cancel);
            }
        }
    }
}

fn unix_secs(clock: &dyn Clock) -> i64 {
    clock
        .now_system()
        .duration_since(UNIX_EPOCH)
        .map_or(-1, |d| d.as_secs() as i64)
}

fn cookie_id(cookie: &str) -> PrincipalId {
    PrincipalId::Session(hex::encode(Sha256::digest(cookie.as_bytes())))
}

#[derive(Clone)]
pub struct AuthManager {
    cfg: Arc<AuthConfig>,
    mock_hash: Option<ZeroizingString>,
    clock: Arc<dyn Clock>,
    root_cancel: CancellationToken,
    state: Arc<Mutex<State>>,
    revocations: broadcast::Sender<PrincipalId>,
    admission: Arc<Semaphore>,
    active: Arc<Semaphore>,
}

impl AuthManager {
    pub fn new(
        cfg: AuthConfig,
        mock_password: Option<String>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, AuthError> {
        Self::new_with_shutdown(cfg, mock_password, clock, CancellationToken::new())
    }

    pub fn new_with_shutdown(
        cfg: AuthConfig,
        mock_password: Option<String>,
        clock: Arc<dyn Clock>,
        shutdown: CancellationToken,
    ) -> Result<Self, AuthError> {
        if cfg.max_sessions == 0 || cfg.session_idle_secs == 0 || cfg.session_max_age_secs == 0 {
            return Err(AuthError::ConfigInvalid(
                "session limits must be positive".into(),
            ));
        }
        let root_cancel = shutdown.child_token();
        let manager = Self {
            cfg: Arc::new(cfg),
            mock_hash: mock_password
                .map(|pw| hash_password(&Zeroizing::new(pw)).map(ZeroizingString))
                .transpose()?,
            clock,
            root_cancel: root_cancel.clone(),
            state: Arc::new(Mutex::new(State::default())),
            revocations: broadcast::channel(256).0,
            admission: Arc::new(Semaphore::new(5)),
            active: Arc::new(Semaphore::new(1)),
        };
        manager.reload_from_disk(false, None)?;
        // Active transports need expiry even in the absence of HTTP traffic.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let state = Arc::downgrade(&manager.state);
            let cfg = manager.cfg.clone();
            let clock = manager.clock.clone();
            let tx = manager.revocations.clone();
            handle.spawn(async move {
                let mut timer = tokio::time::interval(Duration::from_secs(1));
                timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        biased;
                        _ = root_cancel.cancelled() => break,
                        _ = timer.tick() => {
                            let Some(state) = state.upgrade() else { break };
                            state.lock().unwrap().sweep(&cfg, clock.as_ref(), &tx);
                        }
                    }
                }
            });
        }
        Ok(manager)
    }

    /// Cancel every active session and API token principal immediately (used on daemon shutdown).
    pub fn cancel_all(&self) {
        self.root_cancel.cancel();
        let mut state = self.state.lock().unwrap();
        state.clear_sessions(&self.revocations);
        for (id, token) in &state.creds.tokens {
            let _ = self.revocations.send(PrincipalId::Token(id.clone()));
            token.cancel.cancel();
        }
    }

    pub fn reload_from_disk(
        &self,
        revoke_all_sessions: bool,
        revoke_token_id: Option<&str>,
    ) -> Result<(), AuthError> {
        let mut state = self.state.lock().unwrap();
        let loaded =
            files::load(&self.cfg, self.mock_hash.as_ref(), &self.root_cancel).and_then(|creds| {
                if creds.seed.is_some() {
                    state.last_step = state
                        .last_step
                        .max(files::read_step(&self.cfg.totp_state_file)?);
                }
                Ok(creds)
            });
        // Losing the authoritative file must also invalidate existing transports.
        let creds = match loaded {
            Ok(creds) => creds,
            Err(error) => {
                state.replace(Credentials::default(), true, None, &self.revocations);
                return Err(error);
            }
        };
        state.replace(
            creds,
            revoke_all_sessions,
            revoke_token_id,
            &self.revocations,
        );
        state.sweep(&self.cfg, self.clock.as_ref(), &self.revocations);
        Ok(())
    }

    pub async fn login(
        &self,
        remote_ip: IpAddr,
        password: &str,
        totp_code: Option<&str>,
    ) -> Result<(String, AuthIdentity), AuthError> {
        let slot = self
            .admission
            .clone()
            .try_acquire_owned()
            .map_err(|_| AuthError::RateLimited)?;
        let generation = self.state.lock().unwrap().generation;
        let active = self
            .active
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| AuthError::RateLimited)?;
        let hash = {
            let mut state = self.state.lock().unwrap();
            if !state.configured() {
                return Err(AuthError::NotConfigured);
            }
            if generation != state.generation {
                return Err(AuthError::InvalidCredentials);
            }
            state.limiter.admit(remote_ip, self.clock.now_monotonic())?;
            if state.creds.seed.is_some() && totp_code.is_none() {
                return Err(AuthError::TotpRequired);
            }
            state
                .creds
                .password
                .clone()
                .ok_or(AuthError::InvalidCredentials)?
        };
        let manager = self.clone();
        let password = Zeroizing::new(password.to_owned());
        let code = totp_code.map(|s| Zeroizing::new(s.to_owned()));
        tokio::task::spawn_blocking(move || {
            // A disconnected client cannot release either permit while the KDF is running.
            let _permits = (slot, active);
            let correct = hash.verify(&password)?;
            let mut state = manager.state.lock().unwrap();
            if generation != state.generation {
                return Err(AuthError::InvalidCredentials);
            }
            let result = if correct {
                manager.finish_login(&mut state, code.as_ref().map(|s| s.as_str()))
            } else {
                Err(AuthError::InvalidCredentials)
            };
            state
                .limiter
                .record(remote_ip, manager.clock.now_monotonic(), result.is_ok());
            result
        })
        .await
        .map_err(|_| AuthError::Internal("login worker failed".into()))?
    }

    fn finish_login(
        &self,
        state: &mut State,
        code: Option<&str>,
    ) -> Result<(String, AuthIdentity), AuthError> {
        if let Some(seed) = &state.creds.seed {
            let step = crypto::verify_step(
                seed,
                code.ok_or(AuthError::TotpRequired)?,
                unix_secs(self.clock.as_ref()),
            )
            .filter(|step| Some(*step) > state.last_step)
            .ok_or(AuthError::InvalidCredentials)?;
            // A directory fsync failure may follow a successful rename. Never
            // roll the in-memory high-water mark back on an ambiguous failure.
            state.last_step = Some(step);
            files::persist_step(&self.cfg.totp_state_file, step)
                .map_err(|_| AuthError::Internal("cannot persist TOTP state".into()))?;
        }
        let cookie = URL_SAFE_NO_PAD.encode(crypto::random_bytes::<32>()?.as_slice());
        let identity = AuthIdentity {
            principal: cookie_id(&cookie),
            scope: AuthScope::Admin,
            cancel: self.root_cancel.child_token(),
        };
        state.sweep(&self.cfg, self.clock.as_ref(), &self.revocations);
        if state.sessions.len() == self.cfg.max_sessions {
            let oldest = state.sessions.pop_front().unwrap().identity;
            cancel(&self.revocations, oldest.principal, &oldest.cancel);
        }
        let now = self.clock.now_monotonic();
        state.sessions.push_back(Session {
            identity: identity.clone(),
            created: now,
            last_active: now,
        });
        Ok((cookie, identity))
    }

    pub fn authenticate_cookie(&self, cookie_value: &str) -> Result<AuthIdentity, AuthError> {
        let mut state = self.state.lock().unwrap();
        if !state.configured() {
            return Err(AuthError::NotConfigured);
        }
        let id = cookie_id(cookie_value);
        state.sweep(&self.cfg, self.clock.as_ref(), &self.revocations);
        let session = state
            .sessions
            .iter_mut()
            .find(|s| s.identity.principal == id)
            .ok_or(AuthError::InvalidCredentials)?;
        session.last_active = self.clock.now_monotonic();
        Ok(session.identity.clone())
    }

    pub fn authenticate_bearer(&self, raw_token: &str) -> Result<AuthIdentity, AuthError> {
        let state = self.state.lock().unwrap();
        if !state.configured() {
            return Err(AuthError::NotConfigured);
        }
        let (id, secret) = parse_api_token(raw_token).ok_or(AuthError::InvalidCredentials)?;
        let token = state
            .creds
            .tokens
            .get(id)
            .ok_or(AuthError::InvalidCredentials)?;
        let principal = PrincipalId::Token(id.to_owned());
        let digest: [u8; 32] = Sha256::digest(secret.as_bytes()).into();
        if token
            .expires
            .is_some_and(|expiry| unix_secs(self.clock.as_ref()) >= expiry)
        {
            cancel(&self.revocations, principal.clone(), &token.cancel);
        }
        if !bool::from(token.digest.ct_eq(&digest)) || token.cancel.is_cancelled() {
            return Err(AuthError::InvalidCredentials);
        }
        Ok(AuthIdentity {
            principal,
            scope: token.scope,
            cancel: token.cancel.clone(),
        })
    }

    pub fn logout(&self, cookie_value: &str) {
        self.revoke_principal(&cookie_id(cookie_value));
    }

    pub fn revoke_all_sessions(&self) {
        self.state.lock().unwrap().clear_sessions(&self.revocations);
    }

    pub fn revoke_principal(&self, principal: &PrincipalId) {
        self.state
            .lock()
            .unwrap()
            .revoke(principal, &self.revocations);
    }

    pub fn subscribe_revocations(&self) -> broadcast::Receiver<PrincipalId> {
        self.revocations.subscribe()
    }

    pub fn sweep_expired(&self) {
        self.state
            .lock()
            .unwrap()
            .sweep(&self.cfg, self.clock.as_ref(), &self.revocations);
    }

    pub fn is_configured(&self) -> bool {
        self.state.lock().unwrap().configured()
    }

    pub fn totp_required(&self) -> bool {
        self.state.lock().unwrap().creds.seed.is_some()
    }

    pub fn hash_password(password: &str) -> Result<String, AuthError> {
        hash_password(password)
    }

    pub fn verify_totp_code(secret_b32: &str, code: &str, unix_secs: i64) -> Option<u64> {
        verify_totp_code(secret_b32, code, unix_secs)
    }
}

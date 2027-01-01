use super::*;
use serde_json::{Value, json};
use std::{
    fs,
    net::Ipv4Addr,
    sync::atomic::{AtomicU64, Ordering},
    time::SystemTime,
};
use tempfile::{TempDir, tempdir};

const PEER: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const OTHER: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));
const SEED: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
const ID: &str = "0123456789abcdef";

struct TestClock {
    base: Instant,
    seconds: AtomicU64,
}

impl TestClock {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            base: Instant::now(),
            seconds: AtomicU64::new(59),
        })
    }

    fn advance(&self, delta: u64) {
        self.seconds.fetch_add(delta, Ordering::Relaxed);
    }
}

impl Clock for TestClock {
    fn now_monotonic(&self) -> Instant {
        self.base + Duration::from_secs(self.seconds.load(Ordering::Relaxed))
    }

    fn now_system(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(self.seconds.load(Ordering::Relaxed))
    }
}

fn fixture() -> (TempDir, AuthConfig) {
    let dir = tempdir().unwrap();
    let cfg = AuthConfig {
        auth_file: dir.path().join("auth.json"),
        totp_state_file: dir.path().join("state/totp-state.json"),
        enforce_file_permissions: false,
        ..Default::default()
    };
    (dir, cfg)
}

fn token() -> (String, Value) {
    let secret = URL_SAFE_NO_PAD.encode([0xab; 32]);
    let record = json!({
        "id": ID, "label": "test", "scope": "console", "created_unix": 0,
        "secret_sha256_hex": hex::encode(Sha256::digest(secret.as_bytes()))
    });
    (format!("kvmk_{ID}_{secret}"), record)
}

#[test]
fn rfc_vectors_skew_and_base32_validation() {
    for (unix, code) in [
        (59, "287082"),
        (1111111109, "081804"),
        (1111111111, "050471"),
        (1234567890, "005924"),
        (2000000000, "279037"),
        (20000000000, "353130"),
    ] {
        for skew in [-30, 0, 30] {
            assert_eq!(
                verify_totp_code(SEED, code, unix + skew),
                Some(unix as u64 / 30)
            );
        }
        assert_eq!(verify_totp_code(SEED, code, unix + 60), None);
    }
    assert_eq!(AuthManager::verify_totp_code(SEED, "755224", 0), Some(0));
    for input in [
        "",
        "A",
        "AA=",
        "AB======",
        "M=Y",
        "MY=======",
        "A0",
        "123456",
        "ß",
    ] {
        assert!(crypto::decode_seed(input).is_none());
    }
    for input in ["MY======", "my", "MY"] {
        assert_eq!(&**crypto::decode_seed(input).unwrap(), b"f");
    }
    for code in ["28708", "2870820", "2a7082", " 87082"] {
        assert_eq!(verify_totp_code(SEED, code, 59), None);
    }
    assert_eq!(verify_totp_code(SEED, "755224", -1), None);
}

#[test]
fn password_phc_pins_every_parameter_and_randomizes_salt() {
    assert!(hash_password("").is_err());
    let phc = AuthManager::hash_password("example").unwrap();
    assert!(phc.starts_with("$argon2id$v=19$m=65536,t=3,p=1$"));
    assert_ne!(phc, hash_password("example").unwrap());
    let parsed = crypto::Password::parse(&phc).unwrap();
    assert!(parsed.verify("example").unwrap());
    assert!(!parsed.verify("wrong").unwrap());
    for (old, new) in [
        ("argon2id", "argon2i"),
        ("v=19", "v=16"),
        ("65536", "8192"),
        ("t=3", "t=1"),
        ("p=1", "p=2"),
    ] {
        assert!(crypto::Password::parse(&phc.replace(old, new)).is_none());
    }
    assert!(crypto::Password::parse(&phc[..phc.len() - 4]).is_none());
}

#[tokio::test]
async fn unconfigured_has_no_login_or_claim_and_bad_files_fail_closed() {
    let (dir, mut cfg) = fixture();
    let clock = TestClock::new();
    let manager = AuthManager::new(cfg.clone(), None, clock.clone()).unwrap();
    assert!(!manager.is_configured());
    assert!(matches!(
        manager.login(PEER, "", None).await,
        Err(AuthError::NotConfigured)
    ));
    assert!(matches!(
        manager.authenticate_cookie(""),
        Err(AuthError::NotConfigured)
    ));
    assert!(matches!(
        manager.authenticate_bearer(""),
        Err(AuthError::NotConfigured)
    ));
    let (raw, record) = token();
    fs::write(&cfg.auth_file, json!({"tokens":[record]}).to_string()).unwrap();
    let path = dir.path().join("decl.json");
    cfg.declarative_path = Some(path.clone());
    assert!(matches!(
        AuthManager::new(cfg.clone(), None, clock.clone()),
        Err(AuthError::ConfigInvalid(_))
    ));
    fs::write(&path, "{}").unwrap();
    let manager = AuthManager::new(cfg.clone(), None, clock).unwrap();
    for bad in [
        "{",
        "[]",
        r#"{"password_hash":"redacted"}"#,
        r#"{"totp_secret_base32":"redacted!"}"#,
        r#"{"version":2}"#,
        r#"{"tokens":null}"#,
        r#"{"token":[]}"#,
        r#"{"tokens":[],"tokens":[]}"#,
    ] {
        let old = manager.authenticate_bearer(&raw).unwrap();
        fs::write(&path, bad).unwrap();
        let error = manager.reload_from_disk(false, None).unwrap_err();
        assert!(matches!(error, AuthError::ConfigInvalid(_)));
        assert!(!error.to_string().contains("redacted"));
        assert!(old.cancel.is_cancelled());
        assert!(!manager.is_configured());
        fs::write(&path, "{}").unwrap();
        manager.reload_from_disk(false, None).unwrap();
    }
    fs::remove_file(&path).unwrap();
    assert!(manager.reload_from_disk(false, None).is_err());
    assert!(manager.authenticate_bearer(&raw).is_err());
    fs::create_dir(path).unwrap();
    assert!(manager.reload_from_disk(false, None).is_err());
}

#[tokio::test]
async fn declarative_fields_override_independently_and_rotation_revokes_sessions() {
    let (dir, mut cfg) = fixture();
    let (raw, record) = token();
    let path = dir.path().join("decl.json");
    cfg.declarative_path = Some(path.clone());
    let mutable = json!({"password_hash":hash_password("mutable").unwrap(),"totp_secret_base32": SEED,"tokens":[record]});
    fs::write(&cfg.auth_file, mutable.to_string()).unwrap();
    fs::write(
        &path,
        json!({"password_hash":hash_password("declarative").unwrap(),"totp_secret_base32":null})
            .to_string(),
    )
    .unwrap();
    let manager = AuthManager::new(cfg.clone(), None, TestClock::new()).unwrap();
    assert!(!manager.totp_required());
    assert!(manager.login(PEER, "mutable", None).await.is_err());
    let (_, session) = manager.login(OTHER, "declarative", None).await.unwrap();
    let bearer = manager.authenticate_bearer(&raw).unwrap();
    manager.reload_from_disk(false, None).unwrap();
    assert!(!session.cancel.is_cancelled());
    fs::write(&path, r#"{"tokens":[]}"#).unwrap();
    manager.reload_from_disk(false, None).unwrap();
    assert!(session.cancel.is_cancelled() && bearer.cancel.is_cancelled());
    assert!(manager.totp_required());
    assert!(manager.authenticate_bearer(&raw).is_err());
    cfg.declarative_only = true;
    fs::write(&cfg.auth_file, "malformed").unwrap();
    let only = AuthManager::new(cfg, None, TestClock::new()).unwrap();
    assert!(!only.is_configured() && !only.totp_required());
}

#[tokio::test]
async fn mock_is_memory_only_and_enforces_ip_backoff_session_cap_and_teardown() {
    let (dir, mut cfg) = fixture();
    cfg.max_sessions = 2;
    cfg.auth_file = dir.path().join("absent");
    let clock = TestClock::new();
    let manager = AuthManager::new(cfg, Some("mock".into()), clock.clone()).unwrap();
    let mut rx = manager.subscribe_revocations();
    assert!(matches!(
        manager.login(PEER, "wrong", None).await,
        Err(AuthError::InvalidCredentials)
    ));
    assert!(matches!(
        manager.login(PEER, "mock", None).await,
        Err(AuthError::RateLimited)
    ));
    let (cookie, first) = manager.login(OTHER, "mock", None).await.unwrap();
    assert_eq!(URL_SAFE_NO_PAD.decode(&cookie).unwrap().len(), 32);
    assert_eq!(
        first.principal.to_string(),
        format!("session:{}", hex::encode(Sha256::digest(&cookie)))
    );
    assert_eq!(
        first.principal.short_id(),
        format!("sess:{}", &first.principal.to_string()[8..16])
    );
    assert_eq!(first.scope, AuthScope::Admin);
    clock.advance(1);
    let (next, second) = manager.login(PEER, "mock", None).await.unwrap();
    assert_ne!(cookie, next);
    manager.authenticate_cookie(&cookie).unwrap();
    let (_, last) = manager.login(PEER, "mock", None).await.unwrap();
    assert_eq!(rx.try_recv().unwrap(), first.principal);
    assert!(first.cancel.is_cancelled());
    assert!(manager.authenticate_cookie(&cookie).is_err());
    manager.logout(&next);
    manager.logout(&next);
    assert!(second.cancel.is_cancelled());
    assert_eq!(rx.try_recv().unwrap(), second.principal);
    manager.reload_from_disk(true, None).unwrap();
    assert!(last.cancel.is_cancelled());
    assert_eq!(rx.try_recv().unwrap(), last.principal);
    assert!(rx.try_recv().is_err());
    assert!(manager.is_configured());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn sessions_expire_at_idle_and_absolute_deadlines() {
    let (_dir, mut cfg) = fixture();
    cfg.session_idle_secs = 5;
    cfg.session_max_age_secs = 10;
    let clock = TestClock::new();
    let manager = AuthManager::new(cfg, Some("mock".into()), clock.clone()).unwrap();
    let (idle, first) = manager.login(PEER, "mock", None).await.unwrap();
    let (busy, second) = manager.login(PEER, "mock", None).await.unwrap();
    clock.advance(4);
    manager.authenticate_cookie(&busy).unwrap();
    clock.advance(1);
    assert!(manager.authenticate_cookie(&idle).is_err());
    assert!(first.cancel.is_cancelled());
    clock.advance(3);
    manager.authenticate_cookie(&busy).unwrap();
    clock.advance(2);
    manager.sweep_expired();
    assert!(second.cancel.is_cancelled());
    assert!(manager.authenticate_cookie(&busy).is_err());
}

#[tokio::test]
async fn queue_allows_one_worker_and_four_waiters_and_rejects_stale_logins() {
    let (_dir, cfg) = fixture();
    let manager = AuthManager::new(cfg, Some("mock".into()), TestClock::new()).unwrap();
    // Hold exactly the permits owned by a running blocking task, then poll
    // each real login to the semaphore without relying on scheduler timing.
    let slot = manager.admission.try_acquire().unwrap();
    let active = manager.active.try_acquire().unwrap();
    let mut queued = Vec::new();
    for _ in 0..4 {
        let mut request = Box::pin(manager.login(PEER, "mock", None));
        assert!(futures_util::poll!(&mut request).is_pending());
        queued.push(request);
    }
    assert!(matches!(
        futures_util::poll!(Box::pin(manager.login(OTHER, "mock", None))),
        std::task::Poll::Ready(Err(AuthError::RateLimited))
    ));
    manager.revoke_all_sessions();
    drop((slot, active));
    for request in queued {
        assert!(matches!(request.await, Err(AuthError::InvalidCredentials)));
    }
    assert_eq!(manager.admission.available_permits(), 5);
    assert_eq!(manager.active.available_permits(), 1);
}

#[tokio::test]
async fn simultaneous_totp_consumption_is_durable_and_failures_never_issue_sessions() {
    let (_dir, cfg) = fixture();
    let creds = json!({"password_hash":hash_password("pass").unwrap(),"totp_secret_base32":SEED});
    fs::write(&cfg.auth_file, creds.to_string()).unwrap();
    let clock = TestClock::new();
    let manager = AuthManager::new(cfg.clone(), None, clock.clone()).unwrap();
    assert!(manager.totp_required());
    assert!(matches!(
        manager.login(PEER, "pass", None).await,
        Err(AuthError::TotpRequired)
    ));
    let (a, b) = tokio::join!(
        manager.login(PEER, "pass", Some("287082")),
        manager.login(OTHER, "pass", Some("287082"))
    );
    assert!(matches!(
        (a, b),
        (Ok(_), Err(AuthError::InvalidCredentials)) | (Err(AuthError::InvalidCredentials), Ok(_))
    ));
    assert_eq!(files::read_step(&cfg.totp_state_file).unwrap(), Some(1));
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(
            fs::metadata(&cfg.totp_state_file).unwrap().mode() & 0o7777,
            0o600
        );
    }
    drop(manager);
    let manager = AuthManager::new(cfg.clone(), None, clock.clone()).unwrap();
    for (peer, code) in [(PEER, "287082"), (OTHER, "755224")] {
        assert!(matches!(
            manager.login(peer, "pass", Some(code)).await,
            Err(AuthError::InvalidCredentials)
        ));
    }
    fs::remove_file(&cfg.totp_state_file).unwrap();
    fs::create_dir(&cfg.totp_state_file).unwrap();
    clock.advance(1);
    assert!(matches!(
        manager.login(PEER, "pass", Some("359152")).await,
        Err(AuthError::Internal(_))
    ));
    assert!(manager.state.lock().unwrap().sessions.is_empty());
    assert_eq!(
        fs::read_dir(cfg.totp_state_file.parent().unwrap())
            .unwrap()
            .count(),
        1
    );
    fs::remove_dir(&cfg.totp_state_file).unwrap();
    fs::write(&cfg.totp_state_file, "{}").unwrap();
    assert!(matches!(
        manager.reload_from_disk(false, None),
        Err(AuthError::ConfigInvalid(_))
    ));
}

#[test]
fn bearer_scope_expiry_and_revocation_share_one_lifetime() {
    let (_dir, cfg) = fixture();
    let (raw, mut entry) = token();
    entry["expires_unix"] = json!(60);
    let write = |e: &Value| fs::write(&cfg.auth_file, json!({"tokens":[e]}).to_string()).unwrap();
    write(&entry);
    let clock = TestClock::new();
    let manager = AuthManager::new(cfg.clone(), None, clock.clone()).unwrap();
    let mut rx = manager.subscribe_revocations();
    let one = manager.authenticate_bearer(&raw).unwrap();
    assert_eq!(one.scope, AuthScope::Console);
    assert_eq!(one.principal.to_string(), format!("token:{ID}"));
    assert_eq!(one.principal.short_id(), "tok:01234567");
    for bad in [
        "malformed".to_owned(),
        raw.replace(ID, "ffffffffffffffff"),
        format!("kvmk_{ID}_{}", "a".repeat(43)),
    ] {
        assert!(matches!(
            manager.authenticate_bearer(&bad),
            Err(AuthError::InvalidCredentials)
        ));
    }
    manager.reload_from_disk(true, None).unwrap();
    let two = manager.authenticate_bearer(&raw).unwrap();
    clock.advance(1);
    assert!(matches!(
        manager.authenticate_bearer(&raw),
        Err(AuthError::InvalidCredentials)
    ));
    assert!(one.cancel.is_cancelled() && two.cancel.is_cancelled());
    assert_eq!(rx.try_recv().unwrap(), one.principal);
    manager.sweep_expired();
    assert!(rx.try_recv().is_err());
    entry["expires_unix"] = Value::Null;
    write(&entry);
    manager.reload_from_disk(false, None).unwrap();
    let live = manager.authenticate_bearer(&raw).unwrap();
    entry["scope"] = json!("readonly");
    write(&entry);
    manager.reload_from_disk(false, None).unwrap();
    assert!(live.cancel.is_cancelled());
    let changed = manager.authenticate_bearer(&raw).unwrap();
    assert_eq!(changed.scope, AuthScope::Readonly);
    manager.reload_from_disk(false, Some(ID)).unwrap();
    assert!(changed.cancel.is_cancelled());
    manager.reload_from_disk(false, None).unwrap();
    assert!(manager.authenticate_bearer(&raw).is_err());
}

#[test]
fn token_validation_and_periodic_expiry() {
    let (_dir, cfg) = fixture();
    let (raw, mut entry) = token();
    entry["expires_unix"] = json!(60);
    let write =
        |entries: Value| fs::write(&cfg.auth_file, json!({"tokens":entries}).to_string()).unwrap();
    write(json!([entry]));
    let clock = TestClock::new();
    let manager = AuthManager::new(cfg.clone(), None, clock.clone()).unwrap();
    let live = manager.authenticate_bearer(&raw).unwrap();
    clock.advance(1);
    manager.sweep_expired();
    assert!(live.cancel.is_cancelled());
    write(json!([entry, entry]));
    assert!(manager.reload_from_disk(false, None).is_err());
    for (field, bad) in [("id", "0123456789abcdeF"), ("secret_sha256_hex", "01")] {
        let mut invalid = entry.clone();
        invalid[field] = json!(bad);
        write(json!([invalid]));
        assert!(manager.reload_from_disk(false, None).is_err());
    }
}

#[cfg(unix)]
#[test]
fn both_auth_sources_reject_symlinks_and_unsafe_modes() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let (dir, mut cfg) = fixture();
    let real = dir.path().join("real.json");
    fs::write(&real, "{}").unwrap();
    cfg.enforce_file_permissions = true;
    for decl in [false, true] {
        let path = if decl {
            cfg.declarative_path = Some(dir.path().join("decl.json"));
            cfg.declarative_path.clone().unwrap()
        } else {
            cfg.auth_file.clone()
        };
        let root = CancellationToken::new();
        symlink(&real, &path).unwrap();
        assert!(files::load(&cfg, None, &root).is_err());
        fs::remove_file(&path).unwrap();
        fs::write(&path, "{}").unwrap();
        for mode in [0o600, 0o644, 0o660, 0o740, 0o650, 0o4640, 0o1440] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            assert!(files::load(&cfg, None, &root).is_err());
        }
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn mock_password_does_not_bypass_mandatory_declarative_credentials() {
    let (dir, mut cfg) = fixture();
    let path = dir.path().join("decl.json");
    cfg.declarative_path = Some(path.clone());
    fs::write(&path, r#"{"password_hash":null}"#).unwrap();
    let manager = AuthManager::new(cfg, Some("mock".into()), TestClock::new()).unwrap();
    assert!(!manager.is_configured());
    fs::write(&path, "{}").unwrap();
    manager.reload_from_disk(false, None).unwrap();
    assert!(manager.is_configured());
    fs::remove_file(path).unwrap();
    assert!(matches!(
        manager.reload_from_disk(false, None),
        Err(AuthError::ConfigInvalid(_))
    ));
    assert!(!manager.is_configured());
}

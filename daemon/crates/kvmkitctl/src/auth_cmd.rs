//! Local root-owned credential management (`kvmkitctl auth ...`).
//!
//! Operates directly on `/persist/kvmkit/auth.json` (overridable via `--auth-file` /
//! `KVMKIT_AUTH_FILE`) using atomic writes (`tmp` in same directory -> `chmod 0640` ->
//! best-effort `chown 0:<kvmkit_gid>` when euid == 0 -> `fsync` -> `rename` -> parent dir
//! `fsync`) so credential management works offline even when `kvmkitd` is stopped. When
//! `kvmkitd` is running and reachable over `--socket`, immediately notifies it to reload
//! credentials and revoke invalidated sessions/tokens.

use std::cell::UnsafeCell;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{
    Mutex, MutexGuard,
    atomic::{AtomicBool, AtomicI32, Ordering},
};

use anyhow::{Context, Result, bail};
use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version};
use base64::Engine;
use clap::{Subcommand, ValueEnum};
use kvmkit_core::auth_schema::{
    API_TOKEN_PREFIX, ARGON2_MEMORY_KIB, ARGON2_OUTPUT_LEN, ARGON2_PARALLELISM, ARGON2_TIME_COST,
    ApiTokenRecord, AuthFile, ZeroizingString, parse_api_token,
};
use kvmkit_core::ipc_protocol::IpcRequest;
use kvmkit_core::protocol::AuthScope;
use rand::{TryRng, rngs::SysRng};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use zeroize::{Zeroize, Zeroizing};

use crate::client::{NotifyOutcome, notify_daemon_optional};

/// Default path for the root-owned mutable credential file.
pub const DEFAULT_AUTH_FILE: &str = "/persist/kvmkit/auth.json";
/// Password input upper bound in bytes.
const MAX_PASSWORD_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliAuthScope {
    Readonly,
    Console,
    Admin,
}

impl From<CliAuthScope> for AuthScope {
    fn from(value: CliAuthScope) -> Self {
        match value {
            CliAuthScope::Readonly => AuthScope::Readonly,
            CliAuthScope::Console => AuthScope::Console,
            CliAuthScope::Admin => AuthScope::Admin,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum AuthSubcommand {
    /// Set or replace the administrator password (reads from hidden TTY prompt or --password-stdin).
    SetPassword {
        /// Read password from stdin instead of an interactive TTY prompt.
        #[arg(long)]
        password_stdin: bool,
    },
    /// Generate and store a new RFC 6238 TOTP secret, printing its otpauth:// URI once.
    TotpInit {
        /// Issuer name embedded in the otpauth:// URI.
        #[arg(long, default_value = "kvmkit")]
        issuer: String,
        /// Account label embedded in the otpauth:// URI.
        #[arg(long, default_value = "admin")]
        account: String,
    },
    /// Disable TOTP by removing the stored TOTP secret.
    TotpDisable,
    /// Create a scoped Bearer API token (prints the raw token once; stores only SHA-256).
    TokenCreate {
        /// Human-readable label describing the token's purpose.
        #[arg(long)]
        label: String,
        /// Authorization scope granted to the token.
        #[arg(long, value_enum)]
        scope: CliAuthScope,
        /// Optional lifetime in days (1..=3650).
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..=3650))]
        expires_days: Option<u64>,
    },
    /// List configured API tokens (metadata only; never prints hashes or secrets).
    TokenList,
    /// Revoke an API token by its 16-hex identifier.
    TokenRevoke {
        /// 16-character lowercase hex token ID.
        id: String,
    },
    /// Immediately revoke all active browser sessions on the running daemon.
    SessionRevoke,
}

/// Execute an `auth` subcommand.
pub async fn run_auth_command(
    cmd: AuthSubcommand,
    auth_file: &Path,
    socket_path: &Path,
) -> Result<()> {
    match cmd {
        AuthSubcommand::SetPassword { password_stdin } => {
            let password = if password_stdin {
                read_password_from_reader(io::stdin().lock())?
            } else {
                read_password_from_tty()?
            };
            set_password_in_file(auth_file, password.as_str())?;
            println!("Password updated in {}.", auth_file.display());
            report_notify(
                socket_path,
                notify_daemon_optional(
                    socket_path,
                    &IpcRequest::AuthReload {
                        revoke_all_sessions: true,
                        revoke_token_id: None,
                    },
                )
                .await?,
            );
            Ok(())
        }
        AuthSubcommand::TotpInit { issuer, account } => {
            let uri = init_totp_in_file(auth_file, &issuer, &account)?;
            println!("{}", uri.as_str());
            report_notify(
                socket_path,
                notify_daemon_optional(
                    socket_path,
                    &IpcRequest::AuthReload {
                        revoke_all_sessions: true,
                        revoke_token_id: None,
                    },
                )
                .await?,
            );
            Ok(())
        }
        AuthSubcommand::TotpDisable => {
            disable_totp_in_file(auth_file)?;
            println!("TOTP disabled in {}.", auth_file.display());
            report_notify(
                socket_path,
                notify_daemon_optional(
                    socket_path,
                    &IpcRequest::AuthReload {
                        revoke_all_sessions: true,
                        revoke_token_id: None,
                    },
                )
                .await?,
            );
            Ok(())
        }
        AuthSubcommand::TokenCreate {
            label,
            scope,
            expires_days,
        } => {
            let created = create_token_in_file(auth_file, &label, scope.into(), expires_days)?;
            println!("ID:      {}", created.record.id);
            println!("Label:   {}", created.record.label);
            println!("Scope:   {}", scope_label(created.record.scope));
            println!(
                "Expires: {}",
                format_optional_unix(created.record.expires_unix)
            );
            println!("Token:   {}", created.raw_token.as_str());
            eprintln!("Store this token now; it will not be shown again.");
            report_notify(
                socket_path,
                notify_daemon_optional(
                    socket_path,
                    &IpcRequest::AuthReload {
                        revoke_all_sessions: false,
                        revoke_token_id: None,
                    },
                )
                .await?,
            );
            Ok(())
        }
        AuthSubcommand::TokenList => {
            let tokens = list_tokens_in_file(auth_file)?;
            if tokens.is_empty() {
                println!("No API tokens configured.");
                return Ok(());
            }
            println!(
                "{:<16}  {:<10}  {:<25}  {:<25}  LABEL",
                "ID", "SCOPE", "CREATED", "EXPIRES"
            );
            for tok in tokens {
                println!(
                    "{:<16}  {:<10}  {:<25}  {:<25}  {}",
                    tok.id,
                    scope_label(tok.scope),
                    format_unix(tok.created_unix),
                    format_optional_unix(tok.expires_unix),
                    tok.label
                );
            }
            Ok(())
        }
        AuthSubcommand::TokenRevoke { id } => {
            revoke_token_in_file(auth_file, &id)?;
            println!("Revoked token {id} in {}.", auth_file.display());
            report_notify(
                socket_path,
                notify_daemon_optional(
                    socket_path,
                    &IpcRequest::AuthReload {
                        revoke_all_sessions: false,
                        revoke_token_id: Some(id),
                    },
                )
                .await?,
            );
            Ok(())
        }
        AuthSubcommand::SessionRevoke => {
            let resp =
                crate::client::send_request(socket_path, &IpcRequest::AuthRevokeSessions).await?;
            match resp {
                kvmkit_core::ipc_protocol::IpcResponse::Ok { message, .. } => {
                    println!(
                        "{}",
                        message
                            .unwrap_or_else(|| "All active browser sessions revoked.".to_string())
                    );
                    Ok(())
                }
                kvmkit_core::ipc_protocol::IpcResponse::Error { code, message } => {
                    bail!("session revocation failed ({code}): {message}")
                }
            }
        }
    }
}

fn report_notify(socket_path: &Path, outcome: NotifyOutcome) {
    match outcome {
        NotifyOutcome::Notified(Some(msg)) => {
            eprintln!("kvmkitd reloaded: {msg}");
        }
        NotifyOutcome::Notified(None) => {
            eprintln!("kvmkitd notified to reload credentials.");
        }
        NotifyOutcome::DaemonNotRunning => {
            eprintln!(
                "note: kvmkitd is not reachable at {}; changes will take effect when kvmkitd starts.",
                socket_path.display()
            );
        }
    }
}

fn random_bytes<const N: usize>() -> Result<Zeroizing<[u8; N]>> {
    let mut bytes = Zeroizing::new([0; N]);
    SysRng
        .try_fill_bytes(&mut *bytes)
        .context("OS randomness unavailable")?;
    Ok(bytes)
}

/// Hash a password using Argon2id (`m=65536, t=3, p=1`, 16-byte CSPRNG salt, 32-byte key).
pub fn hash_password_argon2id(password: &str) -> Result<String> {
    if password.is_empty() {
        bail!("password must not be empty");
    }
    let salt = random_bytes::<16>()?;
    let params = Params::new(
        ARGON2_MEMORY_KIB,
        ARGON2_TIME_COST,
        ARGON2_PARALLELISM,
        Some(ARGON2_OUTPUT_LEN),
    )
    .map_err(|err| anyhow::anyhow!("invalid Argon2id parameters: {err}"))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let hash = argon2
        .hash_password_with_salt(password.as_bytes(), &*salt)
        .map_err(|err| anyhow::anyhow!("failed to hash password with Argon2id: {err}"))?;
    Ok(hash.to_string())
}

/// Update the Argon2id password hash in `auth_file` atomically.
pub fn set_password_in_file(auth_file: &Path, password: &str) -> Result<()> {
    let hash = hash_password_argon2id(password)?;
    let _lock = AuthFileLock::acquire(auth_file)?;
    let mut auth = load_auth_file_or_default(auth_file)?;
    auth.version = 1;
    auth.password_hash = Some(hash);
    write_auth_file_atomic(auth_file, &auth)
}

/// Generate a 20-byte CSPRNG RFC 4648 base32 TOTP secret, store it atomically, and return its
/// `otpauth://totp/...` provisioning URI.
pub fn init_totp_in_file(
    auth_file: &Path,
    issuer: &str,
    account: &str,
) -> Result<Zeroizing<String>> {
    if issuer.trim().is_empty() {
        bail!("TOTP issuer must not be empty");
    }
    if account.trim().is_empty() {
        bail!("TOTP account must not be empty");
    }

    let raw_secret = random_bytes::<20>()?;
    let base32_secret = Zeroizing::new(encode_rfc4648_base32_nopad(raw_secret.as_ref()));

    let _lock = AuthFileLock::acquire(auth_file)?;
    let mut auth = load_auth_file_or_default(auth_file)?;
    auth.version = 1;
    auth.totp_secret_base32 = Some(ZeroizingString(base32_secret.as_str().to_string()));
    write_auth_file_atomic(auth_file, &auth)?;

    let enc_issuer = percent_encode_uri(issuer);
    let enc_account = percent_encode_uri(account);
    let uri = format!(
        "otpauth://totp/{enc_issuer}:{enc_account}?secret={}&issuer={enc_issuer}&algorithm=SHA1&digits=6&period=30",
        base32_secret.as_str()
    );
    Ok(Zeroizing::new(uri))
}

/// Clear the stored TOTP secret in `auth_file` atomically.
pub fn disable_totp_in_file(auth_file: &Path) -> Result<()> {
    let _lock = AuthFileLock::acquire(auth_file)?;
    let mut auth = load_auth_file_required(auth_file)?;
    auth.version = 1;
    auth.totp_secret_base32 = None;
    write_auth_file_atomic(auth_file, &auth)
}

/// Newly created API token returned once to the caller.
pub struct CreatedApiToken {
    pub record: ApiTokenRecord,
    pub raw_token: Zeroizing<String>,
}

/// Generate a scoped API token (`kvmk_<16hex>_<43b64url>`), store only its lowercase hex
/// SHA-256 secret digest in `auth_file` atomically, and return the raw token once.
pub fn create_token_in_file(
    auth_file: &Path,
    label: &str,
    scope: AuthScope,
    expires_days: Option<u64>,
) -> Result<CreatedApiToken> {
    let label = label.trim();
    if label.is_empty() {
        bail!("token label must not be empty");
    }
    if label.len() > 128 {
        bail!("token label must be at most 128 bytes");
    }

    let _lock = AuthFileLock::acquire(auth_file)?;
    let mut auth = load_auth_file_or_default(auth_file)?;
    auth.version = 1;

    let id = loop {
        let candidate = hex::encode(random_bytes::<8>()?);
        if !auth.tokens.iter().any(|t| t.id == candidate) {
            break candidate;
        }
    };

    let secret_bytes = random_bytes::<32>()?;
    let secret = Zeroizing::new(
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(secret_bytes.as_ref()),
    );
    let secret_sha256_hex = hex::encode(Sha256::digest(secret.as_bytes()));
    let raw_token = Zeroizing::new(format!("{API_TOKEN_PREFIX}{id}_{}", secret.as_str()));

    debug_assert_eq!(
        parse_api_token(raw_token.as_str()),
        Some((id.as_str(), secret.as_str()))
    );

    let created_unix = OffsetDateTime::now_utc().unix_timestamp();
    let expires_unix = match expires_days {
        Some(days) => {
            if days == 0 {
                bail!("expires_days must be at least 1");
            }
            let delta = i64::try_from(days)
                .ok()
                .and_then(|d| d.checked_mul(86_400))
                .context("expires_days overflow")?;
            Some(
                created_unix
                    .checked_add(delta)
                    .context("expiration timestamp overflow")?,
            )
        }
        None => None,
    };

    let record = ApiTokenRecord {
        id,
        label: label.to_string(),
        scope,
        secret_sha256_hex,
        created_unix,
        expires_unix,
    };
    auth.tokens.push(record.clone());
    write_auth_file_atomic(auth_file, &auth)?;

    Ok(CreatedApiToken { record, raw_token })
}

/// Return all configured API token records (empty if `auth_file` does not exist yet).
pub fn list_tokens_in_file(auth_file: &Path) -> Result<Vec<ApiTokenRecord>> {
    let auth = load_auth_file_or_default(auth_file)?;
    Ok(auth.tokens)
}

/// Remove a token by ID from `auth_file` atomically.
pub fn revoke_token_in_file(auth_file: &Path, id: &str) -> Result<()> {
    let _lock = AuthFileLock::acquire(auth_file)?;
    let mut auth = load_auth_file_required(auth_file)?;
    let before = auth.tokens.len();
    auth.tokens.retain(|t| t.id != id);
    if auth.tokens.len() == before {
        bail!("API token '{id}' not found");
    }
    write_auth_file_atomic(auth_file, &auth)
}

fn lock_file_path(auth_file: &Path) -> PathBuf {
    let parent = match auth_file.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let file_name = auth_file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("auth.json");
    parent.join(format!(".{file_name}.lock"))
}

struct AuthFileLock {
    file: File,
}

impl AuthFileLock {
    fn acquire(auth_file: &Path) -> Result<Self> {
        let parent = match auth_file.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;

        let lock_path = lock_file_path(auth_file);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&lock_path)
            .with_context(|| format!("failed to open auth lock file {}", lock_path.display()))?;
        if !file.metadata()?.is_file() {
            bail!(
                "auth lock path {} is not a regular file",
                lock_path.display()
            );
        }
        if unsafe { libc::fchmod(file.as_raw_fd(), 0o600) } != 0 {
            return Err(io::Error::last_os_error()).with_context(|| {
                format!(
                    "failed to chmod 0600 on auth lock file {}",
                    lock_path.display()
                )
            });
        }
        loop {
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
            if rc == 0 {
                break;
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(err)
                .with_context(|| format!("failed to acquire flock on {}", lock_path.display()));
        }
        Ok(Self { file })
    }
}

impl Drop for AuthFileLock {
    fn drop(&mut self) {
        let _ = unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// Load `auth_file` if it exists, or return a fresh v1 `AuthFile` if `NotFound`.
pub fn load_auth_file_or_default(auth_file: &Path) -> Result<AuthFile> {
    match open_nofollow_read(auth_file) {
        Ok(mut file) => read_auth_json(&mut file, auth_file),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(AuthFile {
            version: 1,
            ..Default::default()
        }),
        Err(err) => {
            Err(err).with_context(|| format!("failed to open auth file {}", auth_file.display()))
        }
    }
}

fn load_auth_file_required(auth_file: &Path) -> Result<AuthFile> {
    let mut file = open_nofollow_read(auth_file)
        .with_context(|| format!("failed to open auth file {}", auth_file.display()))?;
    read_auth_json(&mut file, auth_file)
}

fn open_nofollow_read(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "auth file path is not a regular file",
        ));
    }
    Ok(file)
}

fn read_auth_json(file: &mut File, path: &Path) -> Result<AuthFile> {
    let mut raw = Zeroizing::new(Vec::new());
    file.read_to_end(&mut raw)
        .with_context(|| format!("failed to read {}", path.display()))?;
    serde_json::from_slice(&raw)
        .with_context(|| format!("failed to parse JSON in {}", path.display()))
}

/// Atomically write `AuthFile`:
/// 1. Create unique temporary file (`O_CREAT | O_EXCL`, initial mode `0600`) in same directory.
/// 2. Write pretty JSON + trailing newline.
/// 3. `fchmod(fd, 0640)`.
/// 4. Best-effort `fchown(fd, 0, <kvmkit_gid>)` when `geteuid() == 0`.
/// 5. `fsync` the temp file.
/// 6. `rename` temp file onto `auth_file`.
/// 7. `fsync` the parent directory.
pub fn write_auth_file_atomic(auth_file: &Path, auth: &AuthFile) -> Result<()> {
    let parent = match auth_file.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    std::fs::create_dir_all(parent)
        .with_context(|| format!("failed to create directory {}", parent.display()))?;

    let mut payload =
        Zeroizing::new(serde_json::to_vec_pretty(auth).context("failed to serialize auth.json")?);
    payload.push(b'\n');

    let suffix = random_bytes::<8>()?;
    let file_name = auth_file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("auth.json");
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}", hex::encode(suffix)));

    let mut tmp_guard = TempFileCleanup::new(tmp_path.clone());
    let mut tmp_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&tmp_path)
        .with_context(|| format!("failed to create temporary file {}", tmp_path.display()))?;

    tmp_file
        .write_all(&payload)
        .with_context(|| format!("failed to write temporary file {}", tmp_path.display()))?;

    let fd = tmp_file.as_raw_fd();
    if unsafe { libc::fchmod(fd, 0o640) } != 0 {
        return Err(io::Error::last_os_error()).with_context(|| {
            format!(
                "failed to chmod 0640 on temporary auth file {}",
                tmp_path.display()
            )
        });
    }

    if unsafe { libc::geteuid() } == 0 {
        match lookup_group_gid("kvmkit") {
            Some(gid) => {
                if unsafe { libc::fchown(fd, 0, gid) } != 0 {
                    let err = io::Error::last_os_error();
                    eprintln!(
                        "warning: could not chown {} to root:kvmkit (gid {gid}): {err}",
                        auth_file.display()
                    );
                }
            }
            None => {
                eprintln!(
                    "warning: group 'kvmkit' not found; leaving group ownership unchanged on {}",
                    auth_file.display()
                );
            }
        }
    }

    tmp_file
        .sync_all()
        .with_context(|| format!("failed to fsync temporary auth file {}", tmp_path.display()))?;
    drop(tmp_file);

    std::fs::rename(&tmp_path, auth_file).with_context(|| {
        format!(
            "failed to atomically rename {} to {}",
            tmp_path.display(),
            auth_file.display()
        )
    })?;
    tmp_guard.disarm();

    let dir_handle = File::open(parent)
        .with_context(|| format!("failed to open parent directory {}", parent.display()))?;
    dir_handle
        .sync_all()
        .with_context(|| format!("failed to fsync parent directory {}", parent.display()))?;

    Ok(())
}

struct TempFileCleanup {
    path: Option<PathBuf>,
}

impl TempFileCleanup {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempFileCleanup {
    fn drop(&mut self) {
        if let Some(ref path) = self.path {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn lookup_group_gid(name: &str) -> Option<libc::gid_t> {
    let cname = std::ffi::CString::new(name).ok()?;
    let mut grp = std::mem::MaybeUninit::<libc::group>::zeroed();
    let mut result: *mut libc::group = std::ptr::null_mut();
    let mut buf_len = 1024usize;
    loop {
        let mut buf = vec![0u8; buf_len];
        let rc = unsafe {
            libc::getgrnam_r(
                cname.as_ptr(),
                grp.as_mut_ptr(),
                buf.as_mut_ptr().cast::<libc::c_char>(),
                buf.len(),
                &mut result,
            )
        };
        if rc == libc::ERANGE && buf_len < 1024 * 1024 {
            buf_len *= 2;
            continue;
        }
        if rc != 0 || result.is_null() {
            return None;
        }
        let grp = unsafe { grp.assume_init() };
        return Some(grp.gr_gid);
    }
}

struct SavedTermiosSlot(UnsafeCell<MaybeUninit<libc::termios>>);

// SAFETY: Access outside signal handlers is serialized by `ECHO_SLOT_LOCK`, and publication
// to the async-signal-safe handler is fenced via `SAVED_TTY_VALID` acquire/release ordering.
unsafe impl Sync for SavedTermiosSlot {}

static ECHO_SLOT_LOCK: Mutex<()> = Mutex::new(());
static SAVED_TTY_VALID: AtomicBool = AtomicBool::new(false);
static SAVED_TTY_FD: AtomicI32 = AtomicI32::new(-1);
static SAVED_TTY_TERMIOS: SavedTermiosSlot =
    SavedTermiosSlot(UnsafeCell::new(MaybeUninit::uninit()));

/// Async-signal-safe core invoked by `restore_tty_signal_handler`.
fn restore_saved_termios_from_signal() -> bool {
    if !SAVED_TTY_VALID.swap(false, Ordering::AcqRel) {
        return false;
    }
    let fd = SAVED_TTY_FD.load(Ordering::Relaxed);
    if fd < 0 {
        return false;
    }
    // SAFETY: `SAVED_TTY_VALID` release/acquire guarantees `SAVED_TTY_TERMIOS` is initialized
    // and remains immutable until `TermiosEchoGuard::drop` restores prior signal handlers.
    // `tcsetattr` is POSIX async-signal-safe.
    unsafe {
        let ptr = (*SAVED_TTY_TERMIOS.0.get()).as_ptr();
        libc::tcsetattr(fd, libc::TCSANOW, ptr) == 0
    }
}

extern "C" fn restore_tty_signal_handler(sig: libc::c_int) {
    let _ = restore_saved_termios_from_signal();
    // SAFETY: `sigemptyset`, `sigaction`, and `raise` are POSIX async-signal-safe.
    unsafe {
        let mut dfl: libc::sigaction = std::mem::zeroed();
        dfl.sa_sigaction = libc::SIG_DFL;
        libc::sigemptyset(&mut dfl.sa_mask);
        dfl.sa_flags = 0;
        let _ = libc::sigaction(sig, &dfl, std::ptr::null_mut());
        let _ = libc::raise(sig);
    }
}

struct TermiosEchoGuard {
    fd: libc::c_int,
    orig: libc::termios,
    prev_sigint: libc::sigaction,
    prev_sigterm: libc::sigaction,
    _slot_lock: MutexGuard<'static, ()>,
}

impl TermiosEchoGuard {
    fn disable_echo(fd: libc::c_int) -> io::Result<Self> {
        let slot_lock = ECHO_SLOT_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        let mut orig = MaybeUninit::<libc::termios>::zeroed();
        if unsafe { libc::tcgetattr(fd, orig.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let orig = unsafe { orig.assume_init() };

        // Publish saved fd + termios before installing the signal handlers.
        unsafe {
            (*SAVED_TTY_TERMIOS.0.get()).write(orig);
        }
        SAVED_TTY_FD.store(fd, Ordering::Relaxed);
        SAVED_TTY_VALID.store(true, Ordering::Release);

        let mut sa: libc::sigaction = unsafe { std::mem::zeroed() };
        sa.sa_sigaction = restore_tty_signal_handler as *const () as usize;
        unsafe {
            libc::sigemptyset(&mut sa.sa_mask);
        }
        sa.sa_flags = 0;

        let mut prev_sigint: libc::sigaction = unsafe { std::mem::zeroed() };
        if unsafe { libc::sigaction(libc::SIGINT, &sa, &mut prev_sigint) } != 0 {
            let err = io::Error::last_os_error();
            SAVED_TTY_VALID.store(false, Ordering::Release);
            SAVED_TTY_FD.store(-1, Ordering::Relaxed);
            return Err(err);
        }

        let mut prev_sigterm: libc::sigaction = unsafe { std::mem::zeroed() };
        if unsafe { libc::sigaction(libc::SIGTERM, &sa, &mut prev_sigterm) } != 0 {
            let err = io::Error::last_os_error();
            let _ = unsafe { libc::sigaction(libc::SIGINT, &prev_sigint, std::ptr::null_mut()) };
            SAVED_TTY_VALID.store(false, Ordering::Release);
            SAVED_TTY_FD.store(-1, Ordering::Relaxed);
            return Err(err);
        }

        let mut modified = orig;
        modified.c_lflag &= !libc::ECHO;
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &modified) } != 0 {
            let err = io::Error::last_os_error();
            let _ = unsafe { libc::sigaction(libc::SIGTERM, &prev_sigterm, std::ptr::null_mut()) };
            let _ = unsafe { libc::sigaction(libc::SIGINT, &prev_sigint, std::ptr::null_mut()) };
            SAVED_TTY_VALID.store(false, Ordering::Release);
            SAVED_TTY_FD.store(-1, Ordering::Relaxed);
            return Err(err);
        }

        Ok(Self {
            fd,
            orig,
            prev_sigint,
            prev_sigterm,
            _slot_lock: slot_lock,
        })
    }
}

impl Drop for TermiosEchoGuard {
    fn drop(&mut self) {
        // Restore terminal echo before removing the recovery signal handlers so a SIGINT/SIGTERM
        // arriving during teardown still leaves echo enabled.
        let _ = unsafe { libc::tcsetattr(self.fd, libc::TCSANOW, &self.orig) };
        let _ = unsafe { libc::sigaction(libc::SIGTERM, &self.prev_sigterm, std::ptr::null_mut()) };
        let _ = unsafe { libc::sigaction(libc::SIGINT, &self.prev_sigint, std::ptr::null_mut()) };
        SAVED_TTY_VALID.store(false, Ordering::Release);
        SAVED_TTY_FD.store(-1, Ordering::Relaxed);
    }
}

fn read_password_from_tty() -> Result<Zeroizing<String>> {
    if unsafe { libc::isatty(libc::STDIN_FILENO) } != 1 {
        bail!("stdin is not a TTY; pass --password-stdin to supply a password non-interactively");
    }

    let first = prompt_hidden_line("New password: ")?;
    let confirm = prompt_hidden_line("Confirm password: ")?;
    if first.as_str() != confirm.as_str() {
        bail!("passwords do not match");
    }
    Ok(first)
}

fn prompt_hidden_line(prompt: &str) -> Result<Zeroizing<String>> {
    let mut stderr = io::stderr().lock();
    write!(stderr, "{prompt}")?;
    stderr.flush()?;
    drop(stderr);

    let _guard = TermiosEchoGuard::disable_echo(libc::STDIN_FILENO)
        .context("failed to disable terminal echo")?;
    let password = read_password_from_reader(io::stdin().lock());
    let _ = writeln!(io::stderr());
    password
}

fn read_password_from_reader<R: BufRead>(reader: R) -> Result<Zeroizing<String>> {
    let mut limited = reader.take((MAX_PASSWORD_BYTES + 1) as u64);
    let mut raw = Zeroizing::new(Vec::new());
    limited
        .read_until(b'\n', &mut raw)
        .context("failed to read password")?;
    if raw.len() > MAX_PASSWORD_BYTES {
        bail!("password exceeds {MAX_PASSWORD_BYTES} byte limit");
    }
    if raw.last() == Some(&b'\n') {
        raw.pop();
        if raw.last() == Some(&b'\r') {
            raw.pop();
        }
    }
    let text = String::from_utf8(std::mem::take(&mut *raw)).map_err(|err| {
        let mut bytes = err.into_bytes();
        bytes.zeroize();
        anyhow::anyhow!("password is not valid UTF-8")
    })?;
    let text = Zeroizing::new(text);
    if text.is_empty() {
        bail!("password must not be empty");
    }
    Ok(text)
}

/// Encode bytes using RFC 4648 uppercase Base32 without padding.
pub fn encode_rfc4648_base32_nopad(input: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::with_capacity((input.len() * 8).div_ceil(5));
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for &byte in input {
        acc = (acc << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            let idx = ((acc >> bits) & 0x1f) as usize;
            out.push(ALPHABET[idx] as char);
        }
    }
    if bits > 0 {
        let idx = ((acc << (5 - bits)) & 0x1f) as usize;
        out.push(ALPHABET[idx] as char);
    }
    out
}

fn percent_encode_uri(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            let hi = b >> 4;
            let lo = b & 0x0f;
            out.push(hex_upper(hi));
            out.push(hex_upper(lo));
        }
    }
    out
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => unreachable!(),
    }
}

fn scope_label(scope: AuthScope) -> &'static str {
    match scope {
        AuthScope::Readonly => "readonly",
        AuthScope::Console => "console",
        AuthScope::Admin => "admin",
    }
}

fn format_unix(ts: i64) -> String {
    OffsetDateTime::from_unix_timestamp(ts)
        .ok()
        .and_then(|dt| dt.format(&Rfc3339).ok())
        .unwrap_or_else(|| ts.to_string())
}

fn format_optional_unix(ts: Option<i64>) -> String {
    match ts {
        Some(v) => format_unix(v),
        None => "never".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use argon2::{PasswordVerifier, password_hash::phc::PasswordHash};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn rfc4648_base32_vectors_match() {
        assert_eq!(encode_rfc4648_base32_nopad(b""), "");
        assert_eq!(encode_rfc4648_base32_nopad(b"f"), "MY");
        assert_eq!(encode_rfc4648_base32_nopad(b"fo"), "MZXQ");
        assert_eq!(encode_rfc4648_base32_nopad(b"foo"), "MZXW6");
        assert_eq!(encode_rfc4648_base32_nopad(b"foob"), "MZXW6YQ");
        assert_eq!(encode_rfc4648_base32_nopad(b"fooba"), "MZXW6YTB");
        assert_eq!(encode_rfc4648_base32_nopad(b"foobar"), "MZXW6YTBOI");
    }

    #[test]
    fn set_password_writes_atomic_0640_argon2id_hash() {
        let dir = tempfile::tempdir().expect("tempdir");
        let auth_path = dir.path().join("auth.json");

        set_password_in_file(&auth_path, "correct horse battery staple").expect("set password");

        let mode = std::fs::metadata(&auth_path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o7777;
        assert_eq!(mode, 0o640);

        let auth = load_auth_file_or_default(&auth_path).expect("reload auth.json");
        let hash_str = auth.password_hash.as_deref().expect("password hash set");
        assert!(hash_str.starts_with("$argon2id$v=19$m=65536,t=3,p=1$"));

        let parsed = PasswordHash::new(hash_str).expect("valid PHC string");
        // kvmkitd accepts only these lengths.
        assert_eq!(parsed.salt.expect("salt").len(), 16);
        assert_eq!(parsed.hash.expect("digest").len(), ARGON2_OUTPUT_LEN);
        Argon2::default()
            .verify_password(b"correct horse battery staple", &parsed)
            .expect("password must verify");
        assert!(
            Argon2::default()
                .verify_password(b"wrong password", &parsed)
                .is_err()
        );

        // No stray temp files remain in the directory (only auth.json and its flock file).
        let mut entries: Vec<_> = std::fs::read_dir(dir.path())
            .expect("read dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        assert_eq!(entries, vec![".auth.json.lock", "auth.json"]);

        let lock_mode = std::fs::metadata(dir.path().join(".auth.json.lock"))
            .expect("lock metadata")
            .permissions()
            .mode()
            & 0o7777;
        assert_eq!(lock_mode, 0o600);
    }

    #[test]
    fn totp_init_and_disable_preserve_existing_credentials() {
        let dir = tempfile::tempdir().expect("tempdir");
        let auth_path = dir.path().join("auth.json");

        let created =
            create_token_in_file(&auth_path, "ci-readonly", AuthScope::Readonly, Some(30))
                .expect("create token");
        let uri = init_totp_in_file(&auth_path, "kvmkit lab", "ops@example").expect("totp init");
        assert!(uri.starts_with("otpauth://totp/kvmkit%20lab:ops%40example?secret="));
        assert!(uri.contains("&issuer=kvmkit%20lab&algorithm=SHA1&digits=6&period=30"));

        let auth = load_auth_file_or_default(&auth_path).expect("load");
        let secret = auth
            .totp_secret_base32
            .as_ref()
            .expect("totp secret stored")
            .as_str();
        // 20 bytes == 160 bits == 32 base32 chars.
        assert_eq!(secret.len(), 32);
        assert!(
            secret
                .bytes()
                .all(|b| matches!(b, b'A'..=b'Z' | b'2'..=b'7'))
        );
        assert!(uri.contains(&format!("secret={secret}")));
        assert_eq!(auth.tokens.len(), 1);
        assert_eq!(auth.tokens[0].id, created.record.id);

        disable_totp_in_file(&auth_path).expect("totp disable");
        let auth_after = load_auth_file_or_default(&auth_path).expect("load after disable");
        assert!(auth_after.totp_secret_base32.is_none());
        assert_eq!(auth_after.tokens.len(), 1);
    }

    #[test]
    fn token_create_sha256_verify_list_and_revoke() {
        let dir = tempfile::tempdir().expect("tempdir");
        let auth_path = dir.path().join("auth.json");

        let created = create_token_in_file(&auth_path, "automation", AuthScope::Console, Some(7))
            .expect("create token");
        let (parsed_id, parsed_secret) =
            parse_api_token(created.raw_token.as_str()).expect("valid token format");
        assert_eq!(parsed_id, created.record.id);
        assert_eq!(parsed_secret.len(), 43);

        // Stored digest must match lowercase hex SHA-256 of secret segment; raw secret never stored.
        let expected_digest = hex::encode(Sha256::digest(parsed_secret.as_bytes()));
        assert_eq!(created.record.secret_sha256_hex, expected_digest);
        assert!(created.record.expires_unix.is_some());

        let raw_file = std::fs::read_to_string(&auth_path).expect("read auth.json");
        assert!(!raw_file.contains(parsed_secret));
        assert!(!raw_file.contains(created.raw_token.as_str()));
        assert!(raw_file.contains(&expected_digest));

        let listed = list_tokens_in_file(&auth_path).expect("list tokens");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, parsed_id);
        assert_eq!(listed[0].scope, AuthScope::Console);

        revoke_token_in_file(&auth_path, parsed_id).expect("revoke token");
        assert!(
            list_tokens_in_file(&auth_path)
                .expect("list after revoke")
                .is_empty()
        );
        assert!(revoke_token_in_file(&auth_path, parsed_id).is_err());
    }

    #[test]
    fn read_password_from_reader_trims_newline_and_rejects_empty() {
        let pw = read_password_from_reader(io::Cursor::new(b"  s3cr3t! \r\n")).expect("read pw");
        assert_eq!(pw.as_str(), "  s3cr3t! ");

        assert!(read_password_from_reader(io::Cursor::new(b"\n")).is_err());
        assert!(read_password_from_reader(io::Cursor::new(b"")).is_err());
    }

    #[test]
    fn refuses_symlink_auth_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("real-auth.json");
        std::fs::write(&target, b"{}\n").expect("write target");
        let link = dir.path().join("auth-link.json");
        std::os::unix::fs::symlink(&target, &link).expect("create symlink");

        assert!(load_auth_file_or_default(&link).is_err());
        assert!(set_password_in_file(&link, "test-pass").is_err());
    }

    #[test]
    fn concurrent_token_creations_are_serialized_by_flock_without_lost_updates() {
        let dir = tempfile::tempdir().expect("tempdir");
        let auth_path = dir.path().join("auth.json");

        let mut handles = Vec::new();
        for idx in 0..6 {
            let p = auth_path.clone();
            handles.push(std::thread::spawn(move || {
                create_token_in_file(&p, &format!("worker-{idx}"), AuthScope::Readonly, Some(7))
                    .expect("concurrent create_token")
                    .record
                    .id
            }));
        }

        let mut expected_ids: Vec<String> = handles
            .into_iter()
            .map(|h| h.join().expect("thread join"))
            .collect();
        expected_ids.sort();

        let mut stored_ids: Vec<String> = list_tokens_in_file(&auth_path)
            .expect("list tokens")
            .into_iter()
            .map(|t| t.id)
            .collect();
        stored_ids.sort();

        assert_eq!(stored_ids, expected_ids);
    }

    #[test]
    fn termios_echo_guard_installs_signal_handlers_and_restores_echo() {
        use std::os::fd::{FromRawFd, OwnedFd};

        // Open a POSIX pseudo-terminal pair without touching the user's real TTY.
        let master_raw = unsafe { libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY) };
        if master_raw < 0 {
            return;
        }
        let master = unsafe { OwnedFd::from_raw_fd(master_raw) };
        assert_eq!(unsafe { libc::grantpt(master.as_raw_fd()) }, 0);
        assert_eq!(unsafe { libc::unlockpt(master.as_raw_fd()) }, 0);
        let slave_name_ptr = unsafe { libc::ptsname(master.as_raw_fd()) };
        assert!(!slave_name_ptr.is_null());
        let slave_raw = unsafe { libc::open(slave_name_ptr, libc::O_RDWR | libc::O_NOCTTY) };
        assert!(slave_raw >= 0);
        let slave = unsafe { OwnedFd::from_raw_fd(slave_raw) };

        let get_echo = |fd: libc::c_int| -> bool {
            let mut t = MaybeUninit::<libc::termios>::zeroed();
            assert_eq!(unsafe { libc::tcgetattr(fd, t.as_mut_ptr()) }, 0);
            let t = unsafe { t.assume_init() };
            (t.c_lflag & libc::ECHO) != 0
        };

        // Ensure ECHO starts enabled on the PTY slave.
        {
            let mut t = MaybeUninit::<libc::termios>::zeroed();
            assert_eq!(
                unsafe { libc::tcgetattr(slave.as_raw_fd(), t.as_mut_ptr()) },
                0
            );
            let mut t = unsafe { t.assume_init() };
            t.c_lflag |= libc::ECHO;
            assert_eq!(
                unsafe { libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &t) },
                0
            );
        }
        assert!(get_echo(slave.as_raw_fd()));

        let mut before_sigint: libc::sigaction = unsafe { std::mem::zeroed() };
        assert_eq!(
            unsafe { libc::sigaction(libc::SIGINT, std::ptr::null(), &mut before_sigint) },
            0
        );

        {
            let _guard = TermiosEchoGuard::disable_echo(slave.as_raw_fd()).expect("disable echo");
            assert!(!get_echo(slave.as_raw_fd()));

            // Verify SIGINT and SIGTERM handlers point to our async-signal-safe restorer.
            let expected_fn = restore_tty_signal_handler as *const () as usize;
            let mut cur_int: libc::sigaction = unsafe { std::mem::zeroed() };
            let mut cur_term: libc::sigaction = unsafe { std::mem::zeroed() };
            assert_eq!(
                unsafe { libc::sigaction(libc::SIGINT, std::ptr::null(), &mut cur_int) },
                0
            );
            assert_eq!(
                unsafe { libc::sigaction(libc::SIGTERM, std::ptr::null(), &mut cur_term) },
                0
            );
            assert_eq!(cur_int.sa_sigaction, expected_fn);
            assert_eq!(cur_term.sa_sigaction, expected_fn);

            // Simulate the async-signal-safe restoration path directly without terminating the test runner.
            assert!(restore_saved_termios_from_signal());
            assert!(get_echo(slave.as_raw_fd()));
            // Second call is an idempotent no-op.
            assert!(!restore_saved_termios_from_signal());
        }

        // After guard drop, previous SIGINT handler is restored and ECHO remains enabled.
        let mut after_sigint: libc::sigaction = unsafe { std::mem::zeroed() };
        assert_eq!(
            unsafe { libc::sigaction(libc::SIGINT, std::ptr::null(), &mut after_sigint) },
            0
        );
        assert_eq!(after_sigint.sa_sigaction, before_sigint.sa_sigaction);
        assert!(get_echo(slave.as_raw_fd()));
    }
}

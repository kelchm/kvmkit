//! One long-lived rustls configuration. Handshakes snapshot the current certified key.
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use arc_swap::ArcSwap;
use kvmkit_core::config::TlsConfig;
use rustls::{
    ServerConfig,
    crypto::ring,
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

// The appliance selects ring explicitly for its supported TLS 1.2/1.3 suites.
#[allow(
    deprecated,
    reason = "ring provider is required, without post-quantum suites"
)]
fn provider() -> rustls::crypto::CryptoProvider {
    ring::default_provider()
}

#[derive(Debug)]
struct Resolver(Arc<ArcSwap<CertifiedKey>>);

impl ResolvesServerCert for Resolver {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.0.load_full())
    }
}

pub struct TlsManager {
    cfg: TlsConfig,
    ephemeral: bool,
    current: Arc<ArcSwap<CertifiedKey>>,
    server: Arc<ServerConfig>,
    reload_lock: Mutex<()>,
}

impl TlsManager {
    pub fn load_or_generate(cfg: TlsConfig, mock_mode: bool) -> Result<Self> {
        provider().install_default().ok();
        let ephemeral = mock_mode && cfg.cert_path.is_none() && cfg.key_path.is_none();
        let initial = if ephemeral {
            let (cert, key) = generate()?;
            parse(&cert, &key)?
        } else {
            load_files(&cfg, true)?
        };
        let current = Arc::new(ArcSwap::from_pointee(initial));
        let mut server = ServerConfig::builder_with_provider(Arc::new(provider()))
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(Resolver(current.clone())));
        server.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Ok(Self {
            cfg,
            ephemeral,
            current,
            server: Arc::new(server),
            reload_lock: Mutex::new(()),
        })
    }

    pub fn reload(&self) -> Result<()> {
        if self.ephemeral {
            return Ok(());
        }
        let _guard = self.reload_lock.lock().unwrap();
        let key = load_files(&self.cfg, false)?;
        self.current.store(Arc::new(key));
        Ok(())
    }

    pub fn server_config(&self) -> Arc<ServerConfig> {
        self.server.clone()
    }

    pub fn cert_expiry_unix(&self) -> Option<i64> {
        let key = self.current.load();
        let (_, leaf) = x509_parser::parse_x509_certificate(key.cert.first()?).ok()?;
        Some(leaf.validity().not_after.timestamp())
    }

    pub fn cert_expiry_rfc3339(&self) -> Option<String> {
        OffsetDateTime::from_unix_timestamp(self.cert_expiry_unix()?)
            .ok()?
            .format(&Rfc3339)
            .ok()
    }
}

fn generate() -> Result<(String, Zeroizing<String>)> {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
    let mut params = rcgen::CertificateParams::new(vec![
        "kvmkit".to_owned(),
        "localhost".to_owned(),
        "127.0.0.1".to_owned(),
        "::1".to_owned(),
    ])?;
    let now = OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::days(1);
    params.not_after = now + time::Duration::days(364);
    Ok((
        params.self_signed(&key)?.pem(),
        Zeroizing::new(key.serialize_pem()),
    ))
}

enum ParseError {
    Expired,
    Invalid(anyhow::Error),
}

fn initialize_fallback(dir: &Path, path: &Path, rotate_if_expired: bool) -> Result<()> {
    use std::os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, OpenOptionsExt},
    };
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(dir)?;
    // Serialize concurrent starts so a later rename cannot replace a valid
    // identity that another process has already created or rotated.
    let parent = File::open(dir)?;
    // SAFETY: parent holds a live descriptor until return, releasing the lock on close.
    if unsafe { libc::flock(parent.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    match fs::symlink_metadata(path) {
        Ok(_) => {
            if !rotate_if_expired {
                return Ok(());
            }
            // Re-check inside the lock: if a concurrent process already rotated it,
            // keep its valid identity; if corrupt/non-expired-invalid, fail closed.
            let existing = read_key(path, true)?;
            match parse_detailed(&existing, &existing) {
                Ok(_) => return Ok(()),
                Err(ParseError::Expired) => (),
                Err(ParseError::Invalid(err)) => return Err(err),
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let (cert, key) = generate()?;
    let tmp = dir.join(format!(".fallback-{:032x}.tmp", rand::random::<u128>()));
    let mut file = OpenOptions::new()
        .mode(0o600)
        .create_new(true)
        .write(true)
        .open(&tmp)?;
    let result = (|| {
        file.write_all(cert.as_bytes())?;
        file.write_all(key.as_bytes())?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        parent.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    Ok(result?)
}

fn load_files(cfg: &TlsConfig, initialize: bool) -> Result<CertifiedKey> {
    match (&cfg.cert_path, &cfg.key_path) {
        (Some(cert), Some(key)) => {
            let key_pem = read_key(key, cfg.enforce_key_permissions)?;
            let chain = fs::read_to_string(cert).context("cannot read certificate chain")?;
            parse(&chain, &key_pem)
        }
        (None, None) => {
            let path = cfg.fallback_dir.join("fallback.pem");
            if initialize && !path.try_exists()? {
                initialize_fallback(&cfg.fallback_dir, &path, false)?;
            }
            let pem = read_key(&path, true)?;
            match parse_detailed(&pem, &pem) {
                Ok(certified) => Ok(certified),
                Err(ParseError::Expired) if initialize => {
                    initialize_fallback(&cfg.fallback_dir, &path, true)?;
                    let rotated = read_key(&path, true)?;
                    parse(&rotated, &rotated)
                }
                Err(ParseError::Expired) => bail!("invalid certificate data or validity period"),
                Err(ParseError::Invalid(err)) => Err(err),
            }
        }
        _ => bail!("TLS certificate and key must be configured together"),
    }
}

fn read_key(path: &Path, enforce: bool) -> Result<Zeroizing<String>> {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    if enforce {
        use std::os::unix::fs::OpenOptionsExt;
        ensure!(
            fs::symlink_metadata(path)?.is_file(),
            "expected a regular TLS key file"
        );
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut file = options
        .read(true)
        .open(path)
        .context("cannot open TLS key")?;
    #[cfg(unix)]
    if enforce {
        use std::os::unix::fs::MetadataExt;
        // Check the descriptor that will actually be read, even after a concurrent rename.
        let meta = file.metadata()?;
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        ensure!(
            meta.is_file() && meta.uid() == uid && meta.mode() & 0o7777 == 0o600,
            "TLS key must be owned by the daemon with mode 0600"
        );
    }
    let mut pem = Zeroizing::new(String::new());
    file.read_to_string(&mut pem)
        .context("cannot read TLS key")?;
    Ok(pem)
}

fn parse(chain: &str, key: &str) -> Result<CertifiedKey> {
    match parse_detailed(chain, key) {
        Ok(certified) => Ok(certified),
        Err(ParseError::Expired) => bail!("invalid certificate data or validity period"),
        Err(ParseError::Invalid(err)) => Err(err),
    }
}

fn parse_detailed(chain: &str, key: &str) -> std::result::Result<CertifiedKey, ParseError> {
    let certs = CertificateDer::pem_slice_iter(chain.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| ParseError::Invalid(anyhow!("invalid certificate PEM")))?;
    if certs.is_empty() {
        return Err(ParseError::Invalid(anyhow!("empty certificate chain")));
    }
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let mut any_expired = false;
    for cert in &certs {
        let (rest, parsed) = x509_parser::parse_x509_certificate(cert)
            .map_err(|_| ParseError::Invalid(anyhow!("invalid X.509 certificate")))?;
        if !rest.is_empty() {
            return Err(ParseError::Invalid(anyhow!("invalid certificate data")));
        }
        let validity = parsed.validity();
        if now < validity.not_before.timestamp() {
            return Err(ParseError::Invalid(anyhow!("certificate is not yet valid")));
        }
        if now > validity.not_after.timestamp() {
            any_expired = true;
        }
    }
    let mut keys = PrivateKeyDer::pem_slice_iter(key.as_bytes());
    let private = keys
        .next()
        .and_then(Result::ok)
        .ok_or_else(|| ParseError::Invalid(anyhow!("invalid TLS private key PEM")))?;
    if keys.next().is_some() {
        return Err(ParseError::Invalid(anyhow!("expected a single TLS key")));
    }
    let certified = CertifiedKey::from_der(certs, private, &provider())
        .map_err(|_| ParseError::Invalid(anyhow!("invalid TLS key or certificate mismatch")))?;
    if any_expired {
        return Err(ParseError::Expired);
    }
    Ok(certified)
}

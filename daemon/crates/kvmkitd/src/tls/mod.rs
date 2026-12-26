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
        match load_files(&self.cfg, false) {
            Ok(key) => {
                self.current.store(Arc::new(key));
                Ok(())
            }
            Err(error) => {
                tracing::error!(%error, "TLS reload failed, retaining previous certificate");
                Err(error)
            }
        }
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
    let params = rcgen::CertificateParams::new(vec![
        "kvmkit".to_owned(),
        "localhost".to_owned(),
        "127.0.0.1".to_owned(),
        "::1".to_owned(),
    ])?;
    Ok((
        params.self_signed(&key)?.pem(),
        Zeroizing::new(key.serialize_pem()),
    ))
}

fn persist_new(path: &Path, contents: &[u8]) -> Result<()> {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.create_new(true).write(true).open(path)?;
    file.write_all(contents)?;
    file.sync_all()?;
    Ok(())
}

fn load_files(cfg: &TlsConfig, initialize: bool) -> Result<CertifiedKey> {
    let (cert, key) = match (&cfg.cert_path, &cfg.key_path) {
        (Some(cert), Some(key)) => (cert.clone(), key.clone()),
        (None, None) => {
            let dir = &cfg.fallback_dir;
            let cert = dir.join("cert.pem");
            let key = dir.join("key.pem");
            // Never replace a partial, inaccessible or invalid pair on startup.
            if initialize && !key.try_exists()? && !cert.try_exists()? {
                let mut mkdir = fs::DirBuilder::new();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    mkdir.mode(0o700);
                }
                mkdir.recursive(true).create(dir)?;
                let (cert_pem, key_pem) = generate()?;
                persist_new(&key, key_pem.as_bytes())?;
                persist_new(&cert, cert_pem.as_bytes())?;
                File::open(dir)?.sync_all()?;
            }
            (cert, key)
        }
        _ => bail!("TLS certificate and key must be configured together"),
    };
    let key_pem = read_key(&key, cfg.enforce_key_permissions)?;
    let chain = fs::read_to_string(cert).context("cannot read certificate chain")?;
    parse(&chain, &key_pem)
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
    let certs = CertificateDer::pem_slice_iter(chain.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| anyhow!("invalid certificate PEM"))?;
    ensure!(!certs.is_empty(), "empty certificate chain");
    for cert in &certs {
        let (rest, parsed) = x509_parser::parse_x509_certificate(cert)
            .map_err(|_| anyhow!("invalid X.509 certificate"))?;
        ensure!(
            rest.is_empty() && parsed.validity().is_valid(),
            "invalid certificate data or validity period"
        );
    }
    let mut keys = PrivateKeyDer::pem_slice_iter(key.as_bytes());
    let private = keys
        .next()
        .and_then(Result::ok)
        .context("invalid TLS private key PEM")?;
    ensure!(keys.next().is_none(), "expected a single TLS key");
    let certified = CertifiedKey::from_der(certs, private, &provider())
        .map_err(|_| anyhow!("invalid TLS key or certificate mismatch"))?;
    Ok(certified)
}

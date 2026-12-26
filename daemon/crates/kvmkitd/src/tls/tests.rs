use super::*;
use rustls::{ClientConfig, ProtocolVersion, RootCertStore, SupportedProtocolVersion};
use tempfile::{TempDir, tempdir};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::{TlsAcceptor, TlsConnector};

fn fixture() -> (TempDir, TlsConfig) {
    let dir = tempdir().unwrap();
    let cfg = TlsConfig {
        fallback_dir: dir.path().join("tls"),
        ..Default::default()
    };
    (dir, cfg)
}

#[test]
fn ephemeral_p256_is_in_memory_and_expiry_is_from_leaf() {
    let (_dir, cfg) = fixture();
    let one = TlsManager::load_or_generate(cfg.clone(), true).unwrap();
    let two = TlsManager::load_or_generate(cfg.clone(), true).unwrap();
    one.reload().unwrap();
    assert!(!cfg.fallback_dir.exists());
    let cert = &one.current.load().cert[0];
    assert_ne!(cert, &two.current.load().cert[0]);
    let (_, parsed) = x509_parser::parse_x509_certificate(cert).unwrap();
    assert_eq!(parsed.issuer(), parsed.subject());
    assert_eq!(
        parsed
            .public_key()
            .algorithm
            .parameters
            .as_ref()
            .unwrap()
            .as_oid()
            .unwrap()
            .to_id_string(),
        "1.2.840.10045.3.1.7"
    );
    let unix = parsed.validity().not_after.timestamp();
    assert_eq!(one.cert_expiry_unix(), Some(unix));
    assert_eq!(
        OffsetDateTime::parse(&one.cert_expiry_rfc3339().unwrap(), &Rfc3339)
            .unwrap()
            .unix_timestamp(),
        unix
    );
    let span_secs =
        parsed.validity().not_after.timestamp() - parsed.validity().not_before.timestamp();
    assert!(
        span_secs <= 365 * 86_400,
        "fallback cert span should be <= 365 days, got {span_secs}s"
    );
}

#[test]
fn expired_fallback_regenerates_atomically_on_startup_but_not_on_reload() {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let (_dir, cfg) = fixture();
    fs::create_dir_all(&cfg.fallback_dir).unwrap();
    let path = cfg.fallback_dir.join("fallback.pem");

    let mut params = rcgen::CertificateParams::new(vec!["localhost".into()]).unwrap();
    params.not_before = rcgen::date_time_ymd(2000, 1, 1);
    params.not_after = rcgen::date_time_ymd(2001, 1, 1);
    let expired_key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let expired_pem = format!(
        "{}{}",
        params.self_signed(&expired_key).unwrap().pem(),
        expired_key.serialize_pem()
    );
    OpenOptions::new()
        .mode(0o600)
        .create_new(true)
        .write(true)
        .open(&path)
        .unwrap()
        .write_all(expired_pem.as_bytes())
        .unwrap();

    // Startup atomically rotates an expired valid fallback identity.
    let manager = TlsManager::load_or_generate(cfg.clone(), false).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o600);
    assert_ne!(fs::read_to_string(&path).unwrap(), expired_pem);
    assert!(manager.cert_expiry_unix().unwrap() > OffsetDateTime::now_utc().unix_timestamp());

    // Reload never auto-regenerates even if fallback.pem on disk is expired.
    let active = manager.current.load_full();
    fs::write(&path, &expired_pem).unwrap();
    assert!(manager.reload().is_err());
    assert!(Arc::ptr_eq(&active, &manager.current.load_full()));
    assert_eq!(fs::read_to_string(&path).unwrap(), expired_pem);
}

#[test]
fn future_dated_fallback_is_rejected_without_overwriting_identity() {
    use std::os::unix::fs::OpenOptionsExt;
    let (_dir, cfg) = fixture();
    fs::create_dir_all(&cfg.fallback_dir).unwrap();
    let path = cfg.fallback_dir.join("fallback.pem");

    let now = OffsetDateTime::now_utc();
    let mut params = rcgen::CertificateParams::new(vec!["localhost".into()]).unwrap();
    params.not_before = now + time::Duration::days(30);
    params.not_after = now + time::Duration::days(390);
    let future_key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let future_pem = format!(
        "{}{}",
        params.self_signed(&future_key).unwrap().pem(),
        future_key.serialize_pem()
    );
    OpenOptions::new()
        .mode(0o600)
        .create_new(true)
        .write(true)
        .open(&path)
        .unwrap()
        .write_all(future_pem.as_bytes())
        .unwrap();

    // Pre-NTP clock rollback (now < not_before) must fail closed without destroying fallback.pem.
    assert!(TlsManager::load_or_generate(cfg, false).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), future_pem);
}

#[test]
fn fallback_is_one_private_identity_and_reload_never_regenerates() {
    use std::os::unix::fs::MetadataExt;
    let (_dir, cfg) = fixture();
    let path = cfg.fallback_dir.join("fallback.pem");
    let first = TlsManager::load_or_generate(cfg.clone(), false).unwrap();
    assert_eq!(fs::read_dir(&cfg.fallback_dir).unwrap().count(), 1);
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o600);
    let original = fs::read(&path).unwrap();
    let second = TlsManager::load_or_generate(cfg.clone(), false).unwrap();
    first.reload().unwrap();
    assert_eq!(first.current.load().cert, second.current.load().cert);
    assert_eq!(fs::read(&path).unwrap(), original);
    let active = first.current.load_full();
    let (cert, _) = generate().unwrap();
    fs::write(&path, &cert).unwrap();
    assert!(TlsManager::load_or_generate(cfg.clone(), false).is_err());
    assert!(first.reload().is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), cert);
    fs::remove_file(&path).unwrap();
    assert!(first.reload().is_err());
    assert!(!path.exists());
    assert!(Arc::ptr_eq(&active, &first.current.load_full()));
}

#[test]
fn concurrent_first_starts_ignore_interrupted_staging_and_agree_on_identity() {
    let (_dir, cfg) = fixture();
    fs::create_dir(&cfg.fallback_dir).unwrap();
    fs::write(cfg.fallback_dir.join(".fallback-old.tmp"), b"partial").unwrap();
    let barrier = std::sync::Barrier::new(2);
    let load = || {
        barrier.wait();
        TlsManager::load_or_generate(cfg.clone(), false)
            .unwrap()
            .current
            .load_full()
    };
    std::thread::scope(|scope| {
        let other = scope.spawn(load);
        assert_eq!(load().cert, other.join().unwrap().cert);
    });
    assert_eq!(fs::read_dir(&cfg.fallback_dir).unwrap().count(), 2);
}

fn explicit_fixture() -> (TempDir, TlsConfig) {
    use std::os::unix::fs::OpenOptionsExt;
    let (dir, mut cfg) = fixture();
    let (cert, key) = generate().unwrap();
    let cert_path = dir.path().join("chain.pem");
    let key_path = dir.path().join("key.pem");
    OpenOptions::new()
        .mode(0o600)
        .create_new(true)
        .write(true)
        .open(&key_path)
        .unwrap()
        .write_all(key.as_bytes())
        .unwrap();
    fs::write(&cert_path, cert).unwrap();
    cfg.cert_path = Some(cert_path);
    cfg.key_path = Some(key_path);
    (dir, cfg)
}

#[test]
fn explicit_partial_configuration_or_missing_file_never_uses_fallback() {
    for missing_key in [false, true] {
        let (_dir, cfg) = explicit_fixture();
        let mut partial = cfg.clone();
        let missing = if missing_key {
            partial.key_path.take()
        } else {
            partial.cert_path.take()
        };
        fs::remove_file(missing.unwrap()).unwrap();
        for mock_mode in [false, true] {
            assert!(TlsManager::load_or_generate(partial.clone(), mock_mode).is_err());
            assert!(TlsManager::load_or_generate(cfg.clone(), mock_mode).is_err());
        }
        assert!(!cfg.fallback_dir.exists());
    }
}

#[test]
fn reload_returns_failure_for_the_caller_to_log_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (_dir, cfg) = explicit_fixture();
    let manager = TlsManager::load_or_generate(cfg.clone(), false).unwrap();
    fs::remove_file(cfg.key_path.unwrap()).unwrap();
    let errors = Arc::new(AtomicUsize::new(0));
    let count = errors.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::ERROR)
        .with_writer(move || {
            count.fetch_add(1, Ordering::Relaxed);
            std::io::sink()
        })
        .finish();
    tracing::subscriber::with_default(subscriber, || {
        assert!(manager.reload().is_err());
    });
    assert_eq!(errors.load(Ordering::Relaxed), 0);
}

#[cfg(unix)]
#[test]
fn checks_exact_mode_and_regular_file_on_startup_and_reload() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let (dir, mut cfg) = explicit_fixture();
    let manager = TlsManager::load_or_generate(cfg.clone(), false).unwrap();
    let key = cfg.key_path.clone().unwrap();
    let original = manager.current.load_full();
    for mode in [0o400, 0o700, 0o640, 0o644, 0o660, 0o1600, 0o4600] {
        fs::set_permissions(&key, fs::Permissions::from_mode(mode)).unwrap();
        assert!(manager.reload().is_err());
        assert!(Arc::ptr_eq(&original, &manager.current.load_full()));
        assert!(TlsManager::load_or_generate(cfg.clone(), false).is_err());
    }
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
    let target = dir.path().join("real.pem");
    fs::rename(&key, &target).unwrap();
    symlink(&target, &key).unwrap();
    assert!(manager.reload().is_err());
    assert!(TlsManager::load_or_generate(cfg.clone(), true).is_err());
    cfg.enforce_key_permissions = false;
    assert!(TlsManager::load_or_generate(cfg, true).is_ok());
    fs::remove_file(&key).unwrap();
    fs::create_dir(&key).unwrap();
    assert!(manager.reload().is_err());
    assert!(Arc::ptr_eq(&original, &manager.current.load_full()));
}

#[test]
fn malformed_chain_key_and_expired_leaf_leave_last_good_key_active() {
    let (_dir, cfg) = explicit_fixture();
    let manager = TlsManager::load_or_generate(cfg.clone(), false).unwrap();
    let key = cfg.key_path.clone().unwrap();
    let cert = cfg.cert_path.clone().unwrap();
    let original = manager.current.load_full();
    let original_cert = fs::read_to_string(&cert).unwrap();
    let original_key = fs::read_to_string(&key).unwrap();
    for bad in [
        "",
        "not PEM",
        "-----BEGIN CERTIFICATE-----\nAQID\n-----END CERTIFICATE-----\n",
    ] {
        fs::write(&cert, bad).unwrap();
        assert!(manager.reload().is_err());
        assert!(Arc::ptr_eq(&original, &manager.current.load_full()));
    }
    fs::write(
        &cert,
        format!("{original_cert}\n-----BEGIN CERTIFICATE-----\nAQID\n-----END CERTIFICATE-----\n"),
    )
    .unwrap();
    assert!(manager.reload().is_err());
    fs::write(&cert, &original_cert).unwrap();
    fs::write(
        &key,
        concat!(
            "-----BEGIN ",
            "PRIVATE KEY-----\nredacted!\n-----END ",
            "PRIVATE KEY-----"
        ),
    )
    .unwrap();
    let err = manager.reload().unwrap_err();
    assert!(!format!("{err:?}").contains("redacted"));
    fs::write(&key, format!("{original_key}{original_key}")).unwrap();
    assert!(manager.reload().is_err());
    let mut params = rcgen::CertificateParams::new(vec!["localhost".into()]).unwrap();
    params.not_after = rcgen::date_time_ymd(2001, 1, 1);
    let expired = rcgen::KeyPair::generate().unwrap();
    fs::write(&cert, params.self_signed(&expired).unwrap().pem()).unwrap();
    fs::write(&key, expired.serialize_pem()).unwrap();
    assert!(manager.reload().is_err());
    assert!(Arc::ptr_eq(&original, &manager.current.load_full()));
}

async fn connect(
    server: Arc<ServerConfig>,
    leaf: CertificateDer<'static>,
    version: &'static SupportedProtocolVersion,
    alpn: &[u8],
) -> (
    tokio_rustls::client::TlsStream<tokio::io::DuplexStream>,
    tokio_rustls::server::TlsStream<tokio::io::DuplexStream>,
) {
    let mut roots = RootCertStore::empty();
    roots.add(leaf.clone()).unwrap();
    let mut client = ClientConfig::builder_with_provider(Arc::new(provider()))
        .with_protocol_versions(&[version])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    client.alpn_protocols = vec![alpn.to_vec()];
    let (a, b) = tokio::io::duplex(65536);
    let connector = TlsConnector::from(Arc::new(client));
    let acceptor = TlsAcceptor::from(server);
    let (client, server) = tokio::try_join!(
        connector.connect("localhost".try_into().unwrap(), a),
        acceptor.accept(b)
    )
    .unwrap();
    assert_eq!(client.get_ref().1.peer_certificates().unwrap()[0], leaf);
    assert_eq!(server.get_ref().1.alpn_protocol(), Some(alpn));
    assert_eq!(server.get_ref().1.protocol_version(), Some(version.version));
    (client, server)
}

#[tokio::test]
async fn reload_changes_future_handshakes_without_interrupting_live_streams() {
    let (_dir, cfg) = explicit_fixture();
    let cert_path = cfg.cert_path.clone().unwrap();
    let key_path = cfg.key_path.clone().unwrap();
    let manager = TlsManager::load_or_generate(cfg, false).unwrap();
    let config = manager.server_config();
    let original = manager.current.load().cert[0].clone();
    assert_eq!(
        config.alpn_protocols,
        [b"h2".to_vec(), b"http/1.1".to_vec()]
    );
    let (mut client, mut server) = connect(
        config.clone(),
        original.clone(),
        &rustls::version::TLS12,
        b"http/1.1",
    )
    .await;
    let (next_cert, next_key) = generate().unwrap();
    fs::write(&cert_path, &next_cert).unwrap();
    assert!(manager.reload().is_err());
    connect(
        config.clone(),
        original.clone(),
        &rustls::version::TLS13,
        b"h2",
    )
    .await;
    fs::write(&key_path, next_key.as_bytes()).unwrap();
    manager.reload().unwrap();
    let next = CertificateDer::from_pem_slice(next_cert.as_bytes()).unwrap();
    assert_ne!(next, original);
    assert!(Arc::ptr_eq(&config, &manager.server_config()));
    connect(config, next, &rustls::version::TLS13, b"h2").await;
    client.write_all(b"ok").await.unwrap();
    client.flush().await.unwrap();
    let mut bytes = [0; 2];
    server.read_exact(&mut bytes).await.unwrap();
    assert_eq!(&bytes, b"ok");
    assert_eq!(
        server.get_ref().1.protocol_version(),
        Some(ProtocolVersion::TLSv1_2)
    );
}

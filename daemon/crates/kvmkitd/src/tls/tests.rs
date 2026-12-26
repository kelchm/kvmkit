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
}

#[test]
fn persisted_fallback_reuses_identity_and_never_overwrites_partial_files() {
    let (_dir, cfg) = fixture();
    let first = TlsManager::load_or_generate(cfg.clone(), false).unwrap();
    let key = cfg.fallback_dir.join("key.pem");
    let cert = cfg.fallback_dir.join("cert.pem");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(fs::metadata(&key).unwrap().mode() & 0o7777, 0o600);
    }
    let original = fs::read(&key).unwrap();
    let second = TlsManager::load_or_generate(cfg.clone(), false).unwrap();
    assert_eq!(first.current.load().cert, second.current.load().cert);
    fs::remove_file(&cert).unwrap();
    assert!(TlsManager::load_or_generate(cfg.clone(), false).is_err());
    assert_eq!(fs::read(&key).unwrap(), original);
    fs::remove_file(key).unwrap();
    assert!(first.reload().is_err());
    assert!(!cert.exists());
}

#[test]
fn external_configuration_is_mandatory_even_in_mock_mode() {
    let (dir, mut cfg) = fixture();
    cfg.key_path = Some(dir.path().join("key.pem"));
    assert!(TlsManager::load_or_generate(cfg.clone(), true).is_err());
    cfg.cert_path = Some(dir.path().join("cert.pem"));
    assert!(TlsManager::load_or_generate(cfg.clone(), true).is_err());
    cfg.key_path = None;
    assert!(TlsManager::load_or_generate(cfg.clone(), false).is_err());
    assert!(!cfg.fallback_dir.exists());
}

#[cfg(unix)]
#[test]
fn checks_exact_mode_and_regular_file_on_startup_and_reload() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let (dir, mut cfg) = fixture();
    let manager = TlsManager::load_or_generate(cfg.clone(), false).unwrap();
    let key = cfg.fallback_dir.join("key.pem");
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
    cfg.key_path = Some(key.clone());
    cfg.cert_path = Some(cfg.fallback_dir.join("cert.pem"));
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
    let (_dir, cfg) = fixture();
    let manager = TlsManager::load_or_generate(cfg.clone(), false).unwrap();
    let key = cfg.fallback_dir.join("key.pem");
    let cert = cfg.fallback_dir.join("cert.pem");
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
        "-----BEGIN PRIVATE KEY-----\nredacted!\n-----END PRIVATE KEY-----",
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
    let (dir, mut cfg) = fixture();
    let (cert, key) = generate().unwrap();
    let cert_path = dir.path().join("chain.pem");
    let key_path = dir.path().join("key.pem");
    persist_new(&key_path, key.as_bytes()).unwrap();
    fs::write(&cert_path, &cert).unwrap();
    cfg.cert_path = Some(cert_path.clone());
    cfg.key_path = Some(key_path.clone());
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

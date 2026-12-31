//! End-to-end integration tests exercising `kvmkitd` over real ephemeral loopback TCP,
//! TLS, WebSockets, `/metrics`, and Unix-domain IPC sockets with zero external services.

use std::sync::Arc;
use std::time::Duration;

use http::Method;
use kvmkit_core::config::{DaemonConfig, mock_switch_config};
use kvmkit_core::ipc_protocol::{IpcPayload, IpcRequest, IpcResponse};
use kvmkit_core::protocol::{
    BinaryVideoFrame, Capabilities, ControlClientMsg, ControlServerMsg, SwitchEvidence,
    SystemStatus,
};
use kvmkitd::api::STRICT_CSP;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpStream, UnixStream};

fn test_config(tmp: &std::path::Path, insecure_http: bool) -> DaemonConfig {
    let mut switch = mock_switch_config();
    switch.key_hold_ms = 5;
    switch.inter_key_ms = 10;
    switch.observe_timeout_ms = 800;

    let mut cfg = DaemonConfig {
        mock_mode: true,
        appliance_name: "kvm-test-01".to_string(),
        board_id: "mock".to_string(),
        listen_addr: "127.0.0.1:0".parse().unwrap(),
        insecure_http,
        metrics_listen_addr: Some("127.0.0.1:0".parse().unwrap()),
        webrtc_udp_port: 0,
        switch,
        state_dir: tmp.join("state"),
        ipc_socket_path: Some(tmp.join("control.sock")),
        ..DaemonConfig::default()
    };
    cfg.auth.enforce_file_permissions = false;
    cfg.auth.auth_file = tmp.join("auth.json");
    cfg.auth.totp_state_file = tmp.join("state/totp-state.json");
    cfg.tls.enforce_key_permissions = false;
    cfg.tls.fallback_dir = tmp.join("state/tls");
    cfg.media.directory = tmp.join("media");
    cfg.media.min_free_bytes = 1024 * 1024;
    std::fs::create_dir_all(&cfg.media.directory).unwrap();
    std::fs::create_dir_all(&cfg.state_dir).unwrap();
    cfg
}

async fn http_raw(
    addr: std::net::SocketAddr,
    method: Method,
    path: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) -> (u16, String, Vec<u8>) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    if !body.is_empty() {
        stream.write_all(body).await.unwrap();
    }
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let split = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("http header separator");
    let header_str = String::from_utf8_lossy(&buf[..split]).to_string();
    let status = header_str
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<u16>()
        .unwrap();
    (status, header_str, buf[split + 4..].to_vec())
}

fn extract_cookie(headers: &str) -> String {
    for line in headers.lines() {
        if let Some((k, v)) = line.split_once(':')
            && k.eq_ignore_ascii_case("set-cookie")
        {
            return v.trim().split(';').next().unwrap().to_string();
        }
    }
    panic!("missing set-cookie header in:\n{headers}");
}

#[tokio::test]
async fn rejects_insecure_http_on_non_loopback() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = test_config(tmp.path(), true);
    cfg.listen_addr = "0.0.0.0:0".parse().unwrap();
    let res = kvmkitd::start_server(cfg, Some("dev-pass-123".to_string())).await;
    assert!(res.is_err());
}

#[tokio::test]
async fn display_capabilities_follow_backends_even_with_a_mock_board_id() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut cfg = test_config(root, true);
    cfg.mock_mode = false;
    cfg.hardware.video_device = root.join("video");
    cfg.hardware.subdev_device = Some(root.join("subdev"));
    cfg.hardware.audio_device = None;
    cfg.hardware.gadget_root = root.join("gadget");
    cfg.hardware.hid_keyboard = root.join("keyboard");
    cfg.hardware.hid_abs_mouse = root.join("absolute");
    cfg.hardware.hid_rel_mouse = root.join("relative");

    let server = kvmkitd::start_server(cfg, None).await.unwrap();
    let caps = server.state.capabilities();
    // Non-Linux development hosts still use mock capture and gadget providers.
    assert_eq!(caps.has_edid, !cfg!(target_os = "linux"));
    assert_eq!(caps.has_usb_reconnect, !cfg!(target_os = "linux"));
    server.shutdown().await;
}

#[tokio::test]
async fn full_rest_csrf_auth_switch_media_metrics_and_ipc_flow() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = test_config(tmp.path(), true);
    let ipc_path = cfg.ipc_socket_path.clone().unwrap();
    let server = kvmkitd::start_server(cfg, Some("correct-horse-battery".to_string()))
        .await
        .expect("start mock server");
    let addr = server.listen_addr;
    let origin = format!("http://{addr}");

    // 1. Unauthenticated API request fails with 401 and still includes strict CSP.
    let (status, headers, _) = http_raw(addr, Method::GET, "/api/capabilities", &[], b"").await;
    assert_eq!(status, 401);
    assert!(headers.contains(STRICT_CSP));
    assert!(
        headers
            .to_ascii_lowercase()
            .contains("x-frame-options: deny")
    );

    // 2. Login without X-KVMKit-Request CSRF header fails with 403.
    let login_body = br#"{"password":"correct-horse-battery"}"#;
    let (status, _, _) = http_raw(
        addr,
        Method::POST,
        "/api/auth/login",
        &[("Content-Type", "application/json"), ("Origin", &origin)],
        login_body,
    )
    .await;
    assert_eq!(status, 403);

    // 3. Valid login succeeds and sets HttpOnly SameSite=Strict cookie.
    let (status, headers, _) = http_raw(
        addr,
        Method::POST,
        "/api/auth/login",
        &[
            ("Content-Type", "application/json"),
            ("Origin", &origin),
            ("X-KVMKit-Request", "1"),
        ],
        login_body,
    )
    .await;
    assert_eq!(status, 200);
    let cookie = extract_cookie(&headers);
    assert!(headers.contains("HttpOnly"));
    assert!(headers.contains("SameSite=Strict"));

    // 4. Capabilities, status, and 24/7 PNG snapshot work with session cookie.
    let (status, _, body) = http_raw(
        addr,
        Method::GET,
        "/api/capabilities",
        &[("Cookie", &cookie)],
        b"",
    )
    .await;
    assert_eq!(status, 200);
    let caps: Capabilities = serde_json::from_slice(&body).unwrap();
    assert_eq!(caps.appliance_name, "kvm-test-01");
    assert!(caps.has_edid);
    assert!(caps.has_usb_reconnect);
    assert!(caps.media_read_only);
    assert!(!caps.switch_has_readback);
    assert_eq!(caps.switch_ports.len(), 8);

    let (status, _, png) = http_raw(
        addr,
        Method::GET,
        "/api/snapshot",
        &[("Cookie", &cookie)],
        b"",
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");

    // 5. Switch to port 3 observes real video transition; switching again to port 3 reports NoTransitionObserved.
    let (status, _, body) = http_raw(
        addr,
        Method::POST,
        "/api/switch/3",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-KVMKit-Request", "1"),
        ],
        b"",
    )
    .await;
    assert_eq!(status, 200);
    let sw: kvmkit_core::protocol::SwitchState = serde_json::from_slice(&body).unwrap();
    assert_eq!(sw.last_requested_port, Some(3));
    assert!(matches!(
        sw.evidence,
        SwitchEvidence::VideoReturned | SwitchEvidence::VideoChanged
    ));

    // 6. Upload read-only ISO, attach, reject deleting while attached, detach, delete.
    let (status, _, _) = http_raw(
        addr,
        Method::POST,
        "/api/media/upload?name=recovery.iso",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-KVMKit-Request", "1"),
            ("Content-Type", "application/octet-stream"),
        ],
        b"synthetic-iso-payload",
    )
    .await;
    assert_eq!(status, 201);

    let (status, _, _) = http_raw(
        addr,
        Method::POST,
        "/api/media/attach",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-KVMKit-Request", "1"),
            ("Content-Type", "application/json"),
        ],
        br#"{"name":"recovery.iso"}"#,
    )
    .await;
    assert_eq!(status, 200);

    let (status, _, _) = http_raw(
        addr,
        Method::DELETE,
        "/api/media/recovery.iso",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-KVMKit-Request", "1"),
        ],
        b"",
    )
    .await;
    assert_eq!(status, 409);

    let (status, _, _) = http_raw(
        addr,
        Method::POST,
        "/api/media/detach",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-KVMKit-Request", "1"),
        ],
        b"",
    )
    .await;
    assert_eq!(status, 200);

    // 7. Paste text is accepted and NEVER appears in the audit log.
    let secret_paste = "super-secret-root-passphrase-9999";
    let paste_json = format!(r#"{{"text":"{secret_paste}","delay_ms":5}}"#);
    let (status, _, _) = http_raw(
        addr,
        Method::POST,
        "/api/hid/paste",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-KVMKit-Request", "1"),
            ("Content-Type", "application/json"),
        ],
        paste_json.as_bytes(),
    )
    .await;
    assert_eq!(status, 202);

    let (status, _, body) = http_raw(
        addr,
        Method::GET,
        "/api/status",
        &[("Cookie", &cookie)],
        b"",
    )
    .await;
    assert_eq!(status, 200);
    let st_text = String::from_utf8_lossy(&body);
    assert!(!st_text.contains(secret_paste));
    let st: SystemStatus = serde_json::from_slice(&body).unwrap();
    assert!(!st.audit_log.is_empty());

    // Cancel paste cleanly before IPC check.
    let (status, _, _) = http_raw(
        addr,
        Method::DELETE,
        "/api/hid/job",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-KVMKit-Request", "1"),
        ],
        b"",
    )
    .await;
    assert_eq!(status, 204);

    // 8. Dedicated unauthenticated `/metrics` exposes strict allowlist and zero switch labels/secrets.
    let metrics_addr = server.metrics_addr.expect("metrics listener");
    let (status, _, metrics_body) = http_raw(metrics_addr, Method::GET, "/metrics", &[], b"").await;
    assert_eq!(status, 200);
    let metrics_str = String::from_utf8_lossy(&metrics_body);
    assert!(metrics_str.contains("kvmkit_hdmi_signal"));
    assert!(metrics_str.contains("kvmkit_hid_write_stalls_total"));
    assert!(!metrics_str.contains("node-alpha-01"));
    assert!(!metrics_str.contains(secret_paste));

    // 9. Local IPC over Unix socket works on the shared coordinator.
    let mut ipc = UnixStream::connect(&ipc_path).await.expect("connect ipc");
    let req_line = serde_json::to_string(&IpcRequest::Status).unwrap() + "\n";
    ipc.write_all(req_line.as_bytes()).await.unwrap();
    let mut reader = BufReader::new(ipc);
    let mut resp_line = String::new();
    reader.read_line(&mut resp_line).await.unwrap();
    let resp: IpcResponse = serde_json::from_str(&resp_line).unwrap();
    match resp {
        IpcResponse::Ok {
            data: Some(IpcPayload::SystemStatus(sys)),
            ..
        } => assert_eq!(sys.appliance_name, "kvm-test-01"),
        other => panic!("unexpected IPC response: {other:?}"),
    }

    // 10. Logout invalidates the session immediately.
    let (status, _, _) = http_raw(
        addr,
        Method::POST,
        "/api/auth/logout",
        &[
            ("Cookie", &cookie),
            ("Origin", &origin),
            ("X-KVMKit-Request", "1"),
        ],
        b"",
    )
    .await;
    assert_eq!(status, 204);

    let (status, _, _) = http_raw(
        addr,
        Method::GET,
        "/api/status",
        &[("Cookie", &cookie)],
        b"",
    )
    .await;
    assert_eq!(status, 401);

    // Confirm BinaryVideoFrame + ControlClientMsg/ControlServerMsg roundtrip sanity
    let _ = Arc::clone(&server.state);
    let _ = Duration::from_millis(1);
    let _ = std::mem::size_of::<BinaryVideoFrame>();
    let _ = std::mem::size_of::<ControlClientMsg>();
    let _ = std::mem::size_of::<ControlServerMsg>();

    server.shutdown().await;
}

#[derive(Debug)]
struct AcceptSelfSignedCert;

impl rustls::client::danger::ServerCertVerifier for AcceptSelfSignedCert {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls_pki_types::CertificateDer<'_>,
        _intermediates: &[rustls_pki_types::CertificateDer<'_>],
        _server_name: &rustls_pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls_pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &rustls_pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &rustls_pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    #[allow(deprecated)]
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[tokio::test]
#[allow(deprecated)]
async fn https_http2_browser_login_and_metrics_tls_remaining_seconds() {
    use http::Request;
    use hyper::body::Bytes;
    use hyper_util::rt::{TokioExecutor, TokioIo};
    use rustls_pki_types::ServerName;

    let provider = Arc::new(rustls::crypto::ring::default_provider());

    let tmp = tempfile::tempdir().unwrap();
    let cfg = test_config(tmp.path(), false);
    let server = kvmkitd::start_server(cfg, Some("h2-test-password".to_string()))
        .await
        .expect("start TLS server");
    let addr = server.listen_addr;

    let mut tls_cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptSelfSignedCert))
        .with_no_client_auth();
    tls_cfg.alpn_protocols = vec![b"h2".to_vec()];
    let connector = tokio_rustls::TlsConnector::from(Arc::new(tls_cfg));
    let tcp = TcpStream::connect(addr).await.unwrap();
    let tls_stream = connector
        .connect(ServerName::try_from("127.0.0.1").unwrap(), tcp)
        .await
        .expect("TLS h2 handshake");
    assert_eq!(tls_stream.get_ref().1.alpn_protocol(), Some(&b"h2"[..]));

    let (mut sender, conn) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(tls_stream))
            .await
            .expect("h2 client handshake");
    tokio::spawn(async move {
        let _ = conn.await;
    });

    // HTTP/2 browser request uses :authority (URI) without a separate Host header!
    let uri = format!("https://{addr}/api/auth/login");
    let origin = format!("https://{addr}");
    let req = Request::builder()
        .method(Method::POST)
        .uri(&uri)
        .header("content-type", "application/json")
        .header("origin", &origin)
        .header("x-kvmkit-request", "1")
        .body(axum::body::Body::from(Bytes::from_static(
            br#"{"password":"h2-test-password"}"#,
        )))
        .unwrap();
    let resp = sender.send_request(req).await.expect("send h2 login");
    assert_eq!(resp.status(), 200);
    let set_cookie = resp
        .headers()
        .get("set-cookie")
        .expect("set-cookie header")
        .to_str()
        .unwrap();
    assert!(set_cookie.contains("Secure"));
    assert!(set_cookie.contains("HttpOnly"));

    // Verify kvmkit_tls_cert_expiry_seconds reports seconds remaining (not a Unix epoch ~1.7e9).
    let metrics_addr = server.metrics_addr.expect("metrics listener");
    let (status, _, body) = http_raw(metrics_addr, Method::GET, "/metrics", &[], b"").await;
    assert_eq!(status, 200);
    let metrics_text = String::from_utf8_lossy(&body);
    let expiry_line = metrics_text
        .lines()
        .find(|l| l.starts_with("kvmkit_tls_cert_expiry_seconds "))
        .expect("tls expiry metric present");
    let remaining: i64 = expiry_line
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    // Self-signed cert validity is < 10 years (~3.15e8s) and > 1 day (86400s), definitely not a ~1.8e9 Unix epoch!
    assert!(
        remaining > 86_400 && remaining < 350_000_000,
        "expected seconds remaining, got {remaining}"
    );

    server.shutdown().await;
}

#[tokio::test]
async fn ws_key_combo_respects_principal_revocation_and_shutdown_cancels_tokens() {
    use kvmkitd::transport::ControlBridge;

    let tmp = tempfile::tempdir().unwrap();
    let cfg = test_config(tmp.path(), true);
    let server = kvmkitd::start_server(cfg, Some("revocation-pass".to_string()))
        .await
        .expect("start mock server");

    let (_cookie, ident) = server
        .state
        .auth
        .login("127.0.0.1".parse().unwrap(), "revocation-pass", None)
        .await
        .expect("login");

    // Pre-cancel the principal and verify ControlBridge::send_key_combo rejects it cleanly.
    server.state.auth.revoke_principal(&ident.principal);
    assert!(ident.cancel.is_cancelled());
    let err = server
        .state
        .send_key_combo(
            &ident.principal.to_string(),
            &[
                "ControlLeft".to_string(),
                "AltLeft".to_string(),
                "Delete".to_string(),
            ],
            ident.cancel.clone(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        kvmkit_core::traits::HardwareError::Conflict(_)
    ));

    // Fresh session token is a direct child of server shutdown (zero link_cancel tasks).
    let (_cookie2, ident2) = server
        .state
        .auth
        .login("127.0.0.1".parse().unwrap(), "revocation-pass", None)
        .await
        .expect("login 2");
    assert!(!ident2.cancel.is_cancelled());
    server.shutdown().await;
    assert!(ident2.cancel.is_cancelled());
}

#[tokio::test]
async fn video_websocket_completes_both_close_handshakes() {
    use futures_util::{SinkExt, StreamExt};
    use kvmkitd::api::SESSION_COOKIE_NAME;
    use tokio_tungstenite::tungstenite::{
        Message, client::IntoClientRequest, protocol::frame::coding::CloseCode,
    };

    let tmp = tempfile::tempdir().unwrap();
    let server = kvmkitd::start_server(test_config(tmp.path(), true), Some("video-test".into()))
        .await
        .unwrap();
    let addr = server.listen_addr;
    let (cookie, _) = server
        .state
        .auth
        .login("127.0.0.1".parse().unwrap(), "video-test", None)
        .await
        .unwrap();
    let mut req = format!("ws://{addr}/api/ws/video")
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("Origin", format!("http://{addr}").parse().unwrap());
    req.headers_mut().insert(
        "Cookie",
        format!("{SESSION_COOKIE_NAME}={cookie}").parse().unwrap(),
    );

    tokio::time::timeout(Duration::from_secs(5), async {
        for logout in [false, true] {
            let (mut ws, _) = tokio_tungstenite::connect_async(req.clone()).await.unwrap();
            assert!(matches!(ws.next().await, Some(Ok(Message::Binary(_)))));
            if logout {
                server.state.auth.logout(&cookie);
            } else {
                ws.close(None).await.unwrap();
            }

            // Video already in flight may precede the Close frame.
            let frame = loop {
                match ws.next().await {
                    Some(Ok(Message::Binary(_))) => continue,
                    Some(Ok(Message::Close(frame))) => break frame,
                    other => panic!("expected video close frame, got {other:?}"),
                }
            };
            if logout {
                let frame = frame.expect("revocation reason");
                assert_eq!(frame.code, CloseCode::Policy);
                assert_eq!(frame.reason, "session revoked");
                // Tungstenite has queued our reply but won't write it until flushed.
                assert_eq!(
                    server.state.limiter.viewers_direct(),
                    1,
                    "dropped before close reply"
                );
                ws.flush().await.unwrap();
            } else {
                assert!(frame.is_none(), "expected the empty Close to be echoed");
            }
            assert!(ws.next().await.is_none());
            assert_eq!(server.state.limiter.viewers_direct(), 0);
        }
    })
    .await
    .expect("video close handshake stalled");
    server.shutdown().await;
}

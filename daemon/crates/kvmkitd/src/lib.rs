//! `kvmkitd` — clean-room Rust IP-KVM daemon library and server runner.

pub mod api;
pub mod auth;
pub mod capture;
pub mod hid;
pub mod ipc;
pub mod media;
pub mod metrics;
pub mod switch;
pub mod tls;
pub mod transport;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use axum::extract::connect_info::ConnectInfo;
use hyper::body::Incoming;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as AutoServerBuilder;
use kvmkit_core::config::DaemonConfig;
use kvmkit_core::traits::{Clock, GadgetManager, HidSink, SystemClock};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use tracing::{error, info, warn};

use crate::api::{AppState, build_router};
use crate::auth::AuthManager;
use crate::capture::build_capture;
use crate::hid::HidEngine;
use crate::hid::mock::{MockGadgetManager, MockHidSink};
use crate::ipc::{IpcHandler, IpcServerConfig, bind_ipc_listener, serve_ipc};
use crate::media::MediaManager;
use crate::metrics::metrics_router;
use crate::switch::SwitchCoordinator;
use crate::tls::TlsManager;
use crate::transport::{ConnectionLimiter, WebRtcManager};

/// Running daemon handle exposing bound ephemeral addresses and clean shutdown.
pub struct RunningServer {
    pub listen_addr: SocketAddr,
    pub metrics_addr: Option<SocketAddr>,
    pub webrtc_udp_addr: SocketAddr,
    pub state: Arc<AppState>,
    shutdown: CancellationToken,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl RunningServer {
    /// Trigger graceful shutdown: cancel active transports/sessions, latch HID shut down,
    /// run bounded 500 ms neutral release, and drain server tasks.
    pub async fn shutdown(self) {
        self.shutdown.cancel();
        self.state.auth.cancel_all();
        self.state
            .hid
            .shutdown_bounded(Duration::from_millis(500))
            .await;
        for handle in self.tasks {
            let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
        }
    }

    pub fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.clone()
    }
}

/// Validate configuration invariants and start all `kvmkitd` listeners.
pub async fn start_server(
    config: DaemonConfig,
    mock_password: Option<String>,
) -> Result<RunningServer> {
    start_server_with_clock(config, mock_password, Arc::new(SystemClock)).await
}

/// Start `kvmkitd` with an injectable `Clock` for deterministic integration tests.
///
/// All listeners (HTTP/TLS, optional `/metrics`, optional local IPC, and WebRTC UDP)
/// are bound transactionally before spawning any background accept tasks.
pub async fn start_server_with_clock(
    config: DaemonConfig,
    mock_password: Option<String>,
    clock: Arc<dyn Clock>,
) -> Result<RunningServer> {
    if config.insecure_http && !config.listen_addr.ip().is_loopback() {
        bail!(
            "--insecure-http is strictly restricted to loopback bind addresses (got {})",
            config.listen_addr.ip()
        );
    }

    // Bind all TCP/Unix listeners upfront so a later bind error never leaks detached tasks.
    let main_listener = TcpListener::bind(config.listen_addr)
        .await
        .with_context(|| format!("bind listen_addr {}", config.listen_addr))?;
    let listen_addr = main_listener.local_addr()?;

    let metrics_listener = if let Some(addr) = config.metrics_listen_addr {
        let listener = TcpListener::bind(addr)
            .await
            .with_context(|| format!("bind metrics_listen_addr {addr}"))?;
        let bound = listener.local_addr()?;
        Some((listener, bound))
    } else {
        None
    };

    let ipc_cfg = IpcServerConfig {
        socket_path: config.ipc_socket_path.clone(),
        mock_mode: config.mock_mode,
    };
    let ipc_listener = bind_ipc_listener(&ipc_cfg).context("bind local IPC listener")?;

    let shutdown = CancellationToken::new();

    let auth = Arc::new(
        AuthManager::new_with_shutdown(
            config.auth.clone(),
            mock_password,
            Arc::clone(&clock),
            shutdown.clone(),
        )
        .map_err(|e| anyhow::anyhow!("initialize auth manager: {e}"))?,
    );

    let tls = if config.insecure_http {
        None
    } else {
        Some(Arc::new(
            TlsManager::load_or_generate(config.tls.clone(), config.mock_mode)
                .context("initialize TLS")?,
        ))
    };

    let (capture, audio) = build_capture(&config);

    let (hid_sink, gadget): (Arc<dyn HidSink>, Arc<dyn GadgetManager>) =
        build_hid_backends(&config);
    let hid = Arc::new(HidEngine::new(hid_sink, gadget, Arc::clone(&clock)));
    let switch = Arc::new(SwitchCoordinator::new(
        config.switch.clone(),
        Arc::clone(&hid),
        Arc::clone(&capture),
    ));
    let media = Arc::new(MediaManager::new(config.media.clone(), Arc::clone(&hid)));
    let limiter = ConnectionLimiter::new();

    let webrtc_bind = SocketAddr::new(
        if config.mock_mode || config.insecure_http {
            IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
        } else {
            config.listen_addr.ip()
        },
        config.webrtc_udp_port,
    );
    let webrtc = WebRtcManager::new(webrtc_bind, Arc::clone(&limiter))
        .await
        .context("bind WebRTC UDP mux socket")?;
    let webrtc_udp_addr = webrtc.local_udp_addr();

    let state = AppState::new(
        config.clone(),
        clock,
        shutdown.clone(),
        auth,
        tls.clone(),
        capture,
        audio,
        hid,
        switch,
        media,
        limiter,
        webrtc,
    );

    let mut tasks = Vec::new();
    let router = build_router(Arc::clone(&state));
    let main_shutdown = shutdown.child_token();
    let tls_acceptor = tls.as_ref().map(|t| TlsAcceptor::from(t.server_config()));
    tasks.push(tokio::spawn(async move {
        serve_http_or_tls(main_listener, router, tls_acceptor, main_shutdown).await;
    }));

    let metrics_addr = if let Some((m_listener, bound)) = metrics_listener {
        let state_ref = Arc::clone(&state);
        let m_router = metrics_router(Arc::new(move || state_ref.metrics_snapshot()));
        let m_shutdown = shutdown.child_token();
        tasks.push(tokio::spawn(async move {
            let server = axum::serve(m_listener, m_router).with_graceful_shutdown(async move {
                m_shutdown.cancelled().await;
            });
            if let Err(e) = server.await {
                error!("metrics listener exited with error: {e}");
            }
        }));
        Some(bound)
    } else {
        None
    };

    if let Some(ipc_listener) = ipc_listener {
        let ipc_handler: Arc<dyn IpcHandler> = state.clone();
        let ipc_shutdown = shutdown.child_token();
        let mock_mode = config.mock_mode;
        tasks.push(tokio::spawn(async move {
            serve_ipc(ipc_listener, mock_mode, ipc_handler, ipc_shutdown).await;
        }));
    }

    info!(
        listen = %listen_addr,
        metrics = ?metrics_addr,
        webrtc_udp = %webrtc_udp_addr,
        tls = tls.is_some(),
        mock = config.mock_mode,
        "kvmkitd listening"
    );

    Ok(RunningServer {
        listen_addr,
        metrics_addr,
        webrtc_udp_addr,
        state,
        shutdown,
        tasks,
    })
}

fn build_hid_backends(config: &DaemonConfig) -> (Arc<dyn HidSink>, Arc<dyn GadgetManager>) {
    #[cfg(target_os = "linux")]
    if !config.mock_mode {
        return (
            Arc::new(crate::hid::linux_hidg::LinuxHidSink::new(&config.hardware)),
            Arc::new(crate::hid::linux_gadget::LinuxGadgetManager::new(
                &config.hardware,
            )),
        );
    }

    let _ = config;
    (
        Arc::new(MockHidSink::new()),
        Arc::new(MockGadgetManager::new()),
    )
}

async fn serve_connection<I>(
    io: I,
    peer_addr: SocketAddr,
    router: axum::Router,
    shutdown: CancellationToken,
) where
    I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let service = hyper::service::service_fn(move |mut req: hyper::Request<Incoming>| {
        req.extensions_mut().insert(ConnectInfo(peer_addr));
        let router = router.clone();
        async move {
            let req = req.map(axum::body::Body::new);
            router.oneshot(req).await
        }
    });

    let builder = AutoServerBuilder::new(TokioExecutor::new());
    let conn = builder.serve_connection_with_upgrades(TokioIo::new(io), service);
    tokio::pin!(conn);
    tokio::select! {
        biased;
        _ = shutdown.cancelled() => {
            conn.as_mut().graceful_shutdown();
            let _ = tokio::time::timeout(Duration::from_millis(250), conn.as_mut()).await;
        }
        res = conn.as_mut() => {
            if let Err(e) = res {
                tracing::debug!("connection error from {peer_addr}: {e}");
            }
        }
    }
}

async fn serve_http_or_tls(
    listener: TcpListener,
    router: axum::Router,
    tls_acceptor: Option<TlsAcceptor>,
    shutdown: CancellationToken,
) {
    loop {
        let accept = tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            res = listener.accept() => res,
        };
        let (stream, peer_addr) = match accept {
            Ok(v) => v,
            Err(e) => {
                warn!("accept error: {e}");
                continue;
            }
        };

        let router = router.clone();
        let acceptor = tls_acceptor.clone();
        let conn_shutdown = shutdown.child_token();

        tokio::spawn(async move {
            if let Some(acceptor) = acceptor {
                let tls_stream =
                    match tokio::time::timeout(Duration::from_secs(10), acceptor.accept(stream))
                        .await
                    {
                        Ok(Ok(s)) => s,
                        Ok(Err(e)) => {
                            tracing::debug!("TLS handshake failed from {peer_addr}: {e}");
                            return;
                        }
                        Err(_) => {
                            tracing::debug!("TLS handshake timed out from {peer_addr}");
                            return;
                        }
                    };
                serve_connection(tls_stream, peer_addr, router, conn_shutdown).await;
            } else {
                serve_connection(stream, peer_addr, router, conn_shutdown).await;
            }
        });
    }
}

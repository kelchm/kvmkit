use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::Parser;
use kvmkit_core::config::{DaemonConfig, mock_switch_config};
use tokio::signal::unix::{SignalKind, signal};
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(name = "kvmkitd", version, about = "Immutable IP-KVM daemon")]
struct Cli {
    /// Optional JSON configuration file.
    #[arg(long, env = "KVMKIT_CONFIG")]
    config: Option<PathBuf>,

    /// Run with mock capture, HID, switch, and virtual media backends.
    #[arg(long, env = "KVMKIT_MOCK")]
    mock: bool,

    /// Disable TLS and serve plain HTTP (strictly loopback bind addresses only).
    #[arg(long, env = "KVMKIT_INSECURE_HTTP")]
    insecure_http: bool,

    /// Override primary HTTP/HTTPS bind address.
    #[arg(long, env = "KVMKIT_LISTEN")]
    listen: Option<SocketAddr>,

    /// Override read-only Prometheus `/metrics` bind address (`none` to disable).
    #[arg(long, env = "KVMKIT_METRICS_LISTEN")]
    metrics_listen: Option<String>,

    /// Override single WebRTC ICE-lite UDP port.
    #[arg(long, env = "KVMKIT_WEBRTC_UDP_PORT")]
    webrtc_udp_port: Option<u16>,

    /// Override local control IPC socket path.
    #[arg(long, env = "KVMKIT_IPC_SOCKET")]
    ipc_socket: Option<PathBuf>,

    /// Mock-mode only: read development login password from a local file (never logged).
    #[arg(long)]
    mock_password_file: Option<PathBuf>,
}

fn load_config(cli: &Cli) -> Result<(DaemonConfig, Option<String>)> {
    let mut cfg = if let Some(path) = &cli.config {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("read config file {}", path.display()))?;
        serde_json::from_str(&raw)
            .with_context(|| format!("parse config file {}", path.display()))?
    } else {
        DaemonConfig::default()
    };

    if cli.mock {
        cfg.mock_mode = true;
        if cfg.board_id == "generic" {
            cfg.board_id = "mock".to_string();
        }
        if cfg.appliance_name == "kvmkit" {
            cfg.appliance_name = "kvm-lab-01".to_string();
        }
        if cfg.switch.ports.is_empty() {
            cfg.switch = mock_switch_config();
        }
        cfg.auth.enforce_file_permissions = false;
        cfg.tls.enforce_key_permissions = false;
        if cli.listen.is_none() && cli.config.is_none() {
            cfg.listen_addr = if cli.insecure_http {
                "127.0.0.1:8080".parse().expect("valid addr")
            } else {
                "127.0.0.1:8443".parse().expect("valid addr")
            };
        }
        if cli.config.is_none() {
            let tmp_base = std::env::temp_dir().join(format!("kvmkit-mock-{}", std::process::id()));
            let _ = fs::create_dir_all(tmp_base.join("media"));
            let _ = fs::create_dir_all(tmp_base.join("state"));
            cfg.media.directory = tmp_base.join("media");
            cfg.media.min_free_bytes = 64 * 1024 * 1024;
            cfg.state_dir = tmp_base.join("state");
            cfg.auth.totp_state_file = tmp_base.join("state/totp-state.json");
            cfg.tls.fallback_dir = tmp_base.join("state/tls");
            if cli.ipc_socket.is_none() {
                cfg.ipc_socket_path = Some(tmp_base.join("control.sock"));
            }
        }
    }

    if cli.insecure_http {
        cfg.insecure_http = true;
    }
    if let Some(listen) = cli.listen {
        cfg.listen_addr = listen;
    }
    if let Some(ref metrics) = cli.metrics_listen {
        if metrics.eq_ignore_ascii_case("none") || metrics.is_empty() {
            cfg.metrics_listen_addr = None;
        } else {
            cfg.metrics_listen_addr = Some(
                metrics
                    .parse()
                    .with_context(|| format!("invalid --metrics-listen address {metrics}"))?,
            );
        }
    }
    if let Some(port) = cli.webrtc_udp_port {
        cfg.webrtc_udp_port = port;
    }
    if let Some(sock) = &cli.ipc_socket {
        cfg.ipc_socket_path = Some(sock.clone());
    }

    let mock_password = if cfg.mock_mode {
        if let Some(path) = &cli.mock_password_file {
            let pw = fs::read_to_string(path)
                .with_context(|| format!("read --mock-password-file {}", path.display()))?;
            let trimmed = pw.trim_end_matches(['\r', '\n']).to_string();
            if trimmed.is_empty() {
                bail!("--mock-password-file is empty");
            }
            Some(trimmed)
        } else if let Ok(pw) = std::env::var("KVMKIT_MOCK_PASSWORD") {
            if pw.is_empty() { None } else { Some(pw) }
        } else {
            None
        }
    } else {
        if cli.mock_password_file.is_some() {
            bail!("--mock-password-file is only permitted with --mock");
        }
        None
    };

    cfg.resolve_state_paths();
    Ok((cfg, mock_password))
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let (cfg, mock_password) = load_config(&cli)?;
    let server = kvmkitd::start_server(cfg, mock_password).await?;

    let mut sighup = signal(SignalKind::hangup()).context("register SIGHUP handler")?;
    let mut sigterm = signal(SignalKind::terminate()).context("register SIGTERM handler")?;

    loop {
        tokio::select! {
            _ = sighup.recv() => {
                if let Some(tls) = &server.state.tls {
                    match tls.reload() {
                        Ok(()) => {
                            info!("TLS certificate reloaded atomically on SIGHUP");
                            server.state.record_audit("TLS certificate reloaded");
                        }
                        Err(e) => {
                            error!("TLS reload on SIGHUP failed; keeping previous certificate: {e}");
                        }
                    }
                } else {
                    warn!("SIGHUP received in plain HTTP mode; no TLS certificate to reload");
                }
            }
            _ = sigterm.recv() => {
                info!("SIGTERM received; releasing HID state and shutting down");
                break;
            }
            _ = tokio::signal::ctrl_c() => {
                info!("SIGINT received; releasing HID state and shutting down");
                break;
            }
        }
    }

    server.shutdown().await;
    Ok(())
}

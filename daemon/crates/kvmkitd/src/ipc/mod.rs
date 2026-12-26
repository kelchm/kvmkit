//! Local administrative IPC server over a Unix domain socket (`/run/kvmkit/control.sock`).
//!
//! Security properties:
//! - On Linux, prefers systemd socket activation (`LISTEN_PID` / `LISTEN_FDS`, FD 3). Direct
//!   socket binding is permitted only in `--mock` mode so unprivileged `kvmkitd` never attempts
//!   to create or `chown` a root-owned `/run/kvmkit/control.sock`.
//! - On Linux, every accepted connection is verified via `SO_PEERCRED`: only `uid == 0` is
//!   accepted in production (and additionally `uid == geteuid()` in `--mock` mode).
//! - On non-Linux hosts, administrative IPC is disabled unless `mock_mode` is true and an
//!   explicit socket path is configured (bound `0600` and peer-checked against `geteuid()`).
//! - Requests are strictly single-line JSON capped at 64 KiB with a 10 s I/O timeout so an
//!   abusive peer cannot force unbounded memory allocation or stall workers.

use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use kvmkit_core::ipc_protocol::{IpcRequest, IpcResponse, MAX_IPC_REQUEST_BYTES};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};
use zeroize::Zeroizing;

/// I/O deadline applied to reading a request and writing a response.
pub const IPC_IO_TIMEOUT: Duration = Duration::from_secs(10);

/// Combined deadline covering the full per-connection lifecycle (read + handle + write).
pub const IPC_CONNECTION_TIMEOUT: Duration = Duration::from_secs(30);

/// Backoff after a transient `accept()` error (such as `EMFILE`/`ENFILE`) to avoid hot spinning.
const ACCEPT_ERROR_BACKOFF: Duration = Duration::from_millis(50);

/// Maximum number of concurrent in-flight IPC client handlers.
const MAX_CONCURRENT_IPC_CONNS: usize = 16;

/// Application handler invoked for each authenticated, parsed `IpcRequest`.
#[async_trait]
pub trait IpcHandler: Send + Sync + 'static {
    async fn handle(&self, req: IpcRequest) -> IpcResponse;
}

/// Configuration for binding the local administrative IPC listener.
#[derive(Debug, Clone)]
pub struct IpcServerConfig {
    pub socket_path: Option<PathBuf>,
    pub mock_mode: bool,
}

/// Bind or adopt the local administrative IPC `UnixListener`.
///
/// - On Linux: adopts systemd socket-activated FD 3 when `LISTEN_PID` matches the current PID
///   and `LISTEN_FDS >= 1`. Otherwise binds `cfg.socket_path` (`0600`) only when `cfg.mock_mode`
///   is `true`; in production without socket activation, logs a warning and returns `Ok(None)`.
/// - On non-Linux platforms: returns `Ok(None)` unless `cfg.mock_mode` is `true` and
///   `cfg.socket_path` is `Some`, in which case it binds the path with mode `0600`.
pub fn bind_ipc_listener(cfg: &IpcServerConfig) -> Result<Option<UnixListener>> {
    #[cfg(target_os = "linux")]
    {
        if let Some(listener) = try_adopt_systemd_socket()? {
            return Ok(Some(listener));
        }
        if !cfg.mock_mode {
            warn!(
                "systemd socket activation not detected (LISTEN_PID/LISTEN_FDS unset); \
                 skipping direct IPC socket bind outside mock mode"
            );
            return Ok(None);
        }
        match cfg.socket_path.as_deref() {
            Some(path) => bind_direct_socket(path).map(Some),
            None => Ok(None),
        }
    }

    #[cfg(not(target_os = "linux"))]
    {
        if !cfg.mock_mode {
            if cfg.socket_path.is_some() {
                warn!("administrative IPC is disabled on non-Linux platforms outside --mock mode");
            }
            return Ok(None);
        }
        match cfg.socket_path.as_deref() {
            Some(path) => bind_direct_socket(path).map(Some),
            None => Ok(None),
        }
    }
}

#[cfg(target_os = "linux")]
fn try_adopt_systemd_socket() -> Result<Option<UnixListener>> {
    use std::os::fd::{FromRawFd, RawFd};

    const SD_LISTEN_FDS_START: RawFd = 3;

    let Ok(pid_str) = std::env::var("LISTEN_PID") else {
        return Ok(None);
    };
    let Ok(fds_str) = std::env::var("LISTEN_FDS") else {
        return Ok(None);
    };

    let listen_pid: u32 = match pid_str.parse() {
        Ok(pid) => pid,
        Err(_) => return Ok(None),
    };
    if listen_pid != std::process::id() {
        return Ok(None);
    }

    let listen_fds: usize = fds_str
        .parse()
        .context("invalid LISTEN_FDS value from systemd socket activation")?;
    if listen_fds == 0 {
        return Ok(None);
    }

    // Verify FD 3 is a Unix stream socket before adopting ownership.
    let mut stat_buf = std::mem::MaybeUninit::<libc::stat>::zeroed();
    let stat_rc = unsafe { libc::fstat(SD_LISTEN_FDS_START, stat_buf.as_mut_ptr()) };
    if stat_rc != 0 {
        return Err(std::io::Error::last_os_error())
            .context("fstat failed on systemd-activated IPC socket fd 3");
    }
    let stat_buf = unsafe { stat_buf.assume_init() };
    if (stat_buf.st_mode & libc::S_IFMT) != libc::S_IFSOCK {
        bail!("systemd-activated fd 3 is not a socket");
    }

    let mut sock_type: libc::c_int = 0;
    let mut opt_len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    let opt_rc = unsafe {
        libc::getsockopt(
            SD_LISTEN_FDS_START,
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            (&mut sock_type as *mut libc::c_int).cast::<libc::c_void>(),
            &mut opt_len,
        )
    };
    if opt_rc != 0 {
        return Err(std::io::Error::last_os_error())
            .context("getsockopt(SO_TYPE) failed on systemd-activated IPC socket fd 3");
    }
    if sock_type != libc::SOCK_STREAM {
        bail!("systemd-activated fd 3 is not a SOCK_STREAM socket");
    }

    let mut sock_domain: libc::c_int = 0;
    let mut domain_len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    let domain_rc = unsafe {
        libc::getsockopt(
            SD_LISTEN_FDS_START,
            libc::SOL_SOCKET,
            libc::SO_DOMAIN,
            (&mut sock_domain as *mut libc::c_int).cast::<libc::c_void>(),
            &mut domain_len,
        )
    };
    if domain_rc != 0 {
        return Err(std::io::Error::last_os_error())
            .context("getsockopt(SO_DOMAIN) failed on systemd-activated IPC socket fd 3");
    }
    if sock_domain != libc::AF_UNIX {
        bail!("systemd-activated fd 3 is not an AF_UNIX socket");
    }

    // Ensure FD_CLOEXEC and O_NONBLOCK before handing the descriptor to Tokio.
    let fd_flags = unsafe { libc::fcntl(SD_LISTEN_FDS_START, libc::F_GETFD) };
    if fd_flags < 0 {
        return Err(std::io::Error::last_os_error())
            .context("fcntl(F_GETFD) failed on systemd-activated IPC socket fd 3");
    }
    if unsafe {
        libc::fcntl(
            SD_LISTEN_FDS_START,
            libc::F_SETFD,
            fd_flags | libc::FD_CLOEXEC,
        )
    } < 0
    {
        return Err(std::io::Error::last_os_error())
            .context("fcntl(F_SETFD, FD_CLOEXEC) failed on systemd-activated IPC socket fd 3");
    }

    let fl_flags = unsafe { libc::fcntl(SD_LISTEN_FDS_START, libc::F_GETFL) };
    if fl_flags < 0 {
        return Err(std::io::Error::last_os_error())
            .context("fcntl(F_GETFL) failed on systemd-activated IPC socket fd 3");
    }
    if unsafe {
        libc::fcntl(
            SD_LISTEN_FDS_START,
            libc::F_SETFL,
            fl_flags | libc::O_NONBLOCK,
        )
    } < 0
    {
        return Err(std::io::Error::last_os_error())
            .context("fcntl(F_SETFL, O_NONBLOCK) failed on systemd-activated IPC socket fd 3");
    }

    let std_listener =
        unsafe { std::os::unix::net::UnixListener::from_raw_fd(SD_LISTEN_FDS_START) };
    let listener = UnixListener::from_std(std_listener)
        .context("failed to register systemd-activated IPC socket with Tokio")?;
    Ok(Some(listener))
}

fn bind_direct_socket(path: &Path) -> Result<UnixListener> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).with_context(|| {
            format!(
                "failed to create parent directory for IPC socket {}",
                path.display()
            )
        })?;
    }

    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_socket() {
                std::fs::remove_file(path).with_context(|| {
                    format!("failed to remove stale IPC socket {}", path.display())
                })?;
            } else {
                bail!(
                    "refusing to overwrite non-socket file at IPC socket path {}",
                    path.display()
                );
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err)
                .with_context(|| format!("failed to inspect IPC socket path {}", path.display()));
        }
    }

    let std_listener = std::os::unix::net::UnixListener::bind(path)
        .with_context(|| format!("failed to bind IPC Unix socket {}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).with_context(|| {
        format!(
            "failed to set 0600 permissions on IPC socket {}",
            path.display()
        )
    })?;
    std_listener
        .set_nonblocking(true)
        .context("failed to set IPC socket listener non-blocking")?;
    UnixListener::from_std(std_listener)
        .context("failed to register IPC socket listener with Tokio")
}

/// Serve local IPC connections until `shutdown` is cancelled.
pub async fn serve_ipc(
    listener: UnixListener,
    mock_mode: bool,
    handler: Arc<dyn IpcHandler>,
    shutdown: CancellationToken,
) {
    let conn_limit = Arc::new(Semaphore::new(MAX_CONCURRENT_IPC_CONNS));
    let mut tasks: JoinSet<()> = JoinSet::new();

    loop {
        // Reap any completed connection tasks without blocking.
        while tasks.try_join_next().is_some() {}

        let permit = tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            res = conn_limit.clone().acquire_owned() => match res {
                Ok(permit) => permit,
                Err(_) => break,
            },
        };

        let accepted = tokio::select! {
            biased;
            _ = shutdown.cancelled() => break,
            res = listener.accept() => res,
        };

        match accepted {
            Ok((stream, _addr)) => {
                let handler = Arc::clone(&handler);
                let conn_shutdown = shutdown.clone();
                tasks.spawn(async move {
                    let _permit = permit;
                    handle_connection_with_timeout(
                        stream,
                        mock_mode,
                        handler,
                        conn_shutdown,
                        IPC_CONNECTION_TIMEOUT,
                    )
                    .await;
                });
            }
            Err(err) => {
                warn!(error = %err, "failed to accept local IPC connection");
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break,
                    _ = tokio::time::sleep(ACCEPT_ERROR_BACKOFF) => {}
                }
            }
        }
    }

    // Drain active connection tasks cleanly on shutdown.
    while tasks.join_next().await.is_some() {}
}

async fn handle_connection_with_timeout(
    stream: UnixStream,
    mock_mode: bool,
    handler: Arc<dyn IpcHandler>,
    shutdown: CancellationToken,
    conn_timeout: Duration,
) {
    let res = tokio::select! {
        biased;
        _ = shutdown.cancelled() => return,
        res = tokio::time::timeout(
            conn_timeout,
            handle_connection(stream, mock_mode, handler, shutdown.clone()),
        ) => res,
    };
    if res.is_err() {
        warn!(
            timeout_ms = conn_timeout.as_millis() as u64,
            "local IPC connection exceeded combined lifecycle timeout"
        );
    }
}

async fn handle_connection(
    mut stream: UnixStream,
    mock_mode: bool,
    handler: Arc<dyn IpcHandler>,
    shutdown: CancellationToken,
) {
    if let Err(reason) = verify_peer_credentials(&stream, mock_mode) {
        warn!(reason = %reason, "rejected unauthorized local IPC peer");
        let resp = IpcResponse::Error {
            code: "unauthorized".to_string(),
            message: "peer credentials rejected".to_string(),
        };
        let _ = write_response(&mut stream, &resp).await;
        return;
    }

    let read_result = tokio::select! {
        biased;
        _ = shutdown.cancelled() => return,
        res = tokio::time::timeout(IPC_IO_TIMEOUT, read_bounded_line(&mut stream)) => res,
    };

    let line = match read_result {
        Ok(Ok(ReadLineOutcome::Eof)) => return,
        Ok(Ok(ReadLineOutcome::Line(bytes))) => bytes,
        Ok(Ok(ReadLineOutcome::TooLarge)) => {
            warn!("rejected oversized local IPC request (> 64 KiB)");
            let resp = IpcResponse::Error {
                code: "payload_too_large".to_string(),
                message: format!("IPC request exceeds {MAX_IPC_REQUEST_BYTES} byte limit"),
            };
            let _ = write_response(&mut stream, &resp).await;
            return;
        }
        Ok(Err(err)) => {
            debug!(error = %err, "local IPC read failed");
            return;
        }
        Err(_) => {
            warn!("local IPC request timed out while reading");
            let resp = IpcResponse::Error {
                code: "timeout".to_string(),
                message: "IPC request timed out".to_string(),
            };
            let _ = write_response(&mut stream, &resp).await;
            return;
        }
    };

    let req: IpcRequest = match serde_json::from_slice(&line) {
        Ok(req) => req,
        Err(_) => {
            let resp = IpcResponse::Error {
                code: "invalid_request".to_string(),
                message: "invalid IPC request JSON".to_string(),
            };
            let _ = write_response(&mut stream, &resp).await;
            return;
        }
    };

    debug!(op = ipc_op_name(&req), "dispatching local IPC request");
    let resp = handler.handle(req).await;
    if let Err(err) = write_response(&mut stream, &resp).await {
        debug!(error = %err, "failed to write local IPC response");
    }
}

enum ReadLineOutcome {
    Eof,
    Line(Zeroizing<Vec<u8>>),
    TooLarge,
}

async fn read_bounded_line(stream: &mut UnixStream) -> std::io::Result<ReadLineOutcome> {
    let mut limited = BufReader::new(stream).take((MAX_IPC_REQUEST_BYTES + 1) as u64);
    let mut raw = Zeroizing::new(Vec::new());
    let n = limited.read_until(b'\n', &mut raw).await?;
    if n == 0 {
        return Ok(ReadLineOutcome::Eof);
    }
    if raw.len() > MAX_IPC_REQUEST_BYTES {
        return Ok(ReadLineOutcome::TooLarge);
    }
    if raw.last() == Some(&b'\n') {
        raw.pop();
        if raw.last() == Some(&b'\r') {
            raw.pop();
        }
    }
    Ok(ReadLineOutcome::Line(raw))
}

async fn write_response(stream: &mut UnixStream, resp: &IpcResponse) -> Result<()> {
    let mut bytes = serde_json::to_vec(resp).context("failed to serialize IPC response")?;
    bytes.push(b'\n');
    tokio::time::timeout(IPC_IO_TIMEOUT, async {
        stream.write_all(&bytes).await?;
        stream.flush().await
    })
    .await
    .context("IPC response write timed out")?
    .context("IPC response write failed")?;
    Ok(())
}

fn ipc_op_name(req: &IpcRequest) -> &'static str {
    match req {
        IpcRequest::Status => "status",
        IpcRequest::Switch { .. } => "switch",
        IpcRequest::TypeText { .. } => "type_text",
        IpcRequest::HoldKey { .. } => "hold_key",
        IpcRequest::CancelJob => "cancel_job",
        IpcRequest::ReleaseAll => "release_all",
        IpcRequest::SnapshotPng => "snapshot_png",
        IpcRequest::MediaList => "media_list",
        IpcRequest::MediaAttach { .. } => "media_attach",
        IpcRequest::MediaDetach => "media_detach",
        IpcRequest::UsbReconnect => "usb_reconnect",
        IpcRequest::AuthReload { .. } => "auth_reload",
        IpcRequest::AuthRevokeSessions => "auth_revoke_sessions",
    }
}

#[cfg(target_os = "linux")]
fn verify_peer_credentials(
    stream: &UnixStream,
    mock_mode: bool,
) -> std::result::Result<(), String> {
    use std::os::fd::AsRawFd;

    let fd = stream.as_raw_fd();
    let mut cred = libc::ucred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast::<libc::c_void>(),
            &mut len,
        )
    };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        return Err(format!("SO_PEERCRED failed: {err}"));
    }
    if len as usize != std::mem::size_of::<libc::ucred>() {
        return Err("SO_PEERCRED returned unexpected struct length".to_string());
    }

    let allowed = if mock_mode {
        let euid = unsafe { libc::geteuid() };
        cred.uid == 0 || cred.uid == euid
    } else {
        cred.uid == 0
    };

    if !allowed {
        return Err(format!("unauthorized IPC peer uid {}", cred.uid));
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn verify_peer_credentials(
    stream: &UnixStream,
    mock_mode: bool,
) -> std::result::Result<(), String> {
    if !mock_mode {
        return Err("administrative IPC is disabled on non-Linux outside mock mode".to_string());
    }
    let cred = stream
        .peer_cred()
        .map_err(|err| format!("failed to inspect peer credentials: {err}"))?;
    let euid = unsafe { libc::geteuid() };
    if cred.uid() == 0 || cred.uid() == euid {
        Ok(())
    } else {
        Err(format!("unauthorized IPC peer uid {}", cred.uid()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kvmkit_core::ipc_protocol::IpcPayload;
    use kvmkit_core::protocol::{SwitchEvidence, SwitchState};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    struct TestHandler;

    #[async_trait]
    impl IpcHandler for TestHandler {
        async fn handle(&self, req: IpcRequest) -> IpcResponse {
            match req {
                IpcRequest::Switch { port } => IpcResponse::Ok {
                    message: Some(format!("switched to port {port}")),
                    data: Some(IpcPayload::SwitchState(SwitchState {
                        configured: true,
                        has_readback: false,
                        last_requested_port: Some(port),
                        last_requested_name: Some(format!("node-{port}")),
                        pending_port: None,
                        evidence: SwitchEvidence::VideoChanged,
                        detail: "ok".to_string(),
                    })),
                },
                IpcRequest::AuthRevokeSessions => IpcResponse::Ok {
                    message: Some("sessions revoked".to_string()),
                    data: None,
                },
                _ => IpcResponse::Ok {
                    message: Some("handled".to_string()),
                    data: None,
                },
            }
        }
    }

    #[tokio::test]
    async fn bind_disabled_outside_mock_mode_without_socket_activation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock_path = dir.path().join("control.sock");
        let cfg = IpcServerConfig {
            socket_path: Some(sock_path.clone()),
            mock_mode: false,
        };
        let listener = bind_ipc_listener(&cfg).expect("bind should not error");
        assert!(listener.is_none());
        assert!(!sock_path.exists());
    }

    #[tokio::test]
    async fn bind_mock_mode_creates_0600_socket_and_replaces_stale_socket() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock_path = dir.path().join("control.sock");
        let cfg = IpcServerConfig {
            socket_path: Some(sock_path.clone()),
            mock_mode: true,
        };

        let first = bind_ipc_listener(&cfg)
            .expect("first bind")
            .expect("listener present");
        let mode = std::fs::metadata(&sock_path)
            .expect("socket metadata")
            .permissions()
            .mode()
            & 0o7777;
        assert_eq!(mode, 0o600);
        drop(first);

        // Re-binding replaces the stale Unix socket cleanly.
        let second = bind_ipc_listener(&cfg)
            .expect("second bind")
            .expect("listener present");
        drop(second);
    }

    #[tokio::test]
    async fn bind_refuses_to_overwrite_regular_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("not-a-socket");
        std::fs::write(&path, b"keep").expect("write regular file");
        let cfg = IpcServerConfig {
            socket_path: Some(path.clone()),
            mock_mode: true,
        };
        assert!(bind_ipc_listener(&cfg).is_err());
        assert_eq!(std::fs::read(&path).expect("still intact"), b"keep");
    }

    #[tokio::test]
    async fn roundtrips_valid_request_and_shuts_down_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock_path = dir.path().join("control.sock");
        let listener = bind_ipc_listener(&IpcServerConfig {
            socket_path: Some(sock_path.clone()),
            mock_mode: true,
        })
        .expect("bind")
        .expect("listener");

        let shutdown = CancellationToken::new();
        let server_task = tokio::spawn(serve_ipc(
            listener,
            true,
            Arc::new(TestHandler),
            shutdown.clone(),
        ));

        let mut stream = UnixStream::connect(&sock_path).await.expect("connect");
        let mut req = serde_json::to_vec(&IpcRequest::Switch { port: 3 }).expect("serialize");
        req.push(b'\n');
        stream.write_all(&req).await.expect("write");
        stream.flush().await.expect("flush");

        let mut reader = BufReader::new(stream);
        let mut resp_line = String::new();
        reader.read_line(&mut resp_line).await.expect("read line");
        let resp: IpcResponse = serde_json::from_str(&resp_line).expect("parse response");
        match resp {
            IpcResponse::Ok {
                data: Some(IpcPayload::SwitchState(state)),
                ..
            } => {
                assert_eq!(state.last_requested_port, Some(3));
            }
            other => panic!("unexpected response: {other:?}"),
        }

        shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(2), server_task)
            .await
            .expect("server shutdown timeout")
            .expect("server join");
    }

    #[tokio::test]
    async fn rejects_oversized_request_without_unbounded_buffering() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock_path = dir.path().join("control.sock");
        let listener = bind_ipc_listener(&IpcServerConfig {
            socket_path: Some(sock_path.clone()),
            mock_mode: true,
        })
        .expect("bind")
        .expect("listener");

        let shutdown = CancellationToken::new();
        let server_task = tokio::spawn(serve_ipc(
            listener,
            true,
            Arc::new(TestHandler),
            shutdown.clone(),
        ));

        let mut stream = UnixStream::connect(&sock_path).await.expect("connect");
        // Send 80 KiB with no newline; server must reject immediately at > 64 KiB.
        let oversized = vec![b'A'; MAX_IPC_REQUEST_BYTES + 16 * 1024];
        let _ = stream.write_all(&oversized).await;
        let _ = stream.flush().await;

        let mut reader = BufReader::new(stream);
        let mut resp_line = String::new();
        reader.read_line(&mut resp_line).await.expect("read error");
        let resp: IpcResponse = serde_json::from_str(&resp_line).expect("parse error response");
        match resp {
            IpcResponse::Error { code, .. } => assert_eq!(code, "payload_too_large"),
            other => panic!("expected payload_too_large, got {other:?}"),
        }

        shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(2), server_task)
            .await
            .expect("server shutdown timeout")
            .expect("server join");
    }

    #[tokio::test]
    async fn rejects_invalid_json_without_crashing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock_path = dir.path().join("control.sock");
        let listener = bind_ipc_listener(&IpcServerConfig {
            socket_path: Some(sock_path.clone()),
            mock_mode: true,
        })
        .expect("bind")
        .expect("listener");

        let shutdown = CancellationToken::new();
        let server_task = tokio::spawn(serve_ipc(
            listener,
            true,
            Arc::new(TestHandler),
            shutdown.clone(),
        ));

        let mut stream = UnixStream::connect(&sock_path).await.expect("connect");
        stream
            .write_all(b"{not valid json\n")
            .await
            .expect("write bad json");
        stream.flush().await.expect("flush");

        let mut reader = BufReader::new(stream);
        let mut resp_line = String::new();
        reader.read_line(&mut resp_line).await.expect("read error");
        let resp: IpcResponse = serde_json::from_str(&resp_line).expect("parse error response");
        match resp {
            IpcResponse::Error { code, .. } => assert_eq!(code, "invalid_request"),
            other => panic!("expected invalid_request, got {other:?}"),
        }

        shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(2), server_task)
            .await
            .expect("server shutdown timeout")
            .expect("server join");
    }

    #[tokio::test]
    async fn rejects_peer_when_non_mock_on_non_root_or_non_linux() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock_path = dir.path().join("control.sock");
        let listener = bind_direct_socket(&sock_path).expect("direct bind for test");

        let is_root = unsafe { libc::geteuid() } == 0;
        let expect_reject = !cfg!(target_os = "linux") || !is_root;
        if !expect_reject {
            return;
        }

        let shutdown = CancellationToken::new();
        let server_task = tokio::spawn(serve_ipc(
            listener,
            false,
            Arc::new(TestHandler),
            shutdown.clone(),
        ));

        let mut stream = UnixStream::connect(&sock_path).await.expect("connect");
        let _ = stream.write_all(b"{\"op\":\"status\"}\n").await;
        let _ = stream.flush().await;

        let mut reader = BufReader::new(stream);
        let mut resp_line = String::new();
        reader.read_line(&mut resp_line).await.expect("read error");
        let resp: IpcResponse = serde_json::from_str(&resp_line).expect("parse error response");
        match resp {
            IpcResponse::Error { code, .. } => assert_eq!(code, "unauthorized"),
            other => panic!("expected unauthorized, got {other:?}"),
        }

        shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(2), server_task)
            .await
            .expect("server shutdown timeout")
            .expect("server join");
    }

    struct StallingHandler;

    #[async_trait]
    impl IpcHandler for StallingHandler {
        async fn handle(&self, _req: IpcRequest) -> IpcResponse {
            std::future::pending::<IpcResponse>().await
        }
    }

    #[tokio::test]
    async fn combined_connection_timeout_bounds_stalled_handler() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock_path = dir.path().join("control.sock");
        let listener = bind_ipc_listener(&IpcServerConfig {
            socket_path: Some(sock_path.clone()),
            mock_mode: true,
        })
        .expect("bind")
        .expect("listener");

        let shutdown = CancellationToken::new();
        let server_shutdown = shutdown.clone();
        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            handle_connection_with_timeout(
                stream,
                true,
                Arc::new(StallingHandler),
                server_shutdown,
                Duration::from_millis(120),
            )
            .await;
        });

        let mut client = UnixStream::connect(&sock_path).await.expect("connect");
        client
            .write_all(b"{\"op\":\"status\"}\n")
            .await
            .expect("write");
        client.flush().await.expect("flush");

        // Handler never returns, yet the combined timeout terminates the connection promptly.
        tokio::time::timeout(Duration::from_secs(2), server_task)
            .await
            .expect("connection should time out promptly")
            .expect("join");
    }
}

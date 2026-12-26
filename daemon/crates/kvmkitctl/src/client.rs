//! Unix domain socket IPC client for `kvmkitctl`.
//!
//! `kvmkitctl` never opens `/dev/hidgN` directly; all live HID, switch, media,
//! snapshot, status, and daemon reload commands travel as single-line JSON over
//! `/run/kvmkit/control.sock` (or `--socket` / `KVMKIT_IPC_SOCKET`).

use std::fmt;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use kvmkit_core::ipc_protocol::{IpcRequest, IpcResponse};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use zeroize::Zeroizing;

/// Default production Unix socket path for `kvmkitd` local IPC.
pub const DEFAULT_SOCKET_PATH: &str = "/run/kvmkit/control.sock";

/// Hard upper bound for a single outgoing JSON `IpcRequest` line (64 KiB).
pub const MAX_IPC_REQUEST_BYTES: usize = 64 * 1024;

/// Hard upper bound for a single incoming JSON `IpcResponse` line (16 MiB for PNG snapshots).
pub const MAX_IPC_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// Timeout for connecting and writing a request.
const CONNECT_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Timeout for waiting on a daemon response (covers switch video observation and snapshots).
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Errors returned by the local IPC client.
#[derive(Debug)]
pub enum ClientError {
    /// Socket path does not exist or daemon is not listening.
    Unreachable {
        path: String,
        source: std::io::Error,
    },
    /// Local serialization, size limit, or framing violation.
    Protocol(String),
    /// Transport I/O or timeout failure while communicating with a running daemon.
    Io(String),
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable { path, source } => {
                write!(
                    f,
                    "could not connect to kvmkitd IPC socket {path}: {source}"
                )
            }
            Self::Protocol(msg) => write!(f, "IPC protocol error: {msg}"),
            Self::Io(msg) => write!(f, "IPC I/O error: {msg}"),
        }
    }
}

impl std::error::Error for ClientError {}

/// Outcome of notifying an optionally running `kvmkitd` after an offline `auth.json` edit.
#[derive(Debug, PartialEq, Eq)]
pub enum NotifyOutcome {
    /// Daemon accepted the reload request.
    Notified(Option<String>),
    /// Daemon socket was absent or refused connections (daemon stopped).
    DaemonNotRunning,
}

/// Send one `IpcRequest` to `kvmkitd` and return the decoded `IpcResponse`.
pub async fn send_request(
    socket_path: &Path,
    req: &IpcRequest,
) -> Result<IpcResponse, ClientError> {
    let mut encoded = Zeroizing::new(
        serde_json::to_vec(req)
            .map_err(|err| ClientError::Protocol(format!("failed to encode request: {err}")))?,
    );
    encoded.push(b'\n');

    if encoded.len() > MAX_IPC_REQUEST_BYTES {
        return Err(ClientError::Protocol(format!(
            "encoded IPC request exceeds {MAX_IPC_REQUEST_BYTES} byte limit"
        )));
    }

    let mut stream = tokio::time::timeout(CONNECT_WRITE_TIMEOUT, UnixStream::connect(socket_path))
        .await
        .map_err(|_| {
            ClientError::Io(format!(
                "timed out connecting to IPC socket {}",
                socket_path.display()
            ))
        })?
        .map_err(|err| match err.kind() {
            ErrorKind::NotFound | ErrorKind::ConnectionRefused => ClientError::Unreachable {
                path: socket_path.display().to_string(),
                source: err,
            },
            _ => ClientError::Io(format!(
                "failed to connect to IPC socket {}: {err}",
                socket_path.display()
            )),
        })?;

    tokio::time::timeout(CONNECT_WRITE_TIMEOUT, async {
        stream.write_all(&encoded).await?;
        stream.flush().await
    })
    .await
    .map_err(|_| ClientError::Io("timed out writing IPC request".to_string()))?
    .map_err(|err| ClientError::Io(format!("failed to write IPC request: {err}")))?;

    let mut limited = BufReader::new(stream).take((MAX_IPC_RESPONSE_BYTES + 1) as u64);
    let mut line = Vec::new();
    let n = tokio::time::timeout(READ_TIMEOUT, limited.read_until(b'\n', &mut line))
        .await
        .map_err(|_| ClientError::Io("timed out waiting for IPC response".to_string()))?
        .map_err(|err| ClientError::Io(format!("failed to read IPC response: {err}")))?;

    if n == 0 {
        return Err(ClientError::Io(
            "kvmkitd closed IPC connection without sending a response".to_string(),
        ));
    }
    if line.len() > MAX_IPC_RESPONSE_BYTES {
        return Err(ClientError::Protocol(format!(
            "IPC response exceeded {MAX_IPC_RESPONSE_BYTES} byte limit"
        )));
    }
    if line.last() == Some(&b'\n') {
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
    }

    serde_json::from_slice(&line)
        .map_err(|err| ClientError::Protocol(format!("invalid IPC response JSON: {err}")))
}

/// Notify a running `kvmkitd` if its control socket is reachable.
///
/// Returns `Ok(NotifyOutcome::DaemonNotRunning)` when the socket does not exist or refuses
/// connections, allowing `kvmkitctl auth` to manage `/persist/kvmkit/auth.json` offline.
pub async fn notify_daemon_optional(
    socket_path: &Path,
    req: &IpcRequest,
) -> Result<NotifyOutcome, anyhow::Error> {
    match send_request(socket_path, req).await {
        Ok(IpcResponse::Ok { message, .. }) => Ok(NotifyOutcome::Notified(message)),
        Ok(IpcResponse::Error { code, message }) => {
            anyhow::bail!("kvmkitd rejected reload ({code}): {message}")
        }
        Err(ClientError::Unreachable { .. }) => Ok(NotifyOutcome::DaemonNotRunning),
        Err(err) => Err(anyhow::Error::new(err)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kvmkit_core::ipc_protocol::IpcPayload;
    use kvmkit_core::protocol::{MediaStatus, SwitchEvidence, SwitchState};
    use tokio::net::UnixListener;

    #[tokio::test]
    async fn client_reports_unreachable_when_socket_missing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("missing.sock");
        let err = send_request(&missing, &IpcRequest::Status)
            .await
            .expect_err("missing socket must fail");
        assert!(matches!(err, ClientError::Unreachable { .. }));

        let outcome = notify_daemon_optional(
            &missing,
            &IpcRequest::AuthReload {
                revoke_all_sessions: true,
                revoke_token_id: None,
            },
        )
        .await
        .expect("optional notify succeeds when daemon stopped");
        assert_eq!(outcome, NotifyOutcome::DaemonNotRunning);
    }

    #[tokio::test]
    async fn client_rejects_oversized_request_locally() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock = dir.path().join("control.sock");
        let req = IpcRequest::TypeText {
            text: "x".repeat(MAX_IPC_REQUEST_BYTES + 100),
            delay_ms: 20,
        };
        let err = send_request(&sock, &req)
            .await
            .expect_err("oversized request must be rejected");
        assert!(matches!(err, ClientError::Protocol(_)));
    }

    #[tokio::test]
    async fn client_roundtrips_with_unix_server() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sock = dir.path().join("control.sock");
        let listener = UnixListener::bind(&sock).expect("bind test server");

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line).await.expect("read req");
            let req: IpcRequest = serde_json::from_str(&line).expect("decode req");
            let resp = match req {
                IpcRequest::Switch { port } => IpcResponse::Ok {
                    message: None,
                    data: Some(IpcPayload::SwitchState(SwitchState {
                        configured: true,
                        has_readback: false,
                        last_requested_port: Some(port),
                        last_requested_name: Some("node-02".to_string()),
                        pending_port: None,
                        evidence: SwitchEvidence::VideoDetected,
                        detail: "ok".to_string(),
                    })),
                },
                IpcRequest::MediaList => IpcResponse::Ok {
                    message: None,
                    data: Some(IpcPayload::MediaStatus(MediaStatus {
                        enabled: true,
                        attached_image: None,
                        read_only: true,
                        usb_class: "00/00/00".to_string(),
                        free_bytes: 1024,
                        min_free_bytes: 512,
                        upload_in_progress: false,
                        images: vec![],
                    })),
                },
                _ => IpcResponse::Error {
                    code: "unexpected".to_string(),
                    message: "unexpected op".to_string(),
                },
            };
            let mut out = serde_json::to_vec(&resp).expect("encode resp");
            out.push(b'\n');
            stream.write_all(&out).await.expect("write resp");
            stream.flush().await.expect("flush resp");
        });

        let resp = send_request(&sock, &IpcRequest::Switch { port: 2 })
            .await
            .expect("send switch");
        match resp {
            IpcResponse::Ok {
                data: Some(IpcPayload::SwitchState(state)),
                ..
            } => {
                assert_eq!(state.last_requested_port, Some(2));
                assert_eq!(state.evidence, SwitchEvidence::VideoDetected);
            }
            other => panic!("unexpected response: {other:?}"),
        }
        server.await.expect("server join");
    }
}

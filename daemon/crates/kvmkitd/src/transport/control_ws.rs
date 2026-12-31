//! Interactive control and telemetry WebSocket transport (`/api/ws/control`).
//!
//! Coordinates HID ownership acquisition/release through the narrow [`ControlBridge`]
//! trait without importing `auth`, `hid`, `switch`, or `media` directly. Enforces
//! 64 KiB incoming message caps, 30 s ping/pong liveness deadlines, immediate teardown
//! on principal cancellation, and deterministic `release_for_owner` cleanup on every exit path.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::ws::{CloseFrame, Message, WebSocket, close_code};
use futures_util::{SinkExt, StreamExt};
use kvmkit_core::protocol::{CaptureEvent, ControlClientMsg, ControlServerMsg, SystemStatus};
use kvmkit_core::traits::HardwareError;
use tokio::sync::broadcast;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tracing::debug;

use crate::transport::limiter::ConnectionPermit;

/// Maximum accepted incoming control WebSocket message size (64 KiB).
pub const CONTROL_MAX_MSG_BYTES: usize = 64 * 1024;
/// Interval between server-initiated WebSocket keepalive pings.
pub const CONTROL_PING_INTERVAL: Duration = Duration::from_secs(15);
/// Maximum time without client activity or pong before disconnecting.
pub const CONTROL_LIVENESS_DEADLINE: Duration = Duration::from_secs(30);
/// Per-frame send timeout on the control socket so slow peers cannot stall cleanup.
const CONTROL_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

static NEXT_CONN_ID: AtomicU64 = AtomicU64::new(1);

/// Narrow bridge implemented by `api/` to connect `/api/ws/control` with HID, switch, and status.
#[async_trait]
pub trait ControlBridge: Send + Sync + 'static {
    async fn snapshot_status(&self) -> SystemStatus;
    async fn acquire_capture(&self, principal_id: &str, conn_id: u64)
    -> Result<u64, HardwareError>;
    async fn release_for_owner(&self, conn_id: u64, owner_gen: u64) -> Result<(), HardwareError>;
    async fn send_key(
        &self,
        conn_id: u64,
        owner_gen: u64,
        code: &str,
        down: bool,
        modifiers: u8,
    ) -> Result<(), HardwareError>;
    async fn send_key_combo(
        &self,
        principal_id: &str,
        keys: &[String],
        cancel: CancellationToken,
    ) -> Result<(), HardwareError>;
    async fn send_mouse_abs(
        &self,
        conn_id: u64,
        owner_gen: u64,
        x: u16,
        y: u16,
        buttons: u8,
        wheel: i8,
    ) -> Result<(), HardwareError>;
    async fn send_mouse_rel(
        &self,
        conn_id: u64,
        owner_gen: u64,
        dx: i8,
        dy: i8,
        buttons: u8,
        wheel: i8,
    ) -> Result<(), HardwareError>;
    fn subscribe_status_changes(&self) -> broadcast::Receiver<()>;
    fn subscribe_capture_events(&self) -> broadcast::Receiver<CaptureEvent>;
}

fn hardware_error_code(err: &HardwareError) -> &'static str {
    match err {
        HardwareError::NoSignal => "no_signal",
        HardwareError::HidTimeout => "hid_timeout",
        HardwareError::HidDisconnected => "hid_disconnected",
        HardwareError::PendingNeutral => "pending_neutral",
        HardwareError::Conflict(_) => "conflict",
        HardwareError::Unsupported(_) => "unsupported",
        HardwareError::InvalidArgument(_) => "invalid_argument",
        HardwareError::Io(_) => "io_error",
    }
}

async fn send_json<S>(ws_tx: &mut S, msg: &ControlServerMsg, cancel: &CancellationToken) -> bool
where
    S: SinkExt<Message> + Unpin,
{
    let Ok(text) = serde_json::to_string(msg) else {
        return false;
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => false,
        res = tokio::time::timeout(CONTROL_WRITE_TIMEOUT, ws_tx.send(Message::Text(text.into()))) => {
            matches!(res, Ok(Ok(())))
        }
    }
}

/// Serve an authenticated `/api/ws/control` session.
///
/// Deterministically releases any active HID capture lease owned by this connection on every
/// exit path (client close, blur/`release_all`, read error, liveness timeout, or revocation).
pub async fn serve_control_ws(
    ws: WebSocket,
    permit: ConnectionPermit,
    principal_id: String,
    cancel: CancellationToken,
    bridge: Arc<dyn ControlBridge>,
) {
    serve_control_ws_with_timings(
        ws,
        permit,
        principal_id,
        cancel,
        bridge,
        CONTROL_PING_INTERVAL,
        CONTROL_LIVENESS_DEADLINE,
    )
    .await;
}

pub(crate) async fn serve_control_ws_with_timings(
    ws: WebSocket,
    permit: ConnectionPermit,
    principal_id: String,
    cancel: CancellationToken,
    bridge: Arc<dyn ControlBridge>,
    ping_interval_dur: Duration,
    liveness_deadline_dur: Duration,
) {
    let _permit = permit;
    let conn_id = NEXT_CONN_ID.fetch_add(1, Ordering::Relaxed);
    let mut owned_gen: Option<u64> = None;

    let mut status_rx = bridge.subscribe_status_changes();
    let mut events_rx = bridge.subscribe_capture_events();

    let (mut ws_tx, mut ws_rx) = ws.split();

    let initial_status = bridge.snapshot_status().await;
    let hello = ControlServerMsg::Hello {
        conn_id,
        owner_generation: initial_status.hid.owner_generation,
        status: Box::new(initial_status),
    };
    if !send_json(&mut ws_tx, &hello, &cancel).await {
        return;
    }

    let mut last_activity = Instant::now();
    let mut ping_ticker = tokio::time::interval(ping_interval_dur);
    ping_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Consume the immediate first tick so we ping after `ping_interval_dur`.
    ping_ticker.tick().await;

    enum LoopEvent {
        Cancelled,
        LivenessTimeout,
        PingTick,
        Incoming(Option<Result<Message, axum::Error>>),
        StatusChanged(Result<(), broadcast::error::RecvError>),
        CaptureEvent(Result<CaptureEvent, broadcast::error::RecvError>),
    }

    let mut close_code_opt: Option<(u16, &'static str)> = None;

    loop {
        if cancel.is_cancelled() {
            close_code_opt = Some((close_code::POLICY, "session revoked"));
            break;
        }
        let deadline = last_activity + liveness_deadline_dur;
        // Prioritize principal cancellation explicitly while polling incoming client traffic,
        // status pushes, capture events, and timers fairly so continuous mouse motion never
        // starves `CaptureState` or status notifications.
        let event = tokio::select! {
            biased;
            _ = cancel.cancelled() => LoopEvent::Cancelled,
            ev = async {
                tokio::select! {
                    _ = tokio::time::sleep_until(deadline) => LoopEvent::LivenessTimeout,
                    _ = ping_ticker.tick() => LoopEvent::PingTick,
                    incoming = ws_rx.next() => LoopEvent::Incoming(incoming),
                    status_ev = status_rx.recv() => LoopEvent::StatusChanged(status_ev),
                    cap_ev = events_rx.recv() => LoopEvent::CaptureEvent(cap_ev),
                }
            } => ev,
        };

        match event {
            LoopEvent::Cancelled => {
                close_code_opt = Some((close_code::POLICY, "session revoked"));
                break;
            }
            LoopEvent::LivenessTimeout => {
                debug!(conn_id, "control ws liveness deadline exceeded");
                close_code_opt = Some((close_code::POLICY, "liveness timeout"));
                break;
            }
            LoopEvent::PingTick => {
                if !matches!(
                    tokio::time::timeout(
                        CONTROL_WRITE_TIMEOUT,
                        ws_tx.send(Message::Ping(Vec::new().into()))
                    )
                    .await,
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
            LoopEvent::Incoming(incoming) => match incoming {
                None | Some(Ok(Message::Close(_))) | Some(Err(_)) => break,
                Some(Ok(Message::Pong(_))) | Some(Ok(Message::Ping(_))) => {
                    last_activity = Instant::now();
                }
                Some(Ok(Message::Binary(bin))) => {
                    last_activity = Instant::now();
                    if bin.len() > CONTROL_MAX_MSG_BYTES {
                        let _ = send_json(
                            &mut ws_tx,
                            &ControlServerMsg::Error {
                                code: "message_too_large".to_string(),
                                message: "control message exceeds 64 KiB limit".to_string(),
                            },
                            &cancel,
                        )
                        .await;
                        close_code_opt = Some((close_code::SIZE, "message too large"));
                        break;
                    }
                    if !send_json(
                        &mut ws_tx,
                        &ControlServerMsg::Error {
                            code: "invalid_message".to_string(),
                            message: "binary control messages are not supported".to_string(),
                        },
                        &cancel,
                    )
                    .await
                    {
                        break;
                    }
                }
                Some(Ok(Message::Text(text))) => {
                    last_activity = Instant::now();
                    if text.len() > CONTROL_MAX_MSG_BYTES {
                        let _ = send_json(
                            &mut ws_tx,
                            &ControlServerMsg::Error {
                                code: "message_too_large".to_string(),
                                message: "control message exceeds 64 KiB limit".to_string(),
                            },
                            &cancel,
                        )
                        .await;
                        close_code_opt = Some((close_code::SIZE, "message too large"));
                        break;
                    }
                    let parsed: ControlClientMsg = match serde_json::from_str(&text) {
                        Ok(m) => m,
                        Err(_) => {
                            if !send_json(
                                &mut ws_tx,
                                &ControlServerMsg::Error {
                                    code: "invalid_message".to_string(),
                                    message: "malformed control message".to_string(),
                                },
                                &cancel,
                            )
                            .await
                            {
                                break;
                            }
                            continue;
                        }
                    };

                    let keep_open = handle_client_msg(
                        parsed,
                        conn_id,
                        &principal_id,
                        &mut owned_gen,
                        &bridge,
                        &mut ws_tx,
                        &cancel,
                    )
                    .await;
                    if !keep_open {
                        break;
                    }
                }
            },
            LoopEvent::StatusChanged(status_ev) => match status_ev {
                Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => {
                    let status = bridge.snapshot_status().await;
                    if let Some(my_gen) = owned_gen
                        && status.hid.owner_generation > my_gen
                    {
                        owned_gen = None;
                        if !send_json(
                            &mut ws_tx,
                            &ControlServerMsg::CaptureState {
                                owned: false,
                                owner_generation: status.hid.owner_generation,
                                reason: Some("superseded".to_string()),
                            },
                            &cancel,
                        )
                        .await
                        {
                            break;
                        }
                    }
                    if !send_json(
                        &mut ws_tx,
                        &ControlServerMsg::Status {
                            status: Box::new(status),
                        },
                        &cancel,
                    )
                    .await
                    {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            LoopEvent::CaptureEvent(cap_ev) => match cap_ev {
                Ok(event) => {
                    if !send_json(
                        &mut ws_tx,
                        &ControlServerMsg::CaptureEvent { event },
                        &cancel,
                    )
                    .await
                    {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let status = bridge.snapshot_status().await;
                    if !send_json(
                        &mut ws_tx,
                        &ControlServerMsg::Status {
                            status: Box::new(status),
                        },
                        &cancel,
                    )
                    .await
                    {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
        }
    }

    // Deterministic neutral-release guarantee on EVERY exit path.
    if let Some(owner_gen) = owned_gen.take() {
        let _ = bridge.release_for_owner(conn_id, owner_gen).await;
    }

    if let Some((code, reason)) = close_code_opt {
        let _ = tokio::time::timeout(
            Duration::from_millis(250),
            ws_tx.send(Message::Close(Some(CloseFrame {
                code,
                reason: reason.into(),
            }))),
        )
        .await;
    }
}

async fn handle_client_msg<S>(
    msg: ControlClientMsg,
    conn_id: u64,
    principal_id: &str,
    owned_gen: &mut Option<u64>,
    bridge: &Arc<dyn ControlBridge>,
    ws_tx: &mut S,
    cancel: &CancellationToken,
) -> bool
where
    S: SinkExt<Message> + Unpin,
{
    match msg {
        ControlClientMsg::AcquireCapture => {
            match bridge.acquire_capture(principal_id, conn_id).await {
                Ok(owner_gen) => {
                    *owned_gen = Some(owner_gen);
                    send_json(
                        ws_tx,
                        &ControlServerMsg::CaptureState {
                            owned: true,
                            owner_generation: owner_gen,
                            reason: None,
                        },
                        cancel,
                    )
                    .await
                }
                Err(e) => {
                    send_json(
                        ws_tx,
                        &ControlServerMsg::Error {
                            code: hardware_error_code(&e).to_string(),
                            message: e.to_string(),
                        },
                        cancel,
                    )
                    .await
                }
            }
        }
        ControlClientMsg::ReleaseAll => {
            if let Some(owner_gen) = owned_gen.take()
                && let Err(e) = bridge.release_for_owner(conn_id, owner_gen).await
            {
                let _ = send_json(
                    ws_tx,
                    &ControlServerMsg::Error {
                        code: hardware_error_code(&e).to_string(),
                        message: e.to_string(),
                    },
                    cancel,
                )
                .await;
            }
            let status = bridge.snapshot_status().await;
            send_json(
                ws_tx,
                &ControlServerMsg::CaptureState {
                    owned: false,
                    owner_generation: status.hid.owner_generation,
                    reason: Some("released".to_string()),
                },
                cancel,
            )
            .await
        }
        ControlClientMsg::Key {
            code,
            down,
            modifiers,
        } => {
            let Some(owner_gen) = *owned_gen else {
                return send_json(
                    ws_tx,
                    &ControlServerMsg::Error {
                        code: "not_captured".to_string(),
                        message: "capture ownership is not active".to_string(),
                    },
                    cancel,
                )
                .await;
            };
            if let Err(e) = bridge
                .send_key(conn_id, owner_gen, &code, down, modifiers)
                .await
            {
                if matches!(e, HardwareError::Conflict(_)) {
                    *owned_gen = None;
                }
                return send_json(
                    ws_tx,
                    &ControlServerMsg::Error {
                        code: hardware_error_code(&e).to_string(),
                        message: e.to_string(),
                    },
                    cancel,
                )
                .await;
            }
            true
        }
        ControlClientMsg::KeyCombo { keys } => {
            if let Err(e) = bridge
                .send_key_combo(principal_id, &keys, cancel.clone())
                .await
            {
                return send_json(
                    ws_tx,
                    &ControlServerMsg::Error {
                        code: hardware_error_code(&e).to_string(),
                        message: e.to_string(),
                    },
                    cancel,
                )
                .await;
            }
            true
        }
        ControlClientMsg::MouseAbs {
            x,
            y,
            buttons,
            wheel,
        } => {
            let Some(owner_gen) = *owned_gen else {
                return send_json(
                    ws_tx,
                    &ControlServerMsg::Error {
                        code: "not_captured".to_string(),
                        message: "capture ownership is not active".to_string(),
                    },
                    cancel,
                )
                .await;
            };
            if let Err(e) = bridge
                .send_mouse_abs(conn_id, owner_gen, x, y, buttons, wheel)
                .await
            {
                if matches!(e, HardwareError::Conflict(_)) {
                    *owned_gen = None;
                }
                return send_json(
                    ws_tx,
                    &ControlServerMsg::Error {
                        code: hardware_error_code(&e).to_string(),
                        message: e.to_string(),
                    },
                    cancel,
                )
                .await;
            }
            true
        }
        ControlClientMsg::MouseRel {
            dx,
            dy,
            buttons,
            wheel,
        } => {
            let Some(owner_gen) = *owned_gen else {
                return send_json(
                    ws_tx,
                    &ControlServerMsg::Error {
                        code: "not_captured".to_string(),
                        message: "capture ownership is not active".to_string(),
                    },
                    cancel,
                )
                .await;
            };
            if let Err(e) = bridge
                .send_mouse_rel(conn_id, owner_gen, dx, dy, buttons, wheel)
                .await
            {
                if matches!(e, HardwareError::Conflict(_)) {
                    *owned_gen = None;
                }
                return send_json(
                    ws_tx,
                    &ControlServerMsg::Error {
                        code: hardware_error_code(&e).to_string(),
                        message: e.to_string(),
                    },
                    cancel,
                )
                .await;
            }
            true
        }
        ControlClientMsg::Ping { seq } => {
            send_json(ws_tx, &ControlServerMsg::Pong { seq }, cancel).await
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use axum::Router;
    use axum::extract::WebSocketUpgrade;
    use axum::routing::get;
    use kvmkit_core::protocol::{
        HidStatus, MediaStatus, OsStatus, SwitchEvidence, SwitchState, VideoStatus,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    use super::*;
    use crate::transport::limiter::ConnectionLimiter;

    #[allow(dead_code)]
    struct RecordedKey {
        conn_id: u64,
        owner_gen: u64,
        code: String,
        down: bool,
        modifiers: u8,
    }

    struct FakeBridge {
        owner_gen: AtomicU64,
        fail_inputs_with_conflict: std::sync::atomic::AtomicBool,
        releases: Mutex<Vec<(u64, u64)>>,
        keys: Mutex<Vec<RecordedKey>>,
        status_tx: broadcast::Sender<()>,
        events_tx: broadcast::Sender<CaptureEvent>,
    }

    impl FakeBridge {
        fn new() -> Arc<Self> {
            let (status_tx, _) = broadcast::channel(16);
            let (events_tx, _) = broadcast::channel(16);
            Arc::new(Self {
                owner_gen: AtomicU64::new(0),
                fail_inputs_with_conflict: std::sync::atomic::AtomicBool::new(false),
                releases: Mutex::new(Vec::new()),
                keys: Mutex::new(Vec::new()),
                status_tx,
                events_tx,
            })
        }
    }

    #[async_trait]
    impl ControlBridge for FakeBridge {
        async fn snapshot_status(&self) -> SystemStatus {
            SystemStatus {
                appliance_name: "test-kvm".to_string(),
                board_id: "mock".to_string(),
                video: VideoStatus {
                    signal: true,
                    width: 640,
                    height: 360,
                    fps: 60,
                    bitrate_kbps: 4000,
                    bitrate_cap_kbps: 0,
                    max_fps: 60,
                    edid_mode: "auto".to_string(),
                },
                switch: SwitchState {
                    configured: false,
                    has_readback: false,
                    last_requested_port: None,
                    last_requested_name: None,
                    pending_port: None,
                    evidence: SwitchEvidence::Idle,
                    detail: String::new(),
                },
                hid: HidStatus {
                    udc_state: "mock".to_string(),
                    pending_neutral: false,
                    held_modifiers: Vec::new(),
                    active_job: None,
                    owner_generation: self.owner_gen.load(Ordering::Relaxed),
                    write_stalls_total: 0,
                },
                media: MediaStatus {
                    enabled: true,
                    attached_image: None,
                    read_only: true,
                    usb_class: "00/00/00".to_string(),
                    free_bytes: 0,
                    min_free_bytes: 0,
                    upload_in_progress: false,
                    images: Vec::new(),
                },
                os: OsStatus {
                    kvmkit_version: None,
                    image_id: None,
                    nixos_build_id: None,
                    build_id: "test".to_string(),
                    kernel_release: "test".to_string(),
                    active_slot: "a".to_string(),
                    committed: true,
                    dm_verity: "mock".to_string(),
                    soc_temp_mc: None,
                    mem_used_mib: 0,
                    mem_total_mib: 0,
                    tls_expiry_rfc3339: None,
                },
                viewers_direct: 0,
                viewers_webrtc: 0,
                audit_log: Vec::new(),
            }
        }

        async fn acquire_capture(
            &self,
            _principal_id: &str,
            _conn_id: u64,
        ) -> Result<u64, HardwareError> {
            Ok(self.owner_gen.fetch_add(1, Ordering::Relaxed) + 1)
        }

        async fn release_for_owner(
            &self,
            conn_id: u64,
            owner_gen: u64,
        ) -> Result<(), HardwareError> {
            self.owner_gen.fetch_add(1, Ordering::Relaxed);
            self.releases.lock().unwrap().push((conn_id, owner_gen));
            Ok(())
        }

        async fn send_key(
            &self,
            conn_id: u64,
            owner_gen: u64,
            code: &str,
            down: bool,
            modifiers: u8,
        ) -> Result<(), HardwareError> {
            if self.fail_inputs_with_conflict.load(Ordering::Relaxed) {
                return Err(HardwareError::Conflict("capture lease expired".to_string()));
            }
            self.keys.lock().unwrap().push(RecordedKey {
                conn_id,
                owner_gen,
                code: code.to_string(),
                down,
                modifiers,
            });
            Ok(())
        }

        async fn send_key_combo(
            &self,
            _principal_id: &str,
            _keys: &[String],
            cancel: CancellationToken,
        ) -> Result<(), HardwareError> {
            if cancel.is_cancelled() {
                return Err(HardwareError::Conflict("principal revoked".to_string()));
            }
            Ok(())
        }

        async fn send_mouse_abs(
            &self,
            _conn_id: u64,
            _owner_gen: u64,
            _x: u16,
            _y: u16,
            _buttons: u8,
            _wheel: i8,
        ) -> Result<(), HardwareError> {
            if self.fail_inputs_with_conflict.load(Ordering::Relaxed) {
                return Err(HardwareError::Conflict("capture lease expired".to_string()));
            }
            Ok(())
        }

        async fn send_mouse_rel(
            &self,
            _conn_id: u64,
            _owner_gen: u64,
            _dx: i8,
            _dy: i8,
            _buttons: u8,
            _wheel: i8,
        ) -> Result<(), HardwareError> {
            if self.fail_inputs_with_conflict.load(Ordering::Relaxed) {
                return Err(HardwareError::Conflict("capture lease expired".to_string()));
            }
            Ok(())
        }

        fn subscribe_status_changes(&self) -> broadcast::Receiver<()> {
            self.status_tx.subscribe()
        }

        fn subscribe_capture_events(&self) -> broadcast::Receiver<CaptureEvent> {
            self.events_tx.subscribe()
        }
    }

    async fn ws_connect(addr: std::net::SocketAddr) -> TcpStream {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "GET /ws HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        while !buf.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).await.unwrap();
            buf.push(byte[0]);
        }
        let header = String::from_utf8_lossy(&buf);
        assert!(
            header.starts_with("HTTP/1.1 101"),
            "unexpected response: {header}"
        );
        stream
    }

    async fn ws_send_text(stream: &mut TcpStream, text: &str) {
        let payload = text.as_bytes();
        let mask = [0x12u8, 0x34, 0x56, 0x78];
        let mut frame = vec![0x81u8]; // FIN + text
        if payload.len() < 126 {
            frame.push(0x80 | (payload.len() as u8));
        } else if payload.len() <= u16::MAX as usize {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, &b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i % 4]);
        }
        stream.write_all(&frame).await.unwrap();
    }

    async fn ws_read_text(stream: &mut TcpStream) -> Option<String> {
        let mut hdr = [0u8; 2];
        if stream.read_exact(&mut hdr).await.is_err() {
            return None;
        }
        let opcode = hdr[0] & 0x0F;
        let len_code = hdr[1] & 0x7F;
        let len = match len_code {
            0..=125 => usize::from(len_code),
            126 => {
                let mut ext = [0u8; 2];
                stream.read_exact(&mut ext).await.ok()?;
                usize::from(u16::from_be_bytes(ext))
            }
            _ => {
                let mut ext = [0u8; 8];
                stream.read_exact(&mut ext).await.ok()?;
                u64::from_be_bytes(ext) as usize
            }
        };
        let mut payload = vec![0u8; len];
        stream.read_exact(&mut payload).await.ok()?;
        if opcode == 0x01 {
            String::from_utf8(payload).ok()
        } else {
            None
        }
    }

    #[tokio::test]
    async fn control_ws_acquires_handles_input_and_releases_on_cancel() {
        let bridge = FakeBridge::new();
        let limiter = ConnectionLimiter::new();
        let cancel = CancellationToken::new();

        let b = Arc::clone(&bridge);
        let l = Arc::clone(&limiter);
        let c = cancel.child_token();

        let app = Router::new().route(
            "/ws",
            get(move |ws: WebSocketUpgrade| {
                let b = Arc::clone(&b);
                let l = Arc::clone(&l);
                let c = c.child_token();
                async move {
                    let permit = l.try_acquire_control("session:ctrl").unwrap();
                    ws.on_upgrade(move |socket| {
                        serve_control_ws(socket, permit, "session:ctrl".to_string(), c, b)
                    })
                }
            }),
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let mut client = ws_connect(addr).await;

        // 1. Expect Hello.
        let hello_raw = tokio::time::timeout(Duration::from_secs(2), ws_read_text(&mut client))
            .await
            .unwrap()
            .unwrap();
        let hello: ControlServerMsg = serde_json::from_str(&hello_raw).unwrap();
        let conn_id = match hello {
            ControlServerMsg::Hello { conn_id, .. } => conn_id,
            other => panic!("expected Hello, got {other:?}"),
        };
        assert_eq!(limiter.active_control(), 1);

        // 2. Acquire capture, send a key, then cancel principal -> deterministic release_for_owner!
        ws_send_text(
            &mut client,
            &serde_json::to_string(&ControlClientMsg::AcquireCapture).unwrap(),
        )
        .await;
        let state_raw = tokio::time::timeout(Duration::from_secs(2), ws_read_text(&mut client))
            .await
            .unwrap()
            .unwrap();
        let owner_gen = match serde_json::from_str::<ControlServerMsg>(&state_raw).unwrap() {
            ControlServerMsg::CaptureState {
                owned: true,
                owner_generation,
                ..
            } => owner_generation,
            other => panic!("expected CaptureState(owned=true), got {other:?}"),
        };

        ws_send_text(
            &mut client,
            &serde_json::to_string(&ControlClientMsg::Key {
                code: "KeyA".to_string(),
                down: true,
                modifiers: 0,
            })
            .unwrap(),
        )
        .await;

        ws_send_text(
            &mut client,
            &serde_json::to_string(&ControlClientMsg::Ping { seq: 42 }).unwrap(),
        )
        .await;
        let pong_raw = tokio::time::timeout(Duration::from_secs(2), ws_read_text(&mut client))
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            serde_json::from_str::<ControlServerMsg>(&pong_raw).unwrap(),
            ControlServerMsg::Pong { seq: 42 }
        ));
        assert_eq!(bridge.keys.lock().unwrap().len(), 1);

        // Cancel principal -> must release owner_gen and free connection permit.
        cancel.cancel();
        let deadline = Instant::now() + Duration::from_secs(2);
        while limiter.active_control() != 0 {
            assert!(Instant::now() < deadline, "control permit not released");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(*bridge.releases.lock().unwrap(), vec![(conn_id, owner_gen)]);

        server.abort();
    }

    #[tokio::test]
    async fn conflict_error_clears_owned_gen_and_release_all_works_when_uncaptured() {
        let bridge = FakeBridge::new();
        let limiter = ConnectionLimiter::new();
        let cancel = CancellationToken::new();

        let b = Arc::clone(&bridge);
        let l = Arc::clone(&limiter);
        let c = cancel.child_token();

        let app = Router::new().route(
            "/ws",
            get(move |ws: WebSocketUpgrade| {
                let b = Arc::clone(&b);
                let l = Arc::clone(&l);
                let c = c.child_token();
                async move {
                    let permit = l.try_acquire_control("session:conflict").unwrap();
                    ws.on_upgrade(move |socket| {
                        serve_control_ws(socket, permit, "session:conflict".to_string(), c, b)
                    })
                }
            }),
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let mut client = ws_connect(addr).await;
        let _hello = tokio::time::timeout(Duration::from_secs(2), ws_read_text(&mut client))
            .await
            .unwrap()
            .unwrap();

        // ReleaseAll while uncaptured still returns CaptureState { owned: false, reason: "released" }.
        ws_send_text(
            &mut client,
            &serde_json::to_string(&ControlClientMsg::ReleaseAll).unwrap(),
        )
        .await;
        let rel_raw = tokio::time::timeout(Duration::from_secs(2), ws_read_text(&mut client))
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            serde_json::from_str::<ControlServerMsg>(&rel_raw).unwrap(),
            ControlServerMsg::CaptureState {
                owned: false,
                reason: Some(ref r),
                ..
            } if r == "released"
        ));

        // Acquire capture, then simulate superseded lease (Conflict) on mouse input.
        ws_send_text(
            &mut client,
            &serde_json::to_string(&ControlClientMsg::AcquireCapture).unwrap(),
        )
        .await;
        let _cap = tokio::time::timeout(Duration::from_secs(2), ws_read_text(&mut client))
            .await
            .unwrap()
            .unwrap();

        bridge
            .fail_inputs_with_conflict
            .store(true, Ordering::Relaxed);
        ws_send_text(
            &mut client,
            &serde_json::to_string(&ControlClientMsg::MouseRel {
                dx: 5,
                dy: -3,
                buttons: 0,
                wheel: 0,
            })
            .unwrap(),
        )
        .await;
        let err1 = tokio::time::timeout(Duration::from_secs(2), ws_read_text(&mut client))
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            serde_json::from_str::<ControlServerMsg>(&err1).unwrap(),
            ControlServerMsg::Error { ref code, .. } if code == "conflict"
        ));

        // Next input must immediately return `not_captured` because `owned_gen` was cleared.
        ws_send_text(
            &mut client,
            &serde_json::to_string(&ControlClientMsg::Key {
                code: "KeyB".to_string(),
                down: true,
                modifiers: 0,
            })
            .unwrap(),
        )
        .await;
        let err2 = tokio::time::timeout(Duration::from_secs(2), ws_read_text(&mut client))
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            serde_json::from_str::<ControlServerMsg>(&err2).unwrap(),
            ControlServerMsg::Error { ref code, .. } if code == "not_captured"
        ));

        // Cancelling after Conflict must NOT call release_for_owner on the expired lease.
        cancel.cancel();
        let deadline = Instant::now() + Duration::from_secs(2);
        while limiter.active_control() != 0 {
            assert!(Instant::now() < deadline, "control permit not released");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(bridge.releases.lock().unwrap().is_empty());

        server.abort();
    }
}

//! Authenticated HTTP REST, WebSocket, and WebRTC API surface for `kvmkitd`.
//!
//! Enforces strict CSP, canonical origin (HTTP/1.1 `Host` and HTTP/2 `:authority`)
//! and uniform CSRF checks, Bearer-over-cookie precedence, scoped authorization,
//! revocation-linked cancellation, and secret-free audit logging per
//! `docs/design/security-architecture.md`.

pub mod webui;

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Query, State, WebSocketUpgrade};
use axum::http::header::{
    AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, COOKIE, HOST, ORIGIN, SET_COOKIE,
};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use base64::Engine as _;
use kvmkit_core::config::{DaemonConfig, SwitchKind};
use kvmkit_core::ipc_protocol::{IpcPayload, IpcRequest, IpcResponse};
use kvmkit_core::protocol::{
    AuditEntry, AuthScope, Capabilities, CaptureEvent, OsStatus, SystemStatus,
};
use kvmkit_core::traits::{AudioSource, CaptureSource, Clock, HardwareError};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::auth::{AuthError, AuthIdentity, AuthManager};
use crate::hid::HidEngine;
use crate::ipc::IpcHandler;
use crate::media::MediaManager;
use crate::metrics::{MetricsSnapshot, OsSlot};
use crate::switch::SwitchCoordinator;
use crate::tls::TlsManager;
use crate::transport::{
    ConnectionLimiter, ControlBridge, WebRtcError, WebRtcManager, serve_control_ws, serve_video_ws,
};

pub const SESSION_COOKIE_NAME: &str = "kvmkit_session";
pub const CSRF_HEADER_NAME: &str = "x-kvmkit-request";
const KVMKIT_VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_AUDIT_ENTRIES: usize = 50;
const MAX_JSON_BODY_BYTES: usize = 128 * 1024;
const MAX_PASTE_DELAY_MS: u64 = 10_000;

/// Strict zero-external-origin Content Security Policy.
pub const STRICT_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' blob: data:; connect-src 'self'; worker-src 'self'; media-src 'self' blob:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; object-src 'none'";

/// Shared runtime state backing the HTTP API, WebSockets, WebRTC, IPC, and `/metrics`.
pub struct AppState {
    pub config: DaemonConfig,
    pub clock: Arc<dyn Clock>,
    pub shutdown: CancellationToken,
    pub auth: Arc<AuthManager>,
    pub tls: Option<Arc<TlsManager>>,
    pub capture: Arc<dyn CaptureSource>,
    pub audio: Arc<dyn AudioSource>,
    pub hid: Arc<HidEngine>,
    pub switch: Arc<SwitchCoordinator>,
    pub media: Arc<MediaManager>,
    pub limiter: Arc<ConnectionLimiter>,
    pub webrtc: Arc<WebRtcManager>,
    pub status_tx: broadcast::Sender<()>,
    audit_log: Mutex<VecDeque<AuditEntry>>,
}

fn spawn_status_forwarder<T: Clone + Send + 'static>(
    mut rx: broadcast::Receiver<T>,
    status_tx: broadcast::Sender<()>,
    shutdown: CancellationToken,
) {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => break,
                res = rx.recv() => match res {
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {
                        let _ = status_tx.send(());
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                },
            }
        }
    });
}

impl AppState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: DaemonConfig,
        clock: Arc<dyn Clock>,
        shutdown: CancellationToken,
        auth: Arc<AuthManager>,
        tls: Option<Arc<TlsManager>>,
        capture: Arc<dyn CaptureSource>,
        audio: Arc<dyn AudioSource>,
        hid: Arc<HidEngine>,
        switch: Arc<SwitchCoordinator>,
        media: Arc<MediaManager>,
        limiter: Arc<ConnectionLimiter>,
        webrtc: Arc<WebRtcManager>,
    ) -> Arc<Self> {
        let (status_tx, _) = broadcast::channel(64);
        let state = Arc::new(Self {
            config,
            clock,
            shutdown: shutdown.clone(),
            auth,
            tls,
            capture,
            audio,
            hid,
            switch,
            media,
            limiter,
            webrtc,
            status_tx,
            audit_log: Mutex::new(VecDeque::with_capacity(MAX_AUDIT_ENTRIES)),
        });

        spawn_status_forwarder(
            state.hid.subscribe_changes(),
            state.status_tx.clone(),
            shutdown.clone(),
        );
        spawn_status_forwarder(
            state.switch.subscribe_changes(),
            state.status_tx.clone(),
            shutdown.clone(),
        );
        spawn_status_forwarder(
            state.capture.subscribe_events(),
            state.status_tx.clone(),
            shutdown.clone(),
        );

        // Push fresh status immediately whenever WebRTC viewers connect, disconnect, or time out.
        {
            let tx = state.status_tx.clone();
            state.webrtc.set_on_peer_change(Arc::new(move || {
                let _ = tx.send(());
            }));
        }

        // Enforce unified principal revocation -> HID neutral release; fail closed on broadcast lag.
        {
            let hid = Arc::clone(&state.hid);
            let auth = Arc::clone(&state.auth);
            let mut rx = state.auth.subscribe_revocations();
            let rev_shutdown = shutdown;
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        _ = rev_shutdown.cancelled() => {
                            auth.cancel_all();
                            break;
                        }
                        res = rx.recv() => match res {
                            Ok(principal) => {
                                let _ = hid.release_for_principal(&principal.to_string()).await;
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => {
                                let _ = hid.release_all().await;
                            }
                            Err(broadcast::error::RecvError::Closed) => break,
                        },
                    }
                }
            });
        }

        state.record_audit("Daemon started");
        state
    }

    /// Append a strictly non-secret event to the bounded audit ring buffer.
    pub fn record_audit(&self, event: impl Into<String>) {
        let now_secs = self
            .clock
            .now_system()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let timestamp_rfc3339 = OffsetDateTime::from_unix_timestamp(now_secs)
            .ok()
            .and_then(|t| t.format(&Rfc3339).ok())
            .unwrap_or_else(|| "1970-01-01T00:00:00Z".to_string());
        let mut guard = self.audit_log.lock().expect("audit log lock poisoned");
        if guard.len() >= MAX_AUDIT_ENTRIES {
            guard.pop_back();
        }
        guard.push_front(AuditEntry {
            timestamp_rfc3339,
            event: event.into(),
        });
        let _ = self.status_tx.send(());
    }

    pub fn capabilities(&self) -> Capabilities {
        Capabilities {
            appliance_name: self.config.appliance_name.clone(),
            board_id: self.config.board_id.clone(),
            transports: vec!["direct".to_string(), "webrtc".to_string()],
            has_audio: self.audio.has_audio(),
            has_virtual_media: self.config.media.enabled,
            media_read_only: true,
            has_edid: self.capture.has_edid(),
            has_atx: false,
            has_usb_reconnect: self.hid.has_usb_reconnect(),
            switch_ports: if self.config.switch.kind == SwitchKind::HidHotkey {
                self.config.switch.ports.clone()
            } else {
                Vec::new()
            },
            switch_has_readback: false,
            mock_mode: self.config.mock_mode,
        }
    }

    pub async fn system_status(&self) -> SystemStatus {
        let media = self.media.list_status().await;
        let audit_log = self
            .audit_log
            .lock()
            .expect("audit log lock poisoned")
            .iter()
            .cloned()
            .collect();
        SystemStatus {
            appliance_name: self.config.appliance_name.clone(),
            board_id: self.config.board_id.clone(),
            video: self.capture.status(),
            switch: self.switch.state(),
            hid: self.hid.status(),
            media,
            os: self.read_os_status().await,
            viewers_direct: self.limiter.viewers_direct(),
            viewers_webrtc: self.limiter.viewers_webrtc(),
            audit_log,
        }
    }

    pub async fn metrics_snapshot(&self) -> MetricsSnapshot {
        let video = self.capture.status();
        let hid = self.hid.status();
        let os = self.read_os_status().await;
        let os_slot = match os.active_slot.as_str() {
            "A" => Some(OsSlot::A),
            "B" => Some(OsSlot::B),
            _ => None,
        };
        let now_unix = self
            .clock
            .now_system()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let tls_remaining_secs = self
            .tls
            .as_ref()
            .and_then(|t| t.cert_expiry_unix())
            .map(|exp| (exp - now_unix).max(0))
            .unwrap_or(0);
        MetricsSnapshot {
            hdmi_signal: video.signal,
            hdmi_width: video.width,
            hdmi_height: video.height,
            hdmi_fps: video.fps,
            viewers_direct: self.limiter.viewers_direct(),
            viewers_webrtc: self.limiter.viewers_webrtc(),
            usb_udc_configured: hid.udc_state == "configured" || hid.udc_state == "mock",
            hid_write_stalls_total: hid.write_stalls_total,
            os_slot,
            os_committed: os.committed,
            verity_errors_total: u64::from(os.dm_verity == "corrupted"),
            tls_cert_expiry_seconds: tls_remaining_secs,
            host_mem_used_bytes: os.mem_used_mib * 1024 * 1024,
            host_mem_total_bytes: os.mem_total_mib * 1024 * 1024,
            host_soc_temp_celsius: os
                .soc_temp_mc
                .map(|mc| f64::from(mc) / 1000.0)
                .unwrap_or(0.0),
        }
    }

    async fn read_os_status(&self) -> OsStatus {
        let boot_state_dir = self.config.boot_state_dir.clone();
        let mock_mode = self.config.mock_mode;
        let tls_expiry_rfc3339 = self.tls.as_ref().and_then(|t| t.cert_expiry_rfc3339());
        let tls_fallback = tls_expiry_rfc3339.clone();

        tokio::task::spawn_blocking(move || {
            read_os_status_blocking(&boot_state_dir, mock_mode, tls_expiry_rfc3339)
        })
        .await
        .unwrap_or_else(|_| OsStatus {
            kvmkit_version: Some(KVMKIT_VERSION.to_owned()),
            image_id: None,
            nixos_build_id: None,
            build_id: KVMKIT_VERSION.to_owned(),
            kernel_release: if mock_mode {
                "mock".to_string()
            } else {
                "unknown".to_string()
            },
            active_slot: if mock_mode {
                "A".to_string()
            } else {
                "unknown".to_string()
            },
            committed: mock_mode,
            dm_verity: if mock_mode {
                "mock".to_string()
            } else {
                "unverified".to_string()
            },
            soc_temp_mc: None,
            mem_used_mib: 0,
            mem_total_mib: 0,
            tls_expiry_rfc3339: tls_fallback,
        })
    }

    fn listener_scheme(&self) -> &'static str {
        if self.config.insecure_http {
            "http"
        } else {
            "https"
        }
    }
}

fn read_os_status_blocking(
    boot_state_dir: &std::path::Path,
    mock_mode: bool,
    tls_expiry_rfc3339: Option<String>,
) -> OsStatus {
    let active_slot = std::fs::read_to_string(boot_state_dir.join("active-slot"))
        .ok()
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| s == "A" || s == "B")
        .unwrap_or_else(|| {
            if mock_mode {
                "A".to_string()
            } else {
                "unknown".to_string()
            }
        });

    let committed = std::fs::read_to_string(boot_state_dir.join("committed"))
        .ok()
        .map(|s| matches!(s.trim(), "1" | "true" | "yes"))
        .unwrap_or(mock_mode);

    let verity_active = boot_state_dir.join("verity-roothash").is_file();

    let (mem_used_mib, mem_total_mib) =
        read_meminfo_mib().unwrap_or(if mock_mode { (184, 987) } else { (0, 0) });
    let soc_temp_mc = read_soc_temp_mc().or(if mock_mode { Some(48_200) } else { None });
    let os_release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let (build_id, nixos_build_id) = os_build_ids(&os_release);
    let kernel_release = std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|s| s.trim().to_owned())
        .unwrap_or_else(|_| if mock_mode { "mock" } else { "unknown" }.to_owned());

    OsStatus {
        kvmkit_version: Some(KVMKIT_VERSION.to_owned()),
        image_id: read_image_id(boot_state_dir),
        nixos_build_id: nixos_build_id.map(str::to_owned),
        build_id: build_id.to_owned(),
        kernel_release,
        active_slot,
        committed,
        dm_verity: if verity_active {
            "verified".to_string()
        } else if mock_mode {
            "mock".to_string()
        } else {
            "unverified".to_string()
        },
        soc_temp_mc,
        mem_used_mib,
        mem_total_mib,
        tls_expiry_rfc3339,
    }
}

fn read_meminfo_mib() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let mut total_kib = None;
    let mut avail_kib = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kib = rest.split_whitespace().next()?.parse::<u64>().ok();
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kib = rest.split_whitespace().next()?.parse::<u64>().ok();
        }
    }
    let total = total_kib?;
    let avail = avail_kib.unwrap_or(0).min(total);
    Some(((total - avail) / 1024, total / 1024))
}

fn read_soc_temp_mc() -> Option<i32> {
    std::fs::read_to_string("/sys/class/thermal/thermal_zone0/temp")
        .ok()?
        .trim()
        .parse::<i32>()
        .ok()
}

fn os_build_ids(release: &str) -> (&str, Option<&str>) {
    let field = |prefix: &str| {
        release
            .lines()
            .find_map(|line| line.strip_prefix(prefix))
            .map(|s| s.trim_matches('"'))
            .filter(|s| !s.is_empty())
    };
    let build = field("BUILD_ID=");
    let legacy = build
        .or_else(|| field("VERSION_ID="))
        .unwrap_or(KVMKIT_VERSION);
    (legacy, build.filter(|_| field("ID=") == Some("nixos")))
}

fn read_image_id(boot_state_dir: &std::path::Path) -> Option<String> {
    let digest = |name: &str| {
        let raw = std::fs::read_to_string(boot_state_dir.join(name)).ok()?;
        let hex = raw.strip_suffix('\n').unwrap_or(&raw);
        (hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
            .then(|| hex.to_owned())
    };
    let fingerprint = digest("boot-fingerprint")?;
    // Without a FIT kernel and DTB the initramfs writes the root hash to both files.
    (fingerprint != digest("verity-roothash")?).then_some(fingerprint)
}

#[cfg(test)]
mod identity_tests;

#[async_trait]
impl ControlBridge for AppState {
    async fn snapshot_status(&self) -> SystemStatus {
        self.system_status().await
    }

    async fn acquire_capture(
        &self,
        principal_id: &str,
        conn_id: u64,
    ) -> Result<u64, HardwareError> {
        self.hid.acquire_capture(principal_id, conn_id).await
    }

    async fn release_for_owner(&self, conn_id: u64, owner_gen: u64) -> Result<(), HardwareError> {
        self.hid.release_for_owner(conn_id, owner_gen).await
    }

    async fn send_key(
        &self,
        conn_id: u64,
        owner_gen: u64,
        code: &str,
        down: bool,
        modifiers: u8,
    ) -> Result<(), HardwareError> {
        self.hid
            .send_key_event(conn_id, owner_gen, code, down, modifiers)
            .await
    }

    async fn send_key_combo(
        &self,
        principal_id: &str,
        keys: &[String],
        cancel: CancellationToken,
    ) -> Result<(), HardwareError> {
        self.hid
            .send_key_combo_with_cancel(principal_id, keys, cancel)
            .await
    }

    async fn send_mouse_abs(
        &self,
        conn_id: u64,
        owner_gen: u64,
        x: u16,
        y: u16,
        buttons: u8,
        wheel: i8,
    ) -> Result<(), HardwareError> {
        self.hid
            .send_mouse_abs(conn_id, owner_gen, x, y, buttons, wheel)
            .await
    }

    async fn send_mouse_rel(
        &self,
        conn_id: u64,
        owner_gen: u64,
        dx: i8,
        dy: i8,
        buttons: u8,
        wheel: i8,
    ) -> Result<(), HardwareError> {
        self.hid
            .send_mouse_rel(conn_id, owner_gen, dx, dy, buttons, wheel)
            .await
    }

    fn subscribe_status_changes(&self) -> broadcast::Receiver<()> {
        self.status_tx.subscribe()
    }

    fn subscribe_capture_events(&self) -> broadcast::Receiver<CaptureEvent> {
        self.capture.subscribe_events()
    }
}

#[async_trait]
impl IpcHandler for AppState {
    async fn handle(&self, req: IpcRequest) -> IpcResponse {
        match req {
            IpcRequest::Status => IpcResponse::Ok {
                message: None,
                data: Some(IpcPayload::SystemStatus(Box::new(
                    self.system_status().await,
                ))),
            },
            IpcRequest::Switch { port } => match self
                .switch
                .request_port_with_cancel(port, "ipc:root", self.shutdown.clone())
                .await
            {
                Ok(st) => {
                    self.record_audit(format!("CLI switch requested · port {port}"));
                    IpcResponse::Ok {
                        message: Some(st.detail.clone()),
                        data: Some(IpcPayload::SwitchState(st)),
                    }
                }
                Err(e) => ipc_hw_err(e),
            },
            IpcRequest::TypeText { text, delay_ms } => {
                let char_count = text.chars().count();
                match self
                    .hid
                    .start_paste_with_cancel("ipc:root", text, delay_ms, self.shutdown.clone())
                    .await
                {
                    Ok(()) => {
                        self.record_audit(format!(
                            "CLI paste started · {char_count} chars · {delay_ms} ms"
                        ));
                        IpcResponse::Ok {
                            message: Some(format!("Paste started ({char_count} chars)")),
                            data: None,
                        }
                    }
                    Err(e) => ipc_hw_err(e),
                }
            }
            IpcRequest::HoldKey { key, duration_secs } => match self
                .hid
                .start_bios_hold_with_cancel(
                    "ipc:root",
                    key.clone(),
                    duration_secs,
                    self.shutdown.clone(),
                )
                .await
            {
                Ok(()) => {
                    self.record_audit(format!("CLI BIOS hold started · {key} · {duration_secs}s"));
                    IpcResponse::Ok {
                        message: Some(format!("Holding {key} for {duration_secs}s")),
                        data: None,
                    }
                }
                Err(e) => ipc_hw_err(e),
            },
            IpcRequest::CancelJob => {
                self.switch.cancel_active();
                match self.hid.cancel_job().await {
                    Ok(()) => {
                        self.record_audit("CLI cancelled active HID job");
                        IpcResponse::Ok {
                            message: Some("Job cancelled".to_string()),
                            data: None,
                        }
                    }
                    Err(e) => ipc_hw_err(e),
                }
            }
            IpcRequest::ReleaseAll => match self.hid.release_all().await {
                Ok(()) => {
                    self.record_audit("CLI released all HID keys");
                    IpcResponse::Ok {
                        message: Some("All keys released".to_string()),
                        data: None,
                    }
                }
                Err(e) => ipc_hw_err(e),
            },
            IpcRequest::SnapshotPng => match self.capture.snapshot_png().await {
                Ok(png) => IpcResponse::Ok {
                    message: None,
                    data: Some(IpcPayload::SnapshotBase64 {
                        png_base64: base64::engine::general_purpose::STANDARD.encode(png),
                    }),
                },
                Err(e) => ipc_hw_err(e),
            },
            IpcRequest::MediaList => IpcResponse::Ok {
                message: None,
                data: Some(IpcPayload::MediaStatus(self.media.list_status().await)),
            },
            IpcRequest::MediaAttach { name } => match self.media.attach(&name).await {
                Ok(st) => {
                    self.record_audit(format!("CLI attached media · {name} (ro)"));
                    IpcResponse::Ok {
                        message: Some(format!("Attached {name} read-only")),
                        data: Some(IpcPayload::MediaStatus(st)),
                    }
                }
                Err(e) => ipc_hw_err(e),
            },
            IpcRequest::MediaDetach => match self.media.detach().await {
                Ok(st) => {
                    self.record_audit("CLI detached virtual media");
                    IpcResponse::Ok {
                        message: Some("Media detached".to_string()),
                        data: Some(IpcPayload::MediaStatus(st)),
                    }
                }
                Err(e) => ipc_hw_err(e),
            },
            IpcRequest::UsbReconnect => match self.media.reconnect_usb().await {
                Ok(()) => {
                    self.record_audit("CLI re-enumerated USB gadget");
                    let _ = self.status_tx.send(());
                    IpcResponse::Ok {
                        message: Some("USB re-enumerated".to_string()),
                        data: None,
                    }
                }
                Err(e) => {
                    let _ = self.status_tx.send(());
                    ipc_hw_err(e)
                }
            },
            IpcRequest::AuthReload {
                revoke_all_sessions,
                revoke_token_id,
            } => match self
                .auth
                .reload_from_disk(revoke_all_sessions, revoke_token_id.as_deref())
            {
                Ok(()) => {
                    self.record_audit("CLI reloaded authentication credentials");
                    IpcResponse::Ok {
                        message: Some("Credentials reloaded".to_string()),
                        data: None,
                    }
                }
                Err(e) => IpcResponse::Error {
                    code: "auth_reload_failed".to_string(),
                    message: e.to_string(),
                },
            },
            IpcRequest::AuthRevokeSessions => {
                self.auth.revoke_all_sessions();
                self.record_audit("CLI revoked all active sessions");
                IpcResponse::Ok {
                    message: Some("All sessions revoked".to_string()),
                    data: None,
                }
            }
        }
    }
}

fn ipc_hw_err(err: HardwareError) -> IpcResponse {
    let code = match &err {
        HardwareError::NoSignal => "no_hdmi_signal",
        HardwareError::Conflict(_) => "conflict",
        HardwareError::InvalidArgument(_) => "invalid_argument",
        HardwareError::Unsupported(_) => "unsupported",
        HardwareError::PendingNeutral => "pending_neutral",
        HardwareError::HidTimeout => "hid_timeout",
        HardwareError::HidDisconnected => "hid_disconnected",
        HardwareError::Io(_) => "io_error",
    };
    IpcResponse::Error {
        code: code.to_string(),
        message: err.to_string(),
    }
}

/// Build the complete Axum router with security headers and route handlers.
pub fn build_router(state: Arc<AppState>) -> Router {
    let upload_route = Router::new()
        .route("/api/media/upload", post(handle_media_upload))
        .layer(DefaultBodyLimit::disable());

    let api_routes = Router::new()
        .route("/api/auth/session", get(handle_auth_session))
        .route("/api/auth/login", post(handle_auth_login))
        .route("/api/auth/logout", post(handle_auth_logout))
        .route("/api/capabilities", get(handle_capabilities))
        .route("/api/status", get(handle_status))
        .route("/api/snapshot", get(handle_snapshot))
        .route("/api/switch/{port}", post(handle_switch_port))
        .route("/api/hid/release", post(handle_hid_release))
        .route("/api/hid/key", post(handle_hid_key))
        .route("/api/hid/paste", post(handle_hid_paste))
        .route("/api/hid/hold", post(handle_hid_hold))
        .route("/api/hid/job", delete(handle_hid_cancel_job))
        .route("/api/video/idr", post(handle_video_idr))
        .route("/api/video/config", patch(handle_video_config))
        .route("/api/display/edid", post(handle_display_edid))
        .route("/api/display/simulate-signal", post(handle_simulate_signal))
        .route("/api/usb/reconnect", post(handle_usb_reconnect))
        .route("/api/media", get(handle_media_list))
        .route("/api/media/attach", post(handle_media_attach))
        .route("/api/media/detach", post(handle_media_detach))
        .route("/api/media/{name}", delete(handle_media_delete))
        .route("/api/webrtc/offer", post(handle_webrtc_offer))
        .route("/api/ws/video", get(handle_ws_video))
        .route("/api/ws/control", get(handle_ws_control))
        .layer(DefaultBodyLimit::max(MAX_JSON_BODY_BYTES));

    Router::new()
        .merge(upload_route)
        .merge(api_routes)
        .fallback(webui::serve_embedded_ui)
        .layer(middleware::from_fn(security_headers_middleware))
        .with_state(state)
}

async fn security_headers_middleware(req: Request<Body>, next: Next) -> Response {
    let is_api = req.uri().path().starts_with("/api/");
    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();
    headers.insert(
        HeaderName::from_static("content-security-policy"),
        HeaderValue::from_static(STRICT_CSP),
    );
    headers.insert(
        HeaderName::from_static("x-frame-options"),
        HeaderValue::from_static("DENY"),
    );
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        HeaderName::from_static("cross-origin-opener-policy"),
        HeaderValue::from_static("same-origin"),
    );
    if is_api {
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    resp
}

#[derive(Debug, Serialize)]
struct ApiErrorBody {
    code: &'static str,
    message: String,
}

fn json_error(status: StatusCode, code: &'static str, message: impl Into<String>) -> Response {
    (
        status,
        Json(ApiErrorBody {
            code,
            message: message.into(),
        }),
    )
        .into_response()
}

fn map_auth_error(err: AuthError) -> Response {
    match err {
        AuthError::NotConfigured => json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "auth_not_configured",
            "Authentication is not configured",
        ),
        AuthError::TotpRequired => json_error(
            StatusCode::UNAUTHORIZED,
            "totp_required",
            "TOTP code is required",
        ),
        AuthError::RateLimited => json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "Too many authentication attempts",
        ),
        AuthError::Forbidden => {
            json_error(StatusCode::FORBIDDEN, "forbidden", "Insufficient scope")
        }
        AuthError::ConfigInvalid(_) => json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "auth_config_invalid",
            "Authentication configuration is invalid",
        ),
        AuthError::InvalidCredentials => json_error(
            StatusCode::UNAUTHORIZED,
            "invalid_credentials",
            "Invalid credentials",
        ),
        AuthError::Internal(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Internal authentication error",
        ),
    }
}

fn map_hw_error(err: HardwareError) -> Response {
    match err {
        HardwareError::NoSignal => json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "no_hdmi_signal",
            "No HDMI signal present",
        ),
        HardwareError::Conflict(msg) => json_error(StatusCode::CONFLICT, "conflict", msg),
        HardwareError::InvalidArgument(msg) => {
            json_error(StatusCode::BAD_REQUEST, "invalid_argument", msg)
        }
        HardwareError::Unsupported(msg) => {
            json_error(StatusCode::NOT_IMPLEMENTED, "unsupported", msg)
        }
        HardwareError::PendingNeutral => json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "pending_neutral",
            "HID pending neutral recovery",
        ),
        HardwareError::HidTimeout => json_error(
            StatusCode::GATEWAY_TIMEOUT,
            "hid_timeout",
            "HID device timed out",
        ),
        HardwareError::HidDisconnected => json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "hid_disconnected",
            "HID device disconnected",
        ),
        HardwareError::Io(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "io_error",
            "Hardware I/O error",
        ),
    }
}

/// Normalize a host-port string (`example.com:443`, `[::1]:8443`, `127.0.0.1:80`) against
/// `scheme`, stripping the default port and lowercasing the host.
fn normalize_host(scheme: &str, raw_host: &str) -> Option<String> {
    let trimmed = raw_host.trim();
    if trimmed.is_empty() || trimmed.contains('/') || trimmed.contains('@') || trimmed.contains(' ')
    {
        return None;
    }
    let default_port = if scheme == "https" { 443u16 } else { 80u16 };
    let (host, port) = if let Some(rest) = trimmed.strip_prefix('[') {
        let (addr, after) = rest.split_once(']')?;
        if addr.is_empty() {
            return None;
        }
        let port = if after.is_empty() {
            None
        } else {
            let p = after.strip_prefix(':')?.parse::<u16>().ok()?;
            Some(p)
        };
        (format!("[{}]", addr.to_ascii_lowercase()), port)
    } else if let Some((h, p)) = trimmed.rsplit_once(':') {
        if h.contains(':') || h.is_empty() {
            return None;
        }
        (h.to_ascii_lowercase(), Some(p.parse::<u16>().ok()?))
    } else {
        (trimmed.to_ascii_lowercase(), None)
    };

    match port {
        Some(p) if p != default_port => Some(format!("{host}:{p}")),
        _ => Some(host),
    }
}

/// Extract the effective request authority across HTTP/1.1 (`Host` header) and HTTP/2 (`:authority` in URI).
fn request_authority<'a>(headers: &'a HeaderMap, uri: &'a Uri) -> Option<&'a str> {
    if let Some(auth) = uri.authority() {
        return Some(auth.as_str());
    }
    headers.get(HOST).and_then(|v| v.to_str().ok())
}

/// Parse an `Origin` header into `(scheme, normalized_host)` if valid.
fn parse_origin(origin: &str) -> Option<(&str, String)> {
    let (scheme, rest) = origin.trim().split_once("://")?;
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let host_part = rest.trim_end_matches('/');
    if host_part.contains('/') {
        return None;
    }
    let normalized = normalize_host(scheme, host_part)?;
    Some((scheme, normalized))
}

fn origin_matches_request(headers: &HeaderMap, uri: &Uri, scheme: &str) -> Result<bool, ()> {
    let host_hdr = request_authority(headers, uri).ok_or(())?;
    let expected_host = normalize_host(scheme, host_hdr).ok_or(())?;
    if let Some(origin_hdr) = headers.get(ORIGIN) {
        let origin_str = origin_hdr.to_str().map_err(|_| ())?;
        let Some((origin_scheme, origin_host)) = parse_origin(origin_str) else {
            return Ok(false);
        };
        return Ok(origin_scheme == scheme && origin_host == expected_host);
    }
    Ok(false)
}

/// Enforce uniform browser CSRF checks for cookie/unauthenticated state-changing HTTP requests.
fn check_browser_csrf(headers: &HeaderMap, uri: &Uri, scheme: &str) -> Result<(), Response> {
    let marker = headers
        .get(CSRF_HEADER_NAME)
        .and_then(|v| v.to_str().ok())
        .map(str::trim);
    if marker != Some("1") {
        return Err(json_error(
            StatusCode::FORBIDDEN,
            "csrf_rejected",
            "Missing required X-KVMKit-Request header",
        ));
    }

    if headers.contains_key(ORIGIN) {
        if !matches!(origin_matches_request(headers, uri, scheme), Ok(true)) {
            return Err(json_error(
                StatusCode::FORBIDDEN,
                "origin_mismatch",
                "Origin header does not match request host",
            ));
        }
        return Ok(());
    }

    let sec_fetch = headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .map(str::trim);
    if sec_fetch == Some("same-origin") {
        return Ok(());
    }

    Err(json_error(
        StatusCode::FORBIDDEN,
        "origin_required",
        "Matching Origin or Sec-Fetch-Site: same-origin header is required",
    ))
}

fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    let val = headers.get(AUTHORIZATION)?.to_str().ok()?.trim();
    val.strip_prefix("Bearer ").map(str::trim)
}

fn extract_session_cookie(headers: &HeaderMap) -> Option<String> {
    for val in headers.get_all(COOKIE) {
        let Ok(raw) = val.to_str() else { continue };
        for pair in raw.split(';') {
            let Some((k, v)) = pair.trim().split_once('=') else {
                continue;
            };
            if k.trim() == SESSION_COOKIE_NAME && !v.trim().is_empty() {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

/// Authenticate an HTTP or WebSocket request.
///
/// Bearer takes explicit precedence over cookie auth when both headers are present.
fn authenticate_request(
    state: &AppState,
    headers: &HeaderMap,
    uri: &Uri,
    method: &Method,
    required_scope: AuthScope,
    is_websocket: bool,
) -> Result<AuthIdentity, Response> {
    if !state.auth.is_configured() {
        return Err(map_auth_error(AuthError::NotConfigured));
    }

    let is_mutation = matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    );

    if let Some(bearer) = extract_bearer(headers) {
        if is_websocket
            && headers.contains_key(ORIGIN)
            && !matches!(
                origin_matches_request(headers, uri, state.listener_scheme()),
                Ok(true)
            )
        {
            return Err(json_error(
                StatusCode::FORBIDDEN,
                "origin_mismatch",
                "WebSocket Origin does not match request host",
            ));
        }
        let ident = state
            .auth
            .authenticate_bearer(bearer)
            .map_err(map_auth_error)?;
        if !ident.scope.allows(required_scope) {
            return Err(map_auth_error(AuthError::Forbidden));
        }
        return Ok(ident);
    }

    if is_websocket {
        if !matches!(
            origin_matches_request(headers, uri, state.listener_scheme()),
            Ok(true)
        ) {
            return Err(json_error(
                StatusCode::FORBIDDEN,
                "origin_mismatch",
                "Cookie-authenticated WebSocket requires matching Origin header",
            ));
        }
    } else if is_mutation {
        check_browser_csrf(headers, uri, state.listener_scheme())?;
    }

    let Some(cookie) = extract_session_cookie(headers) else {
        return Err(map_auth_error(AuthError::InvalidCredentials));
    };
    let ident = state
        .auth
        .authenticate_cookie(&cookie)
        .map_err(map_auth_error)?;
    if !ident.scope.allows(required_scope) {
        return Err(map_auth_error(AuthError::Forbidden));
    }
    Ok(ident)
}

fn build_session_cookie(token: &str, secure: bool, clear: bool) -> String {
    let mut parts = Vec::new();
    if clear {
        parts.push(format!("{SESSION_COOKIE_NAME}=; Max-Age=0"));
    } else {
        parts.push(format!("{SESSION_COOKIE_NAME}={token}"));
    }
    parts.push("HttpOnly".to_string());
    parts.push("SameSite=Strict".to_string());
    parts.push("Path=/".to_string());
    if secure {
        parts.push("Secure".to_string());
    }
    parts.join("; ")
}

#[derive(Debug, Serialize)]
struct SessionInfoResponse {
    authenticated: bool,
    configured: bool,
    totp_required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<AuthScope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    principal: Option<String>,
}

async fn handle_auth_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Json<SessionInfoResponse> {
    let configured = state.auth.is_configured();
    let totp_required = state.auth.totp_required();
    if !configured {
        return Json(SessionInfoResponse {
            authenticated: false,
            configured,
            totp_required,
            scope: None,
            principal: None,
        });
    }

    let ident = if let Some(bearer) = extract_bearer(&headers) {
        state.auth.authenticate_bearer(bearer).ok()
    } else if let Some(cookie) = extract_session_cookie(&headers) {
        state.auth.authenticate_cookie(&cookie).ok()
    } else {
        None
    };

    match ident {
        Some(id) => Json(SessionInfoResponse {
            authenticated: true,
            configured,
            totp_required,
            scope: Some(id.scope),
            principal: Some(id.principal.short_id()),
        }),
        None => Json(SessionInfoResponse {
            authenticated: false,
            configured,
            totp_required,
            scope: None,
            principal: None,
        }),
    }
}

#[derive(Debug, Deserialize)]
struct LoginRequest {
    password: String,
    #[serde(default)]
    totp_code: Option<String>,
}

async fn handle_auth_login(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    uri: Uri,
    headers: HeaderMap,
    Json(body): Json<LoginRequest>,
) -> Response {
    if let Err(resp) = check_browser_csrf(&headers, &uri, state.listener_scheme()) {
        return resp;
    }

    match state
        .auth
        .login(peer.ip(), &body.password, body.totp_code.as_deref())
        .await
    {
        Ok((cookie_token, ident)) => {
            state.record_audit(format!("Session opened · {}", ident.principal.short_id()));
            let cookie = build_session_cookie(&cookie_token, !state.config.insecure_http, false);
            let mut resp = Json(SessionInfoResponse {
                authenticated: true,
                configured: true,
                totp_required: state.auth.totp_required(),
                scope: Some(ident.scope),
                principal: Some(ident.principal.short_id()),
            })
            .into_response();
            if let Ok(val) = HeaderValue::from_str(&cookie) {
                resp.headers_mut().insert(SET_COOKIE, val);
            }
            resp
        }
        Err(err) => map_auth_error(err),
    }
}

async fn handle_auth_logout(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    // Consistent with Bearer-over-cookie precedence: if Bearer auth is present,
    // ignore cookie logout entirely (do not skip CSRF while revoking a cookie).
    if extract_bearer(&headers).is_some() {
        return StatusCode::NO_CONTENT.into_response();
    }
    if let Err(resp) = check_browser_csrf(&headers, &uri, state.listener_scheme()) {
        return resp;
    }
    if let Some(cookie) = extract_session_cookie(&headers) {
        state.auth.logout(&cookie);
        state.record_audit("Session closed");
    }
    let clear = build_session_cookie("", !state.config.insecure_http, true);
    let mut resp = StatusCode::NO_CONTENT.into_response();
    if let Ok(val) = HeaderValue::from_str(&clear) {
        resp.headers_mut().insert(SET_COOKIE, val);
    }
    resp
}

async fn handle_capabilities(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::GET,
        AuthScope::Readonly,
        false,
    ) {
        return resp;
    }
    Json(state.capabilities()).into_response()
}

async fn handle_status(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::GET,
        AuthScope::Readonly,
        false,
    ) {
        return resp;
    }
    Json(state.system_status().await).into_response()
}

async fn handle_snapshot(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::GET,
        AuthScope::Readonly,
        false,
    ) {
        return resp;
    }
    match state.capture.snapshot_png().await {
        Ok(png) => {
            let mut resp = (StatusCode::OK, png).into_response();
            resp.headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static("image/png"));
            resp
        }
        Err(err) => map_hw_error(err),
    }
}

async fn handle_switch_port(
    State(state): State<Arc<AppState>>,
    Path(port): Path<u8>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let ident = match authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::POST,
        AuthScope::Console,
        false,
    ) {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    match state
        .switch
        .request_port_with_cancel(port, &ident.principal.to_string(), ident.cancel.clone())
        .await
    {
        Ok(switch_state) => {
            state.record_audit(format!(
                "Port {port} requested · {} · {:?}",
                ident.principal.short_id(),
                switch_state.evidence
            ));
            Json(switch_state).into_response()
        }
        Err(err) => map_hw_error(err),
    }
}

async fn handle_hid_release(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let ident = match authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::POST,
        AuthScope::Console,
        false,
    ) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    match state.hid.release_all().await {
        Ok(()) => {
            state.record_audit(format!(
                "Released all keys · {}",
                ident.principal.short_id()
            ));
            StatusCode::NO_CONTENT.into_response()
        }
        Err(err) => map_hw_error(err),
    }
}

#[derive(Debug, Deserialize)]
struct KeyComboRequest {
    keys: Vec<String>,
}

async fn handle_hid_key(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
    Json(body): Json<KeyComboRequest>,
) -> Response {
    let ident = match authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::POST,
        AuthScope::Console,
        false,
    ) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    match state
        .hid
        .send_key_combo_with_cancel(
            &ident.principal.to_string(),
            &body.keys,
            ident.cancel.clone(),
        )
        .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => map_hw_error(err),
    }
}

#[derive(Debug, Deserialize)]
struct PasteRequest {
    text: String,
    #[serde(default = "default_paste_delay_ms")]
    delay_ms: u64,
}

fn default_paste_delay_ms() -> u64 {
    35
}

async fn handle_hid_paste(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
    Json(body): Json<PasteRequest>,
) -> Response {
    let ident = match authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::POST,
        AuthScope::Console,
        false,
    ) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if body.delay_ms > MAX_PASTE_DELAY_MS {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid_argument",
            format!("delay_ms must be <= {MAX_PASTE_DELAY_MS}"),
        );
    }
    let char_count = body.text.chars().count();
    match state
        .hid
        .start_paste_with_cancel(
            &ident.principal.to_string(),
            body.text,
            body.delay_ms,
            ident.cancel.clone(),
        )
        .await
    {
        Ok(()) => {
            // Strictly never log pasted text content.
            state.record_audit(format!(
                "Paste started · {char_count} chars · {} ms · {}",
                body.delay_ms,
                ident.principal.short_id()
            ));
            StatusCode::ACCEPTED.into_response()
        }
        Err(err) => map_hw_error(err),
    }
}

#[derive(Debug, Deserialize)]
struct HoldRequest {
    key: String,
    duration_secs: u64,
}

async fn handle_hid_hold(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
    Json(body): Json<HoldRequest>,
) -> Response {
    let ident = match authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::POST,
        AuthScope::Console,
        false,
    ) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    match state
        .hid
        .start_bios_hold_with_cancel(
            &ident.principal.to_string(),
            body.key.clone(),
            body.duration_secs,
            ident.cancel.clone(),
        )
        .await
    {
        Ok(()) => {
            state.record_audit(format!(
                "BIOS hold started · {} · {}s · {}",
                body.key,
                body.duration_secs,
                ident.principal.short_id()
            ));
            StatusCode::ACCEPTED.into_response()
        }
        Err(err) => map_hw_error(err),
    }
}

async fn handle_hid_cancel_job(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let ident = match authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::DELETE,
        AuthScope::Console,
        false,
    ) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    state.switch.cancel_active();
    match state.hid.cancel_job().await {
        Ok(()) => {
            state.record_audit(format!(
                "HID job cancelled · {}",
                ident.principal.short_id()
            ));
            StatusCode::NO_CONTENT.into_response()
        }
        Err(err) => map_hw_error(err),
    }
}

async fn handle_video_idr(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::POST,
        AuthScope::Console,
        false,
    ) {
        return resp;
    }
    match state.capture.force_idr().await {
        Ok(()) => {
            state.record_audit("IDR keyframe requested");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(err) => map_hw_error(err),
    }
}

#[derive(Debug, Deserialize)]
struct VideoConfigRequest {
    bitrate_cap_kbps: Option<u32>,
    max_fps: Option<u16>,
}

async fn handle_video_config(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
    Json(body): Json<VideoConfigRequest>,
) -> Response {
    if let Err(resp) = authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::PATCH,
        AuthScope::Admin,
        false,
    ) {
        return resp;
    }
    match state
        .capture
        .configure(body.bitrate_cap_kbps, body.max_fps)
        .await
    {
        Ok(()) => {
            let _ = state.status_tx.send(());
            Json(state.capture.status()).into_response()
        }
        Err(err) => map_hw_error(err),
    }
}

#[derive(Debug, Deserialize)]
struct EdidRequest {
    mode: String,
}

async fn handle_display_edid(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
    Json(body): Json<EdidRequest>,
) -> Response {
    if let Err(resp) = authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::POST,
        AuthScope::Admin,
        false,
    ) {
        return resp;
    }
    match state.capture.set_edid(&body.mode).await {
        Ok(()) => {
            state.record_audit(format!("EDID mode set · {}", body.mode));
            let _ = state.status_tx.send(());
            Json(state.capture.status()).into_response()
        }
        Err(err) => map_hw_error(err),
    }
}

#[derive(Debug, Deserialize)]
struct SimulateSignalRequest {
    present: bool,
}

async fn handle_simulate_signal(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
    Json(body): Json<SimulateSignalRequest>,
) -> Response {
    if let Err(resp) = authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::POST,
        AuthScope::Admin,
        false,
    ) {
        return resp;
    }
    match state.capture.set_simulated_signal(body.present).await {
        Ok(()) => {
            state.record_audit(if body.present {
                "Simulated HDMI signal restored"
            } else {
                "Simulated HDMI signal lost"
            });
            Json(state.capture.status()).into_response()
        }
        Err(err) => map_hw_error(err),
    }
}

async fn handle_usb_reconnect(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::POST,
        AuthScope::Admin,
        false,
    ) {
        return resp;
    }
    match state.media.reconnect_usb().await {
        Ok(()) => {
            state.record_audit("USB gadget re-enumerated");
            let _ = state.status_tx.send(());
            StatusCode::NO_CONTENT.into_response()
        }
        Err(err) => {
            let _ = state.status_tx.send(());
            map_hw_error(err)
        }
    }
}

async fn handle_media_list(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::GET,
        AuthScope::Readonly,
        false,
    ) {
        return resp;
    }
    Json(state.media.list_status().await).into_response()
}

#[derive(Debug, Deserialize)]
struct UploadQuery {
    name: String,
}

async fn handle_media_upload(
    State(state): State<Arc<AppState>>,
    Query(query): Query<UploadQuery>,
    uri: Uri,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let ident = match authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::POST,
        AuthScope::Admin,
        false,
    ) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let stream = body.into_data_stream();
    match state
        .media
        .upload_bytes_with_cancel(&query.name, stream, ident.cancel.clone())
        .await
    {
        Ok(info) => {
            state.record_audit(format!(
                "Media uploaded · {} ({} bytes)",
                info.name, info.size_bytes
            ));
            let _ = state.status_tx.send(());
            (StatusCode::CREATED, Json(info)).into_response()
        }
        Err(err) => map_hw_error(err),
    }
}

#[derive(Debug, Deserialize)]
struct MediaAttachRequest {
    name: String,
}

async fn handle_media_attach(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
    Json(body): Json<MediaAttachRequest>,
) -> Response {
    if let Err(resp) = authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::POST,
        AuthScope::Admin,
        false,
    ) {
        return resp;
    }
    match state.media.attach(&body.name).await {
        Ok(status) => {
            state.record_audit(format!("Media attached read-only · {}", body.name));
            let _ = state.status_tx.send(());
            Json(status).into_response()
        }
        Err(err) => map_hw_error(err),
    }
}

async fn handle_media_detach(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::POST,
        AuthScope::Admin,
        false,
    ) {
        return resp;
    }
    match state.media.detach().await {
        Ok(status) => {
            state.record_audit("Media detached · pure HID restored");
            let _ = state.status_tx.send(());
            Json(status).into_response()
        }
        Err(err) => map_hw_error(err),
    }
}

async fn handle_media_delete(
    State(state): State<Arc<AppState>>,
    Path(name): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::DELETE,
        AuthScope::Admin,
        false,
    ) {
        return resp;
    }
    match state.media.delete(&name).await {
        Ok(status) => {
            state.record_audit(format!("Media deleted · {name}"));
            let _ = state.status_tx.send(());
            Json(status).into_response()
        }
        Err(err) => map_hw_error(err),
    }
}

#[derive(Debug, Deserialize)]
struct WebRtcOfferRequest {
    sdp: String,
}

#[derive(Debug, Serialize)]
struct WebRtcAnswerResponse {
    sdp: String,
}

async fn handle_webrtc_offer(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
    Json(body): Json<WebRtcOfferRequest>,
) -> Response {
    let ident = match authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::POST,
        AuthScope::Console,
        false,
    ) {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    match state
        .webrtc
        .handle_offer(
            ident.principal.to_string(),
            ident.cancel.clone(),
            body.sdp,
            Arc::clone(&state.capture),
            Arc::clone(&state.audio),
        )
        .await
    {
        Ok(answer_sdp) => {
            let _ = state.status_tx.send(());
            Json(WebRtcAnswerResponse { sdp: answer_sdp }).into_response()
        }
        Err(WebRtcError::SdpTooLarge) => json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "sdp_too_large",
            "SDP payload exceeds size limit",
        ),
        Err(WebRtcError::InvalidSdp(msg)) => {
            json_error(StatusCode::BAD_REQUEST, "invalid_sdp", msg)
        }
        Err(WebRtcError::CapacityExceeded) => json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "webrtc_capacity_exceeded",
            "Maximum WebRTC viewer connections reached",
        ),
        Err(WebRtcError::NegotiationFailed(msg)) => {
            json_error(StatusCode::BAD_REQUEST, "webrtc_negotiation_failed", msg)
        }
    }
}

async fn handle_ws_video(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let ident = match authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::GET,
        AuthScope::Console,
        true,
    ) {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    let permit = match state
        .limiter
        .try_acquire_video(&ident.principal.to_string())
    {
        Ok(p) => p,
        Err(_) => {
            return json_error(
                StatusCode::TOO_MANY_REQUESTS,
                "video_capacity_exceeded",
                "Maximum video WebSocket connections reached",
            );
        }
    };

    let capture = Arc::clone(&state.capture);
    let status_tx = state.status_tx.clone();
    let cancel = ident.cancel.clone();
    let _ = status_tx.send(());
    ws.on_upgrade(move |socket| async move {
        serve_video_ws(socket, permit, cancel, capture).await;
        let _ = status_tx.send(());
    })
}

async fn handle_ws_control(
    State(state): State<Arc<AppState>>,
    uri: Uri,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let ident = match authenticate_request(
        &state,
        &headers,
        &uri,
        &Method::GET,
        AuthScope::Console,
        true,
    ) {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    let permit = match state
        .limiter
        .try_acquire_control(&ident.principal.to_string())
    {
        Ok(p) => p,
        Err(_) => {
            return json_error(
                StatusCode::TOO_MANY_REQUESTS,
                "control_capacity_exceeded",
                "Maximum control WebSocket connections reached",
            );
        }
    };

    let principal_id = ident.principal.to_string();
    let cancel = ident.cancel.clone();
    let bridge: Arc<dyn ControlBridge> = state.clone();
    ws.on_upgrade(move |socket| async move {
        serve_control_ws(socket, permit, principal_id, cancel, bridge).await;
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_ipv4_ipv6_and_default_ports() {
        assert_eq!(
            normalize_host("https", "KVM.EXAMPLE.TEST:443"),
            Some("kvm.example.test".to_string())
        );
        assert_eq!(
            normalize_host("https", "kvm.example.test:8443"),
            Some("kvm.example.test:8443".to_string())
        );
        assert_eq!(
            normalize_host("http", "[::1]:80"),
            Some("[::1]".to_string())
        );
        assert_eq!(
            normalize_host("http", "[::1]:8080"),
            Some("[::1]:8080".to_string())
        );
        assert_eq!(normalize_host("https", "evil.test/path"), None);
    }

    #[test]
    fn csrf_accepts_http2_uri_authority_without_host_header() {
        let mut h = HeaderMap::new();
        h.insert(ORIGIN, HeaderValue::from_static("https://127.0.0.1:8443"));
        h.insert(
            HeaderName::from_static(CSRF_HEADER_NAME),
            HeaderValue::from_static("1"),
        );
        let h2_uri: Uri = "https://127.0.0.1:8443/api/auth/login".parse().unwrap();
        assert!(check_browser_csrf(&h, &h2_uri, "https").is_ok());

        let wrong_uri: Uri = "https://127.0.0.1:9443/api/auth/login".parse().unwrap();
        assert!(check_browser_csrf(&h, &wrong_uri, "https").is_err());
    }

    #[test]
    fn csrf_requires_marker_and_matching_origin_or_sec_fetch() {
        let uri: Uri = "/api/auth/login".parse().unwrap();
        let mut h = HeaderMap::new();
        h.insert(HOST, HeaderValue::from_static("127.0.0.1:8443"));
        h.insert(ORIGIN, HeaderValue::from_static("https://127.0.0.1:8443"));
        assert!(check_browser_csrf(&h, &uri, "https").is_err());

        h.insert(
            HeaderName::from_static(CSRF_HEADER_NAME),
            HeaderValue::from_static("1"),
        );
        assert!(check_browser_csrf(&h, &uri, "https").is_ok());
        assert!(check_browser_csrf(&h, &uri, "http").is_err());

        h.remove(ORIGIN);
        assert!(check_browser_csrf(&h, &uri, "https").is_err());
        h.insert(
            HeaderName::from_static("sec-fetch-site"),
            HeaderValue::from_static("same-origin"),
        );
        assert!(check_browser_csrf(&h, &uri, "https").is_ok());
    }

    #[tokio::test]
    async fn post_hid_paste_rejects_excessive_delay_ms() {
        use tower::ServiceExt;

        let tmp = tempfile::tempdir().expect("tempdir");
        let mut cfg = DaemonConfig {
            mock_mode: true,
            insecure_http: true,
            listen_addr: "127.0.0.1:0".parse().unwrap(),
            metrics_listen_addr: None,
            webrtc_udp_port: 0,
            state_dir: tmp.path().join("state"),
            ipc_socket_path: None,
            ..DaemonConfig::default()
        };
        cfg.auth.enforce_file_permissions = false;
        cfg.auth.auth_file = tmp.path().join("auth.json");
        cfg.auth.totp_state_file = tmp.path().join("state/totp-state.json");
        cfg.media.directory = tmp.path().join("media");
        std::fs::create_dir_all(&cfg.media.directory).unwrap();
        std::fs::create_dir_all(&cfg.state_dir).unwrap();

        let server = crate::start_server(cfg, Some("test-pass".to_string()))
            .await
            .expect("start server");
        let (cookie, _ident) = server
            .state
            .auth
            .login("127.0.0.1".parse().unwrap(), "test-pass", None)
            .await
            .expect("login");

        let app = build_router(Arc::clone(&server.state));
        let req = Request::builder()
            .method(Method::POST)
            .uri("/api/hid/paste")
            .header(HOST, "127.0.0.1:8080")
            .header(ORIGIN, "http://127.0.0.1:8080")
            .header(CSRF_HEADER_NAME, "1")
            .header(COOKIE, format!("{SESSION_COOKIE_NAME}={cookie}"))
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"text":"hi","delay_ms":10001}"#))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        // Verify async metrics_snapshot completes cleanly via spawn_blocking.
        let snap = server.state.metrics_snapshot().await;
        assert_eq!(snap.verity_errors_total, 0);

        server.shutdown().await;
    }
}

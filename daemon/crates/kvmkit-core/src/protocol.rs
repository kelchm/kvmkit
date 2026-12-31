use bytes::{Buf, BufMut, Bytes, BytesMut};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::config::SwitchPortConfig;

/// Magic bytes prefixing every Direct WebSocket binary H.264 access unit frame (`"KVMV"`).
pub const VIDEO_FRAME_MAGIC: [u8; 4] = *b"KVMV";
/// Wire version for Direct WebSocket binary H.264 framing.
pub const VIDEO_FRAME_VERSION: u8 = 1;
/// Fixed header length in bytes for `BinaryVideoFrame`.
pub const VIDEO_FRAME_HEADER_LEN: usize = 24;

/// Flag bit indicating this access unit contains an IDR keyframe (with SPS/PPS prepended).
pub const VIDEO_FLAG_KEYFRAME: u8 = 0x01;
/// Flag bit indicating stream parameters (SPS/PPS or dimensions) changed.
pub const VIDEO_FLAG_CONFIG: u8 = 0x02;

/// Binary frame header + H.264 Annex-B access unit transmitted over `/api/ws/video`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryVideoFrame {
    pub flags: u8,
    pub pts_us: u64,
    pub width: u16,
    pub height: u16,
    pub payload: Bytes,
}

#[derive(Debug, Error)]
pub enum FrameDecodeError {
    #[error("frame shorter than {VIDEO_FRAME_HEADER_LEN}-byte header")]
    TooShort,
    #[error("invalid video frame magic")]
    InvalidMagic,
    #[error("unsupported video frame version {0}")]
    UnsupportedVersion(u8),
    #[error("payload length mismatch: header={expected}, actual={actual}")]
    LengthMismatch { expected: usize, actual: usize },
}

impl BinaryVideoFrame {
    pub fn is_keyframe(&self) -> bool {
        (self.flags & VIDEO_FLAG_KEYFRAME) != 0
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(VIDEO_FRAME_HEADER_LEN + self.payload.len());
        buf.put_slice(&VIDEO_FRAME_MAGIC);
        buf.put_u8(VIDEO_FRAME_VERSION);
        buf.put_u8(self.flags);
        buf.put_u16(0); // reserved
        buf.put_u64(self.pts_us);
        buf.put_u16(self.width);
        buf.put_u16(self.height);
        buf.put_u32(self.payload.len() as u32);
        buf.put_slice(&self.payload);
        buf.freeze()
    }

    pub fn decode(mut data: Bytes) -> Result<Self, FrameDecodeError> {
        if data.len() < VIDEO_FRAME_HEADER_LEN {
            return Err(FrameDecodeError::TooShort);
        }
        let mut magic = [0u8; 4];
        data.copy_to_slice(&mut magic);
        if magic != VIDEO_FRAME_MAGIC {
            return Err(FrameDecodeError::InvalidMagic);
        }
        let version = data.get_u8();
        if version != VIDEO_FRAME_VERSION {
            return Err(FrameDecodeError::UnsupportedVersion(version));
        }
        let flags = data.get_u8();
        let _reserved = data.get_u16();
        let pts_us = data.get_u64();
        let width = data.get_u16();
        let height = data.get_u16();
        let payload_len = data.get_u32() as usize;
        if data.len() != payload_len {
            return Err(FrameDecodeError::LengthMismatch {
                expected: payload_len,
                actual: data.len(),
            });
        }
        Ok(Self {
            flags,
            pts_us,
            width,
            height,
            payload: data,
        })
    }
}

/// Capabilities exposed by `GET /api/capabilities` so `web/` stays completely board-agnostic.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Capabilities {
    pub appliance_name: String,
    pub board_id: String,
    pub transports: Vec<String>,
    pub has_audio: bool,
    pub has_virtual_media: bool,
    pub media_read_only: bool,
    pub has_edid: bool,
    pub has_atx: bool,
    pub has_usb_reconnect: bool,
    pub switch_ports: Vec<SwitchPortConfig>,
    pub switch_has_readback: bool,
    pub mock_mode: bool,
}

/// Current HDMI video signal status.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VideoStatus {
    pub signal: bool,
    pub width: u16,
    pub height: u16,
    pub fps: u16,
    pub bitrate_kbps: u32,
    pub bitrate_cap_kbps: u32,
    pub max_fps: u16,
    pub edid_mode: String,
}

/// Real-time video transitions emitted by `CaptureSource`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CaptureEvent {
    SignalLost,
    SignalLocked {
        width: u16,
        height: u16,
        fps: u16,
    },
    ModeChanged {
        prev_width: u16,
        prev_height: u16,
        width: u16,
        height: u16,
        fps: u16,
    },
}

/// Honest external KVM switch evidence — separates last requested port from observed video transitions.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SwitchEvidence {
    Idle,
    Sending,
    WatchingVideo,
    VideoReturned,
    VideoDetected,
    VideoChanged,
    NoTransitionObserved,
    Timeout,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SwitchState {
    pub configured: bool,
    pub has_readback: bool,
    pub last_requested_port: Option<u8>,
    pub last_requested_name: Option<String>,
    pub pending_port: Option<u8>,
    pub evidence: SwitchEvidence,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActiveJobStatus {
    pub kind: JobKind,
    pub label: String,
    pub progress: u32,
    pub total: u32,
    pub remaining_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    Paste,
    BiosHold,
    Switch,
    UsbReconnect,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HidStatus {
    pub udc_state: String,
    pub pending_neutral: bool,
    pub held_modifiers: Vec<String>,
    pub active_job: Option<ActiveJobStatus>,
    pub owner_generation: u64,
    pub write_stalls_total: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MediaImageInfo {
    pub name: String,
    pub size_bytes: u64,
    pub attached: bool,
    pub read_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MediaStatus {
    pub enabled: bool,
    pub attached_image: Option<String>,
    pub read_only: bool,
    pub usb_class: String,
    pub free_bytes: u64,
    pub min_free_bytes: u64,
    pub upload_in_progress: bool,
    pub images: Vec<MediaImageInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OsStatus {
    /// Workspace SemVer of the running daemon. Absent on older daemons.
    pub kvmkit_version: Option<String>,
    /// Boot fingerprint, only when distinct from the rootfs-only fallback.
    pub image_id: Option<String>,
    /// NixOS BUILD_ID, without the legacy VERSION_ID or package fallback.
    pub nixos_build_id: Option<String>,
    /// Legacy OS identifier retained for older clients.
    pub build_id: String,
    pub kernel_release: String,
    pub active_slot: String,
    pub committed: bool,
    pub dm_verity: String,
    pub soc_temp_mc: Option<i32>,
    pub mem_used_mib: u64,
    pub mem_total_mib: u64,
    pub tls_expiry_rfc3339: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditEntry {
    pub timestamp_rfc3339: String,
    pub event: String,
}

/// Full read-only operational snapshot returned by `GET /api/status`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SystemStatus {
    pub appliance_name: String,
    pub board_id: String,
    pub video: VideoStatus,
    pub switch: SwitchState,
    pub hid: HidStatus,
    pub media: MediaStatus,
    pub os: OsStatus,
    pub viewers_direct: usize,
    pub viewers_webrtc: usize,
    pub audit_log: Vec<AuditEntry>,
}

/// Authentication scope for sessions and API tokens.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum AuthScope {
    Readonly,
    Console,
    Admin,
}

impl AuthScope {
    pub fn allows(self, required: AuthScope) -> bool {
        self >= required
    }
}

/// Messages sent from the browser over `/api/ws/control`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlClientMsg {
    /// Claim interactive HID ownership for this control connection.
    AcquireCapture,
    /// Release capture and send a neutral all-zero HID report (used on blur/Shift+Esc).
    ReleaseAll,
    /// Keyboard event using DOM `KeyboardEvent.code`.
    Key {
        code: String,
        down: bool,
        #[serde(default)]
        modifiers: u8,
    },
    /// Send a single key chord (press + release), e.g. `Ctrl+Alt+Del`.
    KeyCombo { keys: Vec<String> },
    /// Absolute pointer move / button / wheel (`x`, `y` normalized to `0..=32767`).
    MouseAbs {
        x: u16,
        y: u16,
        buttons: u8,
        wheel: i8,
    },
    /// Relative pointer delta / button / wheel.
    MouseRel {
        dx: i8,
        dy: i8,
        buttons: u8,
        wheel: i8,
    },
    /// Keepalive ping.
    Ping { seq: u64 },
}

/// Messages pushed from `kvmkitd` to browsers over `/api/ws/control`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlServerMsg {
    /// Initial state snapshot upon connect.
    Hello {
        conn_id: u64,
        owner_generation: u64,
        status: Box<SystemStatus>,
    },
    /// Real-time status refresh (telemetry, switch evidence, HID/job state, media).
    Status { status: Box<SystemStatus> },
    /// Capture ownership was granted or revoked (e.g., another tab took over).
    CaptureState {
        owned: bool,
        owner_generation: u64,
        reason: Option<String>,
    },
    /// Real-time HDMI capture transition event.
    CaptureEvent { event: CaptureEvent },
    /// Structured non-secret error message for an invalid or rejected control action.
    Error { code: String, message: String },
    /// Keepalive pong.
    Pong { seq: u64 },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_video_frame_roundtrip() {
        let frame = BinaryVideoFrame {
            flags: VIDEO_FLAG_KEYFRAME | VIDEO_FLAG_CONFIG,
            pts_us: 123_456_789,
            width: 1920,
            height: 1080,
            payload: Bytes::from_static(&[0x00, 0x00, 0x00, 0x01, 0x67, 0x42]),
        };
        let encoded = frame.encode();
        assert_eq!(encoded.len(), VIDEO_FRAME_HEADER_LEN + 6);
        let decoded = BinaryVideoFrame::decode(encoded).expect("decode valid frame");
        assert_eq!(decoded, frame);
        assert!(decoded.is_keyframe());
    }

    #[test]
    fn binary_video_frame_rejects_bad_magic_and_truncated_payload() {
        assert!(matches!(
            BinaryVideoFrame::decode(Bytes::from_static(b"short")),
            Err(FrameDecodeError::TooShort)
        ));
        let mut bad = vec![0u8; VIDEO_FRAME_HEADER_LEN];
        bad[0..4].copy_from_slice(b"NOPE");
        assert!(matches!(
            BinaryVideoFrame::decode(Bytes::from(bad)),
            Err(FrameDecodeError::InvalidMagic)
        ));
    }

    #[test]
    fn auth_scope_ordering() {
        assert!(AuthScope::Admin.allows(AuthScope::Console));
        assert!(AuthScope::Admin.allows(AuthScope::Readonly));
        assert!(AuthScope::Console.allows(AuthScope::Readonly));
        assert!(!AuthScope::Readonly.allows(AuthScope::Console));
        assert!(!AuthScope::Console.allows(AuthScope::Admin));
    }
}

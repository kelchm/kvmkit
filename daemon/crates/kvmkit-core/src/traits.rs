use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use bytes::Bytes;
use thiserror::Error;
use tokio::sync::broadcast;

use crate::protocol::{BinaryVideoFrame, CaptureEvent, VideoStatus};

/// Standardized hardware and subsystem errors.
#[derive(Debug, Error)]
pub enum HardwareError {
    #[error("no HDMI signal present")]
    NoSignal,
    #[error("HID device stalled or timed out")]
    HidTimeout,
    #[error("HID device disconnected")]
    HidDisconnected,
    #[error("HID pending neutral release after previous failure")]
    PendingNeutral,
    #[error("operation conflicts with active job: {0}")]
    Conflict(String),
    #[error("unsupported operation: {0}")]
    Unsupported(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("I/O error: {0}")]
    Io(String),
}

/// Injectable clock trait so tests never rely on fixed wall-clock sleeps.
pub trait Clock: Send + Sync + 'static {
    fn now_monotonic(&self) -> Instant;
    fn now_system(&self) -> SystemTime;
}

/// Real OS clock implementation.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_monotonic(&self) -> Instant {
        Instant::now()
    }

    fn now_system(&self) -> SystemTime {
        SystemTime::now()
    }
}

/// Encoded Opus audio packet delivered to WebRTC peers.
#[derive(Debug, Clone)]
pub struct AudioPacket {
    pub pts_ms: u64,
    pub payload: Bytes,
}

/// Video capture + H.264 stream source abstraction.
///
/// Board implementations wrap V4L2/LT6911C + `VideoEncoder` (such as Rockchip MPP
/// behind `--features rkmpp`); CI and local dev use `MockCaptureSource`.
#[async_trait]
pub trait CaptureSource: Send + Sync + 'static {
    /// Subscribe to real-time encoded Annex-B H.264 frames.
    fn subscribe_video(&self) -> broadcast::Receiver<BinaryVideoFrame>;

    /// Subscribe to real-time signal lock/loss/mode-change events.
    fn subscribe_events(&self) -> broadcast::Receiver<CaptureEvent>;

    /// Return current video signal status.
    fn status(&self) -> VideoStatus;

    /// Capture a single PNG snapshot; works even when no browser viewer is connected.
    async fn snapshot_png(&self) -> Result<Bytes, HardwareError>;

    /// Request an immediate H.264 IDR keyframe.
    async fn force_idr(&self) -> Result<(), HardwareError>;

    /// Update bitrate ceiling (0 = auto) and/or maximum FPS.
    async fn configure(
        &self,
        bitrate_cap_kbps: Option<u32>,
        max_fps: Option<u16>,
    ) -> Result<(), HardwareError>;

    /// Whether this source can advertise writable EDID presets. Timing queries alone are insufficient.
    fn has_edid(&self) -> bool {
        false
    }

    /// Apply a preset EDID mode (`auto`, `1080p60`, `720p60`, `1024x768`).
    async fn set_edid(&self, mode: &str) -> Result<(), HardwareError>;

    /// Mock/test hook: switch simulated input port (no-op on real single-HDMI capture).
    async fn notify_port_switch(&self, _port: u8) -> Result<(), HardwareError> {
        Ok(())
    }

    /// Mock/test hook: toggle simulated HDMI signal loss (unsupported on real hardware).
    async fn set_simulated_signal(&self, _present: bool) -> Result<(), HardwareError> {
        Err(HardwareError::Unsupported(
            "simulated signal toggle is only available in mock mode".to_string(),
        ))
    }
}

/// Board-agnostic hardware/software H.264 video encoder trait.
pub trait VideoEncoder: Send + Sync + 'static {
    fn name(&self) -> &'static str;
    fn encode_nv12(
        &mut self,
        nv12: &[u8],
        width: u16,
        height: u16,
        pts_us: u64,
        force_idr: bool,
    ) -> Result<BinaryVideoFrame, HardwareError>;
    fn set_bitrate_kbps(&mut self, bitrate_kbps: u32) -> Result<(), HardwareError>;
}

/// Audio capture + Opus packet source abstraction.
#[async_trait]
pub trait AudioSource: Send + Sync + 'static {
    fn has_audio(&self) -> bool;
    fn subscribe_audio(&self) -> broadcast::Receiver<AudioPacket>;
}

/// Raw USB HID report sink (`/dev/hidg0..2` on Linux, in-memory recorder in tests/mock).
#[async_trait]
pub trait HidSink: Send + Sync + 'static {
    /// Write an 8-byte USB boot keyboard report with a strict monotonic deadline.
    async fn write_keyboard(&self, report: [u8; 8], timeout: Duration)
    -> Result<(), HardwareError>;

    /// Write a 6-byte USB absolute tablet mouse report (`buttons, x_lo, x_hi, y_lo, y_hi, wheel`).
    async fn write_abs_mouse(
        &self,
        report: [u8; 6],
        timeout: Duration,
    ) -> Result<(), HardwareError>;

    /// Write a 4-byte USB relative mouse report (`buttons, dx, dy, wheel`).
    async fn write_rel_mouse(
        &self,
        report: [u8; 4],
        timeout: Duration,
    ) -> Result<(), HardwareError>;

    /// Close open `/dev/hidgN` descriptors prior to a UDC re-enumeration cycle.
    async fn close_handles(&self) -> Result<(), HardwareError>;

    /// Reopen `/dev/hidgN` descriptors after a UDC re-enumeration cycle within `timeout`.
    async fn reopen_handles(&self, timeout: Duration) -> Result<(), HardwareError>;

    /// Current UDC state string (`configured`, `not attached`, `mock`, etc.).
    fn udc_state(&self) -> String;

    /// Cumulative HID write stall/timeout counter.
    fn write_stalls(&self) -> u64;
}

/// USB configfs gadget controller managing pure HID (`00/00/00`) and read-only `mass_storage`.
#[async_trait]
pub trait GadgetManager: Send + Sync + 'static {
    /// Attach a validated regular image file strictly read-only (`ro=1`).
    /// Must restore pure HID if re-binding fails partway through.
    async fn attach_readonly_image(
        &self,
        image_path: &std::path::Path,
    ) -> Result<(), HardwareError>;

    /// Unlink `mass_storage.0` and restore pure HID (`00/00/00`).
    async fn detach_image(&self) -> Result<(), HardwareError>;

    /// Whether the backend supports USB re-enumeration, independent of host attachment.
    fn has_usb_reconnect(&self) -> bool {
        false
    }

    /// Soft-disconnect and reconnect UDC so target host re-enumerates USB cleanly.
    async fn soft_reconnect(&self) -> Result<(), HardwareError>;

    /// Return current gadget USB class summary (for example `"00/00/00"`).
    fn usb_class(&self) -> String;

    /// Return `true` unless the mass-storage function is confirmed detached/absent.
    fn storage_attached(&self) -> bool;
}

/// External KVM switch controller abstraction (hotkey, future serial/sysfs/TCP backends).
#[async_trait]
pub trait SwitchController: Send + Sync + 'static {
    fn has_readback(&self) -> bool;
    async fn request_port(&self, port: u8) -> Result<(), HardwareError>;
}

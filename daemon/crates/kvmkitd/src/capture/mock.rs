//! Mock HDMI video and Opus audio capture source for development and CI.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use kvmkit_core::h264_mock::{encode_test_frame_h264, encode_test_snapshot_png};
use kvmkit_core::protocol::{
    BinaryVideoFrame, CaptureEvent, VIDEO_FLAG_CONFIG, VIDEO_FLAG_KEYFRAME, VideoStatus,
};
use kvmkit_core::traits::{AudioPacket, AudioSource, CaptureSource, HardwareError};
use tokio::sync::{Notify, broadcast};
use tokio_util::sync::CancellationToken;

/// Valid 20 ms Opus DTX silence frame.
pub const OPUS_SILENCE_FRAME: [u8; 3] = [0xF8, 0xFF, 0xFE];

/// Default broadcast capacity for video frames (keeps memory strictly bounded).
const VIDEO_CHANNEL_CAPACITY: usize = 8;
/// Default broadcast capacity for capture events.
const EVENT_CHANNEL_CAPACITY: usize = 64;
/// Default broadcast capacity for 20 ms Opus audio packets.
const AUDIO_CHANNEL_CAPACITY: usize = 64;

/// Default mock capture frame rate ceiling (keeps CI CPU low while live video updates smoothly).
const MOCK_PRODUCER_MAX_FPS: u16 = 10;

/// Brief simulated HDMI blanking interval during a port switch.
const PORT_SWITCH_BLANK_DURATION: Duration = Duration::from_millis(80);

/// Resolution table for the 8 invented mock switch ports (16-aligned macroblock widths/heights
/// keeping `encode_test_frame_h264` at ~345–765 KiB for fast Chromium WebCodecs decode).
pub fn mock_port_resolution(port: u8) -> (u16, u16) {
    match port {
        1 => (640, 360),
        2 => (640, 480),
        3 => (960, 540),
        4 => (640, 360),
        5 => (960, 540),
        6 => (960, 540),
        7 => (640, 360),
        8 => (640, 360),
        _ => (640, 360),
    }
}

/// Resolve effective `(width, height, fps)` from current port and EDID override mode.
fn resolve_mode(port: u8, edid_mode: &str) -> (u16, u16, u16) {
    match edid_mode {
        "1080p60" => (960, 540, 60),
        "720p60" => (640, 360, 60),
        "1024x768" => (640, 480, 60),
        _ => {
            let (w, h) = mock_port_resolution(port);
            (w, h, 60)
        }
    }
}

fn validate_edid_mode(mode: &str) -> Result<(), HardwareError> {
    match mode {
        "auto" | "1080p60" | "720p60" | "1024x768" => Ok(()),
        other => Err(HardwareError::InvalidArgument(format!(
            "unsupported EDID mode '{other}'; expected one of auto, 1080p60, 720p60, 1024x768"
        ))),
    }
}

#[derive(Debug, Clone)]
struct MockState {
    port: u8,
    signal: bool,
    width: u16,
    height: u16,
    fps: u16,
    bitrate_kbps: u32,
    bitrate_cap_kbps: u32,
    max_fps: u16,
    edid_mode: String,
    frame_idx: u32,
    transition_seq: u64,
    pending_config_flag: bool,
}

impl MockState {
    fn new(initial_port: u8) -> Self {
        let port = if initial_port == 0 { 1 } else { initial_port };
        let (width, height, fps) = resolve_mode(port, "auto");
        Self {
            port,
            signal: true,
            width,
            height,
            fps,
            bitrate_kbps: 4000,
            bitrate_cap_kbps: 0,
            max_fps: 60,
            edid_mode: "auto".to_string(),
            frame_idx: 0,
            transition_seq: 0,
            pending_config_flag: true,
        }
    }

    fn effective_producer_fps(&self) -> u16 {
        self.max_fps.clamp(1, MOCK_PRODUCER_MAX_FPS)
    }

    fn to_status(&self) -> VideoStatus {
        VideoStatus {
            signal: self.signal,
            width: if self.signal { self.width } else { 0 },
            height: if self.signal { self.height } else { 0 },
            fps: if self.signal {
                self.fps.min(self.max_fps)
            } else {
                0
            },
            bitrate_kbps: if self.signal { self.bitrate_kbps } else { 0 },
            bitrate_cap_kbps: self.bitrate_cap_kbps,
            max_fps: self.max_fps,
            edid_mode: self.edid_mode.clone(),
        }
    }
}

struct MockInner {
    state: Mutex<MockState>,
    video_tx: broadcast::Sender<BinaryVideoFrame>,
    events_tx: broadcast::Sender<CaptureEvent>,
    audio_tx: broadcast::Sender<AudioPacket>,
    wake_producer: Notify,
    started_at: Instant,
}

impl MockInner {
    fn emit_frame_if_locked(&self, force_send: bool) -> Result<bool, HardwareError> {
        let (width, height, port, frame_idx, flags) = {
            let mut st = self.state.lock().expect("mock capture lock poisoned");
            if !st.signal {
                return Ok(false);
            }
            if !force_send && self.video_tx.receiver_count() == 0 {
                return Ok(true);
            }
            st.frame_idx = st.frame_idx.wrapping_add(1);
            let mut flags = VIDEO_FLAG_KEYFRAME;
            if st.pending_config_flag {
                flags |= VIDEO_FLAG_CONFIG;
                if self.video_tx.receiver_count() > 0 {
                    st.pending_config_flag = false;
                }
            }
            (st.width, st.height, st.port, st.frame_idx, flags)
        };

        let payload = encode_test_frame_h264(width, height, port, frame_idx);
        let pts_us = self.started_at.elapsed().as_micros() as u64;
        let frame = BinaryVideoFrame {
            flags,
            pts_us,
            width,
            height,
            payload,
        };
        if self.video_tx.send(frame).is_err() && (flags & VIDEO_FLAG_CONFIG) != 0 {
            let mut st = self.state.lock().expect("mock capture lock poisoned");
            st.pending_config_flag = true;
        }
        Ok(true)
    }
}

/// Clean-room mock video and audio capture source implementing both [`CaptureSource`] and [`AudioSource`].
pub struct MockCaptureSource {
    inner: Arc<MockInner>,
    cancel: CancellationToken,
}

impl MockCaptureSource {
    /// Create a new mock capture source on `initial_port` (1-indexed) and start its
    /// background video/audio producer tasks.
    pub fn new(initial_port: u8) -> Arc<Self> {
        let (video_tx, _) = broadcast::channel(VIDEO_CHANNEL_CAPACITY);
        let (events_tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let (audio_tx, _) = broadcast::channel(AUDIO_CHANNEL_CAPACITY);

        let inner = Arc::new(MockInner {
            state: Mutex::new(MockState::new(initial_port)),
            video_tx,
            events_tx,
            audio_tx,
            wake_producer: Notify::new(),
            started_at: Instant::now(),
        });

        let cancel = CancellationToken::new();

        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let video_inner = Arc::clone(&inner);
            let video_cancel = cancel.child_token();
            handle.spawn(async move {
                run_video_producer(video_inner, video_cancel).await;
            });

            let audio_inner = Arc::clone(&inner);
            let audio_cancel = cancel.child_token();
            handle.spawn(async move {
                run_audio_producer(audio_inner, audio_cancel).await;
            });
        }

        Arc::new(Self { inner, cancel })
    }

    /// Return the currently selected simulated port number (1-indexed).
    pub fn active_port(&self) -> u8 {
        self.inner
            .state
            .lock()
            .expect("mock capture lock poisoned")
            .port
    }
}

impl Drop for MockCaptureSource {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

async fn run_video_producer(inner: Arc<MockInner>, cancel: CancellationToken) {
    loop {
        let interval_ms = {
            let st = inner.state.lock().expect("mock capture lock poisoned");
            1000u64 / u64::from(st.effective_producer_fps())
        };
        let sleep = tokio::time::sleep(Duration::from_millis(interval_ms.max(10)));
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = inner.wake_producer.notified() => {}
            _ = sleep => {}
        }
        if cancel.is_cancelled() {
            break;
        }
        let _ = inner.emit_frame_if_locked(false);
    }
}

async fn run_audio_producer(inner: Arc<MockInner>, cancel: CancellationToken) {
    let mut ticker = tokio::time::interval(Duration::from_millis(20));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut pts_ms: u64 = 0;

    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = ticker.tick() => {
                if inner.audio_tx.receiver_count() > 0 {
                    let pkt = AudioPacket {
                        pts_ms,
                        payload: Bytes::from_static(&OPUS_SILENCE_FRAME),
                    };
                    let _ = inner.audio_tx.send(pkt);
                }
                pts_ms = pts_ms.wrapping_add(20);
            }
        }
    }
}

#[async_trait]
impl CaptureSource for MockCaptureSource {
    fn subscribe_video(&self) -> broadcast::Receiver<BinaryVideoFrame> {
        self.inner.video_tx.subscribe()
    }

    fn subscribe_events(&self) -> broadcast::Receiver<CaptureEvent> {
        self.inner.events_tx.subscribe()
    }

    fn status(&self) -> VideoStatus {
        self.inner
            .state
            .lock()
            .expect("mock capture lock poisoned")
            .to_status()
    }

    async fn snapshot_png(&self) -> Result<Bytes, HardwareError> {
        let (signal, width, height, port, frame_idx) = {
            let st = self.inner.state.lock().expect("mock capture lock poisoned");
            (st.signal, st.width, st.height, st.port, st.frame_idx)
        };
        if !signal {
            return Err(HardwareError::NoSignal);
        }

        tokio::task::spawn_blocking(move || {
            encode_test_snapshot_png(width, height, port, frame_idx)
        })
        .await
        .map_err(|e| HardwareError::Io(format!("snapshot worker failed: {e}")))?
        .map_err(HardwareError::Io)
    }

    async fn force_idr(&self) -> Result<(), HardwareError> {
        let locked = self.inner.emit_frame_if_locked(true)?;
        if !locked {
            return Err(HardwareError::NoSignal);
        }
        Ok(())
    }

    async fn configure(
        &self,
        bitrate_cap_kbps: Option<u32>,
        max_fps: Option<u16>,
    ) -> Result<(), HardwareError> {
        if let Some(fps) = max_fps
            && (fps == 0 || fps > 60)
        {
            return Err(HardwareError::InvalidArgument(format!(
                "max_fps must be between 1 and 60, got {fps}"
            )));
        }

        {
            let mut st = self.inner.state.lock().expect("mock capture lock poisoned");
            if let Some(cap) = bitrate_cap_kbps {
                st.bitrate_cap_kbps = cap;
                st.bitrate_kbps = if cap == 0 { 4000 } else { cap.min(12_000) };
            }
            if let Some(fps) = max_fps {
                st.max_fps = fps;
            }
        }
        self.inner.wake_producer.notify_one();
        Ok(())
    }

    fn has_edid(&self) -> bool {
        true
    }

    async fn set_edid(&self, mode: &str) -> Result<(), HardwareError> {
        validate_edid_mode(mode)?;

        let event = {
            let mut st = self.inner.state.lock().expect("mock capture lock poisoned");
            let prev_w = st.width;
            let prev_h = st.height;
            let (new_w, new_h, new_fps) = resolve_mode(st.port, mode);
            st.edid_mode = mode.to_string();
            st.width = new_w;
            st.height = new_h;
            st.fps = new_fps;
            st.pending_config_flag = true;
            let effective_fps = new_fps.min(st.max_fps);
            if st.signal && (prev_w != new_w || prev_h != new_h) {
                Some(CaptureEvent::ModeChanged {
                    prev_width: prev_w,
                    prev_height: prev_h,
                    width: new_w,
                    height: new_h,
                    fps: effective_fps,
                })
            } else {
                None
            }
        };

        if let Some(ev) = event {
            let _ = self.inner.events_tx.send(ev);
        }
        let _ = self.inner.emit_frame_if_locked(true);
        Ok(())
    }

    async fn notify_port_switch(&self, port: u8) -> Result<(), HardwareError> {
        if port == 0 {
            return Err(HardwareError::InvalidArgument(
                "port must be >= 1".to_string(),
            ));
        }

        let (was_locked, prev_w, prev_h, seq) = {
            let mut st = self.inner.state.lock().expect("mock capture lock poisoned");
            // Switching to the already-active port while signal is locked emits NO video
            // transition, enabling honest `no_transition_observed` testing.
            if st.port == port && st.signal {
                return Ok(());
            }
            let was_locked = st.signal;
            let prev_w = st.width;
            let prev_h = st.height;
            st.port = port;
            st.signal = false;
            st.transition_seq = st.transition_seq.wrapping_add(1);
            (was_locked, prev_w, prev_h, st.transition_seq)
        };

        if was_locked {
            let _ = self.inner.events_tx.send(CaptureEvent::SignalLost);
        }

        tokio::select! {
            _ = self.cancel.cancelled() => return Ok(()),
            _ = tokio::time::sleep(PORT_SWITCH_BLANK_DURATION) => {}
        }

        let locked_events = {
            let mut st = self.inner.state.lock().expect("mock capture lock poisoned");
            // Abort if a newer switch or explicit signal toggle superseded this transition.
            if st.transition_seq != seq {
                return Ok(());
            }
            let (new_w, new_h, new_fps) = resolve_mode(port, &st.edid_mode);
            st.width = new_w;
            st.height = new_h;
            st.fps = new_fps;
            st.signal = true;
            st.pending_config_flag = true;
            let effective_fps = new_fps.min(st.max_fps);
            let mut events = vec![CaptureEvent::SignalLocked {
                width: new_w,
                height: new_h,
                fps: effective_fps,
            }];
            if was_locked && (prev_w != new_w || prev_h != new_h) {
                events.push(CaptureEvent::ModeChanged {
                    prev_width: prev_w,
                    prev_height: prev_h,
                    width: new_w,
                    height: new_h,
                    fps: effective_fps,
                });
            }
            events
        };

        for ev in locked_events {
            let _ = self.inner.events_tx.send(ev);
        }
        let _ = self.inner.emit_frame_if_locked(true);
        Ok(())
    }

    async fn set_simulated_signal(&self, present: bool) -> Result<(), HardwareError> {
        let event = {
            let mut st = self.inner.state.lock().expect("mock capture lock poisoned");
            if st.signal == present {
                return Ok(());
            }
            st.transition_seq = st.transition_seq.wrapping_add(1);
            st.signal = present;
            if present {
                let (new_w, new_h, new_fps) = resolve_mode(st.port, &st.edid_mode);
                st.width = new_w;
                st.height = new_h;
                st.fps = new_fps;
                st.pending_config_flag = true;
                Some(CaptureEvent::SignalLocked {
                    width: st.width,
                    height: st.height,
                    fps: st.fps.min(st.max_fps),
                })
            } else {
                Some(CaptureEvent::SignalLost)
            }
        };

        if let Some(ev) = event {
            let _ = self.inner.events_tx.send(ev);
        }
        if present {
            let _ = self.inner.emit_frame_if_locked(true);
        }
        Ok(())
    }
}

#[async_trait]
impl AudioSource for MockCaptureSource {
    fn has_audio(&self) -> bool {
        true
    }

    fn subscribe_audio(&self) -> broadcast::Receiver<AudioPacket> {
        self.inner.audio_tx.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn produces_annex_b_keyframes_and_opus_silence() {
        let src = MockCaptureSource::new(1);
        let mut vrx = src.subscribe_video();
        let mut arx = src.subscribe_audio();

        src.force_idr().await.expect("force_idr succeeds");
        let frame = tokio::time::timeout(Duration::from_secs(2), vrx.recv())
            .await
            .expect("frame timeout")
            .expect("frame recv");
        assert!(frame.is_keyframe());
        assert_eq!(frame.width, 640);
        assert_eq!(frame.height, 360);
        assert_eq!(&frame.payload[0..5], &[0x00, 0x00, 0x00, 0x01, 0x67]);

        let audio = tokio::time::timeout(Duration::from_secs(2), arx.recv())
            .await
            .expect("audio timeout")
            .expect("audio recv");
        assert_eq!(audio.payload.as_ref(), &OPUS_SILENCE_FRAME);
        assert!(src.has_audio());
    }

    #[tokio::test]
    async fn port_switch_emits_transition_and_same_port_emits_none() {
        let src = MockCaptureSource::new(1);
        let mut erx = src.subscribe_events();

        // Switching to the already-active port while locked must emit NO transition.
        src.notify_port_switch(1).await.expect("same port switch");
        assert!(matches!(
            erx.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));

        // Switching from port 1 (640x360) to port 2 (640x480) emits SignalLost -> SignalLocked -> ModeChanged.
        src.notify_port_switch(2).await.expect("switch to port 2");
        assert_eq!(erx.recv().await.unwrap(), CaptureEvent::SignalLost);
        assert_eq!(
            erx.recv().await.unwrap(),
            CaptureEvent::SignalLocked {
                width: 640,
                height: 480,
                fps: 60
            }
        );
        assert_eq!(
            erx.recv().await.unwrap(),
            CaptureEvent::ModeChanged {
                prev_width: 640,
                prev_height: 360,
                width: 640,
                height: 480,
                fps: 60
            }
        );
        let st = src.status();
        assert_eq!((st.width, st.height), (640, 480));
        assert_eq!(src.active_port(), 2);
    }

    #[tokio::test]
    async fn simulated_signal_loss_blocks_snapshot_and_recovers() {
        let src = MockCaptureSource::new(3);
        let png = src.snapshot_png().await.expect("snapshot while locked");
        assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");

        src.set_simulated_signal(false)
            .await
            .expect("drop simulated signal");
        assert!(!src.status().signal);
        assert!(matches!(
            src.snapshot_png().await,
            Err(HardwareError::NoSignal)
        ));
        assert!(matches!(
            src.force_idr().await,
            Err(HardwareError::NoSignal)
        ));

        src.set_simulated_signal(true)
            .await
            .expect("restore simulated signal");
        assert!(src.status().signal);
        let png2 = src.snapshot_png().await.expect("snapshot restored");
        assert_eq!(&png2[0..8], b"\x89PNG\r\n\x1a\n");
    }

    #[tokio::test]
    async fn edid_and_configure_validation() {
        let src = MockCaptureSource::new(1);
        assert!(matches!(
            src.set_edid("invalid").await,
            Err(HardwareError::InvalidArgument(_))
        ));
        assert!(matches!(
            src.configure(None, Some(0)).await,
            Err(HardwareError::InvalidArgument(_))
        ));
        assert!(matches!(
            src.configure(None, Some(120)).await,
            Err(HardwareError::InvalidArgument(_))
        ));

        let mut erx = src.subscribe_events();
        src.set_edid("1080p60").await.expect("valid edid");
        assert_eq!(src.status().edid_mode, "1080p60");
        assert_eq!((src.status().width, src.status().height), (960, 540));
        assert!(matches!(
            erx.recv().await.unwrap(),
            CaptureEvent::ModeChanged {
                prev_width: 640,
                prev_height: 360,
                width: 960,
                height: 540,
                ..
            }
        ));

        src.configure(Some(2500), Some(15))
            .await
            .expect("configure valid");
        let st = src.status();
        assert_eq!(st.bitrate_cap_kbps, 2500);
        assert_eq!(st.max_fps, 15);
        assert_eq!(st.fps, 15);
    }

    #[tokio::test]
    async fn noop_simulated_signal_does_not_abort_in_flight_port_switch() {
        let src = MockCaptureSource::new(1);
        let mut erx = src.subscribe_events();

        let switch_src = Arc::clone(&src);
        let switch_task = tokio::spawn(async move { switch_src.notify_port_switch(2).await });

        let first = tokio::time::timeout(Duration::from_secs(2), erx.recv())
            .await
            .expect("signal lost timeout")
            .expect("signal lost recv");
        assert_eq!(first, CaptureEvent::SignalLost);

        // No-op call while already blanked must not increment transition_seq or abort the switch.
        src.set_simulated_signal(false)
            .await
            .expect("noop signal false");

        switch_task.await.expect("switch join").expect("switch ok");

        let locked = tokio::time::timeout(Duration::from_secs(2), erx.recv())
            .await
            .expect("signal locked timeout")
            .expect("signal locked recv");
        assert_eq!(
            locked,
            CaptureEvent::SignalLocked {
                width: 640,
                height: 480,
                fps: 60,
            }
        );
        assert!(src.status().signal);
        assert_eq!((src.status().width, src.status().height), (640, 480));
    }

    #[tokio::test]
    async fn restoring_simulated_signal_during_switch_blank_uses_new_port_mode() {
        let src = MockCaptureSource::new(1);
        assert_eq!((src.status().width, src.status().height), (640, 360));
        let mut erx = src.subscribe_events();

        let switch_src = Arc::clone(&src);
        let switch_task = tokio::spawn(async move { switch_src.notify_port_switch(2).await });

        let first = tokio::time::timeout(Duration::from_secs(2), erx.recv())
            .await
            .expect("signal lost timeout")
            .expect("signal lost recv");
        assert_eq!(first, CaptureEvent::SignalLost);

        // Restoring signal mid-blank must resolve port 2's dimensions (640x480), not port 1's (640x360).
        src.set_simulated_signal(true)
            .await
            .expect("restore signal mid-blank");

        let locked = tokio::time::timeout(Duration::from_secs(2), erx.recv())
            .await
            .expect("signal locked timeout")
            .expect("signal locked recv");
        assert_eq!(
            locked,
            CaptureEvent::SignalLocked {
                width: 640,
                height: 480,
                fps: 60,
            }
        );
        assert_eq!((src.status().width, src.status().height), (640, 480));

        switch_task.await.expect("switch join").expect("switch ok");
    }

    #[tokio::test]
    async fn pending_config_flag_preserved_when_no_video_receivers() {
        let src = MockCaptureSource::new(1);

        // Emit frames with zero subscribers; pending_config_flag must NOT be consumed.
        assert!(src.inner.emit_frame_if_locked(false).expect("emit idle"));
        assert!(src.inner.emit_frame_if_locked(false).expect("emit idle 2"));
        assert!(src.inner.state.lock().expect("lock").pending_config_flag);

        // Once a receiver subscribes, the first delivered frame carries VIDEO_FLAG_CONFIG.
        let mut vrx = src.subscribe_video();
        src.force_idr().await.expect("force idr");
        let frame = tokio::time::timeout(Duration::from_secs(2), vrx.recv())
            .await
            .expect("frame timeout")
            .expect("frame recv");
        assert_ne!(frame.flags & VIDEO_FLAG_CONFIG, 0);
        assert!(!src.inner.state.lock().expect("lock").pending_config_flag);
    }
}

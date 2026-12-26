//! Hotkeys provide no readback. Record the request separately from HDMI evidence.
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use kvmkit_core::{
    config::{SwitchConfig, SwitchKind, SwitchPortConfig},
    protocol::{CaptureEvent, SwitchEvidence, SwitchState, VideoStatus},
    traits::{CaptureSource, HardwareError},
};
use tokio::sync::broadcast;

use crate::hid::HidEngine;

pub struct SwitchCoordinator {
    cfg: SwitchConfig,
    hid: Arc<HidEngine>,
    capture: Arc<dyn CaptureSource>,
    state: Mutex<SwitchState>,
    changes: broadcast::Sender<()>,
}

impl SwitchCoordinator {
    pub fn new(cfg: SwitchConfig, hid: Arc<HidEngine>, capture: Arc<dyn CaptureSource>) -> Self {
        let state = SwitchState {
            configured: cfg.kind == SwitchKind::HidHotkey,
            has_readback: false,
            last_requested_port: None,
            last_requested_name: None,
            pending_port: None,
            evidence: SwitchEvidence::Idle,
            detail: String::new(),
        };
        Self {
            cfg,
            hid,
            capture,
            state: Mutex::new(state),
            changes: broadcast::channel(16).0,
        }
    }

    pub fn state(&self) -> SwitchState {
        self.state.lock().unwrap().clone()
    }
    pub fn ports(&self) -> &[SwitchPortConfig] {
        &self.cfg.ports
    }
    pub fn subscribe_changes(&self) -> broadcast::Receiver<()> {
        self.changes.subscribe()
    }

    fn publish(&self, state: SwitchState) {
        *self.state.lock().unwrap() = state;
        let _ = self.changes.send(());
    }

    pub async fn request_port(
        &self,
        port: u8,
        principal_id: &str,
    ) -> Result<SwitchState, HardwareError> {
        if self.cfg.kind != SwitchKind::HidHotkey {
            return Err(HardwareError::Unsupported(
                "no HID hotkey switch configured".into(),
            ));
        }
        let target = self
            .cfg
            .ports
            .iter()
            .find(|p| p.port == port && port != 0)
            .ok_or_else(|| HardwareError::InvalidArgument("unknown switch port".into()))?;
        let mut pending = {
            let mut state = self.state.lock().unwrap();
            if state.pending_port.is_some() {
                return Err(HardwareError::Conflict("port switch in progress".into()));
            }
            let before = state.clone();
            state.pending_port = Some(port);
            state.evidence = SwitchEvidence::Sending;
            state.detail = "Sending hotkeys".into();
            let _ = self.changes.send(());
            Pending {
                coordinator: self,
                fallback: Some(before),
            }
        };

        let mut keys = self.cfg.hotkey_prefix.clone();
        keys.extend(port.to_string().chars().map(|digit| digit.to_string()));
        let events = self.capture.subscribe_events();
        let before = self.capture.status();
        self.hid
            .run_hotkey_sequence(
                principal_id,
                &keys,
                Duration::from_millis(self.cfg.key_hold_ms),
                Duration::from_millis(self.cfg.inter_key_ms),
            )
            .await?;

        let mut state = self.state();
        state.last_requested_port = Some(port);
        state.last_requested_name = Some(target.name.clone());
        state.evidence = SwitchEvidence::WatchingVideo;
        state.detail = "Watching HDMI signal".into();
        self.publish(state.clone());
        pending.fallback = Some(SwitchState {
            pending_port: None,
            evidence: SwitchEvidence::Idle,
            detail: "Observation interrupted".into(),
            ..state.clone()
        });

        self.capture.notify_port_switch(port).await?;
        let (evidence, detail) = observe(
            events,
            before,
            Duration::from_millis(self.cfg.observe_timeout_ms),
        )
        .await?;
        state.evidence = evidence;
        state.detail = detail.into();
        state.pending_port = None;
        pending.fallback = None;
        self.publish(state.clone());
        Ok(state)
    }
}

// A dropped IPC/HTTP future must not wedge the next request, or erase the
// previous observation when HID rejects a conflicting request.
struct Pending<'a> {
    coordinator: &'a SwitchCoordinator,
    fallback: Option<SwitchState>,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        if let Some(state) = self.fallback.take() {
            self.coordinator.publish(state);
        }
    }
}

async fn observe(
    mut events: broadcast::Receiver<CaptureEvent>,
    before: VideoStatus,
    timeout: Duration,
) -> Result<(SwitchEvidence, &'static str), HardwareError> {
    use SwitchEvidence::*;
    let mut lost = false;
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let event = tokio::select! {
            biased;
            _ = tokio::time::sleep_until(deadline) => {
                return Ok(if lost || !before.signal { (Timeout, "No HDMI signal") }
                    else { (NoTransitionObserved, "No HDMI transition observed") });
            }
            event = events.recv() => event.map_err(|_| HardwareError::Io("HDMI event stream interrupted".into()))?,
        };
        match event {
            CaptureEvent::SignalLost => lost = true,
            CaptureEvent::ModeChanged { .. } => return Ok((VideoChanged, "Video mode changed")),
            CaptureEvent::SignalLocked { width, height, .. } => {
                if !before.signal {
                    return Ok((VideoDetected, "Video detected"));
                }
                if (width, height) != (before.width, before.height) {
                    return Ok((VideoChanged, "Video mode changed"));
                }
                if lost {
                    return Ok((VideoReturned, "Video returned"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        capture::MockCaptureSource,
        hid::mock::{MockGadgetManager, MockHidSink, Report},
    };
    use kvmkit_core::{config::mock_switch_config, traits::SystemClock};

    fn setup() -> (SwitchCoordinator, Arc<MockHidSink>) {
        let sink = Arc::new(MockHidSink::new());
        let hid = Arc::new(HidEngine::new(
            sink.clone(),
            Arc::new(MockGadgetManager::new()),
            Arc::new(SystemClock),
        ));
        let cfg = SwitchConfig {
            key_hold_ms: 0,
            inter_key_ms: 0,
            observe_timeout_ms: 10,
            ..mock_switch_config()
        };
        (
            SwitchCoordinator::new(cfg, hid, MockCaptureSource::new(1)),
            sink,
        )
    }

    #[tokio::test]
    async fn hotkeys_and_buffered_video_transitions_never_claim_readback() {
        let (switch, sink) = setup();
        let mut changes = switch.subscribe_changes();
        let state = switch.request_port(4, "one").await.unwrap();
        assert_eq!(state.evidence, SwitchEvidence::VideoReturned);
        assert!(!state.has_readback);
        assert_eq!(state.last_requested_port, Some(4));
        assert_eq!(
            state.last_requested_name.as_deref(),
            Some(switch.ports()[3].name.as_str())
        );
        assert_eq!(state.pending_port, None);
        assert!(changes.len() >= 3);
        changes.try_recv().unwrap();
        let reports = sink.reports();
        assert_eq!(reports[3], Report::Keyboard([1, 0, 0, 0, 0, 0, 0, 0]));
        assert_eq!(reports[4], Report::Keyboard([0; 8]));
        assert_eq!(reports[5], reports[3]);
        assert_eq!(reports[7], Report::Keyboard([0, 0, 33, 0, 0, 0, 0, 0]));
        assert_eq!(
            switch.request_port(2, "one").await.unwrap().evidence,
            SwitchEvidence::VideoChanged
        );
        assert_eq!(
            switch.request_port(2, "one").await.unwrap().evidence,
            SwitchEvidence::NoTransitionObserved
        );
        switch.capture.set_simulated_signal(false).await.unwrap();
        assert_eq!(
            switch.request_port(3, "one").await.unwrap().evidence,
            SwitchEvidence::VideoDetected
        );
    }

    #[tokio::test]
    async fn rejects_unknown_disabled_and_busy_without_lingering_pending_state() {
        let (mut switch, sink) = setup();
        let before = switch.state();
        assert!(matches!(
            switch.request_port(99, "one").await,
            Err(HardwareError::InvalidArgument(_))
        ));
        assert!(sink.reports().is_empty());
        switch
            .hid
            .start_bios_hold("two", "F1".into(), 120)
            .await
            .unwrap();
        assert!(matches!(
            switch.request_port(1, "one").await,
            Err(HardwareError::Conflict(_))
        ));
        assert_eq!(before, switch.state());
        switch.hid.cancel_job().await.unwrap();
        switch.cfg.kind = SwitchKind::None;
        assert!(matches!(
            switch.request_port(1, "one").await,
            Err(HardwareError::Unsupported(_))
        ));
    }

    #[tokio::test]
    async fn overlapping_and_dropped_requests() {
        let (mut switch, _) = setup();
        switch.cfg.key_hold_ms = 60_000;
        {
            let mut request = std::pin::pin!(switch.request_port(1, "one"));
            assert!(futures_util::poll!(request.as_mut()).is_pending());
            assert_eq!(switch.state().pending_port, Some(1));
            assert_eq!(switch.state().evidence, SwitchEvidence::Sending);
            assert!(matches!(
                switch.request_port(2, "two").await,
                Err(HardwareError::Conflict(_))
            ));
        }
        assert!(switch.state().pending_port.is_none());
        assert_eq!(switch.state().evidence, SwitchEvidence::Idle);
    }

    #[tokio::test]
    async fn loss_without_return_and_explicit_mode_change() {
        let (switch, _) = setup();
        let (tx, rx) = broadcast::channel(8);
        tx.send(CaptureEvent::SignalLost).unwrap();
        let (evidence, _) = observe(rx, switch.capture.status(), Duration::from_millis(5))
            .await
            .unwrap();
        assert_eq!(evidence, SwitchEvidence::Timeout);
        let rx = tx.subscribe();
        tx.send(CaptureEvent::ModeChanged {
            prev_width: 640,
            prev_height: 360,
            width: 640,
            height: 480,
            fps: 60,
        })
        .unwrap();
        assert_eq!(
            observe(rx, switch.capture.status(), Duration::from_secs(1))
                .await
                .unwrap()
                .0,
            SwitchEvidence::VideoChanged
        );
    }
}

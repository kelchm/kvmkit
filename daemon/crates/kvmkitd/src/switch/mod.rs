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
use tokio::sync::broadcast::{self, error::RecvError};
use tokio_util::sync::CancellationToken;

use crate::hid::HidEngine;

pub struct SwitchCoordinator {
    cfg: SwitchConfig,
    hid: Arc<HidEngine>,
    capture: Arc<dyn CaptureSource>,
    current: Mutex<Current>,
    changes: broadcast::Sender<()>,
}

struct Current {
    state: SwitchState,
    active: Option<CancellationToken>,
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
            current: Mutex::new(Current {
                state,
                active: None,
            }),
            changes: broadcast::channel(16).0,
        }
    }

    pub fn state(&self) -> SwitchState {
        self.current.lock().unwrap().state.clone()
    }

    pub fn cancel_active(&self) {
        if let Some(cancel) = &self.current.lock().unwrap().active {
            cancel.cancel();
        }
    }

    pub fn ports(&self) -> &[SwitchPortConfig] {
        &self.cfg.ports
    }
    pub fn subscribe_changes(&self) -> broadcast::Receiver<()> {
        self.changes.subscribe()
    }

    fn publish(&self, state: SwitchState) {
        let mut current = self.current.lock().unwrap();
        if state.pending_port.is_none() {
            current.active = None;
        }
        current.state = state;
        let _ = self.changes.send(());
    }

    pub async fn request_port(
        &self,
        port: u8,
        principal_id: &str,
    ) -> Result<SwitchState, HardwareError> {
        self.request_port_with_cancel(port, principal_id, CancellationToken::new())
            .await
    }

    pub async fn request_port_with_cancel(
        &self,
        port: u8,
        principal_id: &str,
        principal_cancel: CancellationToken,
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
        let cancel = principal_cancel.child_token();
        let mut pending = {
            let mut current = self.current.lock().unwrap();
            if current.active.is_some() {
                return Err(HardwareError::Conflict("port switch in progress".into()));
            }
            current.active = Some(cancel.clone());
            let state = &mut current.state;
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
            .run_hotkey_sequence_with_cancel(
                principal_id,
                &keys,
                Duration::from_millis(self.cfg.key_hold_ms),
                Duration::from_millis(self.cfg.inter_key_ms),
                cancel.clone(),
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

        // Dropping the request during simulated HDMI blanking must not
        // interrupt the transition before the capture source relocks.
        let capture = self.capture.clone();
        let transition = tokio::spawn(async move { capture.notify_port_switch(port).await });
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(HardwareError::Conflict("switch cancelled".into())),
            result = transition => result.map_err(|_| HardwareError::Io("capture transition interrupted".into()))??,
        }
        let (evidence, detail) = observe(
            events,
            before,
            Duration::from_millis(self.cfg.observe_timeout_ms),
            cancel,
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
    cancel: CancellationToken,
) -> Result<(SwitchEvidence, &'static str), HardwareError> {
    use SwitchEvidence::*;
    let mut lost = false;
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let event = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(HardwareError::Conflict("switch cancelled".into())),
            _ = tokio::time::sleep_until(deadline) => {
                return Ok(if lost || !before.signal { (Timeout, "No HDMI signal") }
                    else { (NoTransitionObserved, "No HDMI transition observed") });
            }
            event = events.recv() => match event {
                Ok(event) => event,
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return Err(HardwareError::Io("HDMI event stream interrupted".into())),
            },
        };
        match event {
            CaptureEvent::SignalLost => lost = true,
            CaptureEvent::ModeChanged { .. } => return Ok((VideoChanged, "Video mode changed")),
            CaptureEvent::SignalLocked { width, height, fps } => {
                if !before.signal {
                    return Ok((VideoDetected, "Video detected"));
                }
                if (width, height, fps) != (before.width, before.height, before.fps) {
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
        assert_eq!(reports[2], Report::Keyboard([1, 0, 0, 0, 0, 0, 0, 0]));
        assert_eq!(reports[3], Report::Keyboard([0; 8]));
        assert_eq!(reports[4], reports[2]);
        assert_eq!(reports[6], Report::Keyboard([0, 0, 33, 0, 0, 0, 0, 0]));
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
    async fn lagged_observer_still_detects_refresh_only_changes() {
        let (switch, _) = setup();
        let before = switch.capture.status();
        let (tx, rx) = broadcast::channel(1);
        tx.send(CaptureEvent::SignalLost).unwrap();
        tx.send(CaptureEvent::SignalLocked {
            width: before.width,
            height: before.height,
            fps: before.fps + 1,
        })
        .unwrap();
        let (evidence, _) = observe(rx, before, Duration::from_secs(1), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(evidence, SwitchEvidence::VideoChanged);
    }

    #[tokio::test]
    async fn revocation_blocks_hotkeys_and_interrupts_observation() {
        let (mut switch, sink) = setup();
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(matches!(
            switch.request_port_with_cancel(2, "one", cancel).await,
            Err(HardwareError::Conflict(_))
        ));
        assert!(sink.reports().is_empty());
        assert_eq!(switch.state().pending_port, None);

        switch.cfg.observe_timeout_ms = 60_000;
        let cancel = CancellationToken::new();
        let mut changes = switch.subscribe_changes();
        let mut request = std::pin::pin!(switch.request_port_with_cancel(1, "one", cancel.clone()));
        tokio::time::timeout(Duration::from_secs(2), async {
            while switch.state().evidence != SwitchEvidence::WatchingVideo {
                tokio::select! {
                    result = &mut request => panic!("observation ended early: {result:?}"),
                    _ = changes.recv() => (),
                }
            }
            cancel.cancel();
            assert!(matches!(request.await, Err(HardwareError::Conflict(_))));
        })
        .await
        .expect("switch did not stop after revocation");
        let state = switch.state();
        assert_eq!(state.pending_port, None);
        assert_eq!(state.last_requested_port, Some(1));
        assert_eq!(state.evidence, SwitchEvidence::Idle);
    }

    #[tokio::test]
    async fn cancellation_stops_observation_without_revoking_the_principal() {
        let (mut switch, _) = setup();
        switch.cfg.observe_timeout_ms = 60_000;
        let principal = CancellationToken::new();
        let mut changes = switch.subscribe_changes();
        let mut request =
            std::pin::pin!(switch.request_port_with_cancel(1, "one", principal.clone()));
        tokio::time::timeout(Duration::from_secs(2), async {
            while switch.state().evidence != SwitchEvidence::WatchingVideo {
                tokio::select! {
                    result = &mut request => panic!("observation ended early: {result:?}"),
                    _ = changes.recv() => (),
                }
            }
            switch.cancel_active();
            assert!(matches!(request.await, Err(HardwareError::Conflict(_))));
        })
        .await
        .expect("switch ignored cancellation");
        assert!(!principal.is_cancelled());
        assert_eq!(switch.state().pending_port, None);
        assert_eq!(switch.state().last_requested_port, Some(1));
        switch
            .request_port_with_cancel(2, "one", principal)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn dropping_request_during_blanking_still_restores_signal() {
        let (switch, _) = setup();
        let mut events = switch.capture.subscribe_events();
        tokio::time::timeout(Duration::from_secs(2), async {
            {
                let mut request = std::pin::pin!(switch.request_port(2, "one"));
                tokio::select! {
                    result = &mut request => panic!("transition ended early: {result:?}"),
                    event = events.recv() => assert!(matches!(event, Ok(CaptureEvent::SignalLost))),
                }
            }
            assert_eq!(switch.state().pending_port, None);
            assert!(matches!(
                events.recv().await,
                Ok(CaptureEvent::SignalLocked { .. })
            ));
            assert!(switch.capture.status().signal);
        })
        .await
        .expect("capture did not relock after the request was dropped");
    }

    #[tokio::test]
    async fn loss_without_return_and_explicit_mode_change() {
        let (switch, _) = setup();
        let (tx, rx) = broadcast::channel(8);
        tx.send(CaptureEvent::SignalLost).unwrap();
        let (evidence, _) = observe(
            rx,
            switch.capture.status(),
            Duration::from_millis(5),
            CancellationToken::new(),
        )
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
            observe(
                rx,
                switch.capture.status(),
                Duration::from_secs(1),
                CancellationToken::new()
            )
            .await
            .unwrap()
            .0,
            SwitchEvidence::VideoChanged
        );
    }
}

use std::{
    collections::VecDeque,
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    time::{Instant, SystemTime},
};

use kvmkit_core::traits::SystemClock;

use super::{
    mock::{MockGadgetManager, MockHidSink, Report::*},
    *,
};

fn setup() -> (HidEngine, Arc<MockHidSink>, Arc<MockGadgetManager>) {
    let sink = Arc::new(MockHidSink::new());
    let gadget = Arc::new(MockGadgetManager::new());
    (
        HidEngine::new(sink.clone(), gadget.clone(), Arc::new(SystemClock)),
        sink,
        gadget,
    )
}

fn neutral() -> [mock::Report; 2] {
    [Keyboard(KEYBOARD_NEUTRAL), Relative(REL_MOUSE_NEUTRAL)]
}

async fn until(engine: &HidEngine, predicate: impl Fn() -> bool) {
    let mut changes = engine.subscribe_changes();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !predicate() {
            if let Err(broadcast::error::RecvError::Closed) = changes.recv().await {
                panic!("HID changes closed");
            }
        }
    })
    .await
    .expect("HID condition not observed");
}

#[tokio::test]
async fn lease_takeover_and_stale_cleanup() {
    let (hid, sink, _) = setup();
    let first = hid.acquire_capture("one", 10).await.unwrap();
    assert_eq!(sink.reports(), neutral());
    hid.send_key_event(10, first, "Ctrl", true, 0)
        .await
        .unwrap();
    assert_eq!(hid.status().held_modifiers, ["Ctrl"]);
    let next = hid.acquire_capture("two", 11).await.unwrap();
    assert!(next > first);
    assert!(hid.status().held_modifiers.is_empty());
    assert!(sink.reports().ends_with(&neutral()));
    let reports = sink.reports();
    hid.release_for_owner(10, first).await.unwrap();
    hid.release_for_owner(10, next).await.unwrap();
    hid.release_for_owner(11, first).await.unwrap();
    hid.release_for_principal("one").await.unwrap();
    assert!(
        hid.send_key_event(10, first, "KeyA", true, 0)
            .await
            .is_err()
    );
    assert!(hid.send_mouse_abs(11, first, 100, 1, 1, 0).await.is_err());
    assert_eq!(reports, sink.reports());
    hid.send_mouse_abs(11, next, u16::MAX, 256, 0xff, -1)
        .await
        .unwrap();
    hid.send_mouse_rel(11, next, -2, 3, 1, 0).await.unwrap();
    assert!(sink.reports().ends_with(&[
        Absolute([31, 255, 127, 0, 1, 255]),
        Relative([1, 254, 3, 0])
    ]));
    hid.release_for_owner(11, next).await.unwrap();
    assert!(sink.reports().ends_with(&[
        Keyboard(KEYBOARD_NEUTRAL),
        Absolute([0, 255, 127, 0, 1, 0]),
        Relative(REL_MOUSE_NEUTRAL)
    ]));
    assert!(hid.send_mouse_rel(11, next, 0, 0, 0, 0).await.is_err());
}

#[tokio::test]
async fn absolute_release_retries_at_last_position_then_stops_replaying_it() {
    let (hid, sink, _) = setup();
    let generation = hid.acquire_capture("one", 1).await.unwrap();
    assert_eq!(sink.reports(), neutral());
    hid.send_mouse_abs(1, generation, 123, 456, 1, 1)
        .await
        .unwrap();
    hid.send_mouse_abs(1, generation, 789, 321, 3, -1)
        .await
        .unwrap();
    sink.set_stalled(true);
    assert!(hid.release_all().await.is_err());
    sink.set_stalled(false);
    hid.acquire_capture("two", 2).await.unwrap();
    assert!(sink.reports().ends_with(&[
        Keyboard(KEYBOARD_NEUTRAL),
        Absolute(abs_mouse_neutral_at(789, 321)),
        Relative(REL_MOUSE_NEUTRAL)
    ]));
    hid.release_all().await.unwrap();
    assert!(sink.reports().ends_with(&neutral()));
}

#[tokio::test]
async fn zero_budget_mock_writes_do_not_reach_any_endpoint() {
    let sink = MockHidSink::new();
    for result in [
        sink.write_keyboard([1; 8], Duration::ZERO).await,
        sink.write_abs_mouse([1; 6], Duration::ZERO).await,
        sink.write_rel_mouse([1; 4], Duration::ZERO).await,
    ] {
        assert!(matches!(result, Err(HardwareError::HidTimeout)));
    }
    assert!(sink.reports().is_empty());
    assert_eq!(sink.write_stalls(), 3);
}

#[tokio::test]
async fn six_keys_repeat_modifier_and_keyup() {
    let (hid, sink, _) = setup();
    let generation = hid.acquire_capture("one", 10).await.unwrap();
    for code in [
        "ShiftRight",
        "KeyA",
        "KeyA",
        "KeyB",
        "KeyC",
        "KeyD",
        "KeyE",
        "KeyF",
    ] {
        hid.send_key_event(10, generation, code, true, 0)
            .await
            .unwrap();
    }
    assert_eq!(
        sink.reports().last(),
        Some(&Keyboard([32, 0, 4, 5, 6, 7, 8, 9]))
    );
    for code in ["KeyG", "Unknown"] {
        assert!(matches!(
            hid.send_key_event(10, generation, code, true, 0).await,
            Err(HardwareError::InvalidArgument(_))
        ));
    }
    hid.send_key_event(10, generation, "KeyB", false, 0)
        .await
        .unwrap();
    hid.send_key_event(10, generation, "ShiftRight", false, 32)
        .await
        .unwrap();
    assert_eq!(
        sink.reports().last(),
        Some(&Keyboard([0, 0, 4, 6, 7, 8, 9, 0]))
    );
}

#[tokio::test]
async fn failed_release_blocks_then_recovers_without_a_replug() {
    let (hid, sink, _) = setup();
    let generation = hid.acquire_capture("one", 1).await.unwrap();
    sink.set_stalled(true);
    assert!(matches!(
        hid.release_for_owner(1, generation).await,
        Err(HardwareError::HidTimeout)
    ));
    assert_eq!(hid.status().write_stalls_total, 2);
    assert!(hid.status().pending_neutral);
    assert!(matches!(
        hid.acquire_capture("two", 2).await,
        Err(HardwareError::PendingNeutral)
    ));
    assert!(matches!(
        hid.start_paste("two", "a".into(), 0).await,
        Err(HardwareError::PendingNeutral)
    ));
    sink.set_stalled(false);
    let next = hid.acquire_capture("two", 2).await.unwrap();
    assert!(!hid.status().pending_neutral);
    assert_eq!(sink.reports().len(), 4);
    sink.set_disconnected(true);
    assert!(matches!(
        hid.send_key_event(2, next, "KeyA", true, 0).await,
        Err(HardwareError::HidDisconnected)
    ));
    assert!(matches!(
        hid.send_mouse_rel(2, next, 1, 2, 3, 4).await,
        Err(HardwareError::PendingNeutral)
    ));
    sink.set_disconnected(false);
    hid.send_mouse_rel(2, next, 1, 2, 3, 4).await.unwrap();
    assert_eq!(&sink.reports()[4..6], &neutral());
    assert_eq!(sink.reports().last(), Some(&Relative([3, 1, 2, 4])));
    assert!(!hid.status().pending_neutral);
}

#[tokio::test]
async fn paste_excludes_jobs_and_principal_cancellation_cannot_release_next_lease() {
    let (hid, sink, _) = setup();
    let generation = hid.acquire_capture("old", 2).await.unwrap();
    hid.start_paste("one", "aB".into(), 10_000).await.unwrap();
    until(&hid, || {
        hid.status()
            .active_job
            .is_some_and(|job| job.progress == 1 && job.total == 2)
    })
    .await;
    hid.release_for_owner(2, generation).await.unwrap();
    hid.release_for_principal("other").await.unwrap();
    assert!(matches!(
        hid.acquire_capture("two", 3).await,
        Err(HardwareError::Conflict(_))
    ));
    assert!(matches!(
        hid.start_bios_hold("two", "F2".into(), 1).await,
        Err(HardwareError::Conflict(_))
    ));
    assert!(matches!(
        hid.attach_media_image(Path::new("test.iso")).await,
        Err(HardwareError::Conflict(_))
    ));
    assert!(matches!(
        hid.send_key_combo("two", &["Del".into()]).await,
        Err(HardwareError::Conflict(_))
    ));
    assert!(matches!(
        hid.run_hotkey_sequence("two", &["1".into()], Duration::ZERO, Duration::ZERO)
            .await,
        Err(HardwareError::Conflict(_))
    ));
    hid.release_for_principal("one").await.unwrap();
    assert_eq!(hid.last_paste_outcome(), Some(PasteOutcome::Cancelled(1)));
    assert!(hid.status().active_job.is_none());
    assert!(sink.reports().ends_with(&neutral()));
    let new = hid.acquire_capture("two", 3).await.unwrap();
    hid.send_key_event(3, new, "Alt", true, 0).await.unwrap();
    assert_eq!(hid.status().held_modifiers, ["Alt"]);
}

#[tokio::test]
async fn paste_preflight_progress_and_completion() {
    let (hid, sink, _) = setup();
    for delay in [10_001, u64::MAX] {
        assert!(matches!(
            hid.start_paste("one", "a".into(), delay).await,
            Err(HardwareError::InvalidArgument(message)) if message == "paste delay_ms must be <= 10000"
        ));
    }
    for text in ["sensitive☃".to_owned(), "x".repeat(16385)] {
        let error = hid.start_paste("one", text, 0).await.unwrap_err();
        assert!(!error.to_string().contains("sensitive"));
    }
    assert!(sink.reports().is_empty());
    hid.start_paste("one", "A!".into(), 0).await.unwrap();
    until(&hid, || hid.status().active_job.is_none()).await;
    assert_eq!(
        &sink.reports()[2..6],
        &[
            Keyboard([2, 0, 4, 0, 0, 0, 0, 0]),
            Keyboard([0; 8]),
            Keyboard([2, 0, 30, 0, 0, 0, 0, 0]),
            Keyboard([0; 8])
        ]
    );
    assert!(sink.reports().ends_with(&neutral()));
}

#[tokio::test]
async fn hold_validation_cancel_and_shutdown() {
    let (hid, sink, _) = setup();
    for (key, seconds) in [("bad", 1), ("F2", 0), ("F2", 121)] {
        assert!(
            hid.start_bios_hold("one", key.into(), seconds)
                .await
                .is_err()
        );
    }
    for shutdown in [false, true] {
        hid.start_bios_hold("one", "F2".into(), 120).await.unwrap();
        until(&hid, || {
            sink.reports().last() == Some(&Keyboard([0, 0, 59, 0, 0, 0, 0, 0]))
        })
        .await;
        assert!(hid.status().active_job.unwrap().remaining_ms.is_some());
        if shutdown {
            hid.shutdown_bounded(Duration::from_millis(500)).await;
        } else {
            hid.cancel_job().await.unwrap();
        }
        assert!(hid.status().active_job.is_none());
        assert!(sink.reports().ends_with(&neutral()));
    }
}

#[tokio::test]
async fn chord_and_dropped_switch_always_release() {
    let (hid, sink, _) = setup();
    hid.send_key_combo("one", &["Ctrl".into(), "Alt".into(), "Del".into()])
        .await
        .unwrap();
    assert_eq!(sink.reports()[2], Keyboard([5, 0, 76, 0, 0, 0, 0, 0]));
    assert!(sink.reports().ends_with(&neutral()));
    let worker = hid.clone();
    let task = tokio::spawn(async move {
        worker
            .run_hotkey_sequence(
                "one",
                &["Ctrl".into(), "2".into()],
                Duration::from_secs(30),
                Duration::ZERO,
            )
            .await
    });
    until(&hid, || hid.status().active_job.is_some()).await;
    task.abort();
    let _ = task.await;
    until(&hid, || hid.status().active_job.is_none()).await;
    assert!(sink.reports().ends_with(&neutral()));
}

#[tokio::test]
async fn gadget_failure_restores_and_reopens() {
    let (hid, sink, gadget) = setup();
    gadget.set_fail_on_attach(true);
    assert!(hid.attach_media_image(Path::new("test.img")).await.is_err());
    assert!(!sink.handles_closed());
    assert_eq!(gadget.attached_path(), None);
    assert_eq!(hid.usb_class(), "00/00/00");
    gadget.set_fail_on_attach(false);
    hid.attach_media_image(Path::new("test.img")).await.unwrap();
    hid.reconnect_usb().await.unwrap();
    assert_eq!(gadget.attached_path(), Some("test.img".into()));
    hid.detach_media_image().await.unwrap();
    assert_eq!(gadget.attached_path(), None);
    hid.acquire_capture("one", 1).await.unwrap();
}

#[tokio::test]
async fn bios_reasserts_after_disconnect_and_neutral_recovery() {
    let (hid, sink, _) = setup();
    let down = Keyboard([0, 0, 59, 0, 0, 0, 0, 0]);
    hid.start_bios_hold("one", "F2".into(), 120).await.unwrap();
    until(&hid, || sink.reports().last() == Some(&down)).await;
    sink.set_disconnected(true);
    until(&hid, || hid.status().pending_neutral).await;
    sink.set_disconnected(false);
    until(&hid, || {
        sink.reports()
            .iter()
            .filter(|&&report| report == down)
            .count()
            >= 2
    })
    .await;
    let reports = sink.reports();
    assert_eq!(&reports[3..5], &neutral());
    assert!(!hid.status().pending_neutral);
    hid.cancel_job().await.unwrap();
    assert!(sink.reports().ends_with(&neutral()));
}

#[derive(Default)]
struct ControlledSink {
    inner: MockHidSink,
    keyboard: AsyncMutex<()>,
    presses: Mutex<VecDeque<Result<()>>>,
    fail_next_reopen: AtomicBool,
    stall_on_reopen: bool,
    disconnect_on_reopen: bool,
}

#[async_trait::async_trait]
impl HidSink for ControlledSink {
    async fn write_keyboard(&self, report: [u8; 8], timeout: Duration) -> Result<()> {
        let _guard = self.keyboard.lock().await;
        if report != KEYBOARD_NEUTRAL
            && let Some(outcome) = self.presses.lock().unwrap().pop_front()
        {
            outcome?;
        }
        self.inner.write_keyboard(report, timeout).await
    }

    async fn write_abs_mouse(&self, report: [u8; 6], timeout: Duration) -> Result<()> {
        self.inner.write_abs_mouse(report, timeout).await
    }

    async fn write_rel_mouse(&self, report: [u8; 4], timeout: Duration) -> Result<()> {
        self.inner.write_rel_mouse(report, timeout).await
    }

    async fn close_handles(&self) -> Result<()> {
        self.inner.close_handles().await
    }

    async fn reopen_handles(&self, timeout: Duration) -> Result<()> {
        assert!(self.inner.handles_closed());
        if self.fail_next_reopen.swap(false, Relaxed) {
            return Err(HardwareError::HidTimeout);
        }
        self.inner.set_stalled(self.stall_on_reopen);
        self.inner.set_disconnected(self.disconnect_on_reopen);
        self.inner.reopen_handles(timeout).await
    }

    fn udc_state(&self) -> String {
        self.inner.udc_state()
    }

    fn write_stalls(&self) -> u64 {
        self.inner.write_stalls()
    }
}

#[tokio::test]
async fn shutdown_blocks_queued_input_and_chord_paused_at_initial_neutral() {
    let sink = Arc::new(ControlledSink::default());
    let hid = HidEngine::new(
        sink.clone(),
        Arc::new(MockGadgetManager::new()),
        Arc::new(SystemClock),
    );
    let generation = hid.acquire_capture("one", 1).await.unwrap();
    let pause = sink.keyboard.lock().await;
    let keys = ["KeyA".into()];
    let mut combo = std::pin::pin!(hid.send_key_combo("one", &keys));
    assert!(futures_util::poll!(combo.as_mut()).is_pending());
    let mut queued = std::pin::pin!(hid.send_key_event(1, generation, "KeyB", true, 0));
    assert!(futures_util::poll!(queued.as_mut()).is_pending());
    let mut shutdown = std::pin::pin!(hid.shutdown_bounded(Duration::from_secs(1)));
    assert!(futures_util::poll!(shutdown.as_mut()).is_pending());
    assert!(matches!(
        hid.send_key_event(1, generation, "KeyC", true, 0).await,
        Err(HardwareError::HidDisconnected)
    ));
    drop(pause);
    let (combo, queued, ()) = tokio::join!(combo, queued, shutdown);
    assert!(matches!(combo, Err(HardwareError::HidDisconnected)));
    assert!(matches!(queued, Err(HardwareError::HidDisconnected)));
    assert!(matches!(
        hid.acquire_capture("one", 1).await,
        Err(HardwareError::HidDisconnected)
    ));
    for result in [
        hid.send_key_combo("one", &keys).await,
        hid.send_mouse_abs(1, generation, 0, 0, 1, 0).await,
        hid.send_mouse_rel(1, generation, 0, 0, 1, 0).await,
        hid.start_paste("one", "a".into(), 0).await,
        hid.start_bios_hold("one", "F2".into(), 1).await,
        hid.run_hotkey_sequence("one", &keys, Duration::ZERO, Duration::ZERO)
            .await,
        hid.reconnect_usb().await,
        hid.attach_media_image(Path::new("one.iso")).await,
        hid.detach_media_image().await,
    ] {
        assert!(matches!(result, Err(HardwareError::HidDisconnected)));
    }
    assert_eq!(sink.inner.reports(), neutral().repeat(3));
}

#[tokio::test]
async fn queued_revoked_requests_never_touch_an_existing_lease() {
    let (hid, sink, _) = setup();
    let generation = hid.acquire_capture("one", 1).await.unwrap();
    hid.send_key_event(1, generation, "Alt", true, 0)
        .await
        .unwrap();
    let reports = sink.reports();
    let gate = hid.gate.lock().await;
    let cancel = CancellationToken::new();
    let keys = ["KeyA".into()];
    let mut jobs: Vec<std::pin::Pin<Box<dyn Future<Output = Result<()>> + '_>>> = vec![
        Box::pin(hid.start_paste_with_cancel("two", "a".into(), 0, cancel.clone())),
        Box::pin(hid.start_bios_hold_with_cancel("two", "F2".into(), 120, cancel.clone())),
        Box::pin(hid.run_hotkey_sequence_with_cancel(
            "two",
            &keys,
            Duration::ZERO,
            Duration::ZERO,
            cancel.clone(),
        )),
        Box::pin(hid.send_key_combo_with_cancel("two", &keys, cancel.clone())),
    ];
    for job in &mut jobs {
        assert!(futures_util::poll!(job.as_mut()).is_pending());
    }
    cancel.cancel();
    drop(gate);
    for job in jobs {
        assert!(
            matches!(job.await, Err(HardwareError::Conflict(msg)) if msg == "principal revoked")
        );
    }
    assert_eq!(sink.reports(), reports);
    assert_eq!(hid.status().held_modifiers, ["Alt"]);
    assert_eq!(hid.status().owner_generation, generation);
}

#[tokio::test]
async fn principal_revocation_releases_running_paste_hold_and_hotkeys() {
    let (hid, sink, _) = setup();
    let cancel = CancellationToken::new();
    hid.start_paste_with_cancel("one", "ab".into(), 10_000, cancel.clone())
        .await
        .unwrap();
    until(&hid, || {
        hid.status().active_job.is_some_and(|job| job.progress == 1)
    })
    .await;
    cancel.cancel();
    until(&hid, || {
        hid.last_paste_outcome() == Some(PasteOutcome::Cancelled(1))
    })
    .await;
    assert!(sink.reports().ends_with(&neutral()));

    let cancel = CancellationToken::new();
    hid.start_bios_hold_with_cancel("one", "F2".into(), 120, cancel.clone())
        .await
        .unwrap();
    until(&hid, || {
        sink.reports().last() == Some(&Keyboard([0, 0, 59, 0, 0, 0, 0, 0]))
    })
    .await;
    cancel.cancel();
    until(&hid, || hid.status().active_job.is_none()).await;
    assert!(sink.reports().ends_with(&neutral()));

    let cancel = CancellationToken::new();
    let keys = ["KeyA".into(), "KeyB".into()];
    let mut seq = std::pin::pin!(hid.run_hotkey_sequence_with_cancel(
        "one",
        &keys,
        Duration::ZERO,
        Duration::from_secs(60),
        cancel.clone()
    ));
    assert!(futures_util::poll!(seq.as_mut()).is_pending());
    until(&hid, || {
        hid.status().active_job.is_some_and(|job| job.progress == 1)
    })
    .await;
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(2), seq)
        .await
        .expect("revoked hotkey sequence still running");
    assert!(matches!(result, Err(HardwareError::Conflict(_))));
    assert!(sink.reports().ends_with(&neutral()));
}

#[tokio::test]
async fn rebind_waits_for_neutral_delivery_after_nodes_reappear() {
    let image = Path::new("one.iso");
    for action in [
        UsbAction::Reconnect,
        UsbAction::Detach,
        UsbAction::Attach(image.into()),
    ] {
        let rollback = matches!(action, UsbAction::Attach(_));
        let keep_image = matches!(action, UsbAction::Reconnect);
        let sink = Arc::new(ControlledSink {
            fail_next_reopen: AtomicBool::new(rollback),
            disconnect_on_reopen: true,
            ..Default::default()
        });
        let gadget = Arc::new(MockGadgetManager::new());
        let hid = HidEngine::new(sink.clone(), gadget.clone(), Arc::new(SystemClock));
        if !rollback {
            hid.attach_media_image(image).await.unwrap();
            sink.inner.set_disconnected(false);
        }
        let generation = hid.acquire_capture("one", 1).await.unwrap();
        hid.send_key_event(1, generation, "Shift", true, 0)
            .await
            .unwrap();
        let before = sink.inner.reports().len();
        let mut change = std::pin::pin!(hid.usb(action));
        tokio::select! {
            result = &mut change => panic!("returned before host configuration: {result:?}"),
            () = until(&hid, || hid.status().pending_neutral && hid.status().active_job.is_some()) => {}
        }
        assert!(!sink.inner.handles_closed());
        assert!(matches!(
            hid.acquire_capture("two", 2).await,
            Err(HardwareError::Conflict(_))
        ));
        sink.inner.set_disconnected(false);
        let (result, detached) = tokio::time::timeout(Duration::from_secs(3), change)
            .await
            .expect("USB job did not finish after host configuration");
        if rollback {
            assert!(matches!(result, Err(HardwareError::HidTimeout)));
        } else {
            result.unwrap();
        }
        assert_eq!(detached, !keep_image);
        assert_eq!(&sink.inner.reports()[before..], neutral().repeat(2));
        assert!(!hid.status().pending_neutral);
        assert_eq!(
            gadget.attached_path().as_deref(),
            keep_image.then_some(image)
        );
        assert!(
            hid.send_key_event(1, generation, "KeyA", true, 0)
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn late_reopen_still_attempts_release() {
    let (hid, sink, _) = setup();
    hid.neutral_after_rebind(Instant::now()).await.unwrap();
    assert_eq!(sink.reports(), neutral());
    assert_eq!(hid.status().write_stalls_total, 0);
}

#[tokio::test]
async fn shutdown_owns_the_final_release_during_rebind() {
    let sink = Arc::new(ControlledSink {
        disconnect_on_reopen: true,
        ..Default::default()
    });
    let hid = HidEngine::new(
        sink.clone(),
        Arc::new(MockGadgetManager::new()),
        Arc::new(SystemClock),
    );
    let mut reconnect = std::pin::pin!(hid.reconnect_usb());
    tokio::select! {
        result = &mut reconnect => panic!("returned before shutdown: {result:?}"),
        () = until(&hid, || hid.status().pending_neutral && hid.status().active_job.is_some()) => {}
    }
    let mut shutdown = std::pin::pin!(hid.shutdown_bounded(Duration::from_millis(500)));
    assert!(futures_util::poll!(shutdown.as_mut()).is_pending());
    sink.inner.set_disconnected(false);
    let (result, ()) = tokio::join!(reconnect, shutdown);
    assert!(matches!(result, Err(HardwareError::HidDisconnected)));
    assert_eq!(sink.inner.reports(), neutral().repeat(2));
    assert!(!hid.status().pending_neutral);
}

#[tokio::test]
async fn absent_host_leaves_release_pending_and_media_attached() {
    use crate::media::MediaManager;
    use kvmkit_core::config::MediaConfig;

    let (hid, sink, gadget) = setup();
    let dir = tempfile::tempdir().unwrap();
    let image = dir.path().join("one.iso");
    std::fs::write(&image, b"test").unwrap();
    let media = MediaManager::new(
        MediaConfig {
            directory: dir.path().into(),
            ..Default::default()
        },
        Arc::new(hid.clone()),
    );
    media.attach("one.iso").await.unwrap();
    sink.set_disconnected(true);
    let result = tokio::time::timeout(
        REOPEN_TIMEOUT + Duration::from_secs(2),
        media.reconnect_usb(),
    )
    .await
    .expect("USB reconnect did not finish with an absent host");
    assert!(matches!(result, Err(HardwareError::HidDisconnected)));
    assert_eq!(gadget.attached_path(), Some(image));
    assert_eq!(
        media.list_status().await.attached_image.as_deref(),
        Some("one.iso")
    );
    assert!(matches!(
        media.delete("one.iso").await,
        Err(HardwareError::Conflict(_))
    ));
    let body = futures_util::stream::iter([Ok::<_, &str>(bytes::Bytes::from_static(b"new"))]);
    assert!(matches!(
        media.upload_bytes("one.iso", body).await,
        Err(HardwareError::Conflict(_))
    ));
    assert!(hid.status().pending_neutral);
    assert!(hid.status().active_job.is_none());
    assert!(matches!(
        hid.acquire_capture("one", 1).await,
        Err(HardwareError::PendingNeutral)
    ));
    sink.set_disconnected(false);
    hid.acquire_capture("one", 1).await.unwrap();
    assert!(!hid.status().pending_neutral);
}

#[tokio::test]
async fn recovery_actions_cancel_jobs_and_retry_all_endpoints_after_reopen() {
    for detach in [false, true] {
        let sink = Arc::new(ControlledSink::default());
        let gadget = Arc::new(MockGadgetManager::new());
        let hid = HidEngine::new(sink.clone(), gadget.clone(), Arc::new(SystemClock));
        let image = Path::new("one.iso");
        hid.attach_media_image(image).await.unwrap();
        hid.start_paste("one", "ab".into(), 10_000).await.unwrap();
        until(&hid, || {
            hid.status().active_job.is_some_and(|job| job.progress == 1)
        })
        .await;
        if detach {
            hid.detach_media_image().await.unwrap();
        } else {
            hid.reconnect_usb().await.unwrap();
        }
        assert_eq!(hid.last_paste_outcome(), Some(PasteOutcome::Cancelled(1)));
        assert!(hid.status().active_job.is_none());
        if detach {
            hid.attach_media_image(image).await.unwrap();
        }
        let generation = hid.acquire_capture("one", 1).await.unwrap();
        sink.inner.set_stalled(true);
        assert!(matches!(
            hid.send_key_event(1, generation, "KeyA", true, 0).await,
            Err(HardwareError::HidTimeout)
        ));
        assert!(hid.status().pending_neutral);
        let before = sink.inner.reports().len();
        if detach {
            hid.detach_media_image().await.unwrap();
        } else {
            hid.reconnect_usb().await.unwrap();
        }
        assert_eq!(
            gadget.attached_path().as_deref(),
            (!detach).then_some(image)
        );
        assert_eq!(hid.status().write_stalls_total, 3);
        assert!(!hid.status().pending_neutral);
        assert_eq!(&sink.inner.reports()[before..], &neutral());
        assert!(
            hid.send_key_event(1, generation, "KeyA", true, 0)
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn paste_normalizes_crlf_and_notifies_success_and_failure() {
    let (hid, sink, _) = setup();
    hid.start_paste("one", "a\r\nb".into(), 0).await.unwrap();
    until(&hid, || {
        hid.last_paste_outcome() == Some(PasteOutcome::Completed(3))
    })
    .await;
    assert_eq!(
        sink.reports()
            .iter()
            .filter(|&&r| r == Keyboard([0, 0, 40, 0, 0, 0, 0, 0]))
            .count(),
        1
    );
    // The current-thread executor cannot poll the new worker until we yield.
    hid.start_paste("one", "private".into(), 0).await.unwrap();
    sink.set_stalled(true);
    until(&hid, || {
        hid.last_paste_outcome() == Some(PasteOutcome::Failed(0))
    })
    .await;
    assert!(hid.status().active_job.is_none());
    assert!(hid.status().pending_neutral);
}

#[tokio::test]
async fn chord_clears_held_keys_and_keeps_lease_usable() {
    let (hid, sink, _) = setup();
    let generation = hid.acquire_capture("one", 1).await.unwrap();
    hid.send_key_event(1, generation, "Shift", true, 0)
        .await
        .unwrap();
    let mut changes = hid.subscribe_changes();
    hid.send_key_combo("one", &["Ctrl".into(), "KeyA".into()])
        .await
        .unwrap();
    assert!(changes.try_recv().is_ok());
    assert_eq!(&sink.reports()[3..5], &neutral());
    assert_eq!(sink.reports()[5], Keyboard([1, 0, 4, 0, 0, 0, 0, 0]));
    assert!(sink.reports().ends_with(&neutral()));
    assert!(hid.status().held_modifiers.is_empty());
    hid.send_key_event(1, generation, "KeyB", true, 0)
        .await
        .unwrap();
    assert_eq!(
        sink.reports().last(),
        Some(&Keyboard([0, 0, 5, 0, 0, 0, 0, 0]))
    );
}

#[tokio::test]
async fn hold_fails_until_a_press_recovers_even_when_release_succeeds() {
    // End the hold after the scripted presses, independent of executor latency.
    struct HoldClock(Instant, Arc<ControlledSink>);
    impl Clock for HoldClock {
        fn now_monotonic(&self) -> Instant {
            if self.1.presses.lock().unwrap().is_empty() {
                self.0 + Duration::from_secs(1)
            } else {
                self.0
            }
        }
        fn now_system(&self) -> SystemTime {
            SystemTime::UNIX_EPOCH
        }
    }
    for (presses, recovered) in [
        (vec![Err(HardwareError::HidTimeout)], false),
        (vec![Ok(()), Err(HardwareError::HidTimeout)], false),
        (vec![Err(HardwareError::HidTimeout), Ok(())], true),
    ] {
        let sink = Arc::new(ControlledSink::default());
        *sink.presses.lock().unwrap() = presses.into();
        let hid = HidEngine::new(
            sink.clone(),
            Arc::new(MockGadgetManager::new()),
            Arc::new(HoldClock(Instant::now(), sink.clone())),
        );
        let job = hid
            .start(
                "one",
                JobKind::BiosHold,
                "BIOS hold",
                1,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            job.hold([1; 8], Duration::from_secs(1)),
        )
        .await
        .expect("hold did not finish after the final press");
        if recovered {
            result.unwrap();
        } else {
            assert!(matches!(result, Err(HardwareError::HidTimeout)));
        }
        assert!(sink.inner.reports().ends_with(&neutral()));
        assert!(!hid.status().pending_neutral);
    }
}

#[tokio::test]
async fn rollback_reopening_requires_a_successful_neutral() {
    for stall_on_reopen in [true, false] {
        let sink = Arc::new(ControlledSink {
            fail_next_reopen: AtomicBool::new(true),
            stall_on_reopen,
            ..Default::default()
        });
        let hid = HidEngine::new(
            sink.clone(),
            Arc::new(MockGadgetManager::new()),
            Arc::new(SystemClock),
        );
        let (result, detached) = hid.attach_media_image_checked(Path::new("one.iso")).await;
        assert!(matches!(result, Err(HardwareError::HidTimeout)));
        assert!(detached);
        assert_eq!(hid.status().pending_neutral, stall_on_reopen);
        assert_eq!(
            sink.inner.reports(),
            neutral().repeat(if stall_on_reopen { 1 } else { 2 })
        );
    }
}

#[tokio::test]
async fn media_tracks_storage_when_rollback_or_reopening_fails() {
    use crate::media::MediaManager;
    use kvmkit_core::config::MediaConfig;

    #[derive(Default)]
    struct Gadget {
        attached: AtomicBool,
        fail_detach: AtomicBool,
    }
    #[async_trait::async_trait]
    impl GadgetManager for Gadget {
        async fn attach_readonly_image(&self, _: &Path) -> Result<()> {
            self.attached.store(true, Relaxed);
            Ok(())
        }
        async fn detach_image(&self) -> Result<()> {
            if self.fail_detach.load(Relaxed) {
                return Err(HardwareError::Io("unlink failed".into()));
            }
            self.attached.store(false, Relaxed);
            Ok(())
        }
        async fn soft_reconnect(&self) -> Result<()> {
            Ok(())
        }
        fn usb_class(&self) -> String {
            "00/00/00".into()
        }
        fn storage_attached(&self) -> bool {
            self.attached.load(Relaxed)
        }
    }

    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("one.iso"), b"old").unwrap();
    let sink = Arc::new(ControlledSink::default());
    let gadget = Arc::new(Gadget::default());
    let hid = Arc::new(HidEngine::new(
        sink.clone(),
        gadget.clone(),
        Arc::new(SystemClock),
    ));
    let media = MediaManager::new(
        MediaConfig {
            directory: temp.path().to_owned(),
            min_free_bytes: 0,
            ..Default::default()
        },
        hid.clone(),
    );

    hid.start_bios_hold("one", "F2".into(), 120).await.unwrap();
    assert!(matches!(
        media.attach("one.iso").await,
        Err(HardwareError::Conflict(_))
    ));
    assert!(media.list_status().await.attached_image.is_none());
    hid.cancel_job().await.unwrap();

    sink.fail_next_reopen.store(true, Relaxed);
    gadget.fail_detach.store(true, Relaxed);
    assert!(matches!(
        media.attach("one.iso").await,
        Err(HardwareError::Io(_))
    ));
    assert!(gadget.storage_attached());
    assert_eq!(
        media.list_status().await.attached_image.as_deref(),
        Some("one.iso")
    );
    assert!(matches!(
        media.delete("one.iso").await,
        Err(HardwareError::Conflict(_))
    ));
    let stream = futures_util::stream::iter([Ok::<_, &str>(bytes::Bytes::from_static(b"new"))]);
    assert!(matches!(
        media.upload_bytes("one.iso", stream).await,
        Err(HardwareError::Conflict(_))
    ));

    gadget.fail_detach.store(false, Relaxed);
    sink.fail_next_reopen.store(true, Relaxed);
    assert!(matches!(
        media.detach().await,
        Err(HardwareError::HidTimeout)
    ));
    assert!(!gadget.storage_attached());
    assert!(media.list_status().await.attached_image.is_none());
    media.delete("one.iso").await.unwrap();
}

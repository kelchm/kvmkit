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

fn neutral() -> [mock::Report; 3] {
    [
        Keyboard(KEYBOARD_NEUTRAL),
        Absolute(ABS_MOUSE_NEUTRAL),
        Relative(REL_MOUSE_NEUTRAL),
    ]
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
    assert!(sink.reports().ends_with(&neutral()));
    assert!(hid.send_mouse_rel(11, next, 0, 0, 0, 0).await.is_err());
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
    assert_eq!(hid.status().write_stalls_total, 3);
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
    assert_eq!(sink.reports().len(), 6);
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
    assert_eq!(&sink.reports()[6..9], &neutral());
    assert_eq!(sink.reports().last(), Some(&Relative([3, 1, 2, 4])));
    assert!(!hid.status().pending_neutral);
}

#[tokio::test]
async fn paste_excludes_jobs_and_principal_cancellation_cannot_release_next_lease() {
    let (hid, sink, _) = setup();
    let generation = hid.acquire_capture("old", 2).await.unwrap();
    hid.start_paste("one", "aB".into(), 60_000).await.unwrap();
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
        hid.reconnect_usb().await,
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
    assert!(hid.status().active_job.is_none());
    assert!(sink.reports().ends_with(&neutral()));
    let new = hid.acquire_capture("two", 3).await.unwrap();
    hid.send_key_event(3, new, "Alt", true, 0).await.unwrap();
    assert_eq!(hid.status().held_modifiers, ["Alt"]);
}

#[tokio::test]
async fn paste_preflight_progress_and_completion() {
    let (hid, sink, _) = setup();
    for text in ["sensitive☃".to_owned(), "x".repeat(16385)] {
        let error = hid.start_paste("one", text, 0).await.unwrap_err();
        assert!(!error.to_string().contains("sensitive"));
    }
    assert!(sink.reports().is_empty());
    hid.start_paste("one", "A!".into(), 0).await.unwrap();
    until(&hid, || hid.status().active_job.is_none()).await;
    assert_eq!(
        &sink.reports()[3..7],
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
    assert_eq!(sink.reports()[3], Keyboard([5, 0, 76, 0, 0, 0, 0, 0]));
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
    assert_eq!(&reports[4..7], &neutral());
    assert!(!hid.status().pending_neutral);
    hid.cancel_job().await.unwrap();
    assert!(sink.reports().ends_with(&neutral()));
}

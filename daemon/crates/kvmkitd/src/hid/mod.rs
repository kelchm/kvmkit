//! One serialization point for interactive reports, timed jobs and UDC changes.
//! The short state lock serves synchronous status readers. Only the async gate
//! authorizes I/O. Job timers never hold it, and every wake rechecks ownership.
#[cfg(any(target_os = "linux", all(test, unix)))]
pub mod linux_gadget;
#[cfg(any(target_os = "linux", test))]
pub mod linux_hidg;
pub mod mock;

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use kvmkit_core::{
    hid_keymap::{
        KEYBOARD_NEUTRAL, REL_MOUSE_NEUTRAL, abs_mouse_neutral_at, ascii_char_to_hid,
        build_keyboard_report, dom_code_to_hid_usage, encode_abs_mouse, encode_rel_mouse,
        modifier_bit, modifier_names,
    },
    protocol::{ActiveJobStatus, HidStatus, JobKind},
    traits::{Clock, GadgetManager, HardwareError, HidSink},
};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard, broadcast};
use tokio_util::sync::CancellationToken;

type Result<T> = std::result::Result<T, HardwareError>;
const REPORT_TIMEOUT: Duration = Duration::from_millis(250);
const REOPEN_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct HidEngine {
    sink: Arc<dyn HidSink>,
    gadget: Arc<dyn GadgetManager>,
    clock: Arc<dyn Clock>,
    gate: Arc<AsyncMutex<()>>,
    state: Arc<Mutex<State>>,
    changes: broadcast::Sender<()>,
}

#[derive(Default)]
struct State {
    owner_gen: u64,
    lease: Option<(String, u64)>,
    keyboard: Keyboard,
    last_abs_pos: Option<(u16, u16)>,
    pending_neutral: bool,
    shutting_down: bool,
    last_paste: Option<PasteOutcome>,
    job: Option<Job>,
}

/// Number of characters whose press and release both succeeded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteOutcome {
    Completed(u32),
    Cancelled(u32),
    Failed(u32),
}

struct Job {
    principal: Option<String>,
    cancel: CancellationToken,
    status: ActiveJobStatus,
}

#[derive(Clone, Default)]
struct Keyboard {
    modifiers: u8,
    pressed: Vec<u8>,
}

impl Keyboard {
    fn update(&mut self, code: &str, down: bool) -> Result<()> {
        if let Some(bit) = modifier_bit(code) {
            if down {
                self.modifiers |= bit;
            } else {
                self.modifiers &= !bit;
            }
        } else {
            let usage = dom_code_to_hid_usage(code)
                .ok_or_else(|| HardwareError::InvalidArgument("unknown key code".into()))?;
            if !down {
                self.pressed.retain(|&key| key != usage);
            } else if !self.pressed.contains(&usage) {
                if self.pressed.len() >= 6 {
                    return Err(HardwareError::InvalidArgument(
                        "boot keyboard supports six keys".into(),
                    ));
                }
                self.pressed.push(usage);
            }
        }
        Ok(())
    }

    fn chord(keys: &[String]) -> Result<[u8; 8]> {
        if keys.is_empty() {
            return Err(HardwareError::InvalidArgument("empty chord".into()));
        }
        let mut keyboard = Self::default();
        for key in keys {
            keyboard.update(key, true)?;
        }
        Ok(keyboard.report())
    }

    fn report(&self) -> [u8; 8] {
        build_keyboard_report(self.modifiers, &self.pressed)
    }
}

enum UsbAction {
    Attach(PathBuf),
    Detach,
    Reconnect,
}

enum Release<'a> {
    All,
    Principal(&'a str),
    Owner(u64, u64),
    Job,
}

impl State {
    fn ensure_running(&self) -> Result<()> {
        if self.shutting_down {
            return Err(HardwareError::HidDisconnected);
        }
        Ok(())
    }

    fn available(&self, recovery: bool) -> Result<()> {
        self.ensure_running()?;
        if self
            .job
            .as_ref()
            .is_some_and(|job| !recovery || job.status.kind == JobKind::UsbReconnect)
        {
            return Err(busy());
        }
        Ok(())
    }

    fn owns(&self, conn_id: u64, generation: u64) -> bool {
        self.owner_gen == generation && self.lease.as_ref().is_some_and(|(_, id)| *id == conn_id)
    }

    fn invalidate(&mut self) {
        self.owner_gen += 1;
        self.lease = None;
        self.keyboard = Keyboard::default();
        if let Some(job) = self.job.take() {
            if job.status.kind == JobKind::Paste {
                self.last_paste = Some(PasteOutcome::Cancelled(job.status.progress));
            }
            job.cancel.cancel();
        }
    }
}

fn check_principal(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(HardwareError::Conflict("principal revoked".into()));
    }
    Ok(())
}

fn busy() -> HardwareError {
    HardwareError::Conflict("exclusive HID job".into())
}

impl HidEngine {
    pub fn new(
        sink: Arc<dyn HidSink>,
        gadget: Arc<dyn GadgetManager>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            sink,
            gadget,
            clock,
            gate: Arc::default(),
            state: Arc::default(),
            changes: broadcast::channel(16).0,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
    fn changed(&self) {
        let _ = self.changes.send(());
    }

    pub fn subscribe_changes(&self) -> broadcast::Receiver<()> {
        self.changes.subscribe()
    }
    pub fn has_usb_reconnect(&self) -> bool {
        self.gadget.has_usb_reconnect()
    }
    pub fn usb_class(&self) -> String {
        self.gadget.usb_class()
    }

    pub fn last_paste_outcome(&self) -> Option<PasteOutcome> {
        self.state().last_paste
    }

    pub fn status(&self) -> HidStatus {
        let udc_state = self.sink.udc_state();
        let state = self.state();
        HidStatus {
            udc_state,
            pending_neutral: state.pending_neutral,
            held_modifiers: modifier_names(state.keyboard.modifiers),
            active_job: state.job.as_ref().map(|job| job.status.clone()),
            owner_generation: state.owner_gen,
            write_stalls_total: self.sink.write_stalls(),
        }
    }

    // Check on both sides of the lock. A USB transaction holds the gate across
    // unbind/rebind, but concurrent job requests must still fail immediately.
    async fn enter(&self, recovery: bool) -> Result<OwnedMutexGuard<()>> {
        self.state().available(recovery)?;
        let guard = self.gate.clone().lock_owned().await;
        self.state().available(recovery)?;
        Ok(guard)
    }

    async fn enter_for(&self, cancel: &CancellationToken) -> Result<OwnedMutexGuard<()>> {
        let gate = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(HardwareError::Conflict("principal revoked".into())),
            gate = self.enter(false) => gate?,
        };
        check_principal(cancel)?;
        Ok(gate)
    }

    // Attempt every applicable endpoint, even when another is disconnected.
    // Mark pending before awaiting so an interrupted release also fails closed.
    async fn neutral(&self) -> Result<()> {
        let result = self.write_neutral(REPORT_TIMEOUT).await;
        self.changed();
        result
    }

    async fn write_neutral(&self, per_report: Duration) -> Result<()> {
        let last_abs_pos = {
            let mut state = self.state();
            state.keyboard = Keyboard::default();
            state.pending_neutral = true;
            state.last_abs_pos
        };
        let deadline = self.clock.now_monotonic() + per_report * 3;
        let remaining =
            || per_report.min(deadline.saturating_duration_since(self.clock.now_monotonic()));
        let keyboard = self
            .sink
            .write_keyboard(KEYBOARD_NEUTRAL, remaining())
            .await;
        // There is no position-independent tablet release. Once released,
        // avoid replaying stale coordinates after relative mouse movement.
        let absolute = if let Some((x, y)) = last_abs_pos {
            let result = self
                .sink
                .write_abs_mouse(abs_mouse_neutral_at(x, y), remaining())
                .await;
            if result.is_ok() {
                self.state().last_abs_pos = None;
            }
            result
        } else {
            Ok(())
        };
        let relative = self
            .sink
            .write_rel_mouse(REL_MOUSE_NEUTRAL, remaining())
            .await;
        let result = keyboard.and(absolute).and(relative);
        self.state().pending_neutral = result.is_err();
        result
    }

    async fn recover(&self) -> Result<()> {
        if self.state().pending_neutral {
            self.neutral()
                .await
                .map_err(|_| HardwareError::PendingNeutral)?;
        }
        Ok(())
    }

    async fn take_over(&self) -> Result<()> {
        let retry = self.state().pending_neutral;
        self.state().invalidate();
        self.neutral().await.map_err(|error| {
            if retry {
                HardwareError::PendingNeutral
            } else {
                error
            }
        })
    }

    pub async fn acquire_capture(&self, principal_id: &str, conn_id: u64) -> Result<u64> {
        let _gate = self.enter(false).await?;
        self.take_over().await?;
        let mut state = self.state();
        state.ensure_running()?;
        state.lease = Some((principal_id.into(), conn_id));
        self.changed();
        Ok(state.owner_gen)
    }

    async fn release(&self, target: Release<'_>) -> Result<()> {
        let _gate = self.gate.lock().await;
        {
            let mut state = self.state();
            let matches = match target {
                Release::All => true,
                Release::Owner(id, generation) => state.owns(id, generation),
                Release::Principal(id) => {
                    state.lease.as_ref().is_some_and(|(owner, _)| owner == id)
                        || state
                            .job
                            .as_ref()
                            .is_some_and(|job| job.principal.as_deref() == Some(id))
                }
                Release::Job => state.job.is_some(),
            };
            if !matches {
                return Ok(());
            }
            state.invalidate();
        }
        self.neutral().await
    }

    pub async fn release_for_owner(&self, conn_id: u64, generation: u64) -> Result<()> {
        self.release(Release::Owner(conn_id, generation)).await
    }

    pub async fn release_for_principal(&self, principal_id: &str) -> Result<()> {
        self.release(Release::Principal(principal_id)).await
    }

    pub async fn release_all(&self) -> Result<()> {
        self.release(Release::All).await
    }

    pub async fn cancel_job(&self) -> Result<()> {
        self.release(Release::Job).await
    }

    pub async fn shutdown_bounded(&self, timeout: Duration) {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut changes = self.subscribe_changes();
        {
            let mut state = self.state();
            state.shutting_down = true;
            if let Some(job) = &state.job {
                job.cancel.cancel();
            }
        }
        // Give a sleeping worker a chance to retire, reserving most of the
        // same budget for the final release even if the worker is blocked.
        let grace = (timeout / 4).min(Duration::from_millis(50));
        let _ = tokio::time::timeout(grace, async {
            while self.state().job.is_some() {
                let _ = changes.recv().await;
            }
        })
        .await;
        let _ = tokio::time::timeout_at(deadline, async {
            let _gate = self.gate.lock().await;
            self.state().invalidate();
            // A stalled keyboard must leave time for both mouse endpoints.
            let budget = deadline.saturating_duration_since(tokio::time::Instant::now());
            let _ = self.write_neutral(REPORT_TIMEOUT.min(budget / 3)).await;
            self.changed();
        })
        .await;
    }

    async fn interactive(&self, conn_id: u64, generation: u64) -> Result<OwnedMutexGuard<()>> {
        let gate = self.enter(false).await?;
        if !self.state().owns(conn_id, generation) {
            return Err(HardwareError::Conflict("capture lease expired".into()));
        }
        self.recover().await?;
        self.state().ensure_running()?;
        Ok(gate)
    }

    fn written(&self, result: Result<()>) -> Result<()> {
        if result.is_err() {
            self.state().pending_neutral = true;
            self.changed();
        }
        result
    }

    pub async fn send_key_event(
        &self,
        conn_id: u64,
        generation: u64,
        code: &str,
        down: bool,
        modifiers_hint: u8,
    ) -> Result<()> {
        let _gate = self.interactive(conn_id, generation).await?;
        let mut keyboard = self.state().keyboard.clone();
        keyboard.update(code, down)?;
        let mut report = keyboard.report();
        // Hints apply only to this event. A modifier's explicit up/down wins.
        report[0] |= modifiers_hint & !modifier_bit(code).unwrap_or_default();
        self.written(self.sink.write_keyboard(report, REPORT_TIMEOUT).await)?;
        self.state().keyboard = keyboard;
        self.changed();
        Ok(())
    }

    pub async fn send_mouse_abs(
        &self,
        conn_id: u64,
        generation: u64,
        x: u16,
        y: u16,
        buttons: u8,
        wheel: i8,
    ) -> Result<()> {
        let _gate = self.interactive(conn_id, generation).await?;
        // A queued write may still reach the host if the caller drops the future.
        self.state().last_abs_pos = Some((x, y));
        self.written(
            self.sink
                .write_abs_mouse(encode_abs_mouse(x, y, buttons, wheel), REPORT_TIMEOUT)
                .await,
        )
    }

    pub async fn send_mouse_rel(
        &self,
        conn_id: u64,
        generation: u64,
        dx: i8,
        dy: i8,
        buttons: u8,
        wheel: i8,
    ) -> Result<()> {
        let _gate = self.interactive(conn_id, generation).await?;
        self.written(
            self.sink
                .write_rel_mouse(encode_rel_mouse(dx, dy, buttons, wheel), REPORT_TIMEOUT)
                .await,
        )
    }

    pub async fn send_key_combo(&self, principal_id: &str, keys: &[String]) -> Result<()> {
        self.send_key_combo_with_cancel(principal_id, keys, CancellationToken::new())
            .await
    }

    pub async fn send_key_combo_with_cancel(
        &self,
        _principal_id: &str,
        keys: &[String],
        principal_cancel: CancellationToken,
    ) -> Result<()> {
        self.state().ensure_running()?;
        let gate = self.enter_for(&principal_cancel).await?;
        let report = Keyboard::chord(keys)?;
        // Clear held input without expiring the interactive capture lease.
        self.neutral().await?;
        // Keep the brief chord and its release together even if the caller drops.
        let engine = self.clone();
        tokio::spawn(async move {
            let _gate = gate;
            engine.state().ensure_running()?;
            check_principal(&principal_cancel)?;
            let result = async {
                engine.sink.write_keyboard(report, REPORT_TIMEOUT).await?;
                tokio::select! {
                    biased;
                    _ = principal_cancel.cancelled() => check_principal(&principal_cancel),
                    _ = tokio::time::sleep(Duration::from_millis(40)) => Ok(()),
                }
            }
            .await;
            result.and(engine.neutral().await)
        })
        .await
        .map_err(|_| HardwareError::Io("chord interrupted".into()))?
    }

    fn register(
        &self,
        principal: Option<&str>,
        kind: JobKind,
        label: &str,
        total: u32,
        cancel: CancellationToken,
    ) -> Result<Running> {
        let mut state = self.state();
        state.ensure_running()?;
        check_principal(&cancel)?;
        state.job = Some(Job {
            principal: principal.map(str::to_owned),
            cancel: cancel.clone(),
            status: ActiveJobStatus {
                kind,
                label: label.to_owned(),
                progress: 0,
                total,
                remaining_ms: (kind == JobKind::BiosHold).then_some(total as u64 * 1000),
            },
        });
        self.changed();
        Ok(Running {
            engine: self.clone(),
            generation: state.owner_gen,
            cancel,
        })
    }

    async fn start(
        &self,
        principal: &str,
        kind: JobKind,
        label: &str,
        total: u32,
        principal_cancel: CancellationToken,
    ) -> Result<Running> {
        let _gate = self.enter_for(&principal_cancel).await?;
        self.take_over().await?;
        self.register(
            Some(principal),
            kind,
            label,
            total,
            principal_cancel.child_token(),
        )
    }

    pub async fn start_paste(&self, principal_id: &str, text: String, delay_ms: u64) -> Result<()> {
        self.start_paste_with_cancel(principal_id, text, delay_ms, CancellationToken::new())
            .await
    }

    pub async fn start_paste_with_cancel(
        &self,
        principal_id: &str,
        text: String,
        delay_ms: u64,
        principal_cancel: CancellationToken,
    ) -> Result<()> {
        self.state().ensure_running()?;
        if delay_ms > 10_000 {
            return Err(HardwareError::InvalidArgument(
                "paste delay_ms must be <= 10000".into(),
            ));
        }
        if text.len() > 16 * 1024 || text.is_empty() {
            return Err(HardwareError::InvalidArgument(
                "paste requires 1–16384 bytes".into(),
            ));
        }
        // Validate everything before emitting the first key. Never include the
        // text or an offending character in status, logs or errors.
        let reports = text
            .replace("\r\n", "\n")
            .chars()
            .map(|c| {
                ascii_char_to_hid(c)
                    .map(|(mask, code)| build_keyboard_report(mask, &[code]))
                    .ok_or_else(|| {
                        HardwareError::InvalidArgument("unsupported paste character".into())
                    })
            })
            .collect::<Result<Vec<_>>>()?;
        let job = self
            .start(
                principal_id,
                JobKind::Paste,
                "Paste",
                reports.len() as u32,
                principal_cancel,
            )
            .await?;
        tokio::spawn(async move {
            let _ = job
                .sequence(reports, Duration::ZERO, Duration::from_millis(delay_ms))
                .await;
        });
        Ok(())
    }

    pub async fn start_bios_hold(
        &self,
        principal_id: &str,
        key: String,
        duration_secs: u64,
    ) -> Result<()> {
        self.start_bios_hold_with_cancel(principal_id, key, duration_secs, CancellationToken::new())
            .await
    }

    pub async fn start_bios_hold_with_cancel(
        &self,
        principal_id: &str,
        key: String,
        duration_secs: u64,
        principal_cancel: CancellationToken,
    ) -> Result<()> {
        self.state().ensure_running()?;
        if !(1..=120).contains(&duration_secs) {
            return Err(HardwareError::InvalidArgument(
                "hold duration must be 1–120 seconds".into(),
            ));
        }
        let report = Keyboard::chord(&[key])?;
        let job = self
            .start(
                principal_id,
                JobKind::BiosHold,
                "BIOS hold",
                duration_secs as u32,
                principal_cancel,
            )
            .await?;
        tokio::spawn(async move {
            if let Err(error) = job.hold(report, Duration::from_secs(duration_secs)).await
                && !matches!(error, HardwareError::Conflict(_))
            {
                tracing::warn!(%error, "BIOS hold failed");
            }
        });
        Ok(())
    }

    pub async fn run_hotkey_sequence(
        &self,
        principal_id: &str,
        keys: &[String],
        hold: Duration,
        inter_key: Duration,
    ) -> Result<()> {
        self.run_hotkey_sequence_with_cancel(
            principal_id,
            keys,
            hold,
            inter_key,
            CancellationToken::new(),
        )
        .await
    }

    pub async fn run_hotkey_sequence_with_cancel(
        &self,
        principal_id: &str,
        keys: &[String],
        hold: Duration,
        inter_key: Duration,
        principal_cancel: CancellationToken,
    ) -> Result<()> {
        self.state().ensure_running()?;
        if keys.is_empty() {
            return Err(HardwareError::InvalidArgument("empty sequence".into()));
        }
        let reports = keys
            .iter()
            .map(|key| Keyboard::chord(std::slice::from_ref(key)))
            .collect::<Result<Vec<_>>>()?;
        let job = self
            .start(
                principal_id,
                JobKind::Switch,
                "Switch",
                reports.len() as u32,
                principal_cancel,
            )
            .await?;
        // Abandoning a switch request stops the sequence but leaves a worker
        // responsible for the final neutral release.
        let _cancel = job.cancel.clone().drop_guard();
        tokio::spawn(job.sequence(reports, hold, inter_key))
            .await
            .map_err(|_| HardwareError::Io("switch interrupted".into()))?
    }

    async fn usb(&self, action: UsbAction) -> (Result<()>, bool) {
        let recovery = matches!(action, UsbAction::Reconnect | UsbAction::Detach);
        let gate = match self.enter(recovery).await {
            Ok(gate) => gate,
            Err(err) => return (Err(err), !self.gadget.storage_attached()),
        };
        let taken = match self.take_over().await {
            Err(
                HardwareError::HidTimeout
                | HardwareError::HidDisconnected
                | HardwareError::PendingNeutral,
            ) if recovery => Ok(()),
            result => result,
        };
        if let Err(err) = taken {
            return (Err(err), !self.gadget.storage_attached());
        }
        let job = match self.register(
            None,
            JobKind::UsbReconnect,
            "USB reconnect",
            1,
            CancellationToken::new(),
        ) {
            Ok(job) => job,
            Err(err) => return (Err(err), !self.gadget.storage_attached()),
        };
        // Once unbind starts, caller cancellation must never strand the UDC.
        match tokio::spawn(async move {
            let _gate = gate;
            let engine = job.engine;
            let outcome = engine.change_gadget(action, &job.cancel).await;
            engine.state().invalidate();
            engine.changed();
            outcome
        })
        .await
        {
            Ok(outcome) => outcome,
            Err(_) => (
                Err(HardwareError::Io("USB change interrupted".into())),
                !self.gadget.storage_attached(),
            ),
        }
    }

    // The nodes can reopen while the host is still enumerating, even with a
    // stale "configured" UDC state. Only retry releases, under the USB gate.
    async fn neutral_after_rebind(&self, deadline: Instant) -> Result<()> {
        let mut result = self.neutral().await;
        while matches!(result, Err(HardwareError::HidDisconnected)) {
            let left = deadline.saturating_duration_since(self.clock.now_monotonic());
            if left.is_zero() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50).min(left)).await;
            // Job completion publishes the final state. Avoid a status
            // notification on every retry while the host is absent.
            result = self.write_neutral(REPORT_TIMEOUT).await;
        }
        result
    }

    /// Perform a USB gadget transition and report `(result, storage_detached)`.
    ///
    /// `storage_detached` is `true` only when the mass-storage function was confirmed
    /// detached or rolled back to pure HID; a post-rebind HID neutral-write failure
    /// preserves the attached image and reports `storage_detached = false`.
    async fn change_gadget(
        &self,
        action: UsbAction,
        cancel: &CancellationToken,
    ) -> (Result<()>, bool) {
        if let Err(err) = self.state().ensure_running() {
            return (Err(err), !self.gadget.storage_attached());
        }
        if let Err(err) = self.sink.close_handles().await {
            return (Err(err), !self.gadget.storage_attached());
        }
        let mut result = match &action {
            UsbAction::Attach(path) => self.gadget.attach_readonly_image(path).await,
            UsbAction::Detach => self.gadget.detach_image().await,
            UsbAction::Reconnect => self.gadget.soft_reconnect().await,
        };
        // Roll back a failure to reopen local nodes. A host that has not
        // configured those endpoints yet must never cause a storage detach.
        let mut deadline = self.clock.now_monotonic() + REOPEN_TIMEOUT;
        let mut reopened = self.sink.reopen_handles(REOPEN_TIMEOUT).await;
        let rollback = result.is_ok()
            && reopened.is_err()
            && matches!(action, UsbAction::Attach(_) | UsbAction::Reconnect);
        if rollback {
            result = self.gadget.detach_image().await.and(reopened);
            deadline = self.clock.now_monotonic() + REOPEN_TIMEOUT;
            reopened = self.sink.reopen_handles(REOPEN_TIMEOUT).await;
        }
        if reopened.is_err() {
            self.state().pending_neutral = true;
        } else if rollback || !matches!(action, UsbAction::Attach(_)) {
            // Finish rebind and storage rollback even during shutdown. Only
            // the release can yield to shutdown's own bounded final release.
            reopened = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    self.state().pending_neutral = true;
                    Err(HardwareError::HidDisconnected)
                }
                result = self.neutral_after_rebind(deadline) => result,
            };
        }
        (result.and(reopened), !self.gadget.storage_attached())
    }

    pub async fn attach_media_image(&self, path: &Path) -> Result<()> {
        self.attach_media_image_checked(path).await.0
    }
    pub async fn attach_media_image_checked(&self, path: &Path) -> (Result<()>, bool) {
        self.usb(UsbAction::Attach(path.into())).await
    }
    pub async fn detach_media_image(&self) -> Result<()> {
        self.detach_media_image_checked().await.0
    }
    pub async fn detach_media_image_checked(&self) -> (Result<()>, bool) {
        self.usb(UsbAction::Detach).await
    }
    pub async fn reconnect_usb(&self) -> Result<()> {
        self.usb(UsbAction::Reconnect).await.0
    }
    /// Re-enumerate USB and report `(result, storage_detached)` so `MediaManager`
    /// only clears tracked attachment state on confirmed gadget rollback.
    pub async fn reconnect_usb_checked(&self) -> (Result<()>, bool) {
        self.usb(UsbAction::Reconnect).await
    }
}

struct Running {
    engine: HidEngine,
    generation: u64,
    cancel: CancellationToken,
}

impl Running {
    async fn report(&self, report: [u8; 8]) -> Result<()> {
        let _gate = self.engine.gate.lock().await;
        if self.cancel.is_cancelled() || self.engine.state().owner_gen != self.generation {
            return Err(HardwareError::Conflict("HID job cancelled".into()));
        }
        self.engine.recover().await?;
        self.engine.state().ensure_running()?;
        check_principal(&self.cancel)?;
        self.engine.written(
            self.engine
                .sink
                .write_keyboard(report, REPORT_TIMEOUT)
                .await,
        )
    }

    async fn wait(&self, duration: Duration) -> Result<()> {
        if !duration.is_zero() {
            tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return Err(HardwareError::Conflict("HID job cancelled".into())),
                _ = tokio::time::sleep(duration) => (),
            }
        }
        Ok(())
    }

    fn progress(&self, value: u32, remaining_ms: Option<u64>) {
        let mut state = self.engine.state();
        if state.owner_gen == self.generation
            && let Some(job) = &mut state.job
        {
            job.status.progress = value;
            job.status.remaining_ms = remaining_ms;
            self.engine.changed();
        }
    }

    async fn finish(&self, result: Result<()>) -> Result<()> {
        let _gate = self.engine.gate.lock().await;
        // During shutdown the coordinator owns the final bounded release.
        let shutdown = {
            let state = self.engine.state();
            if state.owner_gen != self.generation {
                return Err(HardwareError::Conflict("HID job cancelled".into()));
            }
            state.shutting_down
        };
        let release = if shutdown {
            Ok(())
        } else {
            self.engine.neutral().await
        };
        let mut state = self.engine.state();
        let cancelled = self.cancel.is_cancelled();
        let job = state.job.take().expect("current generation owns the job");
        if job.status.kind == JobKind::Paste {
            let count = job.status.progress;
            state.last_paste = Some(if cancelled {
                PasteOutcome::Cancelled(count)
            } else if result.is_err() || release.is_err() {
                PasteOutcome::Failed(count)
            } else {
                PasteOutcome::Completed(count)
            });
        }
        state.invalidate();
        self.engine.changed();
        if cancelled {
            return Err(HardwareError::Conflict("HID job cancelled".into()));
        }
        result.and(release)
    }

    async fn sequence(
        self,
        reports: Vec<[u8; 8]>,
        hold: Duration,
        inter_key: Duration,
    ) -> Result<()> {
        let result = async {
            for (index, report) in reports.into_iter().enumerate() {
                if index > 0 {
                    self.wait(inter_key).await?;
                }
                self.report(report).await?;
                self.wait(hold).await?;
                self.report(KEYBOARD_NEUTRAL).await?;
                self.progress(index as u32 + 1, None);
            }
            Ok(())
        }
        .await;
        self.finish(result).await
    }

    async fn hold(self, report: [u8; 8], duration: Duration) -> Result<()> {
        let mut delivered_any = false;
        let mut last_err = None;
        let start = self.engine.clock.now_monotonic();
        let elapsed = || {
            self.engine
                .clock
                .now_monotonic()
                .saturating_duration_since(start)
        };
        // POST may repeatedly disappear. Retry on the next paced phase, with
        // a full neutral recovery before reasserting after a failed write.
        'cycles: loop {
            for (keys, ms) in [(report, 400), (KEYBOARD_NEUTRAL, 100)] {
                if self.cancel.is_cancelled() || elapsed() >= duration {
                    break 'cycles;
                }
                match self.report(keys).await {
                    Ok(()) if keys == report => {
                        delivered_any = true;
                        last_err = None;
                    }
                    // A release alone cannot recover a missed press.
                    Ok(()) => (),
                    Err(error) => last_err = Some(error),
                }
                let elapsed = elapsed();
                let remaining = duration.saturating_sub(elapsed);
                self.progress(elapsed.as_secs() as u32, Some(remaining.as_millis() as u64));
                if self
                    .wait(remaining.min(Duration::from_millis(ms)))
                    .await
                    .is_err()
                {
                    break 'cycles;
                }
            }
        }
        let result = match last_err {
            Some(error) => Err(error),
            None if !delivered_any => Err(HardwareError::HidTimeout),
            None => Ok(()),
        };
        self.finish(result).await
    }
}

#[cfg(test)]
mod tests;

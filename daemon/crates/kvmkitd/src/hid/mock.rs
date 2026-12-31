//! In-memory backends. Keep the recorder bounded even in long-lived mock sessions.
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};

use async_trait::async_trait;
use kvmkit_core::traits::{GadgetManager, HardwareError, HidSink};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Report {
    Keyboard([u8; 8]),
    Absolute([u8; 6]),
    Relative([u8; 4]),
}

#[derive(Default)]
pub struct MockHidSink {
    reports: Mutex<VecDeque<Report>>,
    stalled: AtomicBool,
    disconnected: AtomicBool,
    closed: AtomicBool,
    stalls: AtomicU64,
}

impl MockHidSink {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reports(&self) -> Vec<Report> {
        self.reports.lock().unwrap().iter().copied().collect()
    }

    pub fn set_stalled(&self, value: bool) {
        self.stalled.store(value, Relaxed);
    }
    pub fn set_disconnected(&self, value: bool) {
        self.disconnected.store(value, Relaxed);
    }
    pub fn handles_closed(&self) -> bool {
        self.closed.load(Relaxed)
    }

    fn record(&self, report: Report, timeout: Duration) -> Result<(), HardwareError> {
        if timeout.is_zero() {
            self.stalls.fetch_add(1, Relaxed);
            return Err(HardwareError::HidTimeout);
        }
        if self.handles_closed() || self.disconnected.load(Relaxed) {
            return Err(HardwareError::HidDisconnected);
        }
        if self.stalled.load(Relaxed) {
            self.stalls.fetch_add(1, Relaxed);
            return Err(HardwareError::HidTimeout);
        }
        let mut reports = self.reports.lock().unwrap();
        if reports.len() == 4096 {
            reports.pop_front();
        }
        reports.push_back(report);
        Ok(())
    }
}

#[async_trait]
impl HidSink for MockHidSink {
    async fn write_keyboard(
        &self,
        report: [u8; 8],
        timeout: Duration,
    ) -> Result<(), HardwareError> {
        self.record(Report::Keyboard(report), timeout)
    }
    async fn write_abs_mouse(
        &self,
        report: [u8; 6],
        timeout: Duration,
    ) -> Result<(), HardwareError> {
        self.record(Report::Absolute(report), timeout)
    }
    async fn write_rel_mouse(
        &self,
        report: [u8; 4],
        timeout: Duration,
    ) -> Result<(), HardwareError> {
        self.record(Report::Relative(report), timeout)
    }
    async fn close_handles(&self) -> Result<(), HardwareError> {
        self.closed.store(true, Relaxed);
        Ok(())
    }
    async fn reopen_handles(&self, _: Duration) -> Result<(), HardwareError> {
        self.closed.store(false, Relaxed);
        Ok(())
    }
    fn udc_state(&self) -> String {
        if self.disconnected.load(Relaxed) {
            "not attached"
        } else {
            "mock"
        }
        .into()
    }
    fn write_stalls(&self) -> u64 {
        self.stalls.load(Relaxed)
    }
}

#[derive(Default)]
pub struct MockGadgetManager {
    image: Mutex<Option<PathBuf>>,
    fail_attach: AtomicBool,
    fail_reconnect: AtomicBool,
}

impl MockGadgetManager {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn attached_path(&self) -> Option<PathBuf> {
        self.image.lock().unwrap().clone()
    }
    pub fn set_fail_on_attach(&self, value: bool) {
        self.fail_attach.store(value, Relaxed);
    }
    pub fn set_fail_on_reconnect(&self, value: bool) {
        self.fail_reconnect.store(value, Relaxed);
    }
}

#[async_trait]
impl GadgetManager for MockGadgetManager {
    async fn attach_readonly_image(&self, path: &Path) -> Result<(), HardwareError> {
        let mut image = self.image.lock().unwrap();
        *image = Some(path.to_owned());
        if self.fail_attach.load(Relaxed) {
            *image = None;
            return Err(HardwareError::Io("mock UDC rebind failed".into()));
        }
        Ok(())
    }
    async fn detach_image(&self) -> Result<(), HardwareError> {
        *self.image.lock().unwrap() = None;
        Ok(())
    }
    fn has_usb_reconnect(&self) -> bool {
        true
    }
    async fn soft_reconnect(&self) -> Result<(), HardwareError> {
        if self.fail_reconnect.load(Relaxed) {
            *self.image.lock().unwrap() = None;
            return Err(HardwareError::Io("mock UDC reconnect failed".into()));
        }
        Ok(())
    }
    fn usb_class(&self) -> String {
        "00/00/00".into()
    }
    fn storage_attached(&self) -> bool {
        self.image.lock().unwrap().is_some()
    }
}

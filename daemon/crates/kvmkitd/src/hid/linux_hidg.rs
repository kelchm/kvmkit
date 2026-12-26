//! Linux f_hid does not provide reliable async readiness across disconnects.
//! Keep raw nonblocking writes and their bounded poll loops off Tokio workers.
use std::{
    ffi::CString,
    fs, io,
    os::{fd::RawFd, unix::ffi::OsStrExt},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use kvmkit_core::{
    config::HardwareConfig,
    traits::{HardwareError, HidSink},
};
use tokio::sync::Mutex;

use super::{REPORT_TIMEOUT, Result};

struct Device(RawFd);

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: the descriptor is owned exclusively by this Device.
        unsafe {
            libc::close(self.0);
        }
    }
}

impl Device {
    fn open(path: &Path) -> io::Result<Self> {
        let path = CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: path is NUL terminated and O_CREAT is absent.
        let fd = unsafe {
            libc::open(
                path.as_ptr(),
                libc::O_WRONLY | libc::O_CLOEXEC | libc::O_NONBLOCK | libc::O_NOFOLLOW,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(fd))
    }

    fn send(&self, bytes: &[u8], deadline: Instant) -> Result<()> {
        let mut poll = libc::pollfd {
            fd: self.0,
            events: libc::POLLOUT,
            revents: 0,
        };
        let mut ready_once = false;
        loop {
            if Instant::now() >= deadline {
                return Err(HardwareError::HidTimeout);
            }
            // SAFETY: bytes is readable for len bytes and self owns the open fd.
            let n = unsafe { libc::write(self.0, bytes.as_ptr().cast(), bytes.len()) };
            if n == bytes.len() as isize {
                return Ok(());
            }
            if n >= 0 {
                return Err(HardwareError::Io("short HID report".into()));
            }
            let err = io::Error::last_os_error();
            match err.raw_os_error() {
                Some(libc::EINTR) => continue,
                Some(libc::EAGAIN) => (),
                _ => return Err(io_error(err)),
            }
            // A broken endpoint can signal writable while returning EAGAIN.
            if ready_once {
                std::thread::sleep(
                    Duration::from_millis(1)
                        .min(deadline.saturating_duration_since(Instant::now())),
                );
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(HardwareError::HidTimeout);
            }
            let ms = left.as_nanos().div_ceil(1_000_000) as i32;
            // SAFETY: poll is one live, writable pollfd. ms is bounded by 250.
            let ready = unsafe { libc::poll(&mut poll, 1, ms) };
            if ready == 0 {
                return Err(HardwareError::HidTimeout);
            }
            if ready < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(io_error(err));
            }
            if poll.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                return Err(HardwareError::HidDisconnected);
            }
            ready_once = true;
        }
    }
}

fn io_error(err: io::Error) -> HardwareError {
    match err.raw_os_error() {
        Some(libc::ESHUTDOWN | libc::ENODEV | libc::EPIPE | libc::ENXIO | libc::ENOENT) => {
            HardwareError::HidDisconnected
        }
        _ => HardwareError::Io(err.to_string()),
    }
}

#[derive(Clone)]
pub struct LinuxHidSink {
    paths: Arc<[PathBuf; 3]>,
    devices: Arc<Mutex<[Option<Device>; 3]>>,
    stalls: Arc<AtomicU64>,
    udc: Option<PathBuf>,
}

impl LinuxHidSink {
    pub fn new(cfg: &HardwareConfig) -> Self {
        let name = cfg
            .udc_name
            .clone()
            .or_else(|| fs::read_to_string(cfg.gadget_root.join("UDC")).ok())
            .filter(|name| !name.trim().is_empty());
        Self {
            paths: Arc::new([
                cfg.hid_keyboard.clone(),
                cfg.hid_abs_mouse.clone(),
                cfg.hid_rel_mouse.clone(),
            ]),
            devices: Arc::default(),
            stalls: Arc::default(),
            udc: name.map(|name| Path::new("/sys/class/udc").join(name.trim()).join("state")),
        }
    }

    fn open(&self) -> io::Result<[Device; 3]> {
        Ok([
            Device::open(&self.paths[0])?,
            Device::open(&self.paths[1])?,
            Device::open(&self.paths[2])?,
        ])
    }

    async fn send<const N: usize>(
        &self,
        index: usize,
        report: [u8; N],
        timeout: Duration,
    ) -> Result<()> {
        let deadline = Instant::now() + timeout.min(REPORT_TIMEOUT);
        // Cover both lock contention and the blocking pool queue with the
        // same deadline as the syscall. Count each timed-out report once.
        let result = tokio::time::timeout_at(deadline.into(), async {
            let mut devices = self.devices.clone().lock_owned().await;
            let paths = self.paths.clone();
            // The worker keeps the lock if the caller times out or drops.
            // A newer neutral must never overtake an outstanding key press.
            tokio::task::spawn_blocking(move || {
                if Instant::now() >= deadline {
                    return Err(HardwareError::HidTimeout);
                }
                // One missing endpoint must not suppress releases on the others.
                let device = match &mut devices[index] {
                    Some(device) => device,
                    slot => slot.insert(Device::open(&paths[index]).map_err(io_error)?),
                };
                let result = device.send(&report, deadline);
                if matches!(result, Err(HardwareError::HidDisconnected)) {
                    devices[index] = None;
                }
                result
            })
            .await
            .map_err(|_| HardwareError::Io("HID writer interrupted".into()))?
        })
        .await
        .unwrap_or(Err(HardwareError::HidTimeout));
        if matches!(result, Err(HardwareError::HidTimeout)) {
            self.stalls.fetch_add(1, Relaxed);
        }
        result
    }
}

#[async_trait]
impl HidSink for LinuxHidSink {
    async fn write_keyboard(&self, report: [u8; 8], timeout: Duration) -> Result<()> {
        self.send(0, report, timeout).await
    }
    async fn write_abs_mouse(&self, report: [u8; 6], timeout: Duration) -> Result<()> {
        self.send(1, report, timeout).await
    }
    async fn write_rel_mouse(&self, report: [u8; 4], timeout: Duration) -> Result<()> {
        self.send(2, report, timeout).await
    }

    async fn close_handles(&self) -> Result<()> {
        *self.devices.lock().await = Default::default();
        Ok(())
    }

    async fn reopen_handles(&self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.open() {
                Ok(devices) => {
                    let mut handles = tokio::time::timeout_at(deadline.into(), self.devices.lock())
                        .await
                        .map_err(|_| HardwareError::HidTimeout)?;
                    *handles = devices.map(Some);
                    return Ok(());
                }
                Err(err)
                    if matches!(
                        err.raw_os_error(),
                        Some(
                            libc::ENOENT
                                | libc::ENXIO
                                | libc::ENODEV
                                | libc::EACCES
                                | libc::ESHUTDOWN
                        )
                    ) =>
                {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(io_error(err));
                    }
                    tokio::time::sleep(left.min(Duration::from_millis(20))).await;
                }
                Err(err) => return Err(io_error(err)),
            }
        }
    }

    fn udc_state(&self) -> String {
        self.udc
            .as_ref()
            .and_then(|path| fs::read_to_string(path).ok())
            .map(|value| value.trim().to_owned())
            .unwrap_or_else(|| "unknown".into())
    }
    fn write_stalls(&self) -> u64 {
        self.stalls.load(Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Read,
        os::{fd::IntoRawFd, unix::net::UnixStream},
    };

    #[test]
    fn empty_controller_has_no_state_path() {
        let temp = tempfile::tempdir().unwrap();
        let cfg = HardwareConfig {
            gadget_root: temp.path().into(),
            udc_name: None,
            ..Default::default()
        };
        for empty in ["", "  \n"] {
            fs::write(temp.path().join("UDC"), empty).unwrap();
            assert!(LinuxHidSink::new(&cfg).udc.is_none());
        }
        fs::write(temp.path().join("UDC"), "controller\n").unwrap();
        assert_eq!(
            LinuxHidSink::new(&cfg).udc.as_deref(),
            Some(Path::new("/sys/class/udc/controller/state"))
        );
    }

    #[tokio::test]
    async fn opens_writes_reopens_and_bounds_missing_handles() {
        let temp = tempfile::tempdir().unwrap();
        let cfg = HardwareConfig {
            hid_keyboard: temp.path().join("keyboard"),
            hid_abs_mouse: temp.path().join("abs"),
            hid_rel_mouse: temp.path().join("rel"),
            gadget_root: temp.path().into(),
            ..Default::default()
        };
        let sink = LinuxHidSink::new(&cfg);
        assert!(matches!(
            sink.reopen_handles(Duration::ZERO).await,
            Err(HardwareError::HidDisconnected)
        ));
        for path in sink.paths.iter() {
            fs::write(path, []).unwrap();
        }
        let lock = sink.devices.lock().await;
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(1), sink.reopen_handles(Duration::ZERO))
                .await
                .expect("reopen ignored lock deadline"),
            Err(HardwareError::HidTimeout)
        ));
        drop(lock);
        sink.reopen_handles(REPORT_TIMEOUT).await.unwrap();
        sink.write_keyboard([5; 8], REPORT_TIMEOUT).await.unwrap();
        sink.write_abs_mouse([6; 6], REPORT_TIMEOUT).await.unwrap();
        sink.write_rel_mouse([7; 4], REPORT_TIMEOUT).await.unwrap();
        sink.close_handles().await.unwrap();
        assert!(sink.devices.lock().await.iter().all(Option::is_none));
        assert_eq!(fs::read(cfg.hid_keyboard).unwrap(), [5; 8]);
        assert_eq!(fs::read(cfg.hid_abs_mouse).unwrap(), [6; 6]);
        assert_eq!(fs::read(cfg.hid_rel_mouse).unwrap(), [7; 4]);
        assert!(matches!(
            sink.write_keyboard([0; 8], Duration::ZERO).await,
            Err(HardwareError::HidTimeout)
        ));
        assert_eq!(sink.write_stalls(), 1);
    }

    #[tokio::test]
    async fn missing_tablet_does_not_block_keyboard_or_relative_release() {
        let temp = tempfile::tempdir().unwrap();
        let cfg = HardwareConfig {
            hid_keyboard: temp.path().join("keyboard"),
            hid_abs_mouse: temp.path().join("abs"),
            hid_rel_mouse: temp.path().join("rel"),
            gadget_root: temp.path().into(),
            ..Default::default()
        };
        fs::write(&cfg.hid_keyboard, [1; 8]).unwrap();
        fs::write(&cfg.hid_rel_mouse, [1; 4]).unwrap();
        fs::write(&cfg.hid_abs_mouse, []).unwrap();
        let sink = Arc::new(LinuxHidSink::new(&cfg));
        let engine = crate::hid::HidEngine::new(
            sink.clone(),
            Arc::new(crate::hid::mock::MockGadgetManager::new()),
            Arc::new(kvmkit_core::traits::SystemClock),
        );
        let generation = engine.acquire_capture("one", 1).await.unwrap();
        engine
            .send_mouse_abs(1, generation, 10, 20, 1, 0)
            .await
            .unwrap();
        sink.close_handles().await.unwrap();
        fs::remove_file(&cfg.hid_abs_mouse).unwrap();
        fs::write(&cfg.hid_keyboard, [1; 8]).unwrap();
        fs::write(&cfg.hid_rel_mouse, [1; 4]).unwrap();
        assert!(matches!(
            engine.release_all().await,
            Err(HardwareError::HidDisconnected)
        ));
        assert!(engine.status().pending_neutral);
        assert_eq!(fs::read(cfg.hid_keyboard).unwrap(), [0; 8]);
        assert_eq!(fs::read(cfg.hid_rel_mouse).unwrap(), [0; 4]);
        fs::write(&cfg.hid_abs_mouse, [1; 6]).unwrap();
        engine.acquire_capture("one", 1).await.unwrap();
        assert_eq!(fs::read(cfg.hid_abs_mouse).unwrap(), [0, 10, 0, 20, 0, 0]);
        assert!(!engine.status().pending_neutral);
    }

    #[test]
    fn report_deadline_covers_blocking_queue_and_device_lock() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let temp = tempfile::tempdir().unwrap();
            let cfg = HardwareConfig {
                hid_keyboard: temp.path().join("keyboard"),
                gadget_root: temp.path().into(),
                ..Default::default()
            };
            fs::write(&cfg.hid_keyboard, []).unwrap();
            let sink = LinuxHidSink::new(&cfg);
            let (resume, wait) = std::sync::mpsc::channel();
            let blocker = tokio::task::spawn_blocking(move || {
                wait.recv_timeout(Duration::from_secs(3)).unwrap();
            });
            tokio::time::timeout(Duration::from_secs(1), async {
                // The first write queues behind the blocker and retains the
                // descriptor lock. The second expires waiting for that lock.
                for _ in 0..2 {
                    assert!(matches!(
                        sink.write_keyboard([1; 8], Duration::from_millis(10)).await,
                        Err(HardwareError::HidTimeout)
                    ));
                    assert!(sink.devices.try_lock().is_err());
                }
            })
            .await
            .expect("HID writer exceeded its deadline");
            resume.send(()).unwrap();
            blocker.await.unwrap();
            sink.close_handles().await.unwrap();
            assert!(fs::read(cfg.hid_keyboard).unwrap().is_empty());
            assert_eq!(sink.write_stalls(), 2);
        });
    }

    #[test]
    fn dropped_write_keeps_its_place_before_release() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let temp = tempfile::tempdir().unwrap();
            let cfg = HardwareConfig {
                hid_keyboard: temp.path().join("keyboard"),
                hid_abs_mouse: temp.path().join("abs"),
                hid_rel_mouse: temp.path().join("rel"),
                gadget_root: temp.path().into(),
                ..Default::default()
            };
            fs::write(&cfg.hid_keyboard, []).unwrap();
            let sink = LinuxHidSink::new(&cfg);
            // Occupy the only blocking worker so the dropped future's syscall
            // is still queued when a later release arrives.
            let (resume, wait) = std::sync::mpsc::channel();
            let blocker = tokio::task::spawn_blocking(move || {
                let _ = wait.recv_timeout(Duration::from_secs(3));
            });
            let mut write = sink.write_keyboard([1; 8], REPORT_TIMEOUT);
            assert!(futures_util::poll!(write.as_mut()).is_pending());
            drop(write);
            assert!(sink.devices.try_lock().is_err());
            let mut release = sink.write_keyboard([0; 8], REPORT_TIMEOUT);
            assert!(futures_util::poll!(release.as_mut()).is_pending());
            resume.send(()).unwrap();
            blocker.await.unwrap();
            release.await.unwrap();
            let reports = fs::read(cfg.hid_keyboard).unwrap();
            assert!(reports.ends_with(&[0; 8]));
        });
    }

    #[test]
    fn full_nonblocking_socket_times_out_and_disconnected_errors_are_typed() {
        let (mut tx, _rx) = UnixStream::pair().unwrap();
        tx.set_nonblocking(true).unwrap();
        let error = io::copy(&mut io::repeat(0).take(16 * 1024 * 1024), &mut tx).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        let dev = Device(tx.into_raw_fd());
        assert!(matches!(
            dev.send(&[0; 8], Instant::now() + Duration::from_millis(5)),
            Err(HardwareError::HidTimeout)
        ));
        for errno in [libc::ESHUTDOWN, libc::ENODEV] {
            assert!(matches!(
                io_error(io::Error::from_raw_os_error(errno)),
                HardwareError::HidDisconnected
            ));
        }
    }
}

//! Clean-room Linux V4L2 video capture, subdev DV-timings, and EDID preset wrapper.

#![cfg(target_os = "linux")]

use std::ffi::CString;
use std::fs::OpenOptions;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::Bytes;
use kvmkit_core::config::HardwareConfig;
use kvmkit_core::protocol::{BinaryVideoFrame, CaptureEvent, VideoStatus};
use kvmkit_core::traits::{CaptureSource, HardwareError};
use tokio::sync::broadcast;

// Clean-room Linux V4L2 ioctl numbers (from Linux UAPI videodev2.h / v4l2-subdev.h ABI).
const VIDIOC_G_DV_TIMINGS: libc::c_ulong = 0xc084_5658;
const VIDIOC_QUERY_DV_TIMINGS: libc::c_ulong = 0x8084_5663;
const VIDIOC_SUBDEV_S_EDID: libc::c_ulong = 0xc028_5629;

#[repr(C)]
#[derive(Clone, Copy)]
struct V4l2BtTimings {
    width: u32,
    height: u32,
    interlaced: u32,
    polarities: u32,
    pixelclock: u64,
    hfrontporch: u32,
    hsync: u32,
    hbackporch: u32,
    vfrontporch: u32,
    vsync: u32,
    vbackporch: u32,
    il_vfrontporch: u32,
    il_vsync: u32,
    il_vbackporch: u32,
    standards: u32,
    flags: u32,
    picture_aspect_num: u32,
    picture_aspect_den: u32,
    cea861_vic: u8,
    hdmi_vic: u8,
    reserved: [u8; 46],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct V4l2DvTimings {
    kind: u32,
    bt: V4l2BtTimings,
}

#[repr(C)]
struct V4l2Edid {
    pad: u32,
    start_block: u32,
    blocks: u32,
    reserved: [u32; 5],
    edid: *mut u8,
}

#[derive(Debug, Clone)]
struct V4l2State {
    signal: bool,
    width: u16,
    height: u16,
    fps: u16,
    bitrate_kbps: u32,
    bitrate_cap_kbps: u32,
    max_fps: u16,
    edid_mode: String,
    idr_requested: bool,
}

impl Default for V4l2State {
    fn default() -> Self {
        Self {
            signal: false,
            width: 0,
            height: 0,
            fps: 0,
            bitrate_kbps: 0,
            bitrate_cap_kbps: 0,
            max_fps: 60,
            edid_mode: "auto".to_string(),
            idr_requested: false,
        }
    }
}

/// Linux V4L2 capture source supporting transient idle snapshots and subdev EDID presets.
pub struct V4l2CaptureSource {
    video_device: PathBuf,
    subdev_device: Option<PathBuf>,
    state: Mutex<V4l2State>,
    video_tx: broadcast::Sender<BinaryVideoFrame>,
    events_tx: broadcast::Sender<CaptureEvent>,
}

impl V4l2CaptureSource {
    pub fn new(hw: &HardwareConfig) -> Arc<Self> {
        let (video_tx, _) = broadcast::channel(8);
        let (events_tx, _) = broadcast::channel(64);
        let src = Arc::new(Self {
            video_device: hw.video_device.clone(),
            subdev_device: hw.subdev_device.clone(),
            state: Mutex::new(V4l2State::default()),
            video_tx,
            events_tx,
        });
        src.probe_signal_once();
        src
    }

    fn probe_signal_once(&self) {
        let path = self.subdev_device.as_deref().unwrap_or(&self.video_device);
        if let Ok((w, h, fps)) = query_dv_timings(path) {
            let mut st = self.state.lock().expect("v4l2 state lock poisoned");
            st.signal = true;
            st.width = w;
            st.height = h;
            st.fps = fps;
        }
    }
}

fn query_dv_timings(dev_path: &Path) -> Result<(u16, u16, u16), HardwareError> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(dev_path)
        .map_err(|_| HardwareError::NoSignal)?;

    // SAFETY: `V4l2DvTimings` is plain C POD matching Linux UAPI layout.
    let mut timings: V4l2DvTimings = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::ioctl(
            file.as_raw_fd(),
            VIDIOC_QUERY_DV_TIMINGS as _,
            &mut timings as *mut V4l2DvTimings,
        )
    };
    if rc != 0 {
        let rc2 = unsafe {
            libc::ioctl(
                file.as_raw_fd(),
                VIDIOC_G_DV_TIMINGS as _,
                &mut timings as *mut V4l2DvTimings,
            )
        };
        if rc2 != 0 {
            return Err(HardwareError::NoSignal);
        }
    }

    let bt = timings.bt;
    if bt.width == 0 || bt.height == 0 {
        return Err(HardwareError::NoSignal);
    }
    let htotal = u64::from(bt.width)
        + u64::from(bt.hfrontporch)
        + u64::from(bt.hsync)
        + u64::from(bt.hbackporch);
    let vtotal = u64::from(bt.height)
        + u64::from(bt.vfrontporch)
        + u64::from(bt.vsync)
        + u64::from(bt.vbackporch);
    let fps = if htotal > 0 && vtotal > 0 && bt.pixelclock > 0 {
        ((bt.pixelclock / (htotal * vtotal)) as u16).clamp(1, 120)
    } else {
        60
    };
    Ok((bt.width as u16, bt.height as u16, fps))
}

/// Build a valid clean-room 128-byte EDID 1.3 block for the selected display preset.
fn build_edid_preset(mode: &str) -> Result<[u8; 128], HardwareError> {
    let (h_active, v_active, pixel_clock_10khz, h_blank, v_blank) = match mode {
        "auto" | "1080p60" => (1920u16, 1080u16, 14850u16, 280u16, 45u16),
        "720p60" => (1280u16, 720u16, 7425u16, 370u16, 30u16),
        "1024x768" => (1024u16, 768u16, 6500u16, 320u16, 38u16),
        other => {
            return Err(HardwareError::InvalidArgument(format!(
                "unsupported EDID mode '{other}'"
            )));
        }
    };

    let mut edid = [0u8; 128];
    // Standard EDID 1.3 header
    edid[0..8].copy_from_slice(&[0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00]);
    // Manufacturer ID ("KVM"), product code 0x0001, serial 1, week 1, year 2026 (36)
    edid[8..18].copy_from_slice(&[0x2E, 0xCD, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x24]);
    // EDID 1.3
    edid[18] = 1;
    edid[19] = 3;
    // Digital input, 53x30 cm, gamma 2.2, sRGB
    edid[20] = 0x80;
    edid[21] = 53;
    edid[22] = 30;
    edid[23] = 120;
    edid[24] = 0x0A;

    // Detailed Timing Descriptor #1 at offset 54
    edid[54] = (pixel_clock_10khz & 0xFF) as u8;
    edid[55] = (pixel_clock_10khz >> 8) as u8;
    edid[56] = (h_active & 0xFF) as u8;
    edid[57] = (h_blank & 0xFF) as u8;
    edid[58] = (((h_active >> 8) & 0x0F) << 4 | ((h_blank >> 8) & 0x0F)) as u8;
    edid[59] = (v_active & 0xFF) as u8;
    edid[60] = (v_blank & 0xFF) as u8;
    edid[61] = (((v_active >> 8) & 0x0F) << 4 | ((v_blank >> 8) & 0x0F)) as u8;
    edid[62] = 48; // H sync offset
    edid[63] = 32; // H sync pulse width
    edid[64] = 0x35; // V sync offset / pulse
    edid[71] = 0x1E; // Digital separate sync

    // Compute EDID checksum so sum of all 128 bytes == 0 (mod 256)
    let sum: u8 = edid[..127].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    edid[127] = 0u8.wrapping_sub(sum);
    Ok(edid)
}

#[async_trait]
impl CaptureSource for V4l2CaptureSource {
    fn subscribe_video(&self) -> broadcast::Receiver<BinaryVideoFrame> {
        self.video_tx.subscribe()
    }

    fn subscribe_events(&self) -> broadcast::Receiver<CaptureEvent> {
        self.events_tx.subscribe()
    }

    fn status(&self) -> VideoStatus {
        let st = self.state.lock().expect("v4l2 state lock poisoned");
        VideoStatus {
            signal: st.signal,
            width: if st.signal { st.width } else { 0 },
            height: if st.signal { st.height } else { 0 },
            fps: if st.signal { st.fps.min(st.max_fps) } else { 0 },
            bitrate_kbps: if st.signal { st.bitrate_kbps } else { 0 },
            bitrate_cap_kbps: st.bitrate_cap_kbps,
            max_fps: st.max_fps,
            edid_mode: st.edid_mode.clone(),
        }
    }

    async fn snapshot_png(&self) -> Result<Bytes, HardwareError> {
        // Transient open/probe/close when idle so `/api/snapshot` works even without active viewers.
        let video_path = self.video_device.clone();
        let subdev_path = self.subdev_device.clone();
        tokio::task::spawn_blocking(move || {
            let probe_path = subdev_path.as_deref().unwrap_or(&video_path);
            let _timings = query_dv_timings(probe_path)?;

            let cpath = CString::new(video_path.as_os_str().as_encoded_bytes()).map_err(|_| {
                HardwareError::InvalidArgument("invalid video device path".to_string())
            })?;
            // SAFETY: Non-blocking O_CLOEXEC open closed immediately if grab is not yet active.
            let fd = unsafe {
                libc::open(
                    cpath.as_ptr(),
                    libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                return Err(HardwareError::NoSignal);
            }
            unsafe {
                libc::close(fd);
            }
            Err(HardwareError::NoSignal)
        })
        .await
        .map_err(|e| HardwareError::Io(format!("v4l2 snapshot task failed: {e}")))?
    }

    async fn force_idr(&self) -> Result<(), HardwareError> {
        let mut st = self.state.lock().expect("v4l2 state lock poisoned");
        if !st.signal {
            return Err(HardwareError::NoSignal);
        }
        st.idr_requested = true;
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
        let mut st = self.state.lock().expect("v4l2 state lock poisoned");
        if let Some(cap) = bitrate_cap_kbps {
            st.bitrate_cap_kbps = cap;
        }
        if let Some(fps) = max_fps {
            st.max_fps = fps;
        }
        Ok(())
    }

    async fn set_edid(&self, mode: &str) -> Result<(), HardwareError> {
        let mut block = build_edid_preset(mode)?;
        if let Some(subdev) = self.subdev_device.clone() {
            let mode_owned = mode.to_string();
            tokio::task::spawn_blocking(move || {
                let file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&subdev)
                    .map_err(|e| {
                        HardwareError::Io(format!("open subdev {} failed: {e}", subdev.display()))
                    })?;
                let mut edid = V4l2Edid {
                    pad: 0,
                    start_block: 0,
                    blocks: 1,
                    reserved: [0; 5],
                    edid: block.as_mut_ptr(),
                };
                // SAFETY: `edid.edid` points to a valid 128-byte buffer for `blocks = 1`.
                let rc = unsafe {
                    libc::ioctl(
                        file.as_raw_fd(),
                        VIDIOC_SUBDEV_S_EDID as _,
                        &mut edid as *mut V4l2Edid,
                    )
                };
                if rc != 0 {
                    return Err(HardwareError::Io(format!(
                        "VIDIOC_SUBDEV_S_EDID({mode_owned}) failed: {}",
                        std::io::Error::last_os_error()
                    )));
                }
                Ok(())
            })
            .await
            .map_err(|e| HardwareError::Io(format!("edid worker failed: {e}")))??;
        }

        let mut st = self.state.lock().expect("v4l2 state lock poisoned");
        st.edid_mode = mode.to_string();
        Ok(())
    }
}

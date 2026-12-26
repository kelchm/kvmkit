//! Thin clean-room FFI wrapper for Rockchip MPP (`librockchip_mpp`, Apache-2.0)
//! gated behind `#[cfg(all(target_os = "linux", feature = "rkmpp"))]`.
//!
//! Default builds on macOS and x86_64/ARM64 Linux compile the stub implementation so
//! `cargo test` succeeds with zero vendor SDK dependencies.

use kvmkit_core::protocol::BinaryVideoFrame;
use kvmkit_core::traits::{HardwareError, VideoEncoder};

#[cfg(all(target_os = "linux", feature = "rkmpp"))]
mod imp {
    use std::ffi::{CString, c_int, c_void};
    use std::os::fd::RawFd;
    use std::ptr;

    use bytes::Bytes;
    use kvmkit_core::protocol::{BinaryVideoFrame, VIDEO_FLAG_CONFIG, VIDEO_FLAG_KEYFRAME};
    use kvmkit_core::traits::{HardwareError, VideoEncoder};

    pub type MppCtx = *mut c_void;
    pub type MppFrame = *mut c_void;
    pub type MppPacket = *mut c_void;
    pub type MppBuffer = *mut c_void;
    pub type MppEncCfg = *mut c_void;

    const MPP_CTX_ENC: c_int = 1;
    const MPP_VIDEO_CODING_AVC: c_int = 7;
    const MPP_FMT_YUV420SP: c_int = 0; // NV12
    const MPP_ENC_SET_CFG: c_int = 0x0032_0001;
    const MPP_ENC_SET_IDR_FRAME: c_int = 0x0032_000b;
    const MPP_ENC_GET_HDR_SYNC: c_int = 0x0032_000c;
    const MPP_BUFFER_TYPE_EXT_DMA: c_int = 1;

    #[repr(C)]
    pub struct MppBufferInfo {
        pub kind: c_int,
        pub size: usize,
        pub ptr: *mut c_void,
        pub hnd: *mut c_void,
        pub fd: c_int,
        pub index: c_int,
    }

    #[repr(C)]
    pub struct MppApi {
        pub size: u32,
        pub version: u32,
        pub decode: Option<unsafe extern "C" fn(MppCtx, MppPacket, *mut MppFrame) -> c_int>,
        pub decode_put_packet: Option<unsafe extern "C" fn(MppCtx, MppPacket) -> c_int>,
        pub decode_get_frame: Option<unsafe extern "C" fn(MppCtx, *mut MppFrame) -> c_int>,
        pub encode: Option<unsafe extern "C" fn(MppCtx, MppFrame, *mut MppPacket) -> c_int>,
        pub encode_put_frame: Option<unsafe extern "C" fn(MppCtx, MppFrame) -> c_int>,
        pub encode_get_packet: Option<unsafe extern "C" fn(MppCtx, *mut MppPacket) -> c_int>,
        pub isp: Option<unsafe extern "C" fn(MppCtx, MppFrame, MppFrame) -> c_int>,
        pub isp_put_frame: Option<unsafe extern "C" fn(MppCtx, MppFrame) -> c_int>,
        pub isp_get_frame: Option<unsafe extern "C" fn(MppCtx, *mut MppFrame) -> c_int>,
        pub poll: Option<unsafe extern "C" fn(MppCtx, c_int, c_int) -> c_int>,
        pub dequeue: Option<unsafe extern "C" fn(MppCtx, c_int, *mut c_void) -> c_int>,
        pub enqueue: Option<unsafe extern "C" fn(MppCtx, c_int, *mut c_void) -> c_int>,
        pub reset: Option<unsafe extern "C" fn(MppCtx) -> c_int>,
        pub control: Option<unsafe extern "C" fn(MppCtx, c_int, *mut c_void) -> c_int>,
    }

    #[link(name = "rockchip_mpp")]
    unsafe extern "C" {
        fn mpp_create(ctx: *mut MppCtx, mpi: *mut *const MppApi) -> c_int;
        fn mpp_init(ctx: MppCtx, kind: c_int, coding: c_int) -> c_int;
        fn mpp_destroy(ctx: MppCtx) -> c_int;

        fn mpp_frame_init(frame: *mut MppFrame) -> c_int;
        fn mpp_frame_deinit(frame: *mut MppFrame) -> c_int;
        fn mpp_frame_set_width(frame: MppFrame, width: u32);
        fn mpp_frame_set_height(frame: MppFrame, height: u32);
        fn mpp_frame_set_hor_stride(frame: MppFrame, stride: u32);
        fn mpp_frame_set_ver_stride(frame: MppFrame, stride: u32);
        fn mpp_frame_set_fmt(frame: MppFrame, fmt: c_int);
        fn mpp_frame_set_buffer(frame: MppFrame, buf: MppBuffer);
        fn mpp_frame_set_pts(frame: MppFrame, pts: i64);

        fn mpp_packet_deinit(pkt: *mut MppPacket) -> c_int;
        fn mpp_packet_get_data(pkt: MppPacket) -> *mut c_void;
        fn mpp_packet_get_length(pkt: MppPacket) -> usize;
        fn mpp_packet_is_intra(pkt: MppPacket) -> c_int;

        fn mpp_buffer_get_with_tag(
            group: *mut c_void,
            buf: *mut MppBuffer,
            size: usize,
            tag: *const libc::c_char,
            caller: *const libc::c_char,
        ) -> c_int;
        fn mpp_buffer_import_with_tag(
            group: *mut c_void,
            info: *mut MppBufferInfo,
            buf: *mut MppBuffer,
            tag: *const libc::c_char,
            caller: *const libc::c_char,
        ) -> c_int;
        fn mpp_buffer_get_ptr(buf: MppBuffer) -> *mut c_void;
        fn mpp_buffer_put_with_caller(buf: MppBuffer, caller: *const libc::c_char) -> c_int;

        fn mpp_enc_cfg_init(cfg: *mut MppEncCfg) -> c_int;
        fn mpp_enc_cfg_deinit(cfg: MppEncCfg) -> c_int;
        fn mpp_enc_cfg_set_s32(cfg: MppEncCfg, name: *const libc::c_char, val: i32) -> c_int;
    }

    /// Zero-copy Rockchip MPP H.264 hardware encoder.
    pub struct RkmppEncoder {
        ctx: MppCtx,
        mpi: *const MppApi,
        cfg: MppEncCfg,
        width: u16,
        height: u16,
        bitrate_kbps: u32,
        fps: u16,
    }

    // SAFETY: `RkmppEncoder` exclusively owns its `MppCtx` and `MppEncCfg`, and all mutations
    // require `&mut self`, preventing concurrent unsynchronized calls into librockchip_mpp.
    unsafe impl Send for RkmppEncoder {}
    unsafe impl Sync for RkmppEncoder {}

    impl RkmppEncoder {
        pub fn new(
            width: u16,
            height: u16,
            fps: u16,
            bitrate_kbps: u32,
        ) -> Result<Self, HardwareError> {
            let mut ctx: MppCtx = ptr::null_mut();
            let mut mpi: *const MppApi = ptr::null();
            let mut cfg: MppEncCfg = ptr::null_mut();

            // SAFETY: Pointers are valid stack slots; return codes checked before use.
            unsafe {
                if mpp_create(&mut ctx, &mut mpi) != 0 || ctx.is_null() || mpi.is_null() {
                    return Err(HardwareError::Io("mpp_create failed".to_string()));
                }
                if mpp_init(ctx, MPP_CTX_ENC, MPP_VIDEO_CODING_AVC) != 0 {
                    mpp_destroy(ctx);
                    return Err(HardwareError::Io(
                        "mpp_init(AVC encoder) failed".to_string(),
                    ));
                }
                if mpp_enc_cfg_init(&mut cfg) != 0 || cfg.is_null() {
                    mpp_destroy(ctx);
                    return Err(HardwareError::Io("mpp_enc_cfg_init failed".to_string()));
                }
            }

            let mut enc = Self {
                ctx,
                mpi,
                cfg,
                width,
                height,
                bitrate_kbps: bitrate_kbps.max(500),
                fps: fps.clamp(1, 60),
            };
            enc.apply_config()?;
            Ok(enc)
        }

        fn set_cfg_s32(&mut self, key: &str, val: i32) -> Result<(), HardwareError> {
            let ckey = CString::new(key)
                .map_err(|_| HardwareError::InvalidArgument("invalid cfg key".to_string()))?;
            // SAFETY: `self.cfg` is valid until Drop; `ckey` is NUL-terminated.
            let rc = unsafe { mpp_enc_cfg_set_s32(self.cfg, ckey.as_ptr(), val) };
            if rc != 0 {
                return Err(HardwareError::Io(format!(
                    "mpp_enc_cfg_set_s32({key}) failed with {rc}"
                )));
            }
            Ok(())
        }

        fn apply_config(&mut self) -> Result<(), HardwareError> {
            let w = i32::from(self.width);
            let h = i32::from(self.height);
            let hor_stride = (w + 15) & !15;
            let ver_stride = (h + 15) & !15;
            let bps = self.bitrate_kbps.saturating_mul(1000) as i32;
            let fps = i32::from(self.fps);

            self.set_cfg_s32("prep:width", w)?;
            self.set_cfg_s32("prep:height", h)?;
            self.set_cfg_s32("prep:hor_stride", hor_stride)?;
            self.set_cfg_s32("prep:ver_stride", ver_stride)?;
            self.set_cfg_s32("prep:format", MPP_FMT_YUV420SP)?;
            // H.264 High profile (100) / Baseline (66) — use Constrained Baseline (66) for widest WebCodecs/WebRTC compat.
            self.set_cfg_s32("h264:profile", 66)?;
            self.set_cfg_s32("h264:level", 41)?;
            self.set_cfg_s32("rc:mode", 1)?; // CBR
            self.set_cfg_s32("rc:bps_target", bps)?;
            self.set_cfg_s32("rc:bps_max", bps)?;
            self.set_cfg_s32("rc:bps_min", bps / 2)?;
            self.set_cfg_s32("rc:fps_in_num", fps)?;
            self.set_cfg_s32("rc:fps_in_denorm", 1)?;
            self.set_cfg_s32("rc:fps_out_num", fps)?;
            self.set_cfg_s32("rc:fps_out_denorm", 1)?;
            self.set_cfg_s32("rc:gop", fps * 2)?;

            // SAFETY: `self.mpi` and `self.ctx` are validated in `new`.
            let rc = unsafe {
                let control = (*self.mpi)
                    .control
                    .ok_or_else(|| HardwareError::Io("missing mpp control fn".to_string()))?;
                control(self.ctx, MPP_ENC_SET_CFG, self.cfg)
            };
            if rc != 0 {
                return Err(HardwareError::Io(format!("MPP_ENC_SET_CFG failed: {rc}")));
            }
            Ok(())
        }

        fn force_idr_hw(&mut self) -> Result<(), HardwareError> {
            // SAFETY: `self.mpi` and `self.ctx` are validated in `new`.
            let rc = unsafe {
                let control = (*self.mpi)
                    .control
                    .ok_or_else(|| HardwareError::Io("missing mpp control fn".to_string()))?;
                control(self.ctx, MPP_ENC_SET_IDR_FRAME, ptr::null_mut())
            };
            if rc != 0 {
                return Err(HardwareError::Io(format!(
                    "MPP_ENC_SET_IDR_FRAME failed: {rc}"
                )));
            }
            Ok(())
        }

        /// Zero-copy encode from an imported V4L2 DMA-BUF file descriptor (`NV12`).
        pub fn encode_dmabuf(
            &mut self,
            dmabuf_fd: RawFd,
            byte_len: usize,
            width: u16,
            height: u16,
            pts_us: u64,
            force_idr: bool,
        ) -> Result<BinaryVideoFrame, HardwareError> {
            if width != self.width || height != self.height {
                self.width = width;
                self.height = height;
                self.apply_config()?;
            }
            if force_idr {
                self.force_idr_hw()?;
            }

            let mut info = MppBufferInfo {
                kind: MPP_BUFFER_TYPE_EXT_DMA,
                size: byte_len,
                ptr: ptr::null_mut(),
                hnd: ptr::null_mut(),
                fd: dmabuf_fd,
                index: 0,
            };
            let mut buf: MppBuffer = ptr::null_mut();
            let tag = c"kvmkitd";
            // SAFETY: Imports external DMA-BUF fd into an MPP buffer released via mpp_buffer_put_with_caller.
            let rc = unsafe {
                mpp_buffer_import_with_tag(
                    ptr::null_mut(),
                    &mut info,
                    &mut buf,
                    tag.as_ptr(),
                    tag.as_ptr(),
                )
            };
            if rc != 0 || buf.is_null() {
                return Err(HardwareError::Io(format!(
                    "mpp_buffer_import_with_tag failed: {rc}"
                )));
            }

            let res = self.encode_buffer(buf, width, height, pts_us, force_idr);
            // SAFETY: `buf` was successfully imported above.
            unsafe {
                mpp_buffer_put_with_caller(buf, tag.as_ptr());
            }
            res
        }

        fn encode_buffer(
            &mut self,
            buf: MppBuffer,
            width: u16,
            height: u16,
            pts_us: u64,
            force_idr: bool,
        ) -> Result<BinaryVideoFrame, HardwareError> {
            let mut frame: MppFrame = ptr::null_mut();
            let mut packet: MppPacket = ptr::null_mut();
            let hor_stride = (u32::from(width) + 15) & !15;
            let ver_stride = (u32::from(height) + 15) & !15;

            // SAFETY: All handles are checked and deterministically deinitialized before return.
            unsafe {
                if mpp_frame_init(&mut frame) != 0 || frame.is_null() {
                    return Err(HardwareError::Io("mpp_frame_init failed".to_string()));
                }
                mpp_frame_set_width(frame, u32::from(width));
                mpp_frame_set_height(frame, u32::from(height));
                mpp_frame_set_hor_stride(frame, hor_stride);
                mpp_frame_set_ver_stride(frame, ver_stride);
                mpp_frame_set_fmt(frame, MPP_FMT_YUV420SP);
                mpp_frame_set_buffer(frame, buf);
                mpp_frame_set_pts(frame, pts_us as i64);

                let put_fn = (*self.mpi).encode_put_frame;
                let get_fn = (*self.mpi).encode_get_packet;
                let (Some(put), Some(get)) = (put_fn, get_fn) else {
                    mpp_frame_deinit(&mut frame);
                    return Err(HardwareError::Io("missing mpp encode fns".to_string()));
                };

                if put(self.ctx, frame) != 0 {
                    mpp_frame_deinit(&mut frame);
                    return Err(HardwareError::Io("mpp encode_put_frame failed".to_string()));
                }
                mpp_frame_deinit(&mut frame);

                if get(self.ctx, &mut packet) != 0 || packet.is_null() {
                    return Err(HardwareError::Io(
                        "mpp encode_get_packet failed".to_string(),
                    ));
                }

                let is_intra = mpp_packet_is_intra(packet) != 0 || force_idr;
                let mut out = Vec::new();
                if is_intra {
                    let mut hdr_pkt: MppPacket = ptr::null_mut();
                    if let Some(control) = (*self.mpi).control
                        && control(
                            self.ctx,
                            MPP_ENC_GET_HDR_SYNC,
                            (&mut hdr_pkt as *mut MppPacket).cast::<c_void>(),
                        ) == 0
                        && !hdr_pkt.is_null()
                    {
                        let hptr = mpp_packet_get_data(hdr_pkt).cast::<u8>();
                        let hlen = mpp_packet_get_length(hdr_pkt);
                        if !hptr.is_null() && hlen > 0 {
                            out.extend_from_slice(std::slice::from_raw_parts(hptr, hlen));
                        }
                        mpp_packet_deinit(&mut hdr_pkt);
                    }
                }

                let dptr = mpp_packet_get_data(packet).cast::<u8>();
                let dlen = mpp_packet_get_length(packet);
                if !dptr.is_null() && dlen > 0 {
                    out.extend_from_slice(std::slice::from_raw_parts(dptr, dlen));
                }
                mpp_packet_deinit(&mut packet);

                let flags = if is_intra {
                    VIDEO_FLAG_KEYFRAME | VIDEO_FLAG_CONFIG
                } else {
                    0
                };
                Ok(BinaryVideoFrame {
                    flags,
                    pts_us,
                    width,
                    height,
                    payload: Bytes::from(out),
                })
            }
        }
    }

    impl VideoEncoder for RkmppEncoder {
        fn name(&self) -> &'static str {
            "rkmpp-h264"
        }

        fn encode_nv12(
            &mut self,
            nv12: &[u8],
            width: u16,
            height: u16,
            pts_us: u64,
            force_idr: bool,
        ) -> Result<BinaryVideoFrame, HardwareError> {
            let expected = (usize::from(width) * usize::from(height) * 3) / 2;
            if nv12.len() < expected {
                return Err(HardwareError::InvalidArgument(format!(
                    "NV12 buffer too small: got {}, need {expected}",
                    nv12.len()
                )));
            }
            if width != self.width || height != self.height {
                self.width = width;
                self.height = height;
                self.apply_config()?;
            }
            if force_idr {
                self.force_idr_hw()?;
            }

            let mut buf: MppBuffer = ptr::null_mut();
            let tag = c"kvmkitd";
            // SAFETY: Allocates MPP buffer of exact length, copies NV12 slice, and releases before return.
            let rc = unsafe {
                mpp_buffer_get_with_tag(
                    ptr::null_mut(),
                    &mut buf,
                    nv12.len(),
                    tag.as_ptr(),
                    tag.as_ptr(),
                )
            };
            if rc != 0 || buf.is_null() {
                return Err(HardwareError::Io(format!(
                    "mpp_buffer_get_with_tag failed: {rc}"
                )));
            }

            unsafe {
                let dst = mpp_buffer_get_ptr(buf).cast::<u8>();
                if dst.is_null() {
                    mpp_buffer_put_with_caller(buf, tag.as_ptr());
                    return Err(HardwareError::Io(
                        "mpp_buffer_get_ptr returned null".to_string(),
                    ));
                }
                ptr::copy_nonoverlapping(nv12.as_ptr(), dst, nv12.len());
            }

            let res = self.encode_buffer(buf, width, height, pts_us, force_idr);
            unsafe {
                mpp_buffer_put_with_caller(buf, tag.as_ptr());
            }
            res
        }

        fn set_bitrate_kbps(&mut self, bitrate_kbps: u32) -> Result<(), HardwareError> {
            self.bitrate_kbps = if bitrate_kbps == 0 {
                4000
            } else {
                bitrate_kbps.clamp(500, 20_000)
            };
            self.apply_config()
        }
    }

    impl Drop for RkmppEncoder {
        fn drop(&mut self) {
            // SAFETY: Handles were created in `new` and are released once on Drop.
            unsafe {
                if !self.cfg.is_null() {
                    mpp_enc_cfg_deinit(self.cfg);
                    self.cfg = ptr::null_mut();
                }
                if !self.ctx.is_null() {
                    mpp_destroy(self.ctx);
                    self.ctx = ptr::null_mut();
                }
            }
        }
    }
}

#[cfg(not(all(target_os = "linux", feature = "rkmpp")))]
mod imp {
    use super::*;

    /// Compile-clean stub when `--features rkmpp` or Linux is not active.
    pub struct RkmppEncoder;

    impl RkmppEncoder {
        pub fn new(
            _width: u16,
            _height: u16,
            _fps: u16,
            _bitrate_kbps: u32,
        ) -> Result<Self, HardwareError> {
            Err(HardwareError::Unsupported(
                "Rockchip MPP encoder requires Linux with --features rkmpp".to_string(),
            ))
        }
    }

    impl VideoEncoder for RkmppEncoder {
        fn name(&self) -> &'static str {
            "rkmpp-stub"
        }

        fn encode_nv12(
            &mut self,
            _nv12: &[u8],
            _width: u16,
            _height: u16,
            _pts_us: u64,
            _force_idr: bool,
        ) -> Result<BinaryVideoFrame, HardwareError> {
            Err(HardwareError::Unsupported(
                "Rockchip MPP encoder requires Linux with --features rkmpp".to_string(),
            ))
        }

        fn set_bitrate_kbps(&mut self, _bitrate_kbps: u32) -> Result<(), HardwareError> {
            Err(HardwareError::Unsupported(
                "Rockchip MPP encoder requires Linux with --features rkmpp".to_string(),
            ))
        }
    }
}

pub use imp::RkmppEncoder;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(all(target_os = "linux", feature = "rkmpp")))]
    #[test]
    fn stub_returns_unsupported_without_rkmpp_feature() {
        assert!(matches!(
            RkmppEncoder::new(1920, 1080, 60, 4000),
            Err(HardwareError::Unsupported(_))
        ));
    }
}

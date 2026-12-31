//! Thin clean-room FFI wrapper for Rockchip MPP (`librockchip_mpp`, Apache-2.0)
//! gated behind `#[cfg(all(target_os = "linux", feature = "rkmpp"))]`.
//!
//! Default builds on macOS and x86_64/ARM64 Linux compile the stub implementation so
//! `cargo test` succeeds with zero vendor SDK dependencies.

use kvmkit_core::traits::HardwareError;

/// Minimum allowed encoder bitrate in kbps.
pub const MIN_BITRATE_KBPS: u32 = 100;
/// Maximum allowed encoder bitrate in kbps (100 Mbps; `bitrate_kbps * 1000` fits safely in `i32`).
pub const MAX_BITRATE_KBPS: u32 = 100_000;

/// Verified upstream Rockchip MPP (`inc/rk_mpi_cmd.h`, `inc/mpp_buffer.h`, `inc/mpp_meta.h`) ABI constants.
#[cfg_attr(not(all(target_os = "linux", feature = "rkmpp")), allow(dead_code))]
pub(crate) const MPP_CTX_ENC: i32 = 1;
#[cfg_attr(not(all(target_os = "linux", feature = "rkmpp")), allow(dead_code))]
pub(crate) const MPP_VIDEO_CODING_AVC: i32 = 7;
#[cfg_attr(not(all(target_os = "linux", feature = "rkmpp")), allow(dead_code))]
pub(crate) const MPP_FMT_YUV420SP: i32 = 0; // NV12
#[cfg_attr(not(all(target_os = "linux", feature = "rkmpp")), allow(dead_code))]
pub(crate) const MPP_ENC_SET_CFG: i32 = 0x0032_0001;
#[cfg_attr(not(all(target_os = "linux", feature = "rkmpp")), allow(dead_code))]
pub(crate) const MPP_ENC_GET_CFG: i32 = 0x0032_0002;
#[cfg_attr(not(all(target_os = "linux", feature = "rkmpp")), allow(dead_code))]
pub(crate) const MPP_ENC_SET_IDR_FRAME: i32 = 0x0032_0009;
#[cfg_attr(not(all(target_os = "linux", feature = "rkmpp")), allow(dead_code))]
pub(crate) const MPP_ENC_GET_HDR_SYNC: i32 = 0x0032_000d;
/// `MppBufferType::MPP_BUFFER_TYPE_EXT_DMA = 2` (`0=NORMAL`, `1=ION`, `2=EXT_DMA`, `3=DRM`).
#[cfg_attr(not(all(target_os = "linux", feature = "rkmpp")), allow(dead_code))]
pub(crate) const MPP_BUFFER_TYPE_EXT_DMA: i32 = 2;
/// `MppMetaKey::KEY_OUTPUT_INTRA = FOURCC_META('o', 'i', 'd', 'r')`.
#[cfg_attr(not(all(target_os = "linux", feature = "rkmpp")), allow(dead_code))]
pub(crate) const KEY_OUTPUT_INTRA: u32 = u32::from_be_bytes(*b"oidr");

/// Clamp an encoder bitrate to `100..=100_000` kbps so `bps = bitrate_kbps * 1000` never overflows `i32`.
#[cfg_attr(not(all(target_os = "linux", feature = "rkmpp")), allow(dead_code))]
pub(crate) fn clamp_bitrate_kbps(bitrate_kbps: u32) -> u32 {
    if bitrate_kbps == 0 {
        4000
    } else {
        bitrate_kbps.clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS)
    }
}

/// MPP adjusts the level for picture size alone. Allow the full 60 fps
/// input rate even if a viewer initially requests a lower output cap.
#[cfg(any(test, all(target_os = "linux", feature = "rkmpp")))]
fn h264_level(width: u16, height: u16) -> i32 {
    let blocks = u32::from(width).div_ceil(16) * u32::from(height).div_ceil(16);
    match blocks * 60 {
        0..=245_760 => 41,
        245_761..=522_240 => 42,
        _ => 51,
    }
}

/// Compute 16-pixel-aligned Rockchip MPP `(hor_stride, ver_stride, total_bytes)` for NV12 input.
#[cfg_attr(not(all(target_os = "linux", feature = "rkmpp")), allow(dead_code))]
pub(crate) fn nv12_aligned_layout(width: u16, height: u16) -> (usize, usize, usize) {
    let hor_stride = (usize::from(width) + 15) & !15;
    let ver_stride = (usize::from(height) + 15) & !15;
    let total_bytes = hor_stride * ver_stride * 3 / 2;
    (hor_stride, ver_stride, total_bytes)
}

/// Pack tightly packed NV12 (`width * height * 3 / 2`) row-by-row into a 16-aligned MPP buffer
/// (`hor_stride * ver_stride * 3 / 2`) so hardware DMA never reads past buffer end on non-16-aligned
/// resolutions such as `1920x1080` (`ver_stride = 1088`).
#[cfg_attr(not(all(target_os = "linux", feature = "rkmpp")), allow(dead_code))]
pub(crate) fn pack_nv12_for_mpp(
    src: &[u8],
    width: u16,
    height: u16,
    dst: &mut [u8],
) -> Result<(usize, usize), HardwareError> {
    let w = usize::from(width);
    let h = usize::from(height);
    if w == 0 || h == 0 || !w.is_multiple_of(2) || !h.is_multiple_of(2) {
        return Err(HardwareError::InvalidArgument(format!(
            "NV12 dimensions must be positive even integers, got {w}x{h}"
        )));
    }
    let expected_src = w * h * 3 / 2;
    if src.len() < expected_src {
        return Err(HardwareError::InvalidArgument(format!(
            "NV12 buffer too small: got {}, need {expected_src}",
            src.len()
        )));
    }
    let (hor_stride, ver_stride, total_dst) = nv12_aligned_layout(width, height);
    if dst.len() < total_dst {
        return Err(HardwareError::InvalidArgument(format!(
            "aligned MPP destination buffer too small: got {}, need {total_dst}",
            dst.len()
        )));
    }

    // A recycled buffer may contain the previous frame. Overwrite active pixels
    // once and clear only row and plane padding, including the gap before UV.
    let (y, uv) = src[..expected_src].split_at(w * h);
    let (dst_y, dst_uv) = dst[..total_dst].split_at_mut(hor_stride * ver_stride);
    for (src, dst) in [(y, dst_y), (uv, dst_uv)] {
        let (rows, padding) = dst.split_at_mut(src.len() / w * hor_stride);
        padding.fill(0);
        if w == hor_stride {
            rows.copy_from_slice(src);
        } else {
            for (row, input) in rows.chunks_exact_mut(hor_stride).zip(src.chunks_exact(w)) {
                row[..w].copy_from_slice(input);
                row[w..].fill(0);
            }
        }
    }

    Ok((hor_stride, ver_stride))
}

#[cfg(all(target_os = "linux", feature = "rkmpp"))]
mod imp {
    use std::ffi::{CString, c_int, c_void};
    use std::os::fd::RawFd;
    use std::ptr;

    use bytes::Bytes;
    use kvmkit_core::protocol::{BinaryVideoFrame, VIDEO_FLAG_CONFIG, VIDEO_FLAG_KEYFRAME};
    use kvmkit_core::traits::{HardwareError, VideoEncoder};

    use super::{
        KEY_OUTPUT_INTRA, MPP_BUFFER_TYPE_EXT_DMA, MPP_CTX_ENC, MPP_ENC_GET_CFG,
        MPP_ENC_GET_HDR_SYNC, MPP_ENC_SET_CFG, MPP_ENC_SET_IDR_FRAME, MPP_FMT_YUV420SP,
        MPP_VIDEO_CODING_AVC, clamp_bitrate_kbps, nv12_aligned_layout, pack_nv12_for_mpp,
    };

    pub type MppCtx = *mut c_void;
    pub type MppFrame = *mut c_void;
    pub type MppPacket = *mut c_void;
    pub type MppMeta = *mut c_void;
    pub type MppBuffer = *mut c_void;
    type MppBufferGroup = *mut c_void;
    const MPP_BUFFER_TYPE_DMA_HEAP: c_int = 4;
    const MPP_BUFFER_INTERNAL: c_int = 0;
    pub type MppEncCfg = *mut c_void;

    /// Backing buffer size for synchronous SPS/PPS retrieval via `MPP_ENC_GET_HDR_SYNC`.
    const HDR_SYNC_BUF_BYTES: usize = 4096;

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
        pub reserv: [u32; 16],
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

        fn mpp_packet_init(pkt: *mut MppPacket, data: *mut c_void, size: usize) -> c_int;
        fn mpp_packet_deinit(pkt: *mut MppPacket) -> c_int;
        fn mpp_packet_get_pos(pkt: MppPacket) -> *mut c_void;
        fn mpp_packet_get_length(pkt: MppPacket) -> usize;
        fn mpp_packet_set_length(pkt: MppPacket, size: usize);
        fn mpp_packet_has_meta(pkt: MppPacket) -> i32;
        fn mpp_packet_get_meta(pkt: MppPacket) -> MppMeta;
        fn mpp_meta_get_s32(meta: MppMeta, key: u32, val: *mut i32) -> c_int;

        fn mpp_buffer_group_get(
            group: *mut MppBufferGroup,
            kind: c_int,
            mode: c_int,
            tag: *const libc::c_char,
            caller: *const libc::c_char,
        ) -> c_int;
        fn mpp_buffer_group_limit_config(group: MppBufferGroup, size: usize, count: c_int)
        -> c_int;
        fn mpp_buffer_group_put(group: MppBufferGroup) -> c_int;
        fn mpp_buffer_get_with_tag(
            group: MppBufferGroup,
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
        fn mpp_buffer_get_ptr_with_caller(
            buf: MppBuffer,
            caller: *const libc::c_char,
        ) -> *mut c_void;
        fn mpp_buffer_sync_begin_f(
            buf: MppBuffer,
            read_only: i32,
            caller: *const libc::c_char,
        ) -> c_int;
        fn mpp_buffer_sync_end_f(
            buf: MppBuffer,
            read_only: i32,
            caller: *const libc::c_char,
        ) -> c_int;
        fn mpp_buffer_put_with_caller(buf: MppBuffer, caller: *const libc::c_char) -> c_int;

        fn mpp_enc_cfg_init(cfg: *mut MppEncCfg) -> c_int;
        fn mpp_enc_cfg_deinit(cfg: MppEncCfg) -> c_int;
        fn mpp_enc_cfg_set_s32(cfg: MppEncCfg, name: *const libc::c_char, val: i32) -> c_int;
    }

    /// Rockchip MPP H.264 encoder with a bounded pool for copied NV12 input.
    pub struct RkmppEncoder {
        ctx: MppCtx,
        mpi: *const MppApi,
        cfg: MppEncCfg,
        inputs: MppBufferGroup,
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
                inputs: ptr::null_mut(),
                width,
                height,
                bitrate_kbps: clamp_bitrate_kbps(bitrate_kbps),
                fps: fps.clamp(1, 60),
            };
            // MPP recycles a buffer only after the encoder and caller both
            // release their references, including on failed packet retrieval.
            let tag = c"kvmkitd".as_ptr();
            // SAFETY: enc owns the returned group until after context teardown.
            unsafe {
                let rc = mpp_buffer_group_get(
                    &mut enc.inputs,
                    MPP_BUFFER_TYPE_DMA_HEAP,
                    MPP_BUFFER_INTERNAL,
                    tag,
                    tag,
                );
                if rc != 0 || enc.inputs.is_null() {
                    return Err(HardwareError::Io(format!(
                        "mpp_buffer_group_get failed: {rc}"
                    )));
                }
                let rc = mpp_buffer_group_limit_config(enc.inputs, 0, 4);
                if rc != 0 {
                    return Err(HardwareError::Io(format!(
                        "mpp_buffer_group_limit_config failed: {rc}"
                    )));
                }
            }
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
            // Populate defaults from the encoder before applying overrides.
            // SAFETY: `self.mpi`, `self.ctx`, and `self.cfg` are validated in `new`.
            let get_rc = unsafe {
                let control = (*self.mpi)
                    .control
                    .ok_or_else(|| HardwareError::Io("missing mpp control fn".to_string()))?;
                control(self.ctx, MPP_ENC_GET_CFG, self.cfg)
            };
            if get_rc != 0 {
                return Err(HardwareError::Io(format!(
                    "MPP_ENC_GET_CFG failed: {get_rc}"
                )));
            }

            let w = i32::from(self.width);
            let h = i32::from(self.height);
            let hor_stride = (w + 15) & !15;
            let ver_stride = (h + 15) & !15;
            let clamped_kbps = clamp_bitrate_kbps(self.bitrate_kbps);
            self.bitrate_kbps = clamped_kbps;
            let bps = (clamped_kbps as i32) * 1000;
            let fps = i32::from(self.fps);

            self.set_cfg_s32("prep:width", w)?;
            self.set_cfg_s32("prep:height", h)?;
            self.set_cfg_s32("prep:hor_stride", hor_stride)?;
            self.set_cfg_s32("prep:ver_stride", ver_stride)?;
            self.set_cfg_s32("prep:format", MPP_FMT_YUV420SP)?;
            // Use Constrained Baseline (66) for widest WebCodecs/WebRTC browser compatibility.
            self.set_cfg_s32("h264:profile", 66)?;
            self.set_cfg_s32("h264:level", super::h264_level(self.width, self.height))?;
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
            let (hor_stride, ver_stride, _) = nv12_aligned_layout(width, height);

            // SAFETY: All handles are checked and deterministically deinitialized before return.
            unsafe {
                if mpp_frame_init(&mut frame) != 0 || frame.is_null() {
                    return Err(HardwareError::Io("mpp_frame_init failed".to_string()));
                }
                mpp_frame_set_width(frame, u32::from(width));
                mpp_frame_set_height(frame, u32::from(height));
                mpp_frame_set_hor_stride(frame, hor_stride as u32);
                mpp_frame_set_ver_stride(frame, ver_stride as u32);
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

                let mut meta_intra: i32 = 0;
                if mpp_packet_has_meta(packet) != 0 {
                    let meta = mpp_packet_get_meta(packet);
                    if !meta.is_null() {
                        let _ = mpp_meta_get_s32(meta, KEY_OUTPUT_INTRA, &mut meta_intra);
                    }
                }
                let is_intra = meta_intra != 0 || force_idr;
                let mut out = Vec::new();
                if is_intra {
                    // Allocate a backing buffer and wrap it in a proper `MppPacket` handle,
                    // then pass `hdr_pkt` directly to `MPP_ENC_GET_HDR_SYNC` (never `&mut null`).
                    let mut hdr_buf = vec![0u8; HDR_SYNC_BUF_BYTES];
                    let mut hdr_pkt: MppPacket = ptr::null_mut();
                    if mpp_packet_init(
                        &mut hdr_pkt,
                        hdr_buf.as_mut_ptr().cast::<c_void>(),
                        hdr_buf.len(),
                    ) == 0
                        && !hdr_pkt.is_null()
                    {
                        mpp_packet_set_length(hdr_pkt, 0);
                        if let Some(control) = (*self.mpi).control
                            && control(self.ctx, MPP_ENC_GET_HDR_SYNC, hdr_pkt) == 0
                        {
                            let hptr = mpp_packet_get_pos(hdr_pkt).cast::<u8>();
                            let hlen = mpp_packet_get_length(hdr_pkt);
                            if !hptr.is_null() && hlen > 0 && hlen <= hdr_buf.len() {
                                out.extend_from_slice(std::slice::from_raw_parts(hptr, hlen));
                            }
                        }
                        mpp_packet_deinit(&mut hdr_pkt);
                    }
                }

                let dptr = mpp_packet_get_pos(packet).cast::<u8>();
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

            let (_hor_stride, _ver_stride, aligned_size) = nv12_aligned_layout(width, height);
            let mut buf: MppBuffer = ptr::null_mut();
            let tag = c"kvmkitd";
            // SAFETY: The group returns an exclusively writable buffer of at least
            // aligned_size bytes. Release our reference on both success and error.
            let rc = unsafe {
                mpp_buffer_get_with_tag(
                    self.inputs,
                    &mut buf,
                    aligned_size,
                    tag.as_ptr(),
                    tag.as_ptr(),
                )
            };
            if rc != 0 || buf.is_null() {
                return Err(HardwareError::Io(format!(
                    "mpp_buffer_get_with_tag failed: {rc}"
                )));
            }

            // The DMA heap can fall back to cached memory. Pair every successful
            // CPU write begin with an end, even when packing fails. MPP skips
            // the cache operations on uncached heaps.
            let res = (|| {
                // SAFETY: buf is live and exclusively held until the put below.
                let dst = unsafe { mpp_buffer_get_ptr_with_caller(buf, tag.as_ptr()) }.cast::<u8>();
                if dst.is_null() {
                    return Err(HardwareError::Io(
                        "mpp_buffer_get_ptr_with_caller returned null".to_string(),
                    ));
                }
                let rc = unsafe { mpp_buffer_sync_begin_f(buf, 0, tag.as_ptr()) };
                if rc != 0 {
                    return Err(HardwareError::Io(format!(
                        "mpp_buffer_sync_begin failed: {rc}"
                    )));
                }
                // SAFETY: The CPU owns the requested extent for the duration of this copy.
                let packed = pack_nv12_for_mpp(nv12, width, height, unsafe {
                    std::slice::from_raw_parts_mut(dst, aligned_size)
                });
                let rc = unsafe { mpp_buffer_sync_end_f(buf, 0, tag.as_ptr()) };
                packed?;
                if rc != 0 {
                    return Err(HardwareError::Io(format!(
                        "mpp_buffer_sync_end failed: {rc}"
                    )));
                }
                self.encode_buffer(buf, width, height, pts_us, force_idr)
            })();
            unsafe {
                mpp_buffer_put_with_caller(buf, tag.as_ptr());
            }
            res
        }

        fn set_bitrate_kbps(&mut self, bitrate_kbps: u32) -> Result<(), HardwareError> {
            self.bitrate_kbps = clamp_bitrate_kbps(bitrate_kbps);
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
                if !self.inputs.is_null() {
                    mpp_buffer_group_put(self.inputs);
                }
            }
        }
    }
}

#[cfg(not(all(target_os = "linux", feature = "rkmpp")))]
mod imp {
    use kvmkit_core::protocol::BinaryVideoFrame;
    use kvmkit_core::traits::{HardwareError, VideoEncoder};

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

    #[test]
    fn pack_nv12_1080p_aligns_ver_stride_to_1088_and_places_uv_plane_cleanly() {
        let width: u16 = 1920;
        let height: u16 = 1080;
        let (hor_stride, ver_stride, total_bytes) = nv12_aligned_layout(width, height);
        assert_eq!(hor_stride, 1920);
        assert_eq!(ver_stride, 1088);
        assert_eq!(total_bytes, 1920 * 1088 * 3 / 2);

        let w = usize::from(width);
        let h = usize::from(height);
        let mut src = vec![0u8; w * h * 3 / 2];
        // Tag first and last Y rows and first and last UV rows with distinct markers.
        src[0..w].fill(0x11);
        src[(h - 1) * w..h * w].fill(0x22);
        let src_uv = w * h;
        src[src_uv..src_uv + w].fill(0x33);
        src[src_uv + (h / 2 - 1) * w..src_uv + (h / 2) * w].fill(0x44);

        let mut dst = vec![0xFFu8; total_bytes];
        let (hs, vs) = pack_nv12_for_mpp(&src, width, height, &mut dst).expect("pack 1080p nv12");
        assert_eq!((hs, vs), (1920, 1088));

        // First and last active Y rows copied cleanly.
        assert!(dst[0..w].iter().all(|&b| b == 0x11));
        assert!(
            dst[(h - 1) * hor_stride..(h - 1) * hor_stride + w]
                .iter()
                .all(|&b| b == 0x22)
        );
        // Padding Y rows 1080..1088 are zeroed (not UV data and not OOB).
        assert!(
            dst[h * hor_stride..ver_stride * hor_stride]
                .iter()
                .all(|&b| b == 0x00)
        );

        // UV plane starts at exact offset `hor_stride * ver_stride` = 1920 * 1088.
        let dst_uv = hor_stride * ver_stride;
        assert_eq!(dst_uv, 1920 * 1088);
        assert!(dst[dst_uv..dst_uv + w].iter().all(|&b| b == 0x33));
        assert!(
            dst[dst_uv + (h / 2 - 1) * hor_stride..dst_uv + (h / 2 - 1) * hor_stride + w]
                .iter()
                .all(|&b| b == 0x44)
        );
        // Trailing UV padding rows zeroed.
        assert!(
            dst[dst_uv + (h / 2) * hor_stride..total_bytes]
                .iter()
                .all(|&b| b == 0x00)
        );
    }

    #[test]
    fn pack_nv12_handles_non_16_aligned_width_and_height() {
        // 18x18 -> hor_stride = 32, ver_stride = 32
        let width: u16 = 18;
        let height: u16 = 18;
        let (hor_stride, ver_stride, total_bytes) = nv12_aligned_layout(width, height);
        assert_eq!((hor_stride, ver_stride), (32, 32));
        assert_eq!(total_bytes, 32 * 32 * 3 / 2);

        let mut src = vec![0x55u8; 18 * 18 * 3 / 2];
        for b in &mut src[18 * 18..] {
            *b = 0xAA;
        }
        let mut dst = vec![0xFFu8; total_bytes];
        pack_nv12_for_mpp(&src, width, height, &mut dst).expect("pack 18x18");

        for row in 0..18 {
            assert!(dst[row * 32..row * 32 + 18].iter().all(|&b| b == 0x55));
            assert!(dst[row * 32 + 18..(row + 1) * 32].iter().all(|&b| b == 0));
        }
        let uv_base = 32 * 32;
        for row in 0..9 {
            assert!(
                dst[uv_base + row * 32..uv_base + row * 32 + 18]
                    .iter()
                    .all(|&b| b == 0xAA)
            );
            assert!(
                dst[uv_base + row * 32 + 18..uv_base + (row + 1) * 32]
                    .iter()
                    .all(|&b| b == 0)
            );
        }
    }

    #[test]
    fn recycled_input_overwrites_active_pixels_and_all_padding() {
        for (width, height) in [(16, 16), (16, 18), (18, 16), (18, 18)] {
            let (stride, rows, size) = nv12_aligned_layout(width, height);
            let (w, h) = (usize::from(width), usize::from(height));
            let mut dst = vec![0xff; size + 1];
            for value in [0x55, 0xaa] {
                let mut src = vec![value; w * h * 3 / 2];
                src[w * h..].fill(!value);
                pack_nv12_for_mpp(&src, width, height, &mut dst).unwrap();
                for (i, row) in dst[..size].chunks_exact(stride).enumerate() {
                    let pixel = if i < h {
                        value
                    } else if (rows..rows + h / 2).contains(&i) {
                        !value
                    } else {
                        0
                    };
                    assert!(row[..w].iter().all(|&b| b == pixel));
                    assert!(row[w..].iter().all(|&b| b == 0));
                }
                assert_eq!(dst[size], 0xff);
            }
        }
    }

    #[test]
    fn h264_level_covers_supported_hdmi_modes_at_full_rate() {
        assert_eq!(h264_level(1280, 720), 41);
        assert_eq!(h264_level(1920, 1080), 42);
        assert_eq!(h264_level(2560, 1440), 51);
    }

    #[test]
    fn clamp_bitrate_prevents_i32_overflow() {
        assert_eq!(clamp_bitrate_kbps(0), 4000);
        assert_eq!(clamp_bitrate_kbps(10), MIN_BITRATE_KBPS);
        assert_eq!(clamp_bitrate_kbps(u32::MAX), MAX_BITRATE_KBPS);
        assert!(i32::try_from(clamp_bitrate_kbps(u32::MAX) * 1000).is_ok());
    }

    #[test]
    fn upstream_mpp_abi_constants_match_headers() {
        assert_eq!(MPP_CTX_ENC, 1);
        assert_eq!(MPP_VIDEO_CODING_AVC, 7);
        assert_eq!(MPP_FMT_YUV420SP, 0);
        assert_eq!(MPP_ENC_SET_CFG, 0x0032_0001);
        assert_eq!(MPP_ENC_GET_CFG, 0x0032_0002);
        assert_eq!(MPP_ENC_SET_IDR_FRAME, 0x0032_0009);
        assert_eq!(MPP_ENC_GET_HDR_SYNC, 0x0032_000d);
        assert_eq!(MPP_BUFFER_TYPE_EXT_DMA, 2);
        assert_eq!(KEY_OUTPUT_INTRA, u32::from_be_bytes(*b"oidr"));
    }
}

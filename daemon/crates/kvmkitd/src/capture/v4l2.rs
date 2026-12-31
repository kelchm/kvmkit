//! Clean-room Linux V4L2 video capture, subdev DV-timings, MMAP streaming,
//! NV12-to-PNG snapshot rendering, H.264 `I_PCM` fallback encoding, and EDID presets.

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use bytes::Bytes;
use kvmkit_core::protocol::{
    BinaryVideoFrame, CaptureEvent, VIDEO_FLAG_CONFIG, VIDEO_FLAG_KEYFRAME, VideoStatus,
};
use kvmkit_core::traits::{HardwareError, VideoEncoder};

/// Linux UAPI `struct v4l2_bt_timings` (`__attribute__((packed))`, exact 124 bytes).
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub(crate) struct V4l2BtTimings {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) interlaced: u32,
    pub(crate) polarities: u32,
    pub(crate) pixelclock: u64,
    pub(crate) hfrontporch: u32,
    pub(crate) hsync: u32,
    pub(crate) hbackporch: u32,
    pub(crate) vfrontporch: u32,
    pub(crate) vsync: u32,
    pub(crate) vbackporch: u32,
    pub(crate) il_vfrontporch: u32,
    pub(crate) il_vsync: u32,
    pub(crate) il_vbackporch: u32,
    pub(crate) standards: u32,
    pub(crate) flags: u32,
    pub(crate) picture_aspect_num: u32,
    pub(crate) picture_aspect_den: u32,
    pub(crate) cea861_vic: u8,
    pub(crate) hdmi_vic: u8,
    pub(crate) reserved: [u8; 46],
}

/// Linux UAPI `struct v4l2_dv_timings` (`__attribute__((packed))`, exact 132 bytes).
///
/// Matches `struct v4l2_dv_timings { __u32 type; union { struct v4l2_bt_timings bt; __u32 reserved[32]; }; } __attribute__((packed))`.
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub(crate) struct V4l2DvTimings {
    pub(crate) kind: u32,
    pub(crate) bt: V4l2BtTimings,
    pub(crate) _pad: [u8; 4],
}

const _: () = assert!(std::mem::size_of::<V4l2BtTimings>() == 124);
const _: () = assert!(std::mem::size_of::<V4l2DvTimings>() == 132);
const _: () = assert!(std::mem::offset_of!(V4l2DvTimings, bt) == 4);
const _: () = assert!(std::mem::offset_of!(V4l2BtTimings, pixelclock) == 16);

/// Extract `(width, height, fps)` from a packed `V4l2DvTimings` struct via unaligned copies.
pub(crate) fn extract_dv_timings(
    timings: &V4l2DvTimings,
) -> Result<(u16, u16, u16), HardwareError> {
    let bt = timings.bt;
    let width = { bt.width };
    let height = { bt.height };
    let pixelclock = { bt.pixelclock };
    let hfrontporch = { bt.hfrontporch };
    let hsync = { bt.hsync };
    let hbackporch = { bt.hbackporch };
    let vfrontporch = { bt.vfrontporch };
    let vsync = { bt.vsync };
    let vbackporch = { bt.vbackporch };

    if width == 0 || height == 0 || width > u32::from(u16::MAX) || height > u32::from(u16::MAX) {
        return Err(HardwareError::NoSignal);
    }

    let htotal =
        u64::from(width) + u64::from(hfrontporch) + u64::from(hsync) + u64::from(hbackporch);
    let vtotal =
        u64::from(height) + u64::from(vfrontporch) + u64::from(vsync) + u64::from(vbackporch);
    let frame_pixels = htotal.saturating_mul(vtotal);
    let fps = if frame_pixels > 0 && pixelclock > 0 {
        let rounded = pixelclock.saturating_add(frame_pixels / 2) / frame_pixels;
        (rounded.min(120) as u16).clamp(1, 120)
    } else {
        60
    };
    Ok((width as u16, height as u16, fps))
}

/// NV12 stores UV after Y in one mapping. NV12M provides a separate UV mapping and stride.
fn compact_nv12(
    y: &[u8],
    uv: Option<&[u8]>,
    width: u16,
    height: u16,
    strides: [usize; 2],
) -> Result<Vec<u8>, HardwareError> {
    let w = usize::from(width);
    let h = usize::from(height);
    if w == 0 || h == 0 || !w.is_multiple_of(2) || !h.is_multiple_of(2) {
        return Err(HardwareError::InvalidArgument(format!(
            "NV12 dimensions must be positive even integers, got {w}x{h}"
        )));
    }
    let [ys, uvs] = strides.map(|stride| if stride == 0 { w } else { stride });
    let truncated = || HardwareError::Io("invalid NV12 stride or truncated plane".into());
    let (uv, uvs) = match uv {
        Some(uv) => (uv, uvs),
        None => (
            y.get(ys.checked_mul(h).ok_or_else(truncated)?..)
                .ok_or_else(truncated)?,
            ys,
        ),
    };
    if ys < w || uvs < w || y.len() / ys < h || uv.len() / uvs < h / 2 {
        return Err(truncated());
    }
    let mut out = Vec::with_capacity(w * (h + h / 2));
    for (plane, stride, rows) in [(y, ys, h), (uv, uvs, h / 2)] {
        if stride == w {
            out.extend_from_slice(&plane[..w * rows]);
        } else {
            for row in plane.chunks_exact(stride).take(rows) {
                out.extend_from_slice(&row[..w]);
            }
        }
    }
    Ok(out)
}

/// Linux V4L2 `v4l2_colorspace` constants relevant to YCbCr defaults.
pub(crate) const V4L2_COLORSPACE_REC709: u32 = 3;
pub(crate) const V4L2_COLORSPACE_JPEG: u32 = 7;

/// Linux V4L2 `v4l2_ycbcr_encoding` constants.
#[cfg(test)]
pub(crate) const V4L2_YCBCR_ENC_DEFAULT: u32 = 0;
pub(crate) const V4L2_YCBCR_ENC_601: u32 = 1;
pub(crate) const V4L2_YCBCR_ENC_709: u32 = 2;
pub(crate) const V4L2_YCBCR_ENC_XV601: u32 = 3;
pub(crate) const V4L2_YCBCR_ENC_XV709: u32 = 4;

/// Linux V4L2 `v4l2_quantization` constants.
#[cfg(test)]
pub(crate) const V4L2_QUANTIZATION_DEFAULT: u32 = 0;
pub(crate) const V4L2_QUANTIZATION_FULL_RANGE: u32 = 1;
pub(crate) const V4L2_QUANTIZATION_LIM_RANGE: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum YcbcrMatrix {
    Bt601,
    Bt709,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuantizationRange {
    Limited,
    Full,
}

/// Negotiated V4L2 color space metadata carried alongside captured NV12 frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct ColorSpaceInfo {
    pub(crate) ycbcr_enc: u32,
    pub(crate) quantization: u32,
    pub(crate) colorspace: u32,
}

#[cfg(test)]
impl ColorSpaceInfo {
    pub(crate) const BT601_LIMITED: Self = Self {
        ycbcr_enc: V4L2_YCBCR_ENC_601,
        quantization: V4L2_QUANTIZATION_LIM_RANGE,
        colorspace: 0,
    };

    pub(crate) const BT709_LIMITED: Self = Self {
        ycbcr_enc: V4L2_YCBCR_ENC_709,
        quantization: V4L2_QUANTIZATION_LIM_RANGE,
        colorspace: V4L2_COLORSPACE_REC709,
    };

    pub(crate) const BT709_FULL: Self = Self {
        ycbcr_enc: V4L2_YCBCR_ENC_709,
        quantization: V4L2_QUANTIZATION_FULL_RANGE,
        colorspace: V4L2_COLORSPACE_REC709,
    };
}

impl ColorSpaceInfo {
    /// Resolve effective YCbCr matrix following V4L2 default rules (falling back to
    /// `colorspace == V4L2_COLORSPACE_REC709` or HD resolution `>= 720p` when `DEFAULT`).
    pub(crate) fn matrix(self, width: u16, height: u16) -> YcbcrMatrix {
        match self.ycbcr_enc {
            V4L2_YCBCR_ENC_709 | V4L2_YCBCR_ENC_XV709 => YcbcrMatrix::Bt709,
            V4L2_YCBCR_ENC_601 | V4L2_YCBCR_ENC_XV601 => YcbcrMatrix::Bt601,
            _ => {
                if self.colorspace == V4L2_COLORSPACE_REC709
                    || (self.colorspace == 0 && (width >= 1280 || height >= 720))
                {
                    YcbcrMatrix::Bt709
                } else {
                    YcbcrMatrix::Bt601
                }
            }
        }
    }

    /// Resolve effective quantization range (V4L2 default for YCbCr is limited range
    /// except for `V4L2_COLORSPACE_JPEG`).
    pub(crate) fn range(self) -> QuantizationRange {
        match self.quantization {
            V4L2_QUANTIZATION_FULL_RANGE => QuantizationRange::Full,
            V4L2_QUANTIZATION_LIM_RANGE => QuantizationRange::Limited,
            _ => {
                if self.colorspace == V4L2_COLORSPACE_JPEG {
                    QuantizationRange::Full
                } else {
                    QuantizationRange::Limited
                }
            }
        }
    }
}

/// Convert tightly packed NV12 (`Y` plane + interleaved `UV` plane) to 24-bit RGB
/// using the negotiated BT.601/BT.709 matrix and limited/full quantization range.
pub(crate) fn nv12_to_rgb(
    nv12: &[u8],
    width: u16,
    height: u16,
    color: ColorSpaceInfo,
) -> Result<Vec<u8>, HardwareError> {
    let w = usize::from(width);
    let h = usize::from(height);
    if w == 0 || h == 0 || !w.is_multiple_of(2) || !h.is_multiple_of(2) {
        return Err(HardwareError::InvalidArgument(format!(
            "NV12 dimensions must be positive even integers, got {w}x{h}"
        )));
    }
    let expected = w * h * 3 / 2;
    if nv12.len() < expected {
        return Err(HardwareError::InvalidArgument(format!(
            "NV12 buffer too small: got {}, need {expected}",
            nv12.len()
        )));
    }

    let (y_offset, y_mul, rv, gu, gv, bu) = match (color.matrix(width, height), color.range()) {
        (YcbcrMatrix::Bt601, QuantizationRange::Limited) => (16, 298, 409, 100, 208, 516),
        (YcbcrMatrix::Bt709, QuantizationRange::Limited) => (16, 298, 459, 55, 136, 541),
        (YcbcrMatrix::Bt601, QuantizationRange::Full) => (0, 256, 359, 88, 183, 454),
        (YcbcrMatrix::Bt709, QuantizationRange::Full) => (0, 256, 403, 48, 120, 475),
    };

    let uv_base = w * h;
    let mut rgb = vec![0u8; w * h * 3];
    for y in 0..h {
        let y_row = y * w;
        let uv_row = uv_base + (y / 2) * w;
        let rgb_row = y * w * 3;
        for x in 0..w {
            let y_val = i32::from(nv12[y_row + x]) - y_offset;
            let uv_idx = uv_row + (x & !1);
            let u_val = i32::from(nv12[uv_idx]) - 128;
            let v_val = i32::from(nv12[uv_idx + 1]) - 128;

            let r = ((y_mul * y_val + rv * v_val + 128) >> 8).clamp(0, 255) as u8;
            let g = ((y_mul * y_val - gu * u_val - gv * v_val + 128) >> 8).clamp(0, 255) as u8;
            let b = ((y_mul * y_val + bu * u_val + 128) >> 8).clamp(0, 255) as u8;

            let out_idx = rgb_row + x * 3;
            rgb[out_idx] = r;
            rgb[out_idx + 1] = g;
            rgb[out_idx + 2] = b;
        }
    }
    Ok(rgb)
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65_521;
    let mut s1: u32 = 1;
    let mut s2: u32 = 0;
    for &b in data {
        s1 = (s1 + u32::from(b)) % MOD_ADLER;
        s2 = (s2 + s1) % MOD_ADLER;
    }
    (s2 << 16) | s1
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(payload);
    let crc = crc32_ieee(&out[crc_start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Encode 24-bit RGB pixels into a standards-compliant PNG (RFC 2083 + RFC 1950/1951 stored DEFLATE).
pub(crate) fn encode_rgb_png(rgb: &[u8], width: u16, height: u16) -> Result<Bytes, HardwareError> {
    let w = usize::from(width);
    let h = usize::from(height);
    if w == 0 || h == 0 {
        return Err(HardwareError::InvalidArgument(
            "PNG dimensions must be non-zero".to_string(),
        ));
    }
    if rgb.len() != w * h * 3 {
        return Err(HardwareError::InvalidArgument(format!(
            "RGB buffer length mismatch: got {}, expected {}",
            rgb.len(),
            w * h * 3
        )));
    }

    let row_bytes = w * 3;
    let mut raw_scanlines = Vec::with_capacity(h * (row_bytes + 1));
    for y in 0..h {
        raw_scanlines.push(0x00); // PNG filter type 0 (None)
        let start = y * row_bytes;
        raw_scanlines.extend_from_slice(&rgb[start..start + row_bytes]);
    }

    // Wrap raw scanlines in a valid zlib stream using uncompressed DEFLATE blocks (max 65535 bytes each).
    const MAX_STORED_BLOCK: usize = 65_535;
    let num_blocks = raw_scanlines.len().div_ceil(MAX_STORED_BLOCK).max(1);
    let mut zlib = Vec::with_capacity(2 + raw_scanlines.len() + num_blocks * 5 + 4);
    zlib.extend_from_slice(&[0x78, 0x01]);
    let mut offset = 0usize;
    loop {
        let remaining = raw_scanlines.len() - offset;
        let block_len = remaining.min(MAX_STORED_BLOCK);
        let is_final = offset + block_len == raw_scanlines.len();
        zlib.push(u8::from(is_final));
        let len16 = block_len as u16;
        zlib.extend_from_slice(&len16.to_le_bytes());
        zlib.extend_from_slice(&(!len16).to_le_bytes());
        zlib.extend_from_slice(&raw_scanlines[offset..offset + block_len]);
        offset += block_len;
        if is_final {
            break;
        }
    }
    zlib.extend_from_slice(&adler32(&raw_scanlines).to_be_bytes());

    let mut png = Vec::with_capacity(8 + 25 + 12 + zlib.len() + 12);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&u32::from(width).to_be_bytes());
    ihdr[4..8].copy_from_slice(&u32::from(height).to_be_bytes());
    ihdr[8] = 8; // 8-bit depth
    ihdr[9] = 2; // RGB color type
    ihdr[10] = 0; // DEFLATE compression
    ihdr[11] = 0; // adaptive filtering
    ihdr[12] = 0; // no interlace
    write_png_chunk(&mut png, *b"IHDR", &ihdr);
    write_png_chunk(&mut png, *b"IDAT", &zlib);
    write_png_chunk(&mut png, *b"IEND", &[]);
    Ok(Bytes::from(png))
}

/// Convert tightly packed NV12 directly to an encoded PNG image.
pub(crate) fn nv12_to_png(
    nv12: &[u8],
    width: u16,
    height: u16,
    color: ColorSpaceInfo,
) -> Result<Bytes, HardwareError> {
    let rgb = nv12_to_rgb(nv12, width, height, color)?;
    encode_rgb_png(&rgb, width, height)
}

/// Minimal clean-room H.264 Constrained Baseline Annex-B `I_PCM` fallback encoder for generic
/// Linux hosts without `--features rkmpp`.
struct BitWriter {
    buf: Vec<u8>,
    cur: u8,
    bits: u8,
}

impl BitWriter {
    fn new(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
            cur: 0,
            bits: 0,
        }
    }

    fn write_bit(&mut self, bit: u8) {
        self.cur = (self.cur << 1) | (bit & 1);
        self.bits += 1;
        if self.bits == 8 {
            self.buf.push(self.cur);
            self.cur = 0;
            self.bits = 0;
        }
    }

    fn write_bits(&mut self, val: u32, n: u8) {
        for i in (0..n).rev() {
            self.write_bit(((val >> i) & 1) as u8);
        }
    }

    fn write_ue(&mut self, val: u32) {
        let code_num = val + 1;
        let len = 32 - code_num.leading_zeros();
        for _ in 0..(len - 1) {
            self.write_bit(0);
        }
        self.write_bits(code_num, len as u8);
    }

    fn write_se(&mut self, val: i32) {
        let mapped = if val <= 0 {
            (-2 * val) as u32
        } else {
            (2 * val - 1) as u32
        };
        self.write_ue(mapped);
    }

    fn align_zero(&mut self) {
        if self.bits != 0 {
            self.cur <<= 8 - self.bits;
            self.buf.push(self.cur);
            self.cur = 0;
            self.bits = 0;
        }
    }

    fn write_bytes_aligned(&mut self, bytes: &[u8]) {
        debug_assert_eq!(self.bits, 0);
        self.buf.extend_from_slice(bytes);
    }

    fn write_rbsp_trailing_bits(&mut self) {
        self.write_bit(1);
        self.align_zero();
    }

    fn finish_nal(self, nal_header: u8, out: &mut Vec<u8>) {
        out.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, nal_header]);
        let mut zero_count = 0u8;
        for b in self.buf {
            if zero_count == 2 && b <= 0x03 {
                out.push(0x03);
                zero_count = 0;
            }
            out.push(b);
            if b == 0x00 {
                zero_count += 1;
            } else {
                zero_count = 0;
            }
        }
    }
}

fn encode_sps(width: u16, height: u16, out: &mut Vec<u8>) {
    let mb_w = u32::from(width).div_ceil(16);
    let mb_h = u32::from(height).div_ceil(16);
    let mut w = BitWriter::new(32);
    w.write_bits(66, 8); // Constrained Baseline profile_idc
    w.write_bits(0b1100_0000, 8);
    w.write_bits(41, 8); // level 4.1 (supports 1080p)
    w.write_ue(0); // seq_parameter_set_id
    w.write_ue(0); // log2_max_frame_num_minus4
    w.write_ue(2); // pic_order_cnt_type
    w.write_ue(1); // max_num_ref_frames
    w.write_bit(0); // gaps_in_frame_num_value_allowed_flag
    w.write_ue(mb_w - 1);
    w.write_ue(mb_h - 1);
    w.write_bit(1); // frame_mbs_only_flag
    w.write_bit(1); // direct_8x8_inference_flag
    let crop_right = (mb_w * 16) - u32::from(width);
    let crop_bottom = (mb_h * 16) - u32::from(height);
    if crop_right > 0 || crop_bottom > 0 {
        w.write_bit(1);
        w.write_ue(0);
        w.write_ue(crop_right / 2);
        w.write_ue(0);
        w.write_ue(crop_bottom / 2);
    } else {
        w.write_bit(0);
    }
    w.write_bit(0); // vui_parameters_present_flag
    w.write_rbsp_trailing_bits();
    w.finish_nal(0x67, out);
}

fn encode_pps(out: &mut Vec<u8>) {
    let mut w = BitWriter::new(16);
    w.write_ue(0); // pic_parameter_set_id
    w.write_ue(0); // seq_parameter_set_id
    w.write_bit(0); // CAVLC
    w.write_bit(0);
    w.write_ue(0);
    w.write_ue(0);
    w.write_ue(0);
    w.write_bit(0);
    w.write_bits(0, 2);
    w.write_se(0);
    w.write_se(0);
    w.write_se(0);
    w.write_bit(1); // deblocking_filter_control_present_flag
    w.write_bit(0);
    w.write_bit(0);
    w.write_rbsp_trailing_bits();
    w.finish_nal(0x68, out);
}

/// Encode tightly packed NV12 into an Annex-B H.264 IDR access unit using `I_PCM` macroblocks.
pub(crate) fn encode_nv12_h264_ipcm(
    nv12: &[u8],
    width: u16,
    height: u16,
    frame_idx: u32,
) -> Result<Bytes, HardwareError> {
    let w = usize::from(width);
    let h = usize::from(height);
    if w == 0 || h == 0 || !w.is_multiple_of(2) || !h.is_multiple_of(2) {
        return Err(HardwareError::InvalidArgument(format!(
            "NV12 dimensions must be positive even integers, got {w}x{h}"
        )));
    }
    let expected = w * h * 3 / 2;
    if nv12.len() < expected {
        return Err(HardwareError::InvalidArgument(format!(
            "NV12 buffer too small: got {}, need {expected}",
            nv12.len()
        )));
    }

    let mb_w = w.div_ceil(16);
    let mb_h = h.div_ceil(16);
    let uv_base = w * h;
    let uv_h = h / 2;
    let uv_w_pairs = w / 2;

    let mut out = Vec::with_capacity(mb_w * mb_h * 386 + 64);
    encode_sps(width, height, &mut out);
    encode_pps(&mut out);

    let mut bw = BitWriter::new(mb_w * mb_h * 386 + 32);
    bw.write_ue(0); // first_mb_in_slice
    bw.write_ue(7); // I-slice
    bw.write_ue(0); // pps_id
    bw.write_bits(0, 4); // frame_num
    bw.write_ue(frame_idx % 65_535); // idr_pic_id
    bw.write_bit(0); // no_output_of_prior_pics_flag
    bw.write_bit(0); // long_term_reference_flag
    bw.write_se(0); // slice_qp_delta
    bw.write_ue(1); // disable_deblocking_filter_idc = 1

    let mut y_block = [0u8; 256];
    let mut cb_block = [0u8; 64];
    let mut cr_block = [0u8; 64];

    for mby in 0..mb_h {
        for mbx in 0..mb_w {
            for dy in 0..16 {
                let sy = (mby * 16 + dy).min(h - 1);
                let src_row = sy * w;
                let dst_row = dy * 16;
                for dx in 0..16 {
                    let sx = (mbx * 16 + dx).min(w - 1);
                    y_block[dst_row + dx] = nv12[src_row + sx];
                }
            }
            for cy in 0..8 {
                let sy = (mby * 8 + cy).min(uv_h - 1);
                let src_row = uv_base + sy * w;
                let dst_row = cy * 8;
                for cx in 0..8 {
                    let sx_pair = (mbx * 8 + cx).min(uv_w_pairs - 1);
                    let src_idx = src_row + sx_pair * 2;
                    cb_block[dst_row + cx] = nv12[src_idx];
                    cr_block[dst_row + cx] = nv12[src_idx + 1];
                }
            }

            bw.write_ue(25); // I_PCM macroblock
            bw.align_zero();
            bw.write_bytes_aligned(&y_block);
            bw.write_bytes_aligned(&cb_block);
            bw.write_bytes_aligned(&cr_block);
        }
    }

    bw.write_rbsp_trailing_bits();
    bw.finish_nal(0x65, &mut out);
    Ok(Bytes::from(out))
}

/// Maximum target byte size for software `I_PCM` fallback frames so every encoded frame fits
/// comfortably inside `transport::video_ws::VIDEO_RING_MAX_BYTES` (2 MiB).
const SOFTWARE_IPCM_MAX_FRAME_BYTES: usize = 1_500_000;

/// Downscale tightly packed NV12 by the smallest integer factor so its `I_PCM` Annex-B payload
/// stays well below `VIDEO_RING_MAX_BYTES` (2 MiB). For example, `1920x1080` scales by 2x to `960x540`.
pub(crate) fn downscale_nv12_for_ipcm<'a>(
    nv12: &'a [u8],
    width: u16,
    height: u16,
) -> Result<(std::borrow::Cow<'a, [u8]>, u16, u16), HardwareError> {
    let w = usize::from(width);
    let h = usize::from(height);
    if w == 0 || h == 0 || !w.is_multiple_of(2) || !h.is_multiple_of(2) {
        return Err(HardwareError::InvalidArgument(format!(
            "NV12 dimensions must be positive even integers, got {w}x{h}"
        )));
    }
    let expected = w * h * 3 / 2;
    if nv12.len() < expected {
        return Err(HardwareError::InvalidArgument(format!(
            "NV12 buffer too small: got {}, need {expected}",
            nv12.len()
        )));
    }

    // Account for worst-case Annex-B emulation-prevention expansion (`0x00 0x00 -> 0x00 0x00 0x03`,
    // 1.5x -> 579 bytes/MB) so even an all-zero buffer stays under `VIDEO_RING_MAX_BYTES` (2 MiB).
    let estimate = |cw: usize, ch: usize| cw.div_ceil(16) * ch.div_ceil(16) * 579 + 256;
    if estimate(w, h) <= SOFTWARE_IPCM_MAX_FRAME_BYTES {
        return Ok((std::borrow::Cow::Borrowed(nv12), width, height));
    }

    let mut scale = 2usize;
    let (out_w, out_h) = loop {
        let cw = ((w / scale) & !1).max(2);
        let ch = ((h / scale) & !1).max(2);
        if estimate(cw, ch) <= SOFTWARE_IPCM_MAX_FRAME_BYTES || (cw == 2 && ch == 2) {
            break (cw, ch);
        }
        scale += 1;
    };

    let mut out = vec![0u8; out_w * out_h * 3 / 2];
    for dy in 0..out_h {
        let sy = (dy * scale).min(h - 1);
        let src_row = sy * w;
        let dst_row = dy * out_w;
        for dx in 0..out_w {
            let sx = (dx * scale).min(w - 1);
            out[dst_row + dx] = nv12[src_row + sx];
        }
    }

    let src_uv = w * h;
    let dst_uv = out_w * out_h;
    let src_uv_h = h / 2;
    let src_uv_pairs = w / 2;
    let dst_uv_h = out_h / 2;
    let dst_uv_pairs = out_w / 2;
    for cy in 0..dst_uv_h {
        let sy = (cy * scale).min(src_uv_h - 1);
        let src_row = src_uv + sy * w;
        let dst_row = dst_uv + cy * out_w;
        for cx in 0..dst_uv_pairs {
            let sx = (cx * scale).min(src_uv_pairs - 1);
            out[dst_row + cx * 2] = nv12[src_row + sx * 2];
            out[dst_row + cx * 2 + 1] = nv12[src_row + sx * 2 + 1];
        }
    }

    Ok((std::borrow::Cow::Owned(out), out_w as u16, out_h as u16))
}

/// Only fall back from `VIDIOC_QUERY_DV_TIMINGS` to `VIDIOC_G_DV_TIMINGS` when the driver
/// does not support querying timings (`ENOTTY`/`EOPNOTSUPP`/`EINVAL`). Signal-loss errors
/// such as `ENOLINK`, `ENOLCK`, `ENODATA`, or `ERANGE` must NEVER fall back to stale timings.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn should_fallback_to_get_dv_timings(errno: i32) -> bool {
    matches!(errno, libc::ENOTTY | libc::EOPNOTSUPP | libc::EINVAL)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct CachedNv12Frame {
    width: u16,
    height: u16,
    color: ColorSpaceInfo,
    captured_at: std::time::Instant,
    nv12: Vec<u8>,
}

type CachedNv12Tuple = (Vec<u8>, u16, u16, ColorSpaceInfo);

/// Thread-safe NV12 frame cache with condition-variable wakeup so `snapshot_png()` never
/// deadlocks on `device_lock` while a live V4L2 viewer stream is active.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct SnapshotCache {
    frame: std::sync::Mutex<Option<CachedNv12Frame>>,
    ready: std::sync::Condvar,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
impl SnapshotCache {
    fn new() -> Self {
        Self {
            frame: std::sync::Mutex::new(None),
            ready: std::sync::Condvar::new(),
        }
    }

    fn get_fresh(&self, max_age: std::time::Duration) -> Option<CachedNv12Tuple> {
        let cache = self.frame.lock().expect("v4l2 cache lock poisoned");
        cache
            .as_ref()
            .filter(|f| f.captured_at.elapsed() <= max_age)
            .map(|f| (f.nv12.clone(), f.width, f.height, f.color))
    }

    fn store(
        &self,
        width: u16,
        height: u16,
        color: ColorSpaceInfo,
        nv12: Vec<u8>,
        captured_at: std::time::Instant,
    ) {
        *self.frame.lock().expect("v4l2 cache lock poisoned") = Some(CachedNv12Frame {
            width,
            height,
            color,
            captured_at,
            nv12,
        });
        self.ready.notify_all();
    }

    fn clear_and_notify(&self) {
        *self.frame.lock().expect("v4l2 cache lock poisoned") = None;
        self.ready.notify_all();
    }

    fn notify_all(&self) {
        self.ready.notify_all();
    }

    fn acquire_or_wait<F>(
        &self,
        device_lock: &std::sync::Mutex<()>,
        max_age: std::time::Duration,
        wait_timeout: std::time::Duration,
        has_signal: impl Fn() -> bool,
        capture_idle: F,
    ) -> Result<CachedNv12Tuple, HardwareError>
    where
        F: FnOnce() -> Result<CachedNv12Tuple, HardwareError>,
    {
        if has_signal()
            && let Some(fresh) = self.get_fresh(max_age)
        {
            return Ok(fresh);
        }

        let deadline = std::time::Instant::now() + wait_timeout;
        let mut capture_fn = Some(capture_idle);

        loop {
            match device_lock.try_lock() {
                Ok(_guard) => {
                    if has_signal()
                        && let Some(fresh) = self.get_fresh(max_age)
                    {
                        return Ok(fresh);
                    }
                    let (nv12, w, h, color) =
                        capture_fn.take().expect("capture_idle called once")()?;
                    self.store(w, h, color, nv12.clone(), std::time::Instant::now());
                    return Ok((nv12, w, h, color));
                }
                Err(std::sync::TryLockError::WouldBlock) => {
                    let guard = self.frame.lock().expect("v4l2 cache lock poisoned");
                    if !has_signal() {
                        return Err(HardwareError::NoSignal);
                    }
                    if let Some(fresh) = guard
                        .as_ref()
                        .filter(|f| f.captured_at.elapsed() <= max_age)
                        .map(|f| (f.nv12.clone(), f.width, f.height, f.color))
                    {
                        return Ok(fresh);
                    }
                    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                    if remaining.is_zero() {
                        return Err(HardwareError::NoSignal);
                    }
                    let step = remaining.min(std::time::Duration::from_millis(50));
                    let _ = self.ready.wait_timeout(guard, step);
                }
                Err(std::sync::TryLockError::Poisoned(_)) => {
                    panic!("v4l2 device lock poisoned");
                }
            }
        }
    }
}

/// Pure-Rust fallback H.264 `I_PCM` encoder used on generic Linux when `--features rkmpp` is disabled.
#[derive(Default)]
pub(crate) struct SoftwareIpcmEncoder {
    frame_idx: u32,
}

impl VideoEncoder for SoftwareIpcmEncoder {
    fn name(&self) -> &'static str {
        "h264-ipcm-fallback"
    }

    fn encode_nv12(
        &mut self,
        nv12: &[u8],
        width: u16,
        height: u16,
        pts_us: u64,
        _force_idr: bool,
    ) -> Result<BinaryVideoFrame, HardwareError> {
        let (scaled, out_w, out_h) = downscale_nv12_for_ipcm(nv12, width, height)?;
        let payload = encode_nv12_h264_ipcm(&scaled, out_w, out_h, self.frame_idx)?;
        self.frame_idx = self.frame_idx.wrapping_add(1);
        Ok(BinaryVideoFrame {
            flags: VIDEO_FLAG_KEYFRAME | VIDEO_FLAG_CONFIG,
            pts_us,
            width: out_w,
            height: out_h,
            payload,
        })
    }

    fn set_bitrate_kbps(&mut self, _bitrate_kbps: u32) -> Result<(), HardwareError> {
        Ok(())
    }
}

/// Build a valid clean-room 128-byte EDID 1.3 block for the selected display preset.
pub(crate) fn build_edid_preset(mode: &str) -> Result<[u8; 128], HardwareError> {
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

impl V4l2State {
    /// Apply a DV-timings probe result and return the resulting [`CaptureEvent`], if any.
    fn apply_probe(
        &mut self,
        probe: Result<(u16, u16, u16), HardwareError>,
    ) -> Option<CaptureEvent> {
        match probe {
            Ok((width, height, fps)) => {
                let effective_fps = fps.min(self.max_fps).max(1);
                if !self.signal {
                    self.signal = true;
                    self.width = width;
                    self.height = height;
                    self.fps = fps;
                    self.idr_requested = true;
                    Some(CaptureEvent::SignalLocked {
                        width,
                        height,
                        fps: effective_fps,
                    })
                } else if self.width != width || self.height != height || self.fps != fps {
                    let prev_width = self.width;
                    let prev_height = self.height;
                    self.width = width;
                    self.height = height;
                    self.fps = fps;
                    self.bitrate_kbps = 0;
                    self.idr_requested = true;
                    Some(CaptureEvent::ModeChanged {
                        prev_width,
                        prev_height,
                        width,
                        height,
                        fps: effective_fps,
                    })
                } else {
                    None
                }
            }
            Err(_) => {
                if self.signal {
                    self.signal = false;
                    self.width = 0;
                    self.height = 0;
                    self.fps = 0;
                    self.bitrate_kbps = 0;
                    self.idr_requested = false;
                    Some(CaptureEvent::SignalLost)
                } else {
                    None
                }
            }
        }
    }

    fn to_status(&self) -> VideoStatus {
        VideoStatus {
            signal: self.signal,
            width: if self.signal { self.width } else { 0 },
            height: if self.signal { self.height } else { 0 },
            fps: if self.signal {
                self.fps.min(self.max_fps)
            } else {
                0
            },
            bitrate_kbps: if self.signal { self.bitrate_kbps } else { 0 },
            bitrate_cap_kbps: self.bitrate_cap_kbps,
            max_fps: self.max_fps,
            edid_mode: self.edid_mode.clone(),
        }
    }
}

#[cfg(any(target_os = "linux", all(test, unix)))]
mod linux_capture {
    use std::ffi::CString;
    use std::fs::OpenOptions;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::path::{Path, PathBuf};
    use std::ptr;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use async_trait::async_trait;
    use bytes::Bytes;
    use kvmkit_core::config::HardwareConfig;
    use kvmkit_core::protocol::{BinaryVideoFrame, CaptureEvent, VIDEO_FLAG_CONFIG, VideoStatus};
    use kvmkit_core::traits::{CaptureSource, HardwareError, VideoEncoder};
    use tokio::sync::{Notify, broadcast};
    use tokio_util::sync::CancellationToken;
    use tracing::debug;
    #[cfg(feature = "rkmpp")]
    use tracing::warn;

    use super::{
        ColorSpaceInfo, SnapshotCache, SoftwareIpcmEncoder, V4l2DvTimings, V4l2State,
        build_edid_preset, compact_nv12, extract_dv_timings, nv12_to_png,
        should_fallback_to_get_dv_timings,
    };
    #[cfg(feature = "rkmpp")]
    use crate::capture::rkmpp::RkmppEncoder;

    const V4L2_BUF_TYPE_VIDEO_CAPTURE: u32 = 1;
    const V4L2_BUF_TYPE_VIDEO_CAPTURE_MPLANE: u32 = 9;
    const V4L2_CAP_VIDEO_CAPTURE: u32 = 1;
    const V4L2_CAP_VIDEO_CAPTURE_MPLANE: u32 = 0x1000;
    const V4L2_CAP_DEVICE_CAPS: u32 = 0x8000_0000;
    const V4L2_PIX_FMT_NV12M: u32 = u32::from_le_bytes(*b"NM12");
    const V4L2_MEMORY_MMAP: u32 = 1;
    const V4L2_FIELD_NONE: u32 = 1;
    const V4L2_PIX_FMT_NV12: u32 = u32::from_le_bytes(*b"NV12");

    const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(250);
    const STREAM_TIMINGS_REPROBE_INTERVAL: Duration = Duration::from_millis(500);
    const SNAPSHOT_CACHE_MAX_AGE: Duration = Duration::from_secs(2);
    const SNAPSHOT_WAIT_TIMEOUT: Duration = Duration::from_millis(2500);
    const MMAP_BUFFER_COUNT: u32 = 2;

    const fn ioc(dir: u32, ty: u8, nr: u8, size: usize) -> libc::c_ulong {
        (((dir as u64) << 30) | (((size as u64) & 0x3fff) << 16) | ((ty as u64) << 8) | (nr as u64))
            as libc::c_ulong
    }

    const IOC_WRITE: u32 = 1;
    const IOC_READ: u32 = 2;
    const IOC_RDWR: u32 = 3;

    #[repr(C)]
    #[derive(Default)]
    struct V4l2Capability {
        driver: [u8; 16],
        card: [u8; 32],
        bus_info: [u8; 32],
        version: u32,
        capabilities: u32,
        device_caps: u32,
        reserved: [u32; 3],
    }

    impl V4l2Capability {
        fn capture_candidates(&self) -> Result<Vec<(u32, u32)>, HardwareError> {
            let caps = if self.capabilities & V4L2_CAP_DEVICE_CAPS != 0 {
                self.device_caps
            } else {
                self.capabilities
            };
            let mut candidates = Vec::with_capacity(3);
            if caps & V4L2_CAP_VIDEO_CAPTURE_MPLANE != 0 {
                candidates.push((V4L2_BUF_TYPE_VIDEO_CAPTURE_MPLANE, V4L2_PIX_FMT_NV12));
                candidates.push((V4L2_BUF_TYPE_VIDEO_CAPTURE_MPLANE, V4L2_PIX_FMT_NV12M));
            }
            if caps & V4L2_CAP_VIDEO_CAPTURE != 0 {
                candidates.push((V4L2_BUF_TYPE_VIDEO_CAPTURE, V4L2_PIX_FMT_NV12));
            }
            if candidates.is_empty() {
                return Err(HardwareError::Unsupported(
                    "V4L2 device has no video capture capability".into(),
                ));
            }
            Ok(candidates)
        }
    }

    #[repr(C, packed)]
    #[derive(Clone, Copy, Default)]
    struct V4l2PlanePixFormat {
        sizeimage: u32,
        bytesperline: u32,
        reserved: [u16; 6],
    }

    #[repr(C, packed)]
    #[derive(Clone, Copy, Default)]
    struct V4l2PixFormatMplane {
        width: u32,
        height: u32,
        pixelformat: u32,
        field: u32,
        colorspace: u32,
        plane_fmt: [V4l2PlanePixFormat; 8],
        num_planes: u8,
        flags: u8,
        ycbcr_enc: u8,
        quantization: u8,
        xfer_func: u8,
        reserved: [u8; 7],
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct V4l2PixFormat {
        width: u32,
        height: u32,
        pixelformat: u32,
        field: u32,
        bytesperline: u32,
        sizeimage: u32,
        colorspace: u32,
        priv_field: u32,
        flags: u32,
        ycbcr_enc: u32,
        quantization: u32,
        xfer_func: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    union V4l2FormatUnion {
        pix: V4l2PixFormat,
        pix_mp: V4l2PixFormatMplane,
        raw_data: [u8; 200],
        _align: *const libc::c_void,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct V4l2Format {
        kind: u32,
        fmt: V4l2FormatUnion,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct V4l2RequestBuffers {
        count: u32,
        kind: u32,
        memory: u32,
        capabilities: u32,
        flags: u8,
        reserved: [u8; 3],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct V4l2Timeval {
        tv_sec: libc::c_long,
        tv_usec: libc::c_long,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct V4l2Timecode {
        kind: u32,
        flags: u32,
        frames: u8,
        seconds: u8,
        minutes: u8,
        hours: u8,
        userbits: [u8; 4],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    union V4l2BufferM {
        offset: u32,
        planes: *mut V4l2Plane,
        userptr: libc::c_ulong,
        fd: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct V4l2Plane {
        bytesused: u32,
        length: u32,
        m: V4l2BufferM,
        data_offset: u32,
        reserved: [u32; 11],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct V4l2Buffer {
        index: u32,
        kind: u32,
        bytesused: u32,
        flags: u32,
        field: u32,
        timestamp: V4l2Timeval,
        timecode: V4l2Timecode,
        sequence: u32,
        memory: u32,
        m: V4l2BufferM,
        length: u32,
        reserved2: u32,
        reserved: u32,
    }

    #[repr(C)]
    struct V4l2Edid {
        pad: u32,
        start_block: u32,
        blocks: u32,
        reserved: [u32; 5],
        edid: *mut u8,
    }

    const VIDIOC_QUERYCAP: libc::c_ulong = ioc(IOC_READ, b'V', 0, size_of::<V4l2Capability>());
    const VIDIOC_S_FMT: libc::c_ulong = ioc(IOC_RDWR, b'V', 5, std::mem::size_of::<V4l2Format>());
    const VIDIOC_REQBUFS: libc::c_ulong =
        ioc(IOC_RDWR, b'V', 8, std::mem::size_of::<V4l2RequestBuffers>());
    const VIDIOC_QUERYBUF: libc::c_ulong =
        ioc(IOC_RDWR, b'V', 9, std::mem::size_of::<V4l2Buffer>());
    const VIDIOC_QBUF: libc::c_ulong = ioc(IOC_RDWR, b'V', 15, std::mem::size_of::<V4l2Buffer>());
    const VIDIOC_DQBUF: libc::c_ulong = ioc(IOC_RDWR, b'V', 17, std::mem::size_of::<V4l2Buffer>());
    const VIDIOC_STREAMON: libc::c_ulong =
        ioc(IOC_WRITE, b'V', 18, std::mem::size_of::<libc::c_int>());
    const VIDIOC_STREAMOFF: libc::c_ulong =
        ioc(IOC_WRITE, b'V', 19, std::mem::size_of::<libc::c_int>());
    const VIDIOC_SUBDEV_S_EDID: libc::c_ulong =
        ioc(IOC_RDWR, b'V', 41, std::mem::size_of::<V4l2Edid>());
    const VIDIOC_G_DV_TIMINGS: libc::c_ulong =
        ioc(IOC_RDWR, b'V', 88, std::mem::size_of::<V4l2DvTimings>());
    const VIDIOC_QUERY_DV_TIMINGS: libc::c_ulong =
        ioc(IOC_READ, b'V', 99, std::mem::size_of::<V4l2DvTimings>());

    const _: () = {
        use std::mem::offset_of;
        assert!(size_of::<V4l2Capability>() == 104);
        assert!(offset_of!(V4l2Capability, device_caps) == 88);
        assert!(VIDIOC_QUERYCAP == 0x8068_5600);
        assert!(size_of::<V4l2PlanePixFormat>() == 20);
        assert!(size_of::<V4l2PixFormatMplane>() == 192);
        assert!(offset_of!(V4l2PixFormatMplane, plane_fmt) == 20);
        assert!(offset_of!(V4l2PixFormatMplane, num_planes) == 180);
        assert!(size_of::<V4l2FormatUnion>() == 200);
    };
    const _: () = assert!(VIDIOC_G_DV_TIMINGS == 0xc084_5658);
    const _: () = assert!(VIDIOC_QUERY_DV_TIMINGS == 0x8084_5663);
    const _: () = assert!(VIDIOC_REQBUFS == 0xc014_5608);
    const _: () = assert!(VIDIOC_STREAMON == 0x4004_5612);
    const _: () = assert!(VIDIOC_STREAMOFF == 0x4004_5613);
    #[cfg(target_pointer_width = "64")]
    const _: () = {
        use std::mem::offset_of;
        assert!(size_of::<V4l2Plane>() == 64);
        assert!(offset_of!(V4l2Plane, m) == 8);
        assert!(offset_of!(V4l2Plane, data_offset) == 16);
        assert!(offset_of!(V4l2Format, fmt) == 8);
        assert!(offset_of!(V4l2Buffer, m) == 64);
        assert!(offset_of!(V4l2Buffer, length) == 72);
        assert!(std::mem::size_of::<V4l2Format>() == 208);
        assert!(std::mem::size_of::<V4l2Buffer>() == 88);
        assert!(std::mem::size_of::<V4l2Edid>() == 40);
        assert!(VIDIOC_S_FMT == 0xc0d0_5605);
        assert!(VIDIOC_QUERYBUF == 0xc058_5609);
        assert!(VIDIOC_QBUF == 0xc058_560f);
        assert!(VIDIOC_DQBUF == 0xc058_5611);
        assert!(VIDIOC_SUBDEV_S_EDID == 0xc028_5629);
    };

    unsafe fn ioctl_retry<T>(fd: RawFd, req: libc::c_ulong, arg: *mut T) -> libc::c_int {
        loop {
            let rc = unsafe { libc::ioctl(fd, req as _, arg) };
            if rc == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return rc;
        }
    }

    fn query_dv_timings(dev_path: &Path) -> Result<(u16, u16, u16), HardwareError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(dev_path)
            .map_err(|_| HardwareError::NoSignal)?;

        // SAFETY: `V4l2DvTimings` is packed C POD matching Linux UAPI layout (132 bytes).
        let mut timings: V4l2DvTimings = unsafe { std::mem::zeroed() };
        let rc = unsafe { ioctl_retry(file.as_raw_fd(), VIDIOC_QUERY_DV_TIMINGS, &mut timings) };
        if rc != 0 {
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if !should_fallback_to_get_dv_timings(errno) {
                return Err(HardwareError::NoSignal);
            }
            let rc2 = unsafe { ioctl_retry(file.as_raw_fd(), VIDIOC_G_DV_TIMINGS, &mut timings) };
            if rc2 != 0 {
                return Err(HardwareError::NoSignal);
            }
        }
        extract_dv_timings(&timings)
    }

    struct CaptureFormat {
        width: u16,
        height: u16,
        strides: [usize; 2],
        plane_count: usize,
        color: ColorSpaceInfo,
    }

    fn negotiate(
        fd: RawFd,
        kind: u32,
        width: u16,
        height: u16,
        fourcc: u32,
    ) -> Result<CaptureFormat, HardwareError> {
        let multi = kind == V4L2_BUF_TYPE_VIDEO_CAPTURE_MPLANE;
        // Zero the whole union, including the unused tail of the requested format.
        let mut fmt = V4l2Format {
            kind,
            fmt: V4l2FormatUnion { raw_data: [0; 200] },
        };
        if multi {
            fmt.fmt.pix_mp = V4l2PixFormatMplane {
                width: width.into(),
                height: height.into(),
                pixelformat: fourcc,
                field: V4L2_FIELD_NONE,
                num_planes: if fourcc == V4L2_PIX_FMT_NV12M { 2 } else { 1 },
                ..Default::default()
            };
        } else {
            fmt.fmt.pix = V4l2PixFormat {
                width: width.into(),
                height: height.into(),
                pixelformat: fourcc,
                field: V4L2_FIELD_NONE,
                ..Default::default()
            };
        }
        if unsafe { ioctl_retry(fd, VIDIOC_S_FMT, &mut fmt) } != 0 {
            return Err(HardwareError::Io(format!(
                "VIDIOC_S_FMT failed: {}",
                std::io::Error::last_os_error()
            )));
        }
        // SAFETY: The buffer type supplied to S_FMT selects the returned UAPI union member.
        let (w, h, pixel, planes, strides, color) = if multi {
            let p = unsafe { fmt.fmt.pix_mp };
            (
                p.width,
                p.height,
                p.pixelformat,
                p.num_planes,
                [p.plane_fmt[0].bytesperline, p.plane_fmt[1].bytesperline],
                ColorSpaceInfo {
                    ycbcr_enc: u32::from(p.ycbcr_enc),
                    quantization: u32::from(p.quantization),
                    colorspace: p.colorspace,
                },
            )
        } else {
            let p = unsafe { fmt.fmt.pix };
            (
                p.width,
                p.height,
                p.pixelformat,
                1,
                [p.bytesperline, 0],
                ColorSpaceInfo {
                    ycbcr_enc: p.ycbcr_enc,
                    quantization: p.quantization,
                    colorspace: p.colorspace,
                },
            )
        };
        if !matches!(
            (pixel, planes),
            (V4L2_PIX_FMT_NV12, 1) | (V4L2_PIX_FMT_NV12M, 2)
        ) {
            return Err(HardwareError::Unsupported(format!(
                "unsupported V4L2 format 0x{pixel:08x} with {planes} planes"
            )));
        }
        if [w, h]
            .into_iter()
            .any(|n| n == 0 || n > u16::MAX.into() || !n.is_multiple_of(2))
        {
            return Err(HardwareError::NoSignal);
        }
        Ok(CaptureFormat {
            width: w as u16,
            height: h as u16,
            plane_count: planes.into(),
            strides: strides.map(|s| s as usize),
            color,
        })
    }

    struct MmapRegion {
        ptr: *mut libc::c_void,
        len: usize,
    }

    impl MmapRegion {
        fn map(fd: RawFd, length: u32, offset: u32) -> Result<Self, HardwareError> {
            let len = length as usize;
            if len == 0 || len > isize::MAX as usize {
                return Err(HardwareError::Io("invalid V4L2 mapping length".into()));
            }
            // SAFETY: QUERYBUF supplies this plane's MMAP offset and length.
            let ptr = unsafe {
                libc::mmap(
                    ptr::null_mut(),
                    len,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    fd,
                    offset as libc::off_t,
                )
            };
            if ptr == libc::MAP_FAILED {
                return Err(HardwareError::Io(format!(
                    "mmap V4L2 plane failed: {}",
                    std::io::Error::last_os_error()
                )));
            }
            Ok(Self { ptr, len })
        }

        /// The caller must own the dequeued buffer until this slice is dropped.
        unsafe fn payload(&self, used: u32, offset: u32) -> Result<&[u8], HardwareError> {
            if self.ptr.is_null() || offset > used || used as usize > self.len {
                return Err(HardwareError::Io("invalid V4L2 plane extent".into()));
            }
            // SAFETY: The mapped extent was checked above. bytesused includes data_offset.
            let bytes = unsafe { std::slice::from_raw_parts(self.ptr.cast::<u8>(), used as usize) };
            Ok(&bytes[offset as usize..])
        }
    }

    impl Drop for MmapRegion {
        fn drop(&mut self) {
            // SAFETY: This region owns one successful mmap, including during partial setup.
            unsafe {
                libc::munmap(self.ptr, self.len);
            }
        }
    }

    struct V4l2MmapStream {
        fd: OwnedFd,
        kind: u32,
        format: CaptureFormat,
        buffers: Vec<Vec<MmapRegion>>,
        streaming: bool,
    }

    impl V4l2MmapStream {
        fn open(video_path: &Path, width: u16, height: u16) -> Result<Self, HardwareError> {
            let cpath = CString::new(video_path.as_os_str().as_encoded_bytes()).map_err(|_| {
                HardwareError::InvalidArgument("invalid video device path".to_string())
            })?;
            // SAFETY: Valid NUL-terminated path; owned immediately by `OwnedFd` on success.
            let raw_fd = unsafe {
                libc::open(
                    cpath.as_ptr(),
                    libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC,
                )
            };
            if raw_fd < 0 {
                return Err(HardwareError::Io(format!(
                    "open {} failed: {}",
                    video_path.display(),
                    std::io::Error::last_os_error()
                )));
            }
            let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

            let mut caps = V4l2Capability::default();
            if unsafe { ioctl_retry(raw_fd, VIDIOC_QUERYCAP, &mut caps) } != 0 {
                return Err(HardwareError::Io(format!(
                    "VIDIOC_QUERYCAP failed: {}",
                    std::io::Error::last_os_error()
                )));
            }
            let candidates = caps.capture_candidates()?;
            let mut negotiated = None;
            let mut last_err = None;
            for (candidate_kind, fourcc) in candidates {
                match negotiate(raw_fd, candidate_kind, width, height, fourcc) {
                    Ok(format) => {
                        negotiated = Some((candidate_kind, format));
                        break;
                    }
                    Err(err) => last_err = Some(err),
                }
            }
            let (kind, format) = match negotiated {
                Some(pair) => pair,
                None => {
                    return Err(last_err.unwrap_or_else(|| {
                        HardwareError::Unsupported("no compatible NV12 capture mode".into())
                    }));
                }
            };
            let mut stream = Self {
                fd,
                kind,
                format,
                buffers: Vec::new(),
                streaming: false,
            };

            let mut req: V4l2RequestBuffers = unsafe { std::mem::zeroed() };
            req.count = MMAP_BUFFER_COUNT;
            req.kind = kind;
            req.memory = V4L2_MEMORY_MMAP;
            if unsafe { ioctl_retry(stream.fd.as_raw_fd(), VIDIOC_REQBUFS, &mut req) } != 0 {
                return Err(HardwareError::Io(format!(
                    "VIDIOC_REQBUFS failed: {}",
                    std::io::Error::last_os_error()
                )));
            }
            if req.count == 0 {
                return Err(HardwareError::Io(
                    "VIDIOC_REQBUFS returned 0 buffers".to_string(),
                ));
            }

            for idx in 0..req.count {
                let (buf, planes) = stream.buffer_ioctl(VIDIOC_QUERYBUF, idx)?;
                let mut regions = Vec::with_capacity(stream.format.plane_count);
                if kind == V4L2_BUF_TYPE_VIDEO_CAPTURE_MPLANE {
                    for plane in &planes[..stream.format.plane_count] {
                        // SAFETY: MMAP selects the offset member in each queried plane.
                        regions.push(MmapRegion::map(raw_fd, plane.length, unsafe {
                            plane.m.offset
                        })?);
                    }
                } else {
                    regions.push(MmapRegion::map(raw_fd, buf.length, unsafe {
                        buf.m.offset
                    })?);
                }
                stream.buffers.push(regions);
                stream.buffer_ioctl(VIDIOC_QBUF, idx)?;
            }

            let mut buf_type = kind as libc::c_int;
            if unsafe { ioctl_retry(stream.fd.as_raw_fd(), VIDIOC_STREAMON, &mut buf_type) } != 0 {
                return Err(HardwareError::Io(format!(
                    "VIDIOC_STREAMON failed: {}",
                    std::io::Error::last_os_error()
                )));
            }
            stream.streaming = true;
            Ok(stream)
        }

        fn buffer_ioctl(
            &self,
            request: libc::c_ulong,
            index: u32,
        ) -> Result<(V4l2Buffer, [V4l2Plane; 2]), HardwareError> {
            // SAFETY: Both UAPI objects are integer/pointer POD with zeroed reserved fields.
            let mut buf: V4l2Buffer = unsafe { std::mem::zeroed() };
            let mut planes: [V4l2Plane; 2] = unsafe { std::mem::zeroed() };
            buf.index = index;
            buf.kind = self.kind;
            buf.memory = V4L2_MEMORY_MMAP;
            let multi = self.kind == V4L2_BUF_TYPE_VIDEO_CAPTURE_MPLANE;
            if multi {
                buf.m.planes = planes.as_mut_ptr();
                buf.length = self.format.plane_count as u32;
            }
            // SAFETY: The stack array has room for both supported layouts and lives through ioctl.
            if unsafe { ioctl_retry(self.fd.as_raw_fd(), request, &mut buf) } != 0 {
                let err = std::io::Error::last_os_error();
                if request == VIDIOC_DQBUF && err.raw_os_error() == Some(libc::EAGAIN) {
                    return Err(HardwareError::NoSignal);
                }
                return Err(HardwareError::Io(format!(
                    "V4L2 buffer ioctl {request:#x} failed: {err}"
                )));
            }
            if multi {
                buf.m.planes = ptr::null_mut();
                if buf.length as usize != self.format.plane_count {
                    return Err(HardwareError::Io("unexpected V4L2 plane count".into()));
                }
            }
            Ok((buf, planes))
        }

        fn grab_nv12(&mut self, timeout_ms: i32) -> Result<Vec<u8>, HardwareError> {
            let mut pfd = libc::pollfd {
                fd: self.fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let poll_rc = loop {
                let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
                if rc == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                break rc;
            };
            if poll_rc == 0 {
                return Err(HardwareError::NoSignal);
            }
            if poll_rc < 0 {
                return Err(HardwareError::Io(format!(
                    "poll V4L2 device failed: {}",
                    std::io::Error::last_os_error()
                )));
            }

            let (buf, planes) = self.buffer_ioctl(VIDIOC_DQBUF, 0)?;
            let regions = self.buffers.get(buf.index as usize).ok_or_else(|| {
                HardwareError::Io(format!(
                    "VIDIOC_DQBUF returned out-of-range buffer index {}",
                    buf.index
                ))
            })?;
            let payload = |i: usize| {
                let (used, offset) = if self.kind == V4L2_BUF_TYPE_VIDEO_CAPTURE_MPLANE {
                    (planes[i].bytesused, planes[i].data_offset)
                } else {
                    (buf.bytesused, 0)
                };
                // SAFETY: DQBUF transferred ownership. Only the packed copy survives QBUF.
                unsafe { regions[i].payload(used, offset) }
            };
            let result = (|| {
                let y = payload(0)?;
                let uv = if regions.len() == 2 {
                    Some(payload(1)?)
                } else {
                    None
                };
                compact_nv12(
                    y,
                    uv,
                    self.format.width,
                    self.format.height,
                    self.format.strides,
                )
            })();
            self.buffer_ioctl(VIDIOC_QBUF, buf.index)?;
            result
        }
    }

    impl Drop for V4l2MmapStream {
        fn drop(&mut self) {
            if self.streaming {
                let mut buf_type = self.kind as libc::c_int;
                let _ =
                    unsafe { ioctl_retry(self.fd.as_raw_fd(), VIDIOC_STREAMOFF, &mut buf_type) };
            }
            self.buffers.clear();
        }
    }

    #[test]
    fn mplane_layout_matches_linux_uapi() {
        use std::mem::offset_of;
        assert_eq!(size_of::<V4l2Capability>(), 104);
        assert_eq!(size_of::<V4l2PlanePixFormat>(), 20);
        assert_eq!(size_of::<V4l2PixFormatMplane>(), 192);
        assert_eq!(offset_of!(V4l2PixFormatMplane, num_planes), 180);
        assert_eq!(offset_of!(V4l2PlanePixFormat, bytesperline), 4);
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(size_of::<V4l2Plane>(), 64);
            assert_eq!(offset_of!(V4l2Plane, data_offset), 16);
            assert_eq!(offset_of!(V4l2Buffer, m), 64);
            assert_eq!(size_of::<V4l2Format>(), 208);
        }
    }

    #[test]
    fn capture_candidates_prefer_mplane_with_single_planar_fallback() {
        let mut caps = V4l2Capability {
            capabilities: V4L2_CAP_VIDEO_CAPTURE_MPLANE | V4L2_CAP_VIDEO_CAPTURE,
            device_caps: V4L2_CAP_VIDEO_CAPTURE,
            ..Default::default()
        };
        assert_eq!(
            caps.capture_candidates().unwrap(),
            vec![
                (V4L2_BUF_TYPE_VIDEO_CAPTURE_MPLANE, V4L2_PIX_FMT_NV12),
                (V4L2_BUF_TYPE_VIDEO_CAPTURE_MPLANE, V4L2_PIX_FMT_NV12M),
                (V4L2_BUF_TYPE_VIDEO_CAPTURE, V4L2_PIX_FMT_NV12),
            ]
        );
        caps.capabilities |= V4L2_CAP_DEVICE_CAPS;
        assert_eq!(
            caps.capture_candidates().unwrap(),
            vec![(V4L2_BUF_TYPE_VIDEO_CAPTURE, V4L2_PIX_FMT_NV12)]
        );
        caps.device_caps = V4L2_CAP_VIDEO_CAPTURE_MPLANE;
        assert_eq!(
            caps.capture_candidates().unwrap(),
            vec![
                (V4L2_BUF_TYPE_VIDEO_CAPTURE_MPLANE, V4L2_PIX_FMT_NV12),
                (V4L2_BUF_TYPE_VIDEO_CAPTURE_MPLANE, V4L2_PIX_FMT_NV12M),
            ]
        );
        caps.device_caps = 0;
        assert!(caps.capture_candidates().is_err());
    }

    struct V4l2Inner {
        video_device: PathBuf,
        subdev_device: Option<PathBuf>,
        state: Mutex<V4l2State>,
        cache: SnapshotCache,
        device_lock: Mutex<()>,
        video_tx: broadcast::Sender<BinaryVideoFrame>,
        events_tx: broadcast::Sender<CaptureEvent>,
        wake_producer: Notify,
        started_at: Instant,
    }

    impl V4l2Inner {
        fn probe_path(&self) -> &Path {
            self.subdev_device.as_deref().unwrap_or(&self.video_device)
        }

        fn probe_and_update(&self) -> Result<(u16, u16, u16), HardwareError> {
            let probe = query_dv_timings(self.probe_path());
            let event = {
                let mut st = self.state.lock().expect("v4l2 state lock poisoned");
                st.apply_probe(probe.as_ref().copied().map_err(|_| HardwareError::NoSignal))
            };
            if let Some(ev) = event {
                // An otherwise fresh snapshot can belong to the previous mode.
                self.cache.clear_and_notify();
                let _ = self.events_tx.send(ev);
            }
            probe
        }
    }

    /// Releases `device_lock` first, then wakes any waiting snapshot callers.
    struct StreamDeviceGuard<'a> {
        guard: Option<std::sync::MutexGuard<'a, ()>>,
        cache: &'a SnapshotCache,
    }

    impl Drop for StreamDeviceGuard<'_> {
        fn drop(&mut self) {
            self.guard.take();
            self.cache.notify_all();
        }
    }

    fn build_video_encoder(
        width: u16,
        height: u16,
        fps: u16,
        bitrate_kbps: u32,
    ) -> Box<dyn VideoEncoder> {
        #[cfg(feature = "rkmpp")]
        {
            match RkmppEncoder::new(width, height, fps, bitrate_kbps) {
                Ok(enc) => return Box::new(enc),
                Err(err) => {
                    warn!(
                        error = %err,
                        "Rockchip MPP encoder initialization failed; falling back to software I_PCM H.264"
                    );
                }
            }
        }
        let _ = (width, height, fps, bitrate_kbps);
        Box::new(SoftwareIpcmEncoder::default())
    }

    /// Capture already paces native-rate video. For lower caps, keep the
    /// sampling grid independent of dequeue jitter and pick the nearest frame.
    #[derive(Default)]
    struct FramePacer {
        next: Option<(u16, Instant)>,
    }

    impl FramePacer {
        fn accept(&mut self, now: Instant, source_fps: u16, cap: u16, force_idr: bool) -> bool {
            if cap >= source_fps {
                self.next = None;
                return true;
            }
            let period = Duration::from_secs_f64(1.0 / f64::from(cap));
            let mut due = now;
            if !force_idr
                && let Some((previous_cap, next)) = self.next
                && previous_cap == cap
            {
                let half_frame = Duration::from_secs_f64(0.5 / f64::from(source_fps));
                if now + half_frame < next {
                    return false;
                }
                // Do not accumulate catch-up work after a stall.
                if now < next + period {
                    due = next;
                }
            }
            self.next = Some((cap, due + period));
            true
        }
    }

    fn stream_while_subscribed(inner: &V4l2Inner, cancel: &CancellationToken) {
        let _guard = StreamDeviceGuard {
            guard: Some(inner.device_lock.lock().expect("v4l2 device lock poisoned")),
            cache: &inner.cache,
        };

        let (mode, fps, mut applied_bitrate_cap) = {
            let st = inner.state.lock().expect("v4l2 state lock poisoned");
            if !st.signal || inner.video_tx.receiver_count() == 0 {
                return;
            }
            (
                (st.width, st.height, st.fps),
                st.fps.min(st.max_fps).max(1),
                st.bitrate_cap_kbps,
            )
        };

        let (width, height, source_fps) = mode;
        let mut stream = match V4l2MmapStream::open(&inner.video_device, width, height) {
            Ok(s) => s,
            Err(err) => {
                debug!(error = %err, "failed to open V4L2 MMAP stream");
                let _ = inner.probe_and_update();
                return;
            }
        };

        let initial_bitrate = if applied_bitrate_cap == 0 {
            4000
        } else {
            applied_bitrate_cap
        };
        let mut encoder = build_video_encoder(
            stream.format.width,
            stream.format.height,
            fps,
            initial_bitrate,
        );
        let mut last_reprobe = Instant::now();
        let mut pacer = FramePacer::default();
        let mut first_frame = true;

        while !cancel.is_cancelled() && inner.video_tx.receiver_count() > 0 {
            if last_reprobe.elapsed() >= STREAM_TIMINGS_REPROBE_INTERVAL {
                last_reprobe = Instant::now();
                // A refresh-only change also needs a fresh encoder and IDR.
                if inner.probe_and_update().ok() != Some(mode) {
                    break;
                }
            }

            let (max_fps, bitrate_cap_kbps, force_idr) = {
                let mut st = inner.state.lock().expect("v4l2 state lock poisoned");
                if !st.signal {
                    break;
                }
                let idr = st.idr_requested || first_frame;
                st.idr_requested = false;
                (st.max_fps.max(1), st.bitrate_cap_kbps, idr)
            };

            if bitrate_cap_kbps != applied_bitrate_cap {
                applied_bitrate_cap = bitrate_cap_kbps;
                let _ = encoder.set_bitrate_kbps(bitrate_cap_kbps);
            }

            let nv12 = match stream.grab_nv12(200) {
                Ok(buf) => buf,
                Err(_) => {
                    last_reprobe = Instant::now();
                    if inner.probe_and_update().ok() != Some(mode) {
                        break;
                    }
                    continue;
                }
            };

            let now = Instant::now();
            if !pacer.accept(now, source_fps, max_fps, force_idr) {
                continue;
            }

            let pts_us = inner.started_at.elapsed().as_micros() as u64;
            let encoded = encoder.encode_nv12(
                &nv12,
                stream.format.width,
                stream.format.height,
                pts_us,
                force_idr,
            );
            // The encoder has finished borrowing the pixels. Keep the captured
            // frame available to snapshots even if encoding failed.
            inner.cache.store(
                stream.format.width,
                stream.format.height,
                stream.format.color,
                nv12,
                now,
            );
            match encoded {
                Ok(mut frame) => {
                    if first_frame {
                        frame.flags |= VIDEO_FLAG_CONFIG;
                        first_frame = false;
                    }
                    let frame_bits = frame.payload.len() as u64 * 8;
                    let est_kbps = (frame_bits * u64::from(source_fps.min(max_fps)) / 1000) as u32;
                    {
                        let mut st = inner.state.lock().expect("v4l2 state lock poisoned");
                        st.bitrate_kbps = est_kbps;
                    }
                    let _ = inner.video_tx.send(frame);
                }
                Err(err) => {
                    debug!(error = %err, "V4L2 video frame encode failed");
                }
            }
        }
    }

    async fn run_v4l2_producer(inner: Arc<V4l2Inner>, cancel: CancellationToken) {
        loop {
            if cancel.is_cancelled() {
                break;
            }

            let probe_inner = Arc::clone(&inner);
            let probe_res = tokio::task::spawn_blocking(move || {
                // Serialize mode changes with idle snapshots. Otherwise a capture
                // started in the old mode can repopulate a just-cleared cache.
                let _guard = probe_inner
                    .device_lock
                    .lock()
                    .expect("v4l2 device lock poisoned");
                probe_inner.probe_and_update()
            })
            .await;
            let signal_locked = matches!(probe_res, Ok(Ok(_)));

            if signal_locked && inner.video_tx.receiver_count() > 0 && !cancel.is_cancelled() {
                let stream_inner = Arc::clone(&inner);
                let stream_cancel = cancel.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    stream_while_subscribed(&stream_inner, &stream_cancel);
                })
                .await;
            }

            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = inner.wake_producer.notified() => {}
                _ = tokio::time::sleep(IDLE_POLL_INTERVAL) => {}
            }
        }
    }

    /// Linux V4L2 capture source supporting live MMAP streaming, signal event polling,
    /// cached/transient idle PNG snapshots, and subdev EDID presets.
    pub struct V4l2CaptureSource {
        inner: Arc<V4l2Inner>,
        cancel: CancellationToken,
    }

    impl V4l2CaptureSource {
        pub fn new(hw: &HardwareConfig) -> Arc<Self> {
            let (video_tx, _) = broadcast::channel(8);
            let (events_tx, _) = broadcast::channel(64);
            let inner = Arc::new(V4l2Inner {
                video_device: hw.video_device.clone(),
                subdev_device: hw.subdev_device.clone(),
                state: Mutex::new(V4l2State::default()),
                cache: SnapshotCache::new(),
                device_lock: Mutex::new(()),
                video_tx,
                events_tx,
                wake_producer: Notify::new(),
                started_at: Instant::now(),
            });

            let _ = inner.probe_and_update();

            let cancel = CancellationToken::new();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let producer_inner = Arc::clone(&inner);
                let producer_cancel = cancel.child_token();
                handle.spawn(async move {
                    run_v4l2_producer(producer_inner, producer_cancel).await;
                });
            }

            Arc::new(Self { inner, cancel })
        }
    }

    impl Drop for V4l2CaptureSource {
        fn drop(&mut self) {
            self.cancel.cancel();
        }
    }

    #[async_trait]
    impl CaptureSource for V4l2CaptureSource {
        fn subscribe_video(&self) -> broadcast::Receiver<BinaryVideoFrame> {
            let rx = self.inner.video_tx.subscribe();
            self.inner.wake_producer.notify_one();
            rx
        }

        fn subscribe_events(&self) -> broadcast::Receiver<CaptureEvent> {
            self.inner.events_tx.subscribe()
        }

        fn status(&self) -> VideoStatus {
            self.inner
                .state
                .lock()
                .expect("v4l2 state lock poisoned")
                .to_status()
        }

        async fn snapshot_png(&self) -> Result<Bytes, HardwareError> {
            let inner = Arc::clone(&self.inner);
            tokio::task::spawn_blocking(move || {
                let (nv12, w, h, color) = inner.cache.acquire_or_wait(
                    &inner.device_lock,
                    SNAPSHOT_CACHE_MAX_AGE,
                    SNAPSHOT_WAIT_TIMEOUT,
                    || inner.state.lock().expect("v4l2 state lock poisoned").signal,
                    || {
                        let (w, h, _fps) = inner.probe_and_update()?;
                        let mut stream = V4l2MmapStream::open(&inner.video_device, w, h)?;
                        let nv12 = stream.grab_nv12(1000)?;
                        let actual_w = stream.format.width;
                        let actual_h = stream.format.height;
                        let actual_color = stream.format.color;
                        drop(stream);
                        Ok((nv12, actual_w, actual_h, actual_color))
                    },
                )?;
                nv12_to_png(&nv12, w, h, color)
            })
            .await
            .map_err(|e| HardwareError::Io(format!("v4l2 snapshot task failed: {e}")))?
        }

        async fn force_idr(&self) -> Result<(), HardwareError> {
            let mut st = self.inner.state.lock().expect("v4l2 state lock poisoned");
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
            {
                let mut st = self.inner.state.lock().expect("v4l2 state lock poisoned");
                if let Some(cap) = bitrate_cap_kbps {
                    st.bitrate_cap_kbps = cap;
                }
                if let Some(fps) = max_fps {
                    st.max_fps = fps;
                }
            }
            self.inner.wake_producer.notify_one();
            Ok(())
        }

        async fn set_edid(&self, mode: &str) -> Result<(), HardwareError> {
            let Some(subdev) = self.inner.subdev_device.clone() else {
                return Err(HardwareError::Unsupported(
                    "no V4L2 subdev configured for EDID".to_string(),
                ));
            };
            let mut block = build_edid_preset(mode)?;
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
                let rc = unsafe { ioctl_retry(file.as_raw_fd(), VIDIOC_SUBDEV_S_EDID, &mut edid) };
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

            let mut st = self.inner.state.lock().expect("v4l2 state lock poisoned");
            st.edid_mode = mode.to_string();
            Ok(())
        }
    }

    #[test]
    fn timing_subdevice_does_not_imply_writable_edid() {
        let temp = tempfile::tempdir().unwrap();
        let subdev = temp.path().join("subdev");
        std::fs::write(&subdev, []).unwrap();
        let source = V4l2CaptureSource::new(&HardwareConfig {
            video_device: temp.path().join("video"),
            subdev_device: Some(subdev),
            ..Default::default()
        });
        assert!(!source.has_edid());
    }

    #[test]
    fn pacing_tracks_source_cadence_despite_dequeue_jitter() {
        let start = Instant::now();
        for cap in [1, 24, 30, 50, 59, 60] {
            let mut pacer = FramePacer::default();
            let accepted = (0..600)
                .filter(|i| {
                    let jitter = [0, 900, 200, 1_300][i % 4];
                    let now = start + Duration::from_micros(*i as u64 * 1_000_000 / 60 + jitter);
                    pacer.accept(now, 60, cap, false)
                })
                .count();
            assert_eq!(accepted, usize::from(cap) * 10, "cap {cap}");
        }
    }

    #[test]
    fn pacing_restarts_on_idr_cap_change_and_stall() {
        let start = Instant::now();
        let mut pacer = FramePacer::default();
        let mut accept =
            |ms, cap, idr| pacer.accept(start + Duration::from_millis(ms), 60, cap, idr);
        assert!(accept(0, 10, false));
        assert!(!accept(17, 10, false));
        assert!(accept(33, 10, true));
        assert!(!accept(100, 10, false));
        assert!(accept(117, 30, false));
        assert!(!accept(133, 30, false));
        assert!(accept(150, 60, false));
        assert!(accept(167, 30, false));
        assert!(accept(900, 30, false));
        assert!(!accept(917, 30, false));
    }
}

#[cfg(target_os = "linux")]
pub use linux_capture::V4l2CaptureSource;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v4l2_dv_timings_packed_abi_layout_matches_linux_uapi() {
        assert_eq!(std::mem::size_of::<V4l2BtTimings>(), 124);
        assert_eq!(std::mem::size_of::<V4l2DvTimings>(), 132);
        assert_eq!(std::mem::align_of::<V4l2BtTimings>(), 1);
        assert_eq!(std::mem::align_of::<V4l2DvTimings>(), 1);
        assert_eq!(std::mem::offset_of!(V4l2DvTimings, kind), 0);
        assert_eq!(std::mem::offset_of!(V4l2DvTimings, bt), 4);
        assert_eq!(std::mem::offset_of!(V4l2DvTimings, _pad), 128);
        assert_eq!(std::mem::offset_of!(V4l2BtTimings, pixelclock), 16);
        assert_eq!(std::mem::offset_of!(V4l2BtTimings, reserved), 78);

        // Verify unaligned extraction on 1080p60 CEA timing values.
        let mut timings: V4l2DvTimings = unsafe { std::mem::zeroed() };
        timings.kind = 0; // V4L2_DV_BT_656_1120
        timings.bt.width = 1920;
        timings.bt.height = 1080;
        timings.bt.hfrontporch = 88;
        timings.bt.hsync = 44;
        timings.bt.hbackporch = 148;
        timings.bt.vfrontporch = 4;
        timings.bt.vsync = 5;
        timings.bt.vbackporch = 36;
        timings.bt.pixelclock = 148_500_000;

        assert_eq!(extract_dv_timings(&timings).unwrap(), (1920, 1080, 60));

        // 59.94 Hz rounds cleanly to 60 fps instead of truncating to 59.
        timings.bt.pixelclock = 148_351_648;
        assert_eq!(extract_dv_timings(&timings).unwrap(), (1920, 1080, 60));

        // Zero resolution maps to NoSignal.
        timings.bt.width = 0;
        assert!(matches!(
            extract_dv_timings(&timings),
            Err(HardwareError::NoSignal)
        ));
    }

    #[test]
    fn nv12_to_rgb_and_png_roundtrip_structure_and_crcs() {
        let width: u16 = 4;
        let height: u16 = 4;
        // Neutral white limited-range Y=235, U=128, V=128 -> RGB ~(255, 255, 255)
        let mut nv12 = vec![0u8; 4 * 4 * 3 / 2];
        nv12[..16].fill(235);
        nv12[16..].fill(128);

        let rgb =
            nv12_to_rgb(&nv12, width, height, ColorSpaceInfo::BT601_LIMITED).expect("nv12 to rgb");
        assert_eq!(rgb.len(), 4 * 4 * 3);
        assert!(rgb.iter().all(|&c| c >= 254));

        let png =
            nv12_to_png(&nv12, width, height, ColorSpaceInfo::BT601_LIMITED).expect("nv12 to png");
        assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");

        // Parse every PNG chunk and verify CRC-32 + IHDR/IDAT/IEND framing.
        let mut pos = 8usize;
        let mut chunk_types = Vec::new();
        let mut idat_bytes = Vec::new();
        while pos < png.len() {
            let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
            let ctype: [u8; 4] = png[pos + 4..pos + 8].try_into().unwrap();
            let payload = &png[pos + 8..pos + 8 + len];
            let crc_stored =
                u32::from_be_bytes(png[pos + 8 + len..pos + 12 + len].try_into().unwrap());
            let crc_calc = crc32_ieee(&png[pos + 4..pos + 8 + len]);
            assert_eq!(crc_stored, crc_calc, "CRC mismatch in chunk {:?}", ctype);
            if ctype == *b"IHDR" {
                assert_eq!(u32::from_be_bytes(payload[0..4].try_into().unwrap()), 4);
                assert_eq!(u32::from_be_bytes(payload[4..8].try_into().unwrap()), 4);
                assert_eq!(payload[8], 8);
                assert_eq!(payload[9], 2);
            } else if ctype == *b"IDAT" {
                idat_bytes.extend_from_slice(payload);
            }
            chunk_types.push(ctype);
            pos += 12 + len;
        }
        assert_eq!(chunk_types, vec![*b"IHDR", *b"IDAT", *b"IEND"]);

        // Verify zlib header check-bits and stored DEFLATE block + Adler-32.
        assert_eq!(idat_bytes[0], 0x78);
        assert_eq!(idat_bytes[1], 0x01);
        assert_eq!(
            (u16::from(idat_bytes[0]) * 256 + u16::from(idat_bytes[1])) % 31,
            0
        );
        assert_eq!(idat_bytes[2], 0x01); // BFINAL=1, BTYPE=00
        let raw_len = u16::from_le_bytes(idat_bytes[3..5].try_into().unwrap()) as usize;
        assert_eq!(raw_len, 4 * (4 * 3 + 1));
        let scanlines = &idat_bytes[7..7 + raw_len];
        let stored_adler =
            u32::from_be_bytes(idat_bytes[7 + raw_len..11 + raw_len].try_into().unwrap());
        assert_eq!(stored_adler, adler32(scanlines));
        assert_eq!(scanlines[0], 0); // row 0 filter None
        assert_eq!(&scanlines[1..1 + 12], &rgb[0..12]);
    }

    #[test]
    fn compact_nv12m_strips_independent_strides_and_rejects_short_planes() {
        let y = [
            1, 2, 3, 4, 0, 0, 5, 6, 7, 8, 0, 0, 9, 10, 11, 12, 0, 0, 13, 14, 15, 16, 0, 0,
        ];
        let uv = [17, 18, 19, 20, 0, 0, 0, 0, 21, 22, 23, 24, 0, 0, 0, 0];
        let packed = compact_nv12(&y, Some(&uv), 4, 4, [6, 8]).unwrap();
        assert_eq!(packed, (1..=24).collect::<Vec<u8>>());
        assert!(compact_nv12(&y[..20], Some(&uv), 4, 4, [6, 8]).is_err());
        assert!(compact_nv12(&y, Some(&uv[..10]), 4, 4, [6, 8]).is_err());
        assert!(compact_nv12(&y, Some(&uv), 4, 4, [6, 2]).is_err());
    }

    #[test]
    fn compact_nv12_strips_row_padding() {
        let width: u16 = 4;
        let height: u16 = 4;
        let stride = 8usize;
        let mut raw = vec![0xEEu8; stride * 4 * 3 / 2];
        for r in 0..4 {
            raw[r * stride..r * stride + 4].fill(0x10 + r as u8);
        }
        for r in 0..2 {
            raw[stride * 4 + r * stride..stride * 4 + r * stride + 4].fill(0x80 + r as u8);
        }
        let packed = compact_nv12(&raw, None, width, height, [stride, 0]).expect("compact nv12");
        assert_eq!(packed.len(), 4 * 4 * 3 / 2);
        assert_eq!(&packed[0..4], &[0x10; 4]);
        assert_eq!(&packed[12..16], &[0x13; 4]);
        assert_eq!(&packed[16..20], &[0x80; 4]);
        assert_eq!(&packed[20..24], &[0x81; 4]);
    }

    #[test]
    fn software_ipcm_encoder_emits_annex_b_sps_pps_idr_for_non_16_aligned_nv12() {
        let mut enc = SoftwareIpcmEncoder::default();
        let nv12 = vec![128u8; 32 * 24 * 3 / 2];
        let frame = enc
            .encode_nv12(&nv12, 32, 24, 12_345, true)
            .expect("ipcm encode");
        assert!(frame.is_keyframe());
        assert_eq!((frame.width, frame.height), (32, 24));
        assert_eq!(&frame.payload[0..5], &[0x00, 0x00, 0x00, 0x01, 0x67]);
        assert!(
            frame
                .payload
                .windows(5)
                .any(|w| w == [0x00, 0x00, 0x00, 0x01, 0x68])
        );
        assert!(
            frame
                .payload
                .windows(5)
                .any(|w| w == [0x00, 0x00, 0x00, 0x01, 0x65])
        );
    }

    #[test]
    fn refresh_change_keeps_source_rate_separate_from_output_cap() {
        let mut st = V4l2State {
            max_fps: 30,
            ..Default::default()
        };
        st.apply_probe(Ok((1920, 1080, 60)));
        st.idr_requested = false;
        st.bitrate_kbps = 4000;
        assert!(matches!(
            st.apply_probe(Ok((1920, 1080, 50))),
            Some(CaptureEvent::ModeChanged { fps: 30, .. })
        ));
        assert_eq!(st.fps, 50);
        assert_eq!(st.to_status().bitrate_kbps, 0);
        assert!(st.idr_requested);
        assert_eq!(st.apply_probe(Ok((1920, 1080, 50))), None);
    }

    #[test]
    fn v4l2_state_emits_lock_mode_change_and_loss_events() {
        let mut st = V4l2State::default();
        assert_eq!(st.apply_probe(Err(HardwareError::NoSignal)), None);

        assert_eq!(
            st.apply_probe(Ok((1920, 1080, 60))),
            Some(CaptureEvent::SignalLocked {
                width: 1920,
                height: 1080,
                fps: 60,
            })
        );
        assert_eq!(st.apply_probe(Ok((1920, 1080, 60))), None);

        assert_eq!(
            st.apply_probe(Ok((1280, 720, 60))),
            Some(CaptureEvent::ModeChanged {
                prev_width: 1920,
                prev_height: 1080,
                width: 1280,
                height: 720,
                fps: 60,
            })
        );

        assert_eq!(
            st.apply_probe(Err(HardwareError::NoSignal)),
            Some(CaptureEvent::SignalLost)
        );
        assert_eq!(st.apply_probe(Err(HardwareError::NoSignal)), None);
    }

    #[test]
    fn software_ipcm_encoder_downscales_1080p_and_all_zero_1280x768_below_video_ring_limit() {
        let mut enc = SoftwareIpcmEncoder::default();
        let nv12 = vec![128u8; 1920 * 1080 * 3 / 2];
        let frame = enc
            .encode_nv12(&nv12, 1920, 1080, 42_000, true)
            .expect("ipcm encode 1080p");
        assert!(frame.is_keyframe());
        assert_eq!((frame.width, frame.height), (960, 540));
        assert!(
            frame.payload.len() < crate::transport::video_ws::VIDEO_RING_MAX_BYTES,
            "software fallback 1080p frame {} must fit within 2 MiB video ring",
            frame.payload.len()
        );
        assert_eq!(&frame.payload[0..5], &[0x00, 0x00, 0x00, 0x01, 0x67]);

        // Worst-case Annex-B EPB expansion (all-zero buffer) at 1280x768 must also stay under 2 MiB.
        let zeros = vec![0u8; 1280 * 768 * 3 / 2];
        let zframe = enc
            .encode_nv12(&zeros, 1280, 768, 84_000, true)
            .expect("ipcm encode all-zero 1280x768");
        assert!(
            zframe.payload.len() < crate::transport::video_ws::VIDEO_RING_MAX_BYTES,
            "all-zero 1280x768 frame {} must fit within 2 MiB video ring",
            zframe.payload.len()
        );
    }

    #[test]
    fn query_dv_timings_never_falls_back_on_signal_loss_errnos() {
        assert!(!should_fallback_to_get_dv_timings(libc::ENOLINK));
        assert!(!should_fallback_to_get_dv_timings(libc::ENOLCK));
        assert!(!should_fallback_to_get_dv_timings(libc::ERANGE));
        assert!(!should_fallback_to_get_dv_timings(libc::EIO));
        assert!(should_fallback_to_get_dv_timings(libc::ENOTTY));
        assert!(should_fallback_to_get_dv_timings(libc::EOPNOTSUPP));
        assert!(should_fallback_to_get_dv_timings(libc::EINVAL));
    }

    #[test]
    fn snapshot_cache_wakes_during_active_stream_without_deadlocking_device_lock() {
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };
        use std::time::{Duration, Instant};

        let cache = Arc::new(SnapshotCache::new());
        let device_lock = Arc::new(Mutex::new(()));
        let signal = Arc::new(AtomicBool::new(true));
        let (locked_tx, locked_rx) = mpsc::channel();
        let (publish_tx, publish_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();

        // Hold `device_lock` to simulate an active streaming session and publish a frame
        // after the snapshot thread starts waiting, keeping `device_lock` held until completion.
        let c_bg = Arc::clone(&cache);
        let l_bg = Arc::clone(&device_lock);
        let streamer = std::thread::spawn(move || {
            let _guard = l_bg.lock().unwrap();
            locked_tx.send(()).unwrap();
            publish_rx.recv().unwrap();
            c_bg.store(
                4,
                4,
                ColorSpaceInfo::BT709_LIMITED,
                vec![200u8; 4 * 4 * 3 / 2],
                Instant::now(),
            );
            done_rx.recv().unwrap();
        });

        locked_rx.recv().unwrap();
        let c_wait = Arc::clone(&cache);
        let l_wait = Arc::clone(&device_lock);
        let s_wait = Arc::clone(&signal);
        let waiter = std::thread::spawn(move || {
            c_wait.acquire_or_wait(
                &l_wait,
                Duration::from_secs(2),
                Duration::from_secs(2),
                || s_wait.load(Ordering::Acquire),
                || panic!("idle capture must not run while streaming holds device_lock"),
            )
        });

        publish_tx.send(()).unwrap();
        let (nv12, w, h, color) = waiter
            .join()
            .unwrap()
            .expect("snapshot should wake on cached frame");
        assert_eq!((w, h), (4, 4));
        assert_eq!(color, ColorSpaceInfo::BT709_LIMITED);
        assert_eq!(nv12.len(), 24);
        done_tx.send(()).unwrap();
        streamer.join().unwrap();

        // Also verify immediate NoSignal wake when signal drops while streaming holds lock.
        let cache2 = Arc::new(SnapshotCache::new());
        let lock2 = Arc::new(Mutex::new(()));
        let sig2 = Arc::new(AtomicBool::new(true));
        let (locked2_tx, locked2_rx) = mpsc::channel();
        let (drop_tx, drop_rx) = mpsc::channel();
        let (done2_tx, done2_rx) = mpsc::channel();
        let c2 = Arc::clone(&cache2);
        let l2 = Arc::clone(&lock2);
        let s2 = Arc::clone(&sig2);
        let streamer2 = std::thread::spawn(move || {
            let _guard = l2.lock().unwrap();
            locked2_tx.send(()).unwrap();
            drop_rx.recv().unwrap();
            s2.store(false, Ordering::Release);
            c2.clear_and_notify();
            done2_rx.recv().unwrap();
        });
        locked2_rx.recv().unwrap();
        let c2_wait = Arc::clone(&cache2);
        let l2_wait = Arc::clone(&lock2);
        let s2_wait = Arc::clone(&sig2);
        let waiter2 = std::thread::spawn(move || {
            c2_wait.acquire_or_wait(
                &l2_wait,
                Duration::from_secs(2),
                Duration::from_secs(2),
                || s2_wait.load(Ordering::Acquire),
                || panic!("idle capture must not run"),
            )
        });
        drop_tx.send(()).unwrap();
        let err = waiter2.join().unwrap().unwrap_err();
        assert!(matches!(err, HardwareError::NoSignal));
        done2_tx.send(()).unwrap();
        streamer2.join().unwrap();
    }

    #[test]
    fn edid_presets_have_valid_header_and_zero_checksum() {
        for mode in ["auto", "1080p60", "720p60", "1024x768"] {
            let block = build_edid_preset(mode).expect("valid preset");
            assert_eq!(
                &block[0..8],
                &[0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00]
            );
            let sum: u8 = block.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
            assert_eq!(sum, 0, "checksum failed for {mode}");
        }
        assert!(matches!(
            build_edid_preset("invalid"),
            Err(HardwareError::InvalidArgument(_))
        ));
    }

    #[test]
    fn nv12_to_rgb_distinguishes_bt601_vs_bt709_and_full_vs_limited_range() {
        // Pure green (0, 255, 0) encoded in limited-range BT.709: Y=173, U=42, V=26.
        let mut green_709 = vec![0u8; 2 * 2 * 3 / 2];
        green_709[..4].fill(173);
        green_709[4] = 42;
        green_709[5] = 26;

        let rgb_709 =
            nv12_to_rgb(&green_709, 2, 2, ColorSpaceInfo::BT709_LIMITED).expect("bt709 limited");
        let rgb_601 =
            nv12_to_rgb(&green_709, 2, 2, ColorSpaceInfo::BT601_LIMITED).expect("bt601 limited");

        // BT.709 decodes its own pure green cleanly (~0, 255, ~1), whereas BT.601 shifts R and B up.
        assert!(
            rgb_709[0] <= 2,
            "expected R near 0 for BT.709, got {}",
            rgb_709[0]
        );
        assert!(
            rgb_709[1] >= 253,
            "expected G near 255 for BT.709, got {}",
            rgb_709[1]
        );
        assert!(
            rgb_709[2] <= 2,
            "expected B near 0 for BT.709, got {}",
            rgb_709[2]
        );
        assert!(
            rgb_601[0] >= 18 && rgb_601[2] >= 7,
            "expected BT.601 coefficients to differ visibly from BT.709: {rgb_601:?}"
        );

        // Full vs limited range: Y=16, U=128, V=128 is pure black (0,0,0) in limited range
        // and dark gray (16,16,16) in full range.
        let mut dark = vec![0u8; 2 * 2 * 3 / 2];
        dark[..4].fill(16);
        dark[4] = 128;
        dark[5] = 128;

        let lim = nv12_to_rgb(&dark, 2, 2, ColorSpaceInfo::BT709_LIMITED).expect("limited");
        let full = nv12_to_rgb(&dark, 2, 2, ColorSpaceInfo::BT709_FULL).expect("full");
        assert_eq!(&lim[0..3], &[0, 0, 0]);
        assert_eq!(&full[0..3], &[16, 16, 16]);

        // Default V4L2 color info resolves HD (>= 720p) to BT.709 limited and SD to BT.601 limited.
        assert_eq!(
            ColorSpaceInfo::default().matrix(1920, 1080),
            YcbcrMatrix::Bt709
        );
        assert_eq!(
            ColorSpaceInfo::default().matrix(640, 480),
            YcbcrMatrix::Bt601
        );
        assert_eq!(
            ColorSpaceInfo::default().range(),
            QuantizationRange::Limited
        );
        assert_eq!(
            ColorSpaceInfo {
                ycbcr_enc: V4L2_YCBCR_ENC_DEFAULT,
                quantization: V4L2_QUANTIZATION_DEFAULT,
                colorspace: V4L2_COLORSPACE_JPEG,
            }
            .range(),
            QuantizationRange::Full
        );
    }
}

//! Pure-Rust clean-room H.264 Constrained Baseline Annex-B IDR (`I_PCM`) encoder
//! and PNG snapshot renderer for mock capture and WebCodecs E2E verification.
//!
//! Every emitted access unit contains a valid SPS, PPS, and IDR slice using
//! ITU-T H.264 `I_PCM` macroblocks (`mb_type = 25`), which decodes cleanly in
//! Chromium/WebKit WebCodecs `VideoDecoder`, FFmpeg, and hardware decoders with
//! zero external C encoder dependencies.

use bytes::Bytes;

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

/// Normalize a 4:2:0 video dimension to an even integer >= 2 so SPS frame cropping
/// (`crop_right / 2`, `crop_bottom / 2`) never truncates an odd pixel.
#[inline]
fn normalize_even_dim(dim: u16) -> u16 {
    (dim & !1).max(2)
}

fn encode_sps(width: u16, height: u16, out: &mut Vec<u8>) {
    let width = normalize_even_dim(width);
    let height = normalize_even_dim(height);
    let mb_w = (width as u32).div_ceil(16);
    let mb_h = (height as u32).div_ceil(16);
    let mut w = BitWriter::new(32);
    // profile_idc = 66 (Baseline)
    w.write_bits(66, 8);
    // constraint_set0_flag=1, constraint_set1_flag=1, rest 0
    w.write_bits(0b1100_0000, 8);
    // level_idc = 40 (4.0)
    w.write_bits(40, 8);
    // seq_parameter_set_id = 0
    w.write_ue(0);
    // log2_max_frame_num_minus4 = 0
    w.write_ue(0);
    // pic_order_cnt_type = 2 (no POC in slice header)
    w.write_ue(2);
    // max_num_ref_frames = 1
    w.write_ue(1);
    // gaps_in_frame_num_value_allowed_flag = 0
    w.write_bit(0);
    // pic_width_in_mbs_minus1
    w.write_ue(mb_w - 1);
    // pic_height_in_map_units_minus1
    w.write_ue(mb_h - 1);
    // frame_mbs_only_flag = 1
    w.write_bit(1);
    // direct_8x8_inference_flag = 1
    w.write_bit(1);
    // frame_cropping_flag
    let crop_right = (mb_w * 16) - width as u32;
    let crop_bottom = (mb_h * 16) - height as u32;
    debug_assert_eq!(crop_right % 2, 0);
    debug_assert_eq!(crop_bottom % 2, 0);
    if crop_right > 0 || crop_bottom > 0 {
        w.write_bit(1);
        w.write_ue(0);
        w.write_ue(crop_right / 2);
        w.write_ue(0);
        w.write_ue(crop_bottom / 2);
    } else {
        w.write_bit(0);
    }
    // vui_parameters_present_flag = 0
    w.write_bit(0);
    w.write_rbsp_trailing_bits();
    w.finish_nal(0x67, out);
}

fn encode_pps(out: &mut Vec<u8>) {
    let mut w = BitWriter::new(16);
    // pic_parameter_set_id = 0
    w.write_ue(0);
    // seq_parameter_set_id = 0
    w.write_ue(0);
    // entropy_coding_mode_flag = 0 (CAVLC)
    w.write_bit(0);
    // bottom_field_pic_order_in_frame_present_flag = 0
    w.write_bit(0);
    // num_slice_groups_minus1 = 0
    w.write_ue(0);
    // num_ref_idx_l0_default_active_minus1 = 0
    w.write_ue(0);
    // num_ref_idx_l1_default_active_minus1 = 0
    w.write_ue(0);
    // weighted_pred_flag = 0
    w.write_bit(0);
    // weighted_bipred_idc = 0
    w.write_bits(0, 2);
    // pic_init_qp_minus26 = 0
    w.write_se(0);
    // pic_init_qs_minus26 = 0
    w.write_se(0);
    // chroma_qp_index_offset = 0
    w.write_se(0);
    // deblocking_filter_control_present_flag = 1
    w.write_bit(1);
    // constrained_intra_pred_flag = 0
    w.write_bit(0);
    // redundant_pic_cnt_present_flag = 0
    w.write_bit(0);
    w.write_rbsp_trailing_bits();
    w.finish_nal(0x68, out);
}

/// Convert RGB to limited-range BT.601 YCbCr clamped to `16..=235` / `16..=240`
/// (which also avoids `0x00` bytes inside `I_PCM` macroblocks).
#[inline]
fn rgb_to_yuv(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let rf = r as f32;
    let gf = g as f32;
    let bf = b as f32;
    let y = (16.0 + 0.257 * rf + 0.504 * gf + 0.098 * bf)
        .round()
        .clamp(16.0, 235.0) as u8;
    let cb = (128.0 - 0.148 * rf - 0.291 * gf + 0.439 * bf)
        .round()
        .clamp(16.0, 240.0) as u8;
    let cr = (128.0 + 0.439 * rf - 0.368 * gf - 0.071 * bf)
        .round()
        .clamp(16.0, 240.0) as u8;
    (y, cb, cr)
}

/// Per-port distinct RGB palette so switching simulated inputs produces visually distinct frames.
pub fn mock_port_palette(port: u8) -> ([u8; 3], [u8; 3], [u8; 3]) {
    match port {
        1 => ([18, 28, 44], [64, 148, 228], [228, 236, 245]),
        2 => ([24, 34, 28], [88, 196, 134], [230, 242, 234]),
        3 => ([36, 26, 44], [166, 118, 230], [238, 232, 246]),
        4 => ([42, 30, 20], [236, 168, 76], [246, 238, 224]),
        5 => ([20, 38, 44], [76, 196, 212], [226, 244, 246]),
        6 => ([42, 24, 32], [226, 108, 142], [246, 230, 236]),
        7 => ([20, 24, 34], [122, 174, 246], [236, 240, 248]),
        _ => ([30, 32, 38], [160, 178, 204], [236, 238, 242]),
    }
}

/// Encode a synthetic test-card RGB buffer as a valid H.264 Annex-B IDR access unit
/// (SPS + PPS + `I_PCM` IDR slice).
pub fn encode_test_frame_h264(width: u16, height: u16, port: u8, frame_idx: u32) -> Bytes {
    let width = normalize_even_dim(width);
    let height = normalize_even_dim(height);
    let mb_w = (width as usize).div_ceil(16);
    let mb_h = (height as usize).div_ceil(16);
    let (bg, accent, fg) = mock_port_palette(port);
    let bg_yuv = rgb_to_yuv(bg[0], bg[1], bg[2]);
    let accent_yuv = rgb_to_yuv(accent[0], accent[1], accent[2]);
    let fg_yuv = rgb_to_yuv(fg[0], fg[1], fg[2]);
    let bar_yuv = rgb_to_yuv(
        accent[0].saturating_sub(25),
        accent[1].saturating_sub(25),
        accent[2].saturating_sub(25),
    );

    let mut out = Vec::with_capacity(mb_w * mb_h * 386 + 64);
    encode_sps(width, height, &mut out);
    encode_pps(&mut out);

    let mut w = BitWriter::new(mb_w * mb_h * 386 + 32);
    // first_mb_in_slice = 0
    w.write_ue(0);
    // slice_type = 7 (I slice, all slices I)
    w.write_ue(7);
    // pic_parameter_set_id = 0
    w.write_ue(0);
    // frame_num = 0 (4 bits because log2_max_frame_num_minus4 = 0)
    w.write_bits(0, 4);
    // idr_pic_id
    w.write_ue(frame_idx % 65535);
    // dec_ref_pic_marking: no_output_of_prior_pics_flag=0, long_term_reference_flag=0
    w.write_bit(0);
    w.write_bit(0);
    // slice_qp_delta = 0
    w.write_se(0);
    // disable_deblocking_filter_idc = 1 (disabled)
    w.write_ue(1);

    // Moving indicator column so live streaming produces visible motion across frames
    let ticker_col = ((frame_idx as usize) / 4) % mb_w.max(1);
    let port_blocks = (port as usize).clamp(1, 8);

    let mut y_block = [0u8; 256];
    let mut cb_block = [0u8; 64];
    let mut cr_block = [0u8; 64];

    for mby in 0..mb_h {
        for mbx in 0..mb_w {
            let yuv = if mby == 0 || mby + 1 == mb_h || mbx == 0 || mbx + 1 == mb_w {
                accent_yuv
            } else if (mby == 2 && mbx >= 2 && mbx < 2 + port_blocks)
                || (mby == mb_h.saturating_sub(3) && mbx == ticker_col)
            {
                fg_yuv
            } else if mby == 4 {
                bar_yuv
            } else {
                bg_yuv
            };

            // I_PCM macroblock type in I-slice is 25
            w.write_ue(25);
            w.align_zero();
            y_block.fill(yuv.0);
            cb_block.fill(yuv.1);
            cr_block.fill(yuv.2);
            w.write_bytes_aligned(&y_block);
            w.write_bytes_aligned(&cb_block);
            w.write_bytes_aligned(&cr_block);
        }
    }

    w.write_rbsp_trailing_bits();
    w.finish_nal(0x65, &mut out);
    Bytes::from(out)
}

/// Render a matching PNG snapshot for `GET /api/snapshot` in mock mode.
pub fn encode_test_snapshot_png(
    width: u16,
    height: u16,
    port: u8,
    frame_idx: u32,
) -> Result<Bytes, String> {
    let width = normalize_even_dim(width);
    let height = normalize_even_dim(height);
    let w = width as usize;
    let h = height as usize;
    let mb_w = w.div_ceil(16);
    let mb_h = h.div_ceil(16);
    let (bg, accent, fg) = mock_port_palette(port);
    let bar = [
        accent[0].saturating_sub(25),
        accent[1].saturating_sub(25),
        accent[2].saturating_sub(25),
    ];
    let ticker_col = ((frame_idx as usize) / 4) % mb_w.max(1);
    let port_blocks = (port as usize).clamp(1, 8);

    let mut rgb = vec![0u8; w * h * 3];
    for y in 0..h {
        let mby = y / 16;
        for x in 0..w {
            let mbx = x / 16;
            let color = if mby == 0 || mby + 1 == mb_h || mbx == 0 || mbx + 1 == mb_w {
                accent
            } else if (mby == 2 && mbx >= 2 && mbx < 2 + port_blocks)
                || (mby == mb_h.saturating_sub(3) && mbx == ticker_col)
            {
                fg
            } else if mby == 4 {
                bar
            } else {
                bg
            };
            let idx = (y * w + x) * 3;
            rgb[idx] = color[0];
            rgb[idx + 1] = color[1];
            rgb[idx + 2] = color[2];
        }
    }

    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width as u32, height as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(&rgb).map_err(|e| e.to_string())?;
    }
    Ok(Bytes::from(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_annex_b_sps_pps_idr() {
        let au = encode_test_frame_h264(320, 180, 7, 1);
        // Starts with SPS Annex-B start code + NAL header 0x67
        assert_eq!(&au[0..5], &[0x00, 0x00, 0x00, 0x01, 0x67]);
        // Contains PPS (0x68) and IDR (0x65) start codes
        assert!(au.windows(5).any(|w| w == [0x00, 0x00, 0x00, 0x01, 0x68]));
        assert!(au.windows(5).any(|w| w == [0x00, 0x00, 0x00, 0x01, 0x65]));
    }

    #[test]
    fn generates_valid_png_snapshot() {
        let data = encode_test_snapshot_png(320, 180, 3, 2).expect("png encode");
        assert_eq!(&data[0..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn normalizes_odd_and_tiny_dimensions_to_even_minimum_two() {
        assert_eq!(normalize_even_dim(0), 2);
        assert_eq!(normalize_even_dim(1), 2);
        assert_eq!(normalize_even_dim(2), 2);
        assert_eq!(normalize_even_dim(3), 2);
        assert_eq!(normalize_even_dim(321), 320);
        assert_eq!(normalize_even_dim(181), 180);

        // Odd dimensions must produce the exact same SPS/PPS/IDR bitstream as their normalized even dimensions.
        assert_eq!(
            encode_test_frame_h264(321, 181, 2, 5),
            encode_test_frame_h264(320, 180, 2, 5)
        );
        assert_eq!(
            encode_test_frame_h264(0, 1, 1, 0),
            encode_test_frame_h264(2, 2, 1, 0)
        );

        let mut sps_odd = Vec::new();
        let mut sps_even = Vec::new();
        encode_sps(17, 19, &mut sps_odd);
        encode_sps(16, 18, &mut sps_even);
        assert_eq!(sps_odd, sps_even);
        assert_eq!(&sps_odd[0..5], &[0x00, 0x00, 0x00, 0x01, 0x67]);
    }

    #[test]
    fn optional_ffmpeg_decodes_mock_h264_bitstreams() {
        if std::env::var_os("KVMKIT_VERIFY_FFMPEG").is_none() {
            return;
        }
        for (w, h, port) in [(640, 360, 1), (640, 480, 2), (960, 540, 3)] {
            let mut stream = Vec::new();
            for frame_idx in 0..3 {
                stream.extend_from_slice(&encode_test_frame_h264(w, h, port, frame_idx));
            }
            let mut child = std::process::Command::new("ffmpeg")
                .args([
                    "-hide_banner",
                    "-v",
                    "error",
                    "-f",
                    "h264",
                    "-i",
                    "pipe:0",
                    "-f",
                    "null",
                    "-",
                ])
                .stdin(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("spawn ffmpeg");
            use std::io::Write;
            child.stdin.take().unwrap().write_all(&stream).unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(
                out.status.success() && out.stderr.is_empty(),
                "ffmpeg failed for {w}x{h}: status={:?}, stderr={}",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}

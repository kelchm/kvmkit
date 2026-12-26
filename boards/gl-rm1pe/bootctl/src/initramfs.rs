//! Only the single newc archive produced by os/initramfs/mk-initramfs.nix.
use std::io::Read;

use anyhow::{Context, Result, ensure};
use ruzstd::decoding::StreamingDecoder;

const LIMIT: usize = 32 * 1024 * 1024;

pub fn root_hash(image: &[u8]) -> Result<String> {
    if !image.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        return newc(image);
    }
    let mut stream = StreamingDecoder::new_with_max_window_size(image, LIMIT as u64)?;
    let mut archive = Vec::new();
    stream
        .by_ref()
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut archive)?;
    ensure!(archive.len() <= LIMIT, "initramfs exceeds 32 MiB");
    ensure!(
        stream.get_ref().is_empty(),
        "trailing data after zstd frame"
    );
    if let Some(expected) = stream.decoder.get_checksum_from_data() {
        ensure!(
            stream.decoder.get_calculated_checksum() == Some(expected),
            "bad zstd checksum"
        );
    }
    newc(&archive)
}

fn number(field: &[u8]) -> Result<usize> {
    ensure!(
        field.iter().all(u8::is_ascii_hexdigit),
        "invalid newc number"
    );
    Ok(usize::from_str_radix(std::str::from_utf8(field)?, 16)?)
}

fn padded<'a>(input: &mut &'a [u8], size: usize) -> Result<&'a [u8]> {
    let len = size
        .checked_next_multiple_of(4)
        .context("newc size overflow")?;
    let (entry, rest) = input
        .split_at_checked(len)
        .context("truncated newc entry")?;
    *input = rest;
    Ok(&entry[..size])
}

fn newc(mut archive: &[u8]) -> Result<String> {
    let mut hash = None;
    loop {
        let h = archive
            .get(..110)
            .context("missing newc header or trailer")?;
        ensure!(&h[..6] == b"070701", "invalid newc magic");
        let name_end = 110usize
            .checked_add(number(&h[94..102])?)
            .context("newc name overflow")?;
        let name = padded(&mut archive, name_end)?[110..]
            .strip_suffix(&[0])
            .context("unterminated newc name")?;
        ensure!(!name.contains(&0), "invalid newc name");
        let data = padded(&mut archive, number(&h[54..62])?)?;
        if name == b"TRAILER!!!" {
            ensure!(
                data.is_empty() && archive.iter().all(|&b| b == 0),
                "invalid newc trailer"
            );
            return hash.context("missing slot.env");
        }
        if matches!(name, b"slot.env" | b"./slot.env") {
            ensure!(hash.is_none(), "duplicate slot.env");
            ensure!(
                number(&h[14..22])? & 0o170000 == 0o100000,
                "slot.env is not a regular file"
            );
            let mut values = std::str::from_utf8(data)?
                .lines()
                .filter_map(|line| line.strip_prefix("ROOT_HASH="));
            let value = values.next().context("missing ROOT_HASH")?;
            ensure!(values.next().is_none(), "duplicate ROOT_HASH");
            validate_hash(value)?;
            hash = Some(value.to_owned());
        }
    }
}

pub fn validate_hash(value: &str) -> Result<()> {
    ensure!(
        value.len() == 64
            && value
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "expected 64 lowercase hex digits in root hash"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_large_zstd_window_before_decompression() {
        // Single-segment frame. Its 4-byte content size is also the window.
        let mut frame = vec![0x28, 0xb5, 0x2f, 0xfd, 0xa0];
        frame.extend((LIMIT as u32 + 1).to_le_bytes());
        let error = root_hash(&frame).unwrap_err();
        assert!(matches!(
            error.downcast_ref::<ruzstd::decoding::errors::FrameDecoderError>(),
            Some(ruzstd::decoding::errors::FrameDecoderError::WindowSizeTooBig { .. })
        ));
    }

    #[test]
    fn rejects_out_of_bounds_newc_sizes() {
        let mut input = [b'0'; 110];
        input[..6].copy_from_slice(b"070701");
        input[94..102].copy_from_slice(b"ffffffff");
        assert!(root_hash(&input).is_err());
        input[94..102].copy_from_slice(b"00000000");
        assert!(root_hash(&input).is_err());
    }
}

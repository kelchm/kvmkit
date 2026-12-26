//! Only the single newc archive produced by os/initramfs/mk-initramfs.nix.
use std::io::Read;

use anyhow::{Context, Result, ensure};
use ruzstd::decoding::StreamingDecoder;

pub const SLOT_BYTES: u64 = 512 * 1024 * 1024;
const LIMIT: usize = 32 * 1024 * 1024;

#[derive(Debug)]
pub struct Slot {
    pub root_hash: String,
    pub boot_fingerprint: String,
    pub hash_offset: u64,
    pub total_bytes: u64,
    pub init_script: Vec<u8>,
    pub salt: [u8; 32],
}

pub fn parse(image: &[u8]) -> Result<Slot> {
    if !image.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        return newc(image);
    }
    let mut stream = StreamingDecoder::new_with_max_window_size(image, LIMIT as u64)?;
    let mut archive = Vec::new();
    stream
        .by_ref()
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut archive)?;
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

fn newc(mut archive: &[u8]) -> Result<Slot> {
    ensure!(archive.len() <= LIMIT, "initramfs exceeds 32 MiB");
    let mut init = None;
    let mut env = None;
    let mut salt = None;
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
            break;
        }
        // Linux resolves absolute paths and repeated ./ components from the archive root.
        let mut name = name;
        while let Some(rest) = name.strip_prefix(b"/").or_else(|| name.strip_prefix(b"./")) {
            name = rest;
        }
        let entry = match name {
            b"init" => &mut init,
            b"slot.env" => &mut env,
            b"salt.bin" => &mut salt,
            _ => continue,
        };
        let path = std::str::from_utf8(name)?;
        ensure!(
            number(&h[14..22])? & 0o170000 == 0o100000,
            "expected regular file /{path}"
        );
        ensure!(
            number(&h[38..46])? == 1,
            "hardlinked /{path} is not supported"
        );
        ensure!(entry.replace(data).is_none(), "duplicate {path}");
    }
    let env = std::str::from_utf8(env.context("missing slot.env")?)?;
    let field = |key: &str| -> Result<&str> {
        let mut values = env.lines().filter_map(|line| {
            let (name, value) = line.split_once('=')?;
            (name == key).then_some(value)
        });
        let value = values.next().with_context(|| format!("missing {key}"))?;
        ensure!(values.next().is_none(), "duplicate {key}");
        Ok(value)
    };
    let root_hash = field("ROOT_HASH")?;
    validate_hash(root_hash).context("invalid ROOT_HASH")?;
    let boot_fingerprint = field("BOOT_FINGERPRINT")?;
    validate_hash(boot_fingerprint).context("invalid BOOT_FINGERPRINT")?;
    let data_blocks: u64 = field("DATA_BLOCKS")?
        .parse()
        .context("invalid DATA_BLOCKS")?;
    let hash_offset = field("HASH_OFFSET")?
        .parse()
        .context("invalid HASH_OFFSET")?;
    ensure!(
        data_blocks > 0 && data_blocks.checked_mul(4096) == Some(hash_offset),
        "inconsistent DATA_BLOCKS and HASH_OFFSET"
    );
    let total_bytes: u64 = field("TOTAL_BYTES")?
        .parse()
        .context("invalid TOTAL_BYTES")?;
    ensure!(
        total_bytes <= SLOT_BYTES
            && total_bytes.is_multiple_of(4096)
            && hash_offset
                .checked_add(8192)
                .is_some_and(|min| min <= total_bytes),
        "invalid TOTAL_BYTES for HASH_OFFSET"
    );
    Ok(Slot {
        total_bytes,
        init_script: init.context("missing init")?.to_vec(),
        root_hash: root_hash.to_owned(),
        boot_fingerprint: boot_fingerprint.to_owned(),
        hash_offset,
        salt: salt
            .context("missing salt.bin")?
            .try_into()
            .context("expected 32 bytes in salt.bin")?,
    })
}

pub fn validate_hash(value: &str) -> Result<()> {
    ensure!(
        value.len() == 64
            && value
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "expected 64 lowercase hex digits"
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
        let error = parse(&frame).unwrap_err();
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
        assert!(parse(&input).is_err());
        input[94..102].copy_from_slice(b"00000000");
        assert!(parse(&input).is_err());
    }

    #[test]
    fn rejects_hardlinked_required_entries() {
        fn entry(name: &str, nlink: u32, data: &[u8]) -> Vec<u8> {
            let namesize = name.len() + 1;
            let mut out = format!(
                "070701{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}",
                1u32,
                0o100644u32,
                0u32,
                0u32,
                nlink,
                0u32,
                data.len(),
                0u32,
                0u32,
                0u32,
                0u32,
                namesize,
                0u32,
            )
            .into_bytes();
            out.extend_from_slice(name.as_bytes());
            out.push(0);
            while !out.len().is_multiple_of(4) {
                out.push(0);
            }
            out.extend_from_slice(data);
            while !out.len().is_multiple_of(4) {
                out.push(0);
            }
            out
        }

        let hash = "a".repeat(64);
        let env = format!(
            "ROOT_HASH={hash}\nBOOT_FINGERPRINT={hash}\nDATA_BLOCKS=2\nHASH_OFFSET=8192\nTOTAL_BYTES=16384\n"
        );
        let mut archive = Vec::new();
        archive.extend(entry("init", 2, b""));
        archive.extend(entry("slot.env", 1, env.as_bytes()));
        archive.extend(entry("salt.bin", 1, &[0x11; 32]));
        archive.extend(entry("TRAILER!!!", 1, b""));
        let err = parse(&archive).unwrap_err();
        assert!(err.to_string().contains("hardlinked"), "unexpected: {err}");
    }
}

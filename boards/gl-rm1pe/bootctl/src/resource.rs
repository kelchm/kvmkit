//! Rockchip RSCE version 0. Offsets follow the on-disk layout described by
//! rockchip-linux/u-boot next-dev, arch/arm/mach-rockchip/resource_img.c.

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};

const BLOCK: usize = 512;

fn le32(bytes: &[u8; BLOCK], offset: usize) -> usize {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize
}

pub fn kernel_dtb(image: &[u8]) -> Result<&[u8]> {
    let (header, rest) = image
        .split_first_chunk::<BLOCK>()
        .context("short RSCE header")?;
    ensure!(&header[..4] == b"RSCE", "invalid RSCE magic");
    ensure!(header[4..8] == [0; 4], "unsupported RSCE version");
    ensure!(header[8..11] == [1, 1, 1], "unsupported RSCE block layout");
    // Byte 11 pads the count to a 32-bit boundary.
    let count = le32(header, 12);
    ensure!(count <= rest.len() / BLOCK, "truncated RSCE table");
    let mut dtb = None;
    for entry in rest.as_chunks::<BLOCK>().0.iter().take(count) {
        ensure!(&entry[..4] == b"ENTR", "invalid RSCE entry");
        let name = entry[4..224].split(|&b| b == 0).next().unwrap();
        ensure!(
            name.len() < 220 && le32(entry, 256) == 32,
            "invalid RSCE name or hash length"
        );
        let block = le32(entry, 260);
        let size = le32(entry, 264);
        ensure!(
            block > count && block <= image.len() / BLOCK,
            "invalid RSCE content offset"
        );
        let data = image[block * BLOCK..]
            .get(..size)
            .context("truncated RSCE content")?;
        ensure!(
            Sha256::digest(data)[..] == entry[224..256],
            "RSCE sha256 mismatch"
        );
        if name == b"rk-kernel.dtb" {
            ensure!(dtb.replace(data).is_none(), "duplicate rk-kernel.dtb");
        }
    }
    dtb.context("missing rk-kernel.dtb")
}

//! External FITs for the GL-RM1PE's 32 MiB boot and recovery partitions.

use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    os::unix::fs::{FileExt, FileTypeExt},
    path::Path,
};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::{initramfs, resource};

const BLOCK: u64 = 4096;
const HASHES_PER_BLOCK: u64 = BLOCK / 32;
type Block = [u8; BLOCK as usize];

const PARTITION_SIZE: u64 = 32 * 1024 * 1024;

#[derive(Serialize)]
pub struct VerifiedFit {
    header_size: usize,
    total_bytes: usize,
    images: Vec<String>,
    pub fit_sha256: String,
    pub verity_roothash: String,
    pub boot_fingerprint: String,
    dtb_matches_resource: bool,
    #[serde(skip)]
    hash_offset: u64,
    #[serde(skip)]
    pub rootfs_bytes: u64,
    #[serde(skip)]
    salt: [u8; 32],
    // Promote this exact snapshot, including any holes between payloads.
    #[serde(skip)]
    pub bytes: Vec<u8>,
}

// A raw partition and its dm-linear aliases can cache different pages.
// Flushing the writer alone does not invalidate the reader's cached view.
pub fn refresh_block_cache(file: &File) -> Result<()> {
    if !file.metadata()?.file_type().is_block_device() {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;

        // Linux UAPI <linux/fs.h>: BLKFLSBUF = _IO(0x12, 97).
        // SAFETY: the file owns this descriptor and BLKFLSBUF has no data argument.
        let rc = unsafe {
            libc::ioctl(
                file.as_raw_fd(),
                libc::_IO(0x12, 97),
                std::ptr::null_mut::<libc::c_void>(),
            )
        };
        if rc < 0 {
            return Err(std::io::Error::last_os_error()).context("refreshing block device cache");
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    bail!("block device verification requires Linux")
}

pub fn read(path: &Path) -> Result<VerifiedFit> {
    verify(read_bytes(&File::open(path)?)?)
        .with_context(|| format!("invalid FIT in {}", path.display()))
}

pub fn read_file(file: &File) -> Result<VerifiedFit> {
    verify(read_bytes(file)?)
}

// An unrecognized primary may be stock. An I/O failure must not be mistaken
// for stock and cause staging to skip protection of the committed rootfs.
pub fn primary(file: &File) -> Result<Option<VerifiedFit>> {
    Ok(verify(read_bytes(file)?).ok())
}

fn read_bytes(file: &File) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let metadata = file.metadata()?;
    ensure!(
        !metadata.is_file() || metadata.len() <= PARTITION_SIZE,
        "FIT exceeds 32 MiB"
    );
    file.take(PARTITION_SIZE).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn verify(mut bytes: Vec<u8>) -> Result<VerifiedFit> {
    let (root, header_size) = parse_header(&bytes)?;
    let images = &root
        .children
        .get("images")
        .context("missing /images")?
        .children;
    let mut payloads = BTreeMap::new();
    let mut total_bytes = header_size;
    for (&name, image) in images {
        let offset = image.offset(header_size)?;
        let size = image.number("data-size")?;
        ensure!(
            size > 0 && offset >= header_size && offset % 512 == 0,
            "invalid size or sector alignment for {name}"
        );
        let data = bytes
            .get(offset..)
            .and_then(|tail| tail.get(..size))
            .with_context(|| format!("truncated FIT image {name}"))?;
        image
            .verify_hashes(data)
            .with_context(|| format!("invalid image {name}"))?;
        payloads.insert(name, data);
        total_bytes = total_bytes.max(offset + size);
    }

    let configs = root
        .children
        .get("configurations")
        .context("missing /configurations")?;
    let config = configs
        .children
        .get(configs.string("default")?)
        .context("missing default FIT configuration")?;
    let payload = |role| -> Result<&[u8]> {
        let name = config.string(role)?;
        let image = images
            .get(name)
            .with_context(|| format!("missing {role} image"))?;
        ensure!(
            image.string("compression")? == "none",
            "unsupported FIT compression for {role}"
        );
        Ok(payloads[name])
    };
    let kernel = payload("kernel")?;
    let fdt = payload("fdt")?;
    ensure!(
        resource::kernel_dtb(payload("multi")?)? == fdt,
        "rk-kernel.dtb differs from FIT fdt"
    );
    let slot = initramfs::parse(payload("ramdisk")?)?;
    let fingerprint = Sha256::new()
        .chain_update(kernel)
        .chain_update(fdt)
        .chain_update(&slot.init_script)
        .chain_update(slot.root_hash.as_bytes())
        .finalize();
    ensure!(
        format!("{fingerprint:x}") == slot.boot_fingerprint,
        "BOOT_FINGERPRINT mismatch"
    );
    let images = images.keys().map(|s| (*s).to_owned()).collect();
    bytes.truncate(total_bytes);
    Ok(VerifiedFit {
        header_size,
        total_bytes,
        images,
        fit_sha256: format!("{:x}", Sha256::digest(&bytes)),
        verity_roothash: slot.root_hash,
        rootfs_bytes: slot.total_bytes,
        boot_fingerprint: slot.boot_fingerprint,
        hash_offset: slot.hash_offset,
        salt: slot.salt,
        dtb_matches_resource: true,
        bytes,
    })
}

impl VerifiedFit {
    fn salted_hash(&self, block: &Block) -> sha2::digest::Output<Sha256> {
        Sha256::new()
            .chain_update(self.salt)
            .chain_update(block)
            .finalize()
    }

    // Match the initramfs probe. Short mock partitions may not contain both halves.
    pub fn matches_slot(&self, file: &File, offset: u64) -> Result<bool> {
        let meta = file.metadata()?;
        let sb = offset + self.hash_offset;
        if meta.is_file() && meta.len() < sb + 2 * BLOCK {
            return Ok(false);
        }
        let mut block = [0; BLOCK as usize];
        file.read_exact_at(&mut block, sb)?;
        if &block[..8] != b"verity\0\0" {
            return Ok(false);
        }
        file.read_exact_at(&mut block, sb + BLOCK)?;
        Ok(self.matches_root(&block))
    }

    fn matches_root(&self, block: &Block) -> bool {
        let hash = self.salted_hash(block);
        format!("{hash:x}") == self.verity_roothash
    }

    fn check_superblock(&self, sb: &Block) -> Result<()> {
        ensure!(&sb[..8] == b"verity\0\0", "bad verity magic");
        ensure!(
            sb[8..12] == 1u32.to_le_bytes()
                && sb[12..16] == 1u32.to_le_bytes()
                && &sb[32..39] == b"sha256\0"
                && sb[64..68] == (BLOCK as u32).to_le_bytes()
                && sb[68..72] == (BLOCK as u32).to_le_bytes()
                && sb[72..80] == (self.hash_offset / BLOCK).to_le_bytes()
                && sb[80..82] == 32u16.to_le_bytes()
                && sb[88..120] == self.salt,
            "verity superblock does not match FIT"
        );
        Ok(())
    }

    pub fn verify_rootfs(&self, path: &Path) -> Result<()> {
        self.verified_rootfs(path).map(|_| ())
    }

    // Return the same open image and the digest of the extent to copy. Positioned
    // reads leave the source at byte zero for staging.
    pub fn verified_rootfs(&self, path: &Path) -> Result<(File, [u8; 32])> {
        let file = File::open(path)?;
        let meta = file.metadata()?;
        ensure!(
            meta.file_type().is_block_device()
                || (meta.is_file() && meta.len() == self.rootfs_bytes),
            "truncated or oversized rootfs image (expected TOTAL_BYTES, at most 512 MiB)"
        );
        let digest = self.verify_rootfs_at(&file, 0)?;
        Ok((file, digest))
    }

    pub fn verify_rootfs_at(&self, file: &File, base: u64) -> Result<[u8; 32]> {
        refresh_block_cache(file)?;
        let mut block = [0; BLOCK as usize];
        file.read_exact_at(&mut block, base + self.hash_offset)?;
        self.check_superblock(&block)?;

        // Format 1 stores the root first. Walk upwards from the data, placing
        // each successive level immediately before the previous one on disk.
        let mut count = self.hash_offset / BLOCK;
        let mut levels = vec![count.div_ceil(HASHES_PER_BLOCK)];
        while let Some(&n) = levels.last()
            && n > 1
        {
            levels.push(n.div_ceil(HASHES_PER_BLOCK));
        }
        let hash_blocks = levels.iter().sum::<u64>();
        ensure!(
            self.hash_offset + (1 + hash_blocks) * BLOCK == self.rootfs_bytes,
            "inconsistent verity tree extent"
        );
        let mut start = 0;
        let mut parent_start = self.rootfs_bytes;
        let mut digest = Sha256::new();
        for parents in levels {
            parent_start -= parents * BLOCK;
            for parent in 0..parents {
                // Unused slots in the last block of each level must be zero.
                let mut expected = [0; BLOCK as usize];
                let first = parent * HASHES_PER_BLOCK;
                for child in first..count.min(first + HASHES_PER_BLOCK) {
                    file.read_exact_at(&mut block, base + start + child * BLOCK)?;
                    if start == 0 {
                        digest.update(&block[..]);
                    }
                    let slot = ((child - first) * 32) as usize;
                    expected[slot..slot + 32].copy_from_slice(&self.salted_hash(&block));
                }
                file.read_exact_at(&mut block, base + parent_start + parent * BLOCK)?;
                ensure!(
                    block == expected,
                    "verity hash block does not match its children or padding"
                );
            }
            start = parent_start;
            count = parents;
        }
        ensure!(
            self.matches_root(&block),
            "rootfs does not match FIT ROOT_HASH"
        );
        // Append the much smaller superblock and tree in physical order.
        for pos in (self.hash_offset..self.rootfs_bytes).step_by(BLOCK as usize) {
            file.read_exact_at(&mut block, base + pos)?;
            digest.update(&block[..]);
        }
        Ok(digest.finalize().into())
    }
}

#[derive(Default)]
struct Node<'a> {
    props: BTreeMap<&'a str, &'a [u8]>,
    children: BTreeMap<&'a str, Node<'a>>,
}

impl Node<'_> {
    fn prop(&self, name: &str) -> Result<&[u8]> {
        self.props
            .get(name)
            .copied()
            .with_context(|| format!("missing FIT property {name}"))
    }

    fn string(&self, name: &str) -> Result<&str> {
        Ok(std::ffi::CStr::from_bytes_with_nul(self.prop(name)?)?.to_str()?)
    }

    fn number(&self, name: &str) -> Result<usize> {
        Ok(u32::from_be_bytes(self.prop(name)?.try_into()?) as usize)
    }

    fn offset(&self, header_size: usize) -> Result<usize> {
        ensure!(!self.props.contains_key("data"), "inline FIT data");
        match (
            self.props.contains_key("data-position"),
            self.props.contains_key("data-offset"),
        ) {
            (true, false) => self.number("data-position"),
            (false, true) => header_size
                .next_multiple_of(4)
                .checked_add(self.number("data-offset")?)
                .context("FIT offset overflow"),
            _ => bail!("expected one external FIT offset"),
        }
    }

    fn verify_hashes(&self, data: &[u8]) -> Result<()> {
        let digest = Sha256::digest(data);
        let mut found = false;
        for (name, hash) in &self.children {
            if name.starts_with("hash") {
                ensure!(hash.string("algo")? == "sha256", "expected sha256");
                ensure!(hash.prop("value")? == &digest[..], "sha256 mismatch");
                found = true;
            }
        }
        ensure!(found, "missing sha256 hash node");
        Ok(())
    }
}

fn word(input: &mut &[u8]) -> Result<usize> {
    let (value, rest) = input
        .split_first_chunk::<4>()
        .context("truncated FDT word")?;
    *input = rest;
    Ok(u32::from_be_bytes(*value) as usize)
}

fn string(bytes: &[u8]) -> Result<&str> {
    Ok(std::ffi::CStr::from_bytes_until_nul(bytes)?.to_str()?)
}

fn parse_header(bytes: &[u8]) -> Result<(Node<'_>, usize)> {
    let mut h = bytes;
    ensure!(word(&mut h)? == 0xd00dfeed, "bad FDT magic");
    let size = word(&mut h)?;
    ensure!(
        (40..4096).contains(&size),
        "FIT header must be under 4096 bytes"
    );
    let header = bytes.get(..size).context("truncated FIT header")?;
    let structure = word(&mut h)?;
    let strings = word(&mut h)?;
    let reserves = word(&mut h)?;
    ensure!(
        word(&mut h)? == 17 && word(&mut h)? <= 17,
        "unsupported FDT version"
    );
    word(&mut h)?; // boot CPU ID
    let strings_size = word(&mut h)?;
    let structure_size = word(&mut h)?;
    ensure!(
        reserves >= 40 && reserves % 8 == 0 && structure % 4 == 0,
        "invalid FDT block alignment"
    );
    let map = header
        .get(reserves..structure)
        .context("invalid FDT reserve map")?;
    ensure!(
        map.as_chunks::<16>().0.iter().any(|r| r == &[0; 16]),
        "missing FDT reserve terminator"
    );
    let mut tokens = header
        .get(structure..strings)
        .and_then(|s| s.get(..structure_size))
        .context("invalid FDT structure")?;
    let names = header
        .get(strings..)
        .and_then(|s| s.get(..strings_size))
        .context("invalid FDT strings")?;
    ensure!(token(&mut tokens)? == 1, "missing FDT root");
    let (name, root) = parse_node(&mut tokens, names, 0)?;
    ensure!(
        name.is_empty() && token(&mut tokens)? == 9 && tokens.is_empty(),
        "invalid FDT root or end"
    );
    Ok((root, size))
}

fn token(tokens: &mut &[u8]) -> Result<usize> {
    loop {
        let tag = word(tokens)?;
        if tag != 4 {
            // FDT_NOP
            return Ok(tag);
        }
    }
}

fn take<'a>(tokens: &mut &'a [u8], len: usize) -> Result<&'a [u8]> {
    let aligned = len
        .checked_next_multiple_of(4)
        .context("FDT length overflow")?;
    let (data, rest) = tokens
        .split_at_checked(aligned)
        .context("truncated FDT data")?;
    *tokens = rest;
    Ok(&data[..len])
}

fn parse_node<'a>(
    tokens: &mut &'a [u8],
    names: &'a [u8],
    depth: usize,
) -> Result<(&'a str, Node<'a>)> {
    ensure!(depth < 16, "excessive FIT nesting");
    let name = string(tokens)?;
    take(tokens, name.len() + 1)?;
    let mut node = Node::default();
    loop {
        match token(tokens)? {
            1 => {
                let (key, child) = parse_node(tokens, names, depth + 1)?;
                ensure!(
                    !key.is_empty() && node.children.insert(key, child).is_none(),
                    "empty or duplicate FDT node"
                );
            }
            2 => return Ok((name, node)),
            3 => {
                ensure!(node.children.is_empty(), "FDT property after child");
                let len = word(tokens)?;
                let offset = word(tokens)?;
                let key = string(names.get(offset..).context("invalid FDT name offset")?)?;
                ensure!(
                    node.props.insert(key, take(tokens, len)?).is_none(),
                    "duplicate FDT property"
                );
            }
            _ => bail!("invalid FDT token"),
        }
    }
}

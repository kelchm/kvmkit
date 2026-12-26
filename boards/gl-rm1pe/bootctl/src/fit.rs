//! External FITs for the GL-RM1PE's 32 MiB boot and recovery partitions.

use std::{collections::BTreeMap, fs::File, io::Read, os::unix::fs::FileExt, path::Path};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::{initramfs, resource};

const PARTITION_SIZE: u64 = 32 * 1024 * 1024;

#[derive(Serialize)]
pub struct VerifiedFit {
    header_size: usize,
    total_bytes: usize,
    images: Vec<String>,
    pub verity_roothash: String,
    pub boot_fingerprint: String,
    dtb_matches_resource: bool,
    #[serde(skip)]
    hash_offset: u64,
    #[serde(skip)]
    salt: [u8; 32],
    // Promote this exact snapshot, including any holes between payloads.
    #[serde(skip)]
    pub bytes: Vec<u8>,
}

pub fn read(path: &Path) -> Result<VerifiedFit> {
    let mut bytes = Vec::new();
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        !metadata.is_file() || metadata.len() <= PARTITION_SIZE,
        "FIT exceeds 32 MiB"
    );
    file.take(PARTITION_SIZE).read_to_end(&mut bytes)?;
    verify(bytes).with_context(|| format!("invalid FIT in {}", path.display()))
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
        verity_roothash: slot.root_hash,
        boot_fingerprint: slot.boot_fingerprint,
        hash_offset: slot.hash_offset,
        salt: slot.salt,
        dtb_matches_resource: true,
        bytes,
    })
}

impl VerifiedFit {
    pub fn verify_rootfs(&self, path: &Path) -> Result<()> {
        const BLOCK: u64 = 4096;
        let file = File::open(path)?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.len() <= 512 * 1024 * 1024,
            "expected rootfs image of at most 512 MiB"
        );
        ensure!(
            self.hash_offset
                .checked_add(2 * BLOCK)
                .is_some_and(|end| end <= meta.len()),
            "truncated rootfs image"
        );
        let mut magic = [0; 8];
        file.read_exact_at(&mut magic, self.hash_offset)?;
        ensure!(&magic == b"verity\0\0", "bad verity magic");
        let mut block = [0; BLOCK as usize];
        file.read_exact_at(&mut block, self.hash_offset + BLOCK)?;
        let hash = Sha256::new()
            .chain_update(self.salt)
            .chain_update(block)
            .finalize();
        ensure!(
            format!("{hash:x}") == self.verity_roothash,
            "rootfs does not match FIT ROOT_HASH"
        );
        Ok(())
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
        map.chunks_exact(16).any(|r| r == [0; 16]),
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

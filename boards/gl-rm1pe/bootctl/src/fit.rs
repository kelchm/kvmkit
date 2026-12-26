//! External FITs for the GL-RM1PE's 32 MiB boot and recovery partitions.

use std::{collections::BTreeMap, fs::File, io::Read, path::Path};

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
    dtb_matches_resource: bool,
    // Promote this exact snapshot, including any holes between payloads.
    #[serde(skip)]
    pub bytes: Vec<u8>,
}

pub fn read(path: &Path) -> Result<VerifiedFit> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(PARTITION_SIZE)
        .read_to_end(&mut bytes)?;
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

    // Follow the selected configuration when present, so an unused ramdisk
    // cannot supply the root hash for a different one selected by U-Boot.
    let config = if let Some(configs) = root.children.get("configurations") {
        let default = configs.string("default")?;
        Some(
            configs
                .children
                .get(default)
                .context("missing default FIT configuration")?,
        )
    } else {
        None
    };
    let payload = |role| -> Result<&[u8]> {
        let name = match config {
            // Rockchip fit_image_init_resource follows FIT_MULTI_PROP.
            Some(c) if role == "resource" && c.props.contains_key("multi") => c.string("multi")?,
            Some(c) if role != "resource" || c.props.contains_key(role) => c.string(role)?,
            _ => role,
        };
        payloads
            .get(name)
            .copied()
            .with_context(|| format!("missing {role} image"))
    };
    payload("kernel")?;
    ensure!(
        resource::kernel_dtb(payload("resource")?)? == payload("fdt")?,
        "rk-kernel.dtb differs from FIT fdt"
    );
    let verity_roothash = initramfs::root_hash(payload("ramdisk")?)?;
    let images = images.keys().map(|s| (*s).to_owned()).collect();
    bytes.truncate(total_bytes);
    Ok(VerifiedFit {
        header_size,
        total_bytes,
        images,
        verity_roothash,
        dtb_matches_resource: true,
        bytes,
    })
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
        if self.props.contains_key("compression") {
            ensure!(
                self.string("compression")? == "none",
                "unsupported FIT compression"
            );
        }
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

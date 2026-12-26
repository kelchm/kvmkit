// Synthetic binary fixtures. No host utilities or device nodes are required.
use ruzstd::encoding::{CompressionLevel, compress_to_vec};
use sha2::{Digest, Sha256};

pub const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
pub const DTB: &[u8] = b"test device tree";

pub const SALT: [u8; 32] = [0x47; 32];
const BLOCK: usize = 4096;
const DATA_BLOCKS: usize = 129; // Two leaf blocks, including a partial one.
pub const OFFSET: usize = DATA_BLOCKS * BLOCK;
pub const TOTAL: usize = OFFSET + 4 * BLOCK;
const INIT: &[u8] = b"init\n";

pub fn trial_pair() -> (Vec<u8>, String) {
    let mut image = vec![0; OFFSET];
    for (i, block) in image.chunks_mut(BLOCK).enumerate() {
        block.fill(i as u8);
    }
    let mut sb = [0; BLOCK];
    sb[..8].copy_from_slice(b"verity\0\0");
    sb[8..12].copy_from_slice(&1u32.to_le_bytes());
    sb[12..16].copy_from_slice(&1u32.to_le_bytes());
    sb[32..38].copy_from_slice(b"sha256");
    sb[64..68].copy_from_slice(&(BLOCK as u32).to_le_bytes());
    sb[68..72].copy_from_slice(&(BLOCK as u32).to_le_bytes());
    sb[72..80].copy_from_slice(&(DATA_BLOCKS as u64).to_le_bytes());
    sb[80..82].copy_from_slice(&32u16.to_le_bytes());
    sb[88..120].copy_from_slice(&SALT);

    let hash = |block: &[u8]| {
        Sha256::new()
            .chain_update(SALT)
            .chain_update(block)
            .finalize()
    };
    let mut levels = Vec::new();
    let mut children = image.as_slice();
    loop {
        let mut level: Vec<u8> = children
            .as_chunks::<BLOCK>()
            .0
            .iter()
            .flat_map(|b| hash(b))
            .collect();
        align(&mut level, BLOCK);
        levels.push(level);
        children = levels.last().unwrap();
        if children.len() == BLOCK {
            break;
        }
    }
    let root = format!("{:x}", hash(children));
    image.extend(sb);
    for level in levels.into_iter().rev() {
        image.extend(level);
    }
    assert_eq!(image.len(), TOTAL);
    (image, root)
}

pub fn fingerprint(kernel: &[u8], hash: &str) -> String {
    fingerprint_with_init(kernel, INIT, hash)
}

pub fn fingerprint_with_init(kernel: &[u8], init: &[u8], hash: &str) -> String {
    format!(
        "{:x}",
        Sha256::digest([kernel, DTB, init, hash.as_bytes()].concat())
    )
}

pub fn slot_env(kernel: &[u8], hash: &str) -> String {
    let fp = fingerprint(kernel, hash);
    format!(
        "ROOT_HASH={hash}\nBOOT_FINGERPRINT={fp}\nDATA_BLOCKS={DATA_BLOCKS}\nHASH_OFFSET={OFFSET}\nTOTAL_BYTES={TOTAL}\n"
    )
}

pub fn archive(name: &str, env: &str) -> Vec<u8> {
    archive_with_init(name, env, INIT)
}

pub fn archive_with_init(name: &str, env: &str, init: &[u8]) -> Vec<u8> {
    let mut cpio = Vec::new();
    for (path, contents) in [
        ("/.//./init", init),
        (name, env.as_bytes()),
        ("/./salt.bin", &SALT),
        ("TRAILER!!!", b""),
    ] {
        let fields = [
            1,
            0o100444,
            0,
            0,
            1,
            0,
            contents.len(),
            0,
            0,
            0,
            0,
            path.len() + 1,
            0,
        ];
        cpio.extend(b"070701");
        for field in fields {
            cpio.extend(format!("{field:08x}").as_bytes());
        }
        cpio.extend(path.as_bytes());
        cpio.push(0);
        align(&mut cpio, 4);
        cpio.extend(contents);
        align(&mut cpio, 4);
    }
    align(&mut cpio, 512);
    cpio
}

fn align(data: &mut Vec<u8>, boundary: usize) {
    data.resize(data.len().next_multiple_of(boundary), 0);
}

fn resource() -> Vec<u8> {
    let mut rsce = vec![0; 1024];
    rsce[..4].copy_from_slice(b"RSCE");
    rsce[8..11].copy_from_slice(&[1, 1, 1]);
    rsce[12..16].copy_from_slice(&1u32.to_le_bytes());
    rsce[512..529].copy_from_slice(b"ENTRrk-kernel.dtb");
    rsce[736..768].copy_from_slice(&Sha256::digest(DTB));
    rsce[768..772].copy_from_slice(&32u32.to_le_bytes());
    rsce[772..776].copy_from_slice(&2u32.to_le_bytes());
    rsce[776..780].copy_from_slice(&(DTB.len() as u32).to_le_bytes());
    rsce.extend(DTB);
    rsce
}

#[derive(Default)]
struct Fdt {
    tokens: Vec<u8>,
    names: Vec<u8>,
}

impl Fdt {
    fn word(&mut self, n: u32) {
        self.tokens.extend(n.to_be_bytes());
    }

    fn begin(&mut self, name: &str) {
        self.word(1);
        self.tokens.extend(name.as_bytes());
        self.tokens.push(0);
        align(&mut self.tokens, 4);
    }

    fn prop(&mut self, name: &str, data: &[u8]) {
        self.word(3);
        self.word(data.len() as u32);
        self.word(self.names.len() as u32);
        self.names.extend(name.as_bytes());
        self.names.push(0);
        self.tokens.extend(data);
        align(&mut self.tokens, 4);
    }
}

pub struct Fixture {
    pub kernel: &'static [u8],
    pub ramdisk: Vec<u8>,
    pub resource: Vec<u8>,
    pub relative: bool,
    pub compression: &'static [u8],
    pub extra_bad_hash: bool,
    pub multi: Option<&'static [u8]>,
}

impl Fixture {
    pub fn new(hash: &str) -> Self {
        Self::with_kernel(b"kernel", hash)
    }

    pub fn with_kernel(kernel: &'static [u8], hash: &str) -> Self {
        let cpio = archive("./slot.env", &slot_env(kernel, hash));
        Self {
            kernel,
            ramdisk: compress_to_vec(cpio.as_slice(), CompressionLevel::Fastest),
            resource: resource(),
            relative: false,
            compression: b"none\0",
            extra_bad_hash: false,
            multi: Some(b"resource\0"),
        }
    }

    pub fn build(self) -> Vec<u8> {
        let mut fdt = Fdt::default();
        let mut fit = vec![0; 0x800];
        fdt.begin("");
        fdt.begin("images");
        for (name, data) in [
            ("kernel", self.kernel),
            ("ramdisk", &self.ramdisk),
            ("fdt", DTB),
            ("resource", &self.resource),
        ] {
            align(&mut fit, 512);
            fdt.begin(name);
            fdt.word(4); // NOP
            let offset = fit.len() as u32;
            if self.relative {
                fdt.prop("data-offset", &(offset - 0x800).to_be_bytes());
            } else {
                fdt.prop("data-position", &offset.to_be_bytes());
            }
            fdt.prop("data-size", &(data.len() as u32).to_be_bytes());
            if !self.compression.is_empty() {
                fdt.prop("compression", self.compression);
            }
            fdt.begin("hash-1");
            fdt.prop("algo", b"sha256\0");
            fdt.prop("value", &Sha256::digest(data));
            fdt.word(2);
            if self.extra_bad_hash {
                fdt.begin("hash-2");
                fdt.prop("algo", b"sha256\0");
                fdt.prop("value", &[0; 32]);
                fdt.word(2);
            }
            fdt.word(2);
            fit.extend(data);
        }
        fdt.word(2);
        if let Some(multi) = self.multi {
            fdt.begin("configurations");
            fdt.prop("default", b"conf\0");
            fdt.begin("conf");
            fdt.prop("kernel", b"kernel\0");
            fdt.prop("ramdisk", b"ramdisk\0");
            fdt.prop("fdt", b"fdt\0");
            if multi.is_empty() {
                fdt.prop("resource", b"resource\0");
            } else {
                fdt.prop("multi", multi);
            }
            fdt.word(2);
            fdt.word(2);
        }
        fdt.word(2);
        fdt.word(9);
        let strings = 56 + fdt.tokens.len();
        for (chunk, word) in fit.as_chunks_mut::<4>().0.iter_mut().zip([
            0xd00dfeedu32,
            0x800,
            56,
            strings as u32,
            40,
            17,
            16,
            0,
            fdt.names.len() as u32,
            fdt.tokens.len() as u32,
        ]) {
            *chunk = word.to_be_bytes();
        }
        fit[56..strings].copy_from_slice(&fdt.tokens);
        fit[strings..strings + fdt.names.len()].copy_from_slice(&fdt.names);
        fit
    }
}

pub fn fit(hash: &str) -> Vec<u8> {
    Fixture::new(hash).build()
}

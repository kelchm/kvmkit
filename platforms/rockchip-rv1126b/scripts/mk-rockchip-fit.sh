#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Build and verify a Rockchip RV1126B external-data FIT image (boot.img)
# matching the stock GL-RM1PE U-Boot boot contract:
#   - mkimage -E -p 0x800 -B 0x200 (mandatory 512-byte sector alignment)
#   - FIT FDT header totalsize < 4096 bytes
#   - compression = "none" and sha256 hash nodes on kernel, fdt, ramdisk, resource
#   - identical DTB embedded in both FIT fdt node and resource.img (rk-kernel.dtb)
#   - total FIT size <= 32 MiB (33554432 bytes)

set -euo pipefail

usage() {
  cat >&2 <<'EOF'
Usage:
  mk-rockchip-fit.sh --kernel <Image> --dtb <board.dtb> --initramfs <initramfs.cpio.zst> --output <boot.img>
  mk-rockchip-fit.sh <Image> <board.dtb> <initramfs.cpio.zst> <boot.img>
EOF
  exit 2
}

KERNEL=""
DTB=""
INITRAMFS=""
OUTPUT=""

if [ "$#" -eq 4 ] && [[ "$1" != --* ]]; then
  KERNEL="$1"
  DTB="$2"
  INITRAMFS="$3"
  OUTPUT="$4"
else
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --kernel)
        KERNEL="${2:-}"
        shift 2
        ;;
      --dtb)
        DTB="${2:-}"
        shift 2
        ;;
      --initramfs)
        INITRAMFS="${2:-}"
        shift 2
        ;;
      --output)
        OUTPUT="${2:-}"
        shift 2
        ;;
      -h|--help)
        usage
        ;;
      *)
        echo "mk-rockchip-fit.sh: unknown argument: $1" >&2
        usage
        ;;
    esac
  done
fi

if [ -z "$KERNEL" ] || [ -z "$DTB" ] || [ -z "$INITRAMFS" ] || [ -z "$OUTPUT" ]; then
  usage
fi

for f in "$KERNEL" "$DTB" "$INITRAMFS"; do
  if [ ! -r "$f" ]; then
    echo "mk-rockchip-fit.sh: input not readable: $f" >&2
    exit 1
  fi
done

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
MK_RESOURCE="${MK_RESOURCE_IMG:-${SCRIPT_DIR}/mk-resource-img.py}"
if [ ! -r "$MK_RESOURCE" ]; then
  echo "mk-rockchip-fit.sh: missing $MK_RESOURCE" >&2
  exit 1
fi

WORKDIR="$(mktemp -d "${TMPDIR:-/tmp}/mk-rockchip-fit.XXXXXX")"
trap 'rm -rf "$WORKDIR"' EXIT

cp "$KERNEL" "$WORKDIR/Image"
cp "$DTB" "$WORKDIR/rk-kernel.dtb"
cp "$INITRAMFS" "$WORKDIR/initramfs.cpio.zst"

# 1. Build deterministic Rockchip RSCE resource.img embedding rk-kernel.dtb.
python3 "$MK_RESOURCE" pack --dtb "$WORKDIR/rk-kernel.dtb" --output "$WORKDIR/resource.img"

# 2. Generate FIT image source with stock Rockchip placeholder load addresses.
cat > "$WORKDIR/fit.its" <<'EOF'
/dts-v1/;

/ {
	description = "kvmkit Rockchip RV1126B FIT image";
	#address-cells = <1>;

	images {
		fdt {
			description = "Board FDT";
			data = /incbin/("rk-kernel.dtb");
			type = "flat_dt";
			arch = "arm64";
			compression = "none";
			load = <0xffffff00>;
			hash {
				algo = "sha256";
			};
		};

		kernel {
			description = "Linux kernel Image";
			data = /incbin/("Image");
			type = "kernel";
			arch = "arm64";
			os = "linux";
			compression = "none";
			load = <0xffffff01>;
			entry = <0xffffff01>;
			hash {
				algo = "sha256";
			};
		};

		ramdisk {
			description = "kvmkit initramfs";
			data = /incbin/("initramfs.cpio.zst");
			type = "ramdisk";
			arch = "arm64";
			os = "linux";
			compression = "none";
			load = <0xffffff02>;
			hash {
				algo = "sha256";
			};
		};

		resource {
			description = "Rockchip resource.img";
			data = /incbin/("resource.img");
			type = "multi";
			arch = "arm64";
			compression = "none";
			hash {
				algo = "sha256";
			};
		};
	};

	configurations {
		default = "conf";
		conf {
			description = "kvmkit GL-RM1PE";
			fdt = "fdt";
			kernel = "kernel";
			ramdisk = "ramdisk";
			multi = "resource";
		};
	};
};
EOF

# 3. Build external-data FIT with mandatory 512-byte sector alignment (-B 0x200).
mkdir -p "$(dirname "$OUTPUT")"
(
  cd "$WORKDIR"
  SOURCE_DATE_EPOCH=0 mkimage -f fit.its -E -p 0x800 -B 0x200 boot.img >/dev/null
)

# 4. Strict post-build verification of every GL-RM1PE U-Boot FIT invariant.
python3 - "$WORKDIR/boot.img" "$WORKDIR/rk-kernel.dtb" "$MK_RESOURCE" <<'PY'
import hashlib
import importlib.util
import pathlib
import struct
import sys

fit_path = pathlib.Path(sys.argv[1])
expected_dtb = pathlib.Path(sys.argv[2]).read_bytes()
mk_resource_path = pathlib.Path(sys.argv[3])

spec = importlib.util.spec_from_file_location("mk_resource_img", mk_resource_path)
mk_resource = importlib.util.module_from_spec(spec)
assert spec.loader is not None
spec.loader.exec_module(mk_resource)

MAX_PARTITION_SIZE = 32 * 1024 * 1024
MAX_HEADER_SIZE = 4096
SECTOR_SIZE = 512

blob = fit_path.read_bytes()
if len(blob) > MAX_PARTITION_SIZE:
    raise SystemExit(f"FIT image exceeds 32 MiB partition limit: {len(blob)} bytes")

if len(blob) < 40:
    raise SystemExit("FIT image truncated (< 40 bytes)")

magic, totalsize, off_dt_struct, off_dt_strings, off_mem_rsvmap, version, last_comp, _, size_dt_strings, size_dt_struct = struct.unpack_from(">10I", blob, 0)
if magic != 0xD00DFEED:
    raise SystemExit(f"bad FIT FDT magic: {magic:#x}")
if totalsize >= MAX_HEADER_SIZE:
    raise SystemExit(f"FIT FDT header totalsize {totalsize} >= {MAX_HEADER_SIZE} byte U-Boot limit")
if version != 17 or last_comp > 17:
    raise SystemExit(f"unsupported FDT version {version}/{last_comp}")

struct_buf = blob[off_dt_struct : off_dt_struct + size_dt_struct]
strings_buf = blob[off_dt_strings : off_dt_strings + size_dt_strings]

def read_cstr(buf: bytes, offset: int) -> str:
    end = buf.index(b"\x00", offset)
    return buf[offset:end].decode("ascii")

pos = 0
def read_u32() -> int:
    global pos
    val = struct.unpack_from(">I", struct_buf, pos)[0]
    pos += 4
    return val

def parse_node() -> dict:
    global pos
    end = struct_buf.index(b"\x00", pos)
    name = struct_buf[pos:end].decode("ascii")
    pos = (end + 1 + 3) & ~3
    props = {}
    children = {}
    while True:
        tok = read_u32()
        if tok == 4:  # FDT_NOP
            continue
        if tok == 3:  # FDT_PROP
            plen = read_u32()
            nameoff = read_u32()
            key = read_cstr(strings_buf, nameoff)
            val = struct_buf[pos : pos + plen]
            pos = (pos + plen + 3) & ~3
            props[key] = val
        elif tok == 1:  # FDT_BEGIN_NODE
            cname, cnode = parse_node()
            children[cname] = cnode
        elif tok == 2:  # FDT_END_NODE
            return name, {"props": props, "children": children}
        else:
            raise SystemExit(f"unexpected FDT token {tok}")

tok = read_u32()
while tok == 4:
    tok = read_u32()
if tok != 1:
    raise SystemExit("missing FDT root node")
root_name, root = parse_node()
if root_name != "":
    raise SystemExit(f"unexpected root node name {root_name!r}")

images = root["children"].get("images", {}).get("children", {})
required = ("kernel", "fdt", "ramdisk", "resource")
extracted = {}

for name in required:
    node = images.get(name)
    if node is None:
        raise SystemExit(f"missing FIT image node: {name}")
    props = node["props"]
    if "data" in props:
        raise SystemExit(f"FIT image {name} contains inline data instead of external data")
    comp = props.get("compression", b"").rstrip(b"\x00").decode("ascii")
    if comp != "none":
        raise SystemExit(f"FIT image {name} compression must be 'none', got {comp!r}")
    if "data-position" in props:
        offset = struct.unpack(">I", props["data-position"])[0]
    elif "data-offset" in props:
        offset = ((totalsize + 3) & ~3) + struct.unpack(">I", props["data-offset"])[0]
    else:
        raise SystemExit(f"FIT image {name} missing data-position/data-offset")
    if offset < totalsize or (offset % SECTOR_SIZE) != 0:
        raise SystemExit(f"FIT image {name} offset {offset:#x} is not 512-byte sector aligned")
    size = struct.unpack(">I", props["data-size"])[0]
    if size == 0 or offset + size > len(blob):
        raise SystemExit(f"FIT image {name} invalid size {size} at offset {offset:#x}")
    payload = blob[offset : offset + size]

    hash_nodes = [v for k, v in node["children"].items() if k.startswith("hash")]
    if not hash_nodes:
        raise SystemExit(f"FIT image {name} missing sha256 hash node")
    digest = hashlib.sha256(payload).digest()
    for hnode in hash_nodes:
        algo = hnode["props"].get("algo", b"").rstrip(b"\x00").decode("ascii")
        if algo != "sha256":
            raise SystemExit(f"FIT image {name} hash algo must be sha256, got {algo!r}")
        if hnode["props"].get("value") != digest:
            raise SystemExit(f"FIT image {name} sha256 digest mismatch")
    extracted[name] = (offset, size, payload)

fdt_payload = extracted["fdt"][2]
resource_files = mk_resource.parse_resource(extracted["resource"][2])
res_dtb = resource_files.get("rk-kernel.dtb")
if res_dtb != fdt_payload or res_dtb != expected_dtb:
    raise SystemExit("rk-kernel.dtb inside resource.img does not match FIT fdt node byte-for-byte")

configs_node = root["children"].get("configurations")
if configs_node is None:
    raise SystemExit("missing FIT /configurations node")
default_conf = configs_node["props"].get("default", b"").rstrip(b"\x00").decode("ascii")
conf = configs_node["children"].get(default_conf)
if not default_conf or conf is None:
    raise SystemExit(f"missing default FIT configuration {default_conf!r}")
for prop, expected_img in (("fdt", "fdt"), ("kernel", "kernel"), ("ramdisk", "ramdisk"), ("multi", "resource")):
    got = conf["props"].get(prop, b"").rstrip(b"\x00").decode("ascii")
    if got != expected_img:
        raise SystemExit(f"FIT configuration {default_conf!r} property {prop!r} must be {expected_img!r}, got {got!r}")

print(
    f"Verified Rockchip FIT: total={len(blob)} bytes, header={totalsize} bytes (<4096), "
    + ", ".join(f"{n}@{off:#x}({sz}B)" for n, (off, sz, _) in extracted.items())
)
PY

cp "$WORKDIR/boot.img" "$OUTPUT"

#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Clean-room deterministic builder and validator for Rockchip RSCE resource.img.

Binary layout (512-byte blocks, little-endian, matching U-Boot resource_img.c):
  Block 0 (header, 16 bytes + zero padding to 512 bytes):
    0..4   magic ("RSCE")
    4..6   resource_ptn_version (u16 = 0)
    6..8   index_tbl_version (u16 = 0)
    8      header_size in blocks (u8 = 1)
    9      tbl_offset in blocks (u8 = 1)
    10     tbl_entry_size in blocks (u8 = 1)
    11     C struct alignment padding byte (u8 = 0)
    12..16 tbl_entry_num (u32)

  Block 1..N (one 512-byte block per entry, 268 bytes + zero padding):
    0..4     tag ("ENTR")
    4..224   NUL-padded entry path (max 219 bytes + NUL, e.g. "rk-kernel.dtb")
    224..256 SHA-256 digest of file content (32 bytes)
    256..260 hash_size (u32 = 32)
    260..264 content_offset in blocks (u32)
    264..268 content_size in bytes (u32)

  Following blocks: each file's raw payload zero-padded to a 512-byte boundary.
"""

from __future__ import annotations

import argparse
import hashlib
import pathlib
import struct
import sys

BLOCK_SIZE = 512
HEADER_MAGIC = b"RSCE"
ENTRY_TAG = b"ENTR"
MAX_NAME_LEN = 220
DEFAULT_DTB_NAME = "rk-kernel.dtb"
HEADER_FMT = "<4sHHBBBxI"
ENTRY_FMT = "<4s220s32sIII"


def ceil_blocks(nbytes: int) -> int:
    return (nbytes + BLOCK_SIZE - 1) // BLOCK_SIZE


def pad_block(data: bytes) -> bytes:
    rem = len(data) % BLOCK_SIZE
    return data if rem == 0 else data + b"\x00" * (BLOCK_SIZE - rem)


def pack_resource(entries: list[tuple[str, bytes]]) -> bytes:
    if not entries:
        raise ValueError("resource.img requires at least one entry")

    seen: set[str] = set()
    for name, _ in entries:
        raw_name = name.encode("ascii")
        if not raw_name or len(raw_name) >= MAX_NAME_LEN or b"\x00" in raw_name:
            raise ValueError(f"invalid resource entry name: {name!r}")
        if name in seen:
            raise ValueError(f"duplicate resource entry name: {name!r}")
        seen.add(name)

    header = struct.pack(HEADER_FMT, HEADER_MAGIC, 0, 0, 1, 1, 1, len(entries))
    out = bytearray(pad_block(header))

    next_block = 1 + len(entries)
    payload_blocks = bytearray()

    for name, content in entries:
        if not content:
            raise ValueError(f"resource entry {name!r} is empty")
        digest = hashlib.sha256(content).digest()
        entry = struct.pack(
            ENTRY_FMT,
            ENTRY_TAG,
            name.encode("ascii"),
            digest,
            len(digest),
            next_block,
            len(content),
        )
        out.extend(pad_block(entry))
        padded = pad_block(content)
        payload_blocks.extend(padded)
        next_block += len(padded) // BLOCK_SIZE

    out.extend(payload_blocks)
    return bytes(out)


def parse_resource(image: bytes) -> dict[str, bytes]:
    if len(image) < BLOCK_SIZE or len(image) % BLOCK_SIZE != 0:
        raise ValueError(
            f"resource.img size ({len(image)}) must be a non-zero multiple of {BLOCK_SIZE}"
        )

    magic, ver, c_ver, blks, tbl_off, entry_blks, entry_num = struct.unpack_from(
        HEADER_FMT, image, 0
    )
    if magic != HEADER_MAGIC:
        raise ValueError(f"bad RSCE magic: {magic!r}")
    if (ver, c_ver) != (0, 0):
        raise ValueError(f"unsupported RSCE version: {(ver, c_ver)}")
    if (blks, tbl_off, entry_blks) != (1, 1, 1):
        raise ValueError(
            f"unsupported RSCE block layout: {(blks, tbl_off, entry_blks)}"
        )

    total_blocks = len(image) // BLOCK_SIZE
    if entry_num == 0 or tbl_off + entry_num * entry_blks > total_blocks:
        raise ValueError(f"invalid RSCE entry count: {entry_num}")

    files: dict[str, bytes] = {}
    for idx in range(entry_num):
        pos = (tbl_off + idx * entry_blks) * BLOCK_SIZE
        tag, raw_name, digest, hash_size, content_off, content_size = struct.unpack_from(
            ENTRY_FMT, image, pos
        )
        if tag != ENTRY_TAG:
            raise ValueError(f"invalid RSCE entry tag at index {idx}: {tag!r}")
        name_bytes = raw_name.split(b"\x00", 1)[0]
        if not name_bytes or len(name_bytes) >= MAX_NAME_LEN:
            raise ValueError(f"invalid RSCE entry name at index {idx}")
        name = name_bytes.decode("ascii")
        if name in files:
            raise ValueError(f"duplicate RSCE entry {name!r}")
        if hash_size not in (0, 20, 32):
            raise ValueError(f"unsupported RSCE hash_size {hash_size} for {name!r}")
        if content_off < tbl_off + entry_num * entry_blks:
            raise ValueError(f"overlapping RSCE content offset {content_off} for {name!r}")
        start = content_off * BLOCK_SIZE
        end = start + content_size
        if end > len(image):
            raise ValueError(f"truncated RSCE content for {name!r}")
        data = image[start:end]
        if hash_size == 32:
            actual = hashlib.sha256(data).digest()
            if actual != digest[:32]:
                raise ValueError(f"SHA-256 mismatch for RSCE entry {name!r}")
        elif hash_size == 20:
            actual = hashlib.sha1(data).digest()
            if actual != digest[:20]:
                raise ValueError(f"SHA-1 mismatch for RSCE entry {name!r}")
        files[name] = data

    return files


def cmd_pack(args: argparse.Namespace) -> int:
    dtb_path = pathlib.Path(args.dtb)
    dtb_bytes = dtb_path.read_bytes()
    if len(dtb_bytes) < 40 or dtb_bytes[:4] != b"\xd0\x0d\xfe\xed":
        raise ValueError(f"{dtb_path} is not a valid flattened device tree (bad magic)")

    image = pack_resource([(DEFAULT_DTB_NAME, dtb_bytes)])
    out_path = pathlib.Path(args.output)
    out_path.write_bytes(image)

    # Read back and verify immediately after write.
    parsed = parse_resource(out_path.read_bytes())
    if parsed.get(DEFAULT_DTB_NAME) != dtb_bytes:
        raise ValueError("readback verification failed: rk-kernel.dtb mismatch")
    return 0


def cmd_verify(args: argparse.Namespace) -> int:
    img_bytes = pathlib.Path(args.image).read_bytes()
    parsed = parse_resource(img_bytes)
    if DEFAULT_DTB_NAME not in parsed:
        raise ValueError(f"{DEFAULT_DTB_NAME} missing from {args.image}")
    if args.expect_dtb is not None:
        expected = pathlib.Path(args.expect_dtb).read_bytes()
        if parsed[DEFAULT_DTB_NAME] != expected:
            raise ValueError("rk-kernel.dtb in resource.img does not match expected DTB")
    return 0


def cmd_extract_dtb(args: argparse.Namespace) -> int:
    img_bytes = pathlib.Path(args.image).read_bytes()
    parsed = parse_resource(img_bytes)
    if DEFAULT_DTB_NAME not in parsed:
        raise ValueError(f"{DEFAULT_DTB_NAME} missing from {args.image}")
    pathlib.Path(args.output).write_bytes(parsed[DEFAULT_DTB_NAME])
    return 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(
        description="Build and verify Rockchip RSCE resource.img images"
    )
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_pack = sub.add_parser("pack", help="Pack a DTB as rk-kernel.dtb into resource.img")
    p_pack.add_argument("--dtb", required=True, help="Input compiled .dtb file")
    p_pack.add_argument("--output", required=True, help="Output resource.img path")
    p_pack.set_defaults(func=cmd_pack)

    p_ver = sub.add_parser("verify", help="Validate an existing resource.img")
    p_ver.add_argument("--image", required=True, help="Input resource.img path")
    p_ver.add_argument("--expect-dtb", help="Optional DTB path that must match rk-kernel.dtb")
    p_ver.set_defaults(func=cmd_verify)

    p_ext = sub.add_parser("extract-dtb", help="Extract rk-kernel.dtb from resource.img")
    p_ext.add_argument("--image", required=True, help="Input resource.img path")
    p_ext.add_argument("--output", required=True, help="Output .dtb path")
    p_ext.set_defaults(func=cmd_extract_dtb)

    args = parser.parse_args(argv)
    try:
        return args.func(args)
    except Exception as exc:
        print(f"mk-resource-img.py: error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))

{ lib
, runCommand
, closureInfo
, erofs-utils
, cryptsetup
, coreutils
, gnused
}:

{ name ? "kvmkit-rootfs"
, toplevel
, boardId ? "generic"
, securityEpoch ? 1
, maxBytes
, saltSeed ? null
}:

assert lib.assertMsg ((import ../image/slot-size.nix).validBytes maxBytes)
  "Expected a positive 4 KiB-aligned root filesystem slot size in bytes";

let
  ci = closureInfo { rootPaths = [ toplevel ]; };
  seedStr = if saltSeed != null then saltSeed else "${boardId}:${toString securityEpoch}:${toString toplevel}";
in
runCommand "${name}-erofs-verity" {
  passthru = { inherit maxBytes; };
  nativeBuildInputs = [
    erofs-utils
    cryptsetup
    coreutils
    gnused
  ];
} ''
  set -euo pipefail

  mkdir -p staging "$out"

  # Copy the entire NixOS toplevel store closure with full attributes preserved.
  while IFS= read -r store_path; do
    cp -a "$store_path" staging/
  done < ${ci}/store-paths

  # Deterministic 32-byte salt and RFC 4122 v4 UUID derived from the closure identity
  # before EROFS creation so both the EROFS superblock UUID and dm-verity UUID are reproducible.
  salt=$(printf '%s' ${lib.escapeShellArg seedStr} | sha256sum | cut -d' ' -f1)
  uuid=$(printf '%s-%s-4%s-8%s-%s' \
    "$(printf '%s' "$salt" | cut -c1-8)" \
    "$(printf '%s' "$salt" | cut -c9-12)" \
    "$(printf '%s' "$salt" | cut -c14-16)" \
    "$(printf '%s' "$salt" | cut -c18-20)" \
    "$(printf '%s' "$salt" | cut -c21-32)")

  # Build a deterministic Zstd-compressed EROFS image with hardlinks dereferenced.
  mkfs.erofs \
    -T0 \
    -U "$uuid" \
    --all-root \
    --hard-dereference \
    -zzstd,level=6 \
    -C65536 \
    rootfs.verity.img \
    staging >/dev/null

  erofs_bytes=$(stat -c %s rootfs.verity.img)
  data_bytes=$(( (erofs_bytes + 4095) / 4096 * 4096 ))
  data_blocks=$(( data_bytes / 4096 ))
  truncate -s "$data_bytes" rootfs.verity.img

  veritysetup format \
    --format=1 \
    --hash=sha256 \
    --data-block-size=4096 \
    --hash-block-size=4096 \
    --data-blocks="$data_blocks" \
    --hash-offset="$data_bytes" \
    --salt="$salt" \
    --uuid="$uuid" \
    --root-hash-file=roothash \
    rootfs.verity.img \
    rootfs.verity.img >/dev/null

  root_hash=$(tr -d '[:space:]' < roothash)
  total_bytes=$(stat -c %s rootfs.verity.img)
  hash_tree_bytes=$(( total_bytes - data_bytes ))

  if [ "$total_bytes" -gt ${toString maxBytes} ]; then
    echo "ERROR: rootfs.verity.img ($total_bytes bytes) exceeds ${toString maxBytes} byte slot ceiling" >&2
    exit 1
  fi

  # Verify the full Merkle tree with cryptsetup.
  veritysetup verify \
    --data-blocks="$data_blocks" \
    --hash-offset="$data_bytes" \
    rootfs.verity.img \
    rootfs.verity.img \
    "$root_hash"

  # Decode the 64-hex-char salt to 32 raw bytes and verify the exact userspace
  # 4 KiB root-block hash calculation used by os/initramfs/init.sh.
  printf '%b' "$(printf '%s' "$salt" | sed 's/../\\x&/g')" > salt.bin
  if [ "$(stat -c %s salt.bin)" -ne 32 ]; then
    echo "ERROR: salt.bin must be exactly 32 bytes" >&2
    exit 1
  fi

  sb_block="$data_blocks"
  root_block=$(( data_blocks + 1 ))
  magic=$(dd if=rootfs.verity.img bs=4096 skip="$sb_block" count=1 2>/dev/null \
    | dd bs=1 count=8 2>/dev/null \
    | od -An -tx1 | tr -d ' \n')
  if [ "$magic" != "7665726974790000" ]; then
    echo "ERROR: unexpected dm-verity superblock magic: $magic" >&2
    exit 1
  fi

  computed_root=$( { cat salt.bin; dd if=rootfs.verity.img bs=4096 skip="$root_block" count=1 2>/dev/null; } \
    | sha256sum | cut -d' ' -f1 )
  if [ "$computed_root" != "$root_hash" ]; then
    echo "ERROR: userspace root-block hash mismatch (computed=$computed_root expected=$root_hash)" >&2
    exit 1
  fi

  mv rootfs.verity.img "$out/rootfs.verity.img"
  mv salt.bin "$out/salt.bin"

  cat > "$out/verity.env" <<EOF
ROOT_HASH=$root_hash
SALT=$salt
DATA_BLOCKS=$data_blocks
HASH_OFFSET=$data_bytes
TOTAL_BYTES=$total_bytes
TOPLEVEL=${toplevel}
SECURITY_EPOCH=${toString securityEpoch}
BOARD_ID=${boardId}
EOF

  cat > "$out/sizes.txt" <<EOF
erofs_bytes=$erofs_bytes
padded_data_bytes=$data_bytes
hash_tree_bytes=$hash_tree_bytes
total_verity_bytes=$total_bytes
max_bytes=${toString maxBytes}
headroom_bytes=$(( ${toString maxBytes} - total_bytes ))
EOF
''

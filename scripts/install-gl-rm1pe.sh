#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Safe first-install and recovery-to-boot promotion script for GL.iNet Comet PoE (GL-RM1PE).
#
# Safety invariants (docs/internals/boot-rm1pe.md, "BCB ordering"):
#  - Never writes to `uboot` or `factory`.
#  - Requires --confirm-board gl-rm1pe and a verified --backup-manifest covering
#    uboot, misc, boot, recovery, and factory before touching flash.
#  - --trial-recovery-only writes only the inactive 512 MiB rootfs half (default
#    Slot B, leaving stock Slot A untouched) and the trial FIT in `recovery`.
#  - --promote-boot verifies `recovery` first, writes the 32-byte persistent
#    `boot-recovery\0` BCB at misc+16384 with sync + readback BEFORE writing
#    `boot`, verifies SHA-256 readback of `boot`, and clears ONLY those 32 bytes.

set -euo pipefail

MAX_FIT_BYTES=33554432          # 32 MiB (boot / recovery partition size)
HALF_ROOTFS_BYTES=536870912     # 512 MiB (half of 1 GiB rootfs partition)
HALF_ROOTFS_SECTORS=1048576     # 512 MiB / 512 B
BCB_OFFSET_BYTES=16384          # 16 KiB inside misc partition
BCB_FIELD_BYTES=32

CONFIRM_BOARD=""
BACKUP_MANIFEST=""
BACKUP_DIR=""
MODE=""
FIT_PATH=""
ROOTFS_PATH=""
SLOT="b"
BOOT_DEV="/dev/disk/by-partlabel/boot"
RECOVERY_DEV="/dev/disk/by-partlabel/recovery"
MISC_DEV="/dev/disk/by-partlabel/misc"
ROOTFS_DEV="/dev/disk/by-partlabel/rootfs"
BOOTCTL_BIN=""
DRY_RUN=0

usage() {
  cat >&2 <<'EOF'
Usage:
  Trial install (writes only inactive rootfs half + recovery FIT; never touches boot):
    install-gl-rm1pe.sh \
      --confirm-board gl-rm1pe \
      --backup-manifest <sha256sums> \
      [--backup-dir <dir>] \
      --trial-recovery-only \
      --rootfs <rootfs.verity.img> \
      --fit <boot.img> \
      [--slot a|b] \
      [--rootfs-dev <path>] [--recovery-dev <path>] [--dry-run]

  Promote verified recovery trial to boot (sets misc+16 KiB BCB before writing boot):
    install-gl-rm1pe.sh \
      --confirm-board gl-rm1pe \
      --backup-manifest <sha256sums> \
      [--backup-dir <dir>] \
      --promote-boot \
      --fit <boot.img> \
      [--boot-dev <path>] [--recovery-dev <path>] [--misc-dev <path>] \
      [--bootctl <path>] [--dry-run]
EOF
  exit 2
}

die() {
  echo "install-gl-rm1pe.sh: ERROR: $*" >&2
  exit 1
}

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    die "neither sha256sum nor shasum is installed"
  fi
}

sha256_stdin() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 | awk '{print $1}'
  else
    die "neither sha256sum nor shasum is installed"
  fi
}

file_size_bytes() {
  wc -c < "$1" | tr -d '[:space:]'
}

forbid_protected_partition() {
  local path="$1"
  local label="$2"
  case "$path" in
    *uboot*|*factory*)
      die "refusing to use protected partition path ($label=$path); uboot and factory are strictly off-limits"
      ;;
  esac
}

verify_backup_manifest() {
  local manifest="$1"
  [ -r "$manifest" ] || die "backup manifest not readable: $manifest"
  [ -s "$manifest" ] || die "backup manifest is empty: $manifest"

  local part
  for part in uboot misc boot recovery factory; do
    if ! grep -Eq "^[0-9a-fA-F]{64}[[:space:]]+(\*?)([^[:space:]]*/)?${part}(\.[A-Za-z0-9._-]+)?$" "$manifest"; then
      die "backup manifest $manifest is missing a valid SHA-256 entry for required stock partition '$part'"
    fi
  done

  if [ -n "$BACKUP_DIR" ]; then
    [ -d "$BACKUP_DIR" ] || die "backup directory not found: $BACKUP_DIR"
    local abs_manifest
    abs_manifest="$(cd "$(dirname "$manifest")" && pwd)/$(basename "$manifest")"
    if command -v sha256sum >/dev/null 2>&1; then
      (cd "$BACKUP_DIR" && sha256sum -c "$abs_manifest" >/dev/null) || die "backup checksum verification failed in $BACKUP_DIR"
    elif command -v shasum >/dev/null 2>&1; then
      (cd "$BACKUP_DIR" && shasum -a 256 -c "$abs_manifest" >/dev/null) || die "backup checksum verification failed in $BACKUP_DIR"
    else
      die "neither sha256sum nor shasum is installed"
    fi
  fi
}

read_exact_sha256() {
  local dev="$1"
  local byte_count="$2"
  local skip_bytes="${3:-0}"
  # Stream in 4 KiB blocks + remainder so block devices and regular files both work cleanly.
  local bs=4096
  local full_blocks=$((byte_count / bs))
  local rem_bytes=$((byte_count % bs))
  local skip_blocks=$((skip_bytes / bs))
  local skip_rem=$((skip_bytes % bs))
  if [ "$skip_rem" -ne 0 ]; then
    die "internal error: skip_bytes ($skip_bytes) must be 4096-byte aligned"
  fi
  {
    if [ "$full_blocks" -gt 0 ]; then
      dd if="$dev" bs="$bs" skip="$skip_blocks" count="$full_blocks" status=none
    fi
    if [ "$rem_bytes" -gt 0 ]; then
      dd if="$dev" bs=1 skip="$((skip_bytes + full_blocks * bs))" count="$rem_bytes" status=none
    fi
  } | sha256_stdin
}

write_bcb_field() {
  local dev="$1"
  local payload_file="$2"
  dd if="$payload_file" of="$dev" bs=1 seek="$BCB_OFFSET_BYTES" count="$BCB_FIELD_BYTES" conv=notrunc status=none
  sync
}

read_bcb_hex() {
  local dev="$1"
  dd if="$dev" bs=1 skip="$BCB_OFFSET_BYTES" count="$BCB_FIELD_BYTES" status=none | od -An -tx1 -v | tr -d ' \n'
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --confirm-board)
      CONFIRM_BOARD="${2:-}"
      shift 2
      ;;
    --backup-manifest)
      BACKUP_MANIFEST="${2:-}"
      shift 2
      ;;
    --backup-dir)
      BACKUP_DIR="${2:-}"
      shift 2
      ;;
    --trial-recovery-only)
      [ -z "$MODE" ] || die "specify only one of --trial-recovery-only or --promote-boot"
      MODE="trial"
      shift
      ;;
    --promote-boot)
      [ -z "$MODE" ] || die "specify only one of --trial-recovery-only or --promote-boot"
      MODE="promote"
      shift
      ;;
    --fit)
      FIT_PATH="${2:-}"
      shift 2
      ;;
    --rootfs)
      ROOTFS_PATH="${2:-}"
      shift 2
      ;;
    --slot)
      SLOT="${2:-}"
      shift 2
      ;;
    --boot-dev)
      BOOT_DEV="${2:-}"
      shift 2
      ;;
    --recovery-dev)
      RECOVERY_DEV="${2:-}"
      shift 2
      ;;
    --misc-dev)
      MISC_DEV="${2:-}"
      shift 2
      ;;
    --rootfs-dev)
      ROOTFS_DEV="${2:-}"
      shift 2
      ;;
    --bootctl)
      BOOTCTL_BIN="${2:-}"
      shift 2
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    -h|--help)
      usage
      ;;
    *)
      echo "install-gl-rm1pe.sh: unknown argument: $1" >&2
      usage
      ;;
  esac
done

[ "$CONFIRM_BOARD" = "gl-rm1pe" ] || die "--confirm-board gl-rm1pe is required"
[ -n "$BACKUP_MANIFEST" ] || die "--backup-manifest <sha256sums> is required before writing to flash"
[ -n "$MODE" ] || die "must specify either --trial-recovery-only or --promote-boot"

verify_backup_manifest "$BACKUP_MANIFEST"

forbid_protected_partition "$BOOT_DEV" "boot-dev"
forbid_protected_partition "$RECOVERY_DEV" "recovery-dev"
forbid_protected_partition "$MISC_DEV" "misc-dev"
forbid_protected_partition "$ROOTFS_DEV" "rootfs-dev"

[ -n "$FIT_PATH" ] || die "--fit <boot.img> is required"
[ -r "$FIT_PATH" ] || die "FIT image not readable: $FIT_PATH"
FIT_SIZE="$(file_size_bytes "$FIT_PATH")"
[ "$FIT_SIZE" -gt 0 ] || die "FIT image is empty: $FIT_PATH"
[ "$FIT_SIZE" -le "$MAX_FIT_BYTES" ] || die "FIT image ($FIT_SIZE bytes) exceeds 32 MiB partition limit ($MAX_FIT_BYTES bytes)"
FIT_SHA256="$(sha256_file "$FIT_PATH")"

if [ -z "$BOOTCTL_BIN" ] && command -v rm1pe-bootctl >/dev/null 2>&1; then
  BOOTCTL_BIN="$(command -v rm1pe-bootctl)"
fi

if [ "$MODE" = "trial" ]; then
  [ -n "$ROOTFS_PATH" ] || die "--rootfs <rootfs.verity.img> is required with --trial-recovery-only"
  [ -r "$ROOTFS_PATH" ] || die "rootfs image not readable: $ROOTFS_PATH"

  ROOTFS_SIZE="$(file_size_bytes "$ROOTFS_PATH")"
  [ "$ROOTFS_SIZE" -gt 0 ] || die "rootfs image is empty: $ROOTFS_PATH"
  [ "$ROOTFS_SIZE" -le "$HALF_ROOTFS_BYTES" ] || die "rootfs image ($ROOTFS_SIZE bytes) exceeds 512 MiB half-partition limit ($HALF_ROOTFS_BYTES bytes)"
  ROOTFS_SHA256="$(sha256_file "$ROOTFS_PATH")"

  case "$SLOT" in
    a) ROOTFS_OFFSET_BYTES=0 ;;
    b) ROOTFS_OFFSET_BYTES="$HALF_ROOTFS_BYTES" ;;
    *) die "--slot must be 'a' or 'b' (got '$SLOT')" ;;
  esac

  if [ -n "$BOOTCTL_BIN" ]; then
    "$BOOTCTL_BIN" verify-fit "$FIT_PATH" >/dev/null || die "rm1pe-bootctl verify-fit rejected $FIT_PATH"
  fi

  if [ "$DRY_RUN" -eq 1 ]; then
    cat <<EOF
[dry-run] Trial recovery-only install plan for gl-rm1pe:
  1. Verified backup manifest: $BACKUP_MANIFEST
  2. Write rootfs ($ROOTFS_SIZE bytes, sha256=$ROOTFS_SHA256) to $ROOTFS_DEV slot $SLOT (offset $ROOTFS_OFFSET_BYTES) + sync + readback verify
  3. Write trial FIT ($FIT_SIZE bytes, sha256=$FIT_SHA256) to $RECOVERY_DEV + sync + readback verify
  4. Leave boot ($BOOT_DEV), misc ($MISC_DEV), uboot, and factory untouched
EOF
    exit 0
  fi

  [ -w "$ROOTFS_DEV" ] || die "rootfs target not writable: $ROOTFS_DEV"
  [ -w "$RECOVERY_DEV" ] || die "recovery target not writable: $RECOVERY_DEV"

  echo "Writing rootfs ($ROOTFS_SIZE bytes) to $ROOTFS_DEV slot $SLOT (offset $ROOTFS_OFFSET_BYTES)..."
  dd if="$ROOTFS_PATH" of="$ROOTFS_DEV" bs=4096 seek="$((ROOTFS_OFFSET_BYTES / 4096))" conv=notrunc status=none
  sync
  actual_rootfs_sha="$(read_exact_sha256 "$ROOTFS_DEV" "$ROOTFS_SIZE" "$ROOTFS_OFFSET_BYTES")"
  [ "$actual_rootfs_sha" = "$ROOTFS_SHA256" ] || die "rootfs readback SHA-256 mismatch (expected $ROOTFS_SHA256, got $actual_rootfs_sha)"

  echo "Writing trial FIT ($FIT_SIZE bytes) to $RECOVERY_DEV..."
  dd if="$FIT_PATH" of="$RECOVERY_DEV" bs=4096 conv=notrunc status=none
  sync
  actual_rec_sha="$(read_exact_sha256 "$RECOVERY_DEV" "$FIT_SIZE" 0)"
  [ "$actual_rec_sha" = "$FIT_SHA256" ] || die "recovery FIT readback SHA-256 mismatch (expected $FIT_SHA256, got $actual_rec_sha)"

  if [ -n "$BOOTCTL_BIN" ]; then
    "$BOOTCTL_BIN" verify-fit "$RECOVERY_DEV" >/dev/null || die "rm1pe-bootctl verify-fit failed on $RECOVERY_DEV"
  fi

  cat <<'EOF'
Trial recovery install complete. Primary `boot`, `misc`, `uboot`, and `factory` were NOT modified.
Next steps:
  1. Trigger a one-shot trial boot into `recovery` (register 0x20130220 = 0x5242c303):
       reboot recovery
  2. Confirm the new system reaches SSH, dm-verity, and kvmkitd cleanly (power-cycling or any panic returns to `boot`).
  3. Only after verifying the running `recovery` trial, promote it to `boot` with --promote-boot.
EOF
  exit 0
fi

# Mode: --promote-boot
if [ "$DRY_RUN" -eq 1 ]; then
  cat <<EOF
[dry-run] Promote-boot plan for gl-rm1pe:
  1. Verified backup manifest: $BACKUP_MANIFEST
  2. Verify recovery ($RECOVERY_DEV) matches FIT ($FIT_SIZE bytes, sha256=$FIT_SHA256)
  3. Write 32-byte 'boot-recovery\0' BCB at $MISC_DEV+$BCB_OFFSET_BYTES + sync + readback verify
  4. Copy verified FIT ($FIT_SIZE bytes) from $RECOVERY_DEV to $BOOT_DEV + sync + SHA-256 readback verify
  5. Clear ONLY the 32-byte BCB field at $MISC_DEV+$BCB_OFFSET_BYTES + sync + readback verify
  6. Leave uboot and factory untouched
EOF
  exit 0
fi

[ -r "$RECOVERY_DEV" ] || die "recovery device not readable: $RECOVERY_DEV"
[ -w "$MISC_DEV" ] || die "misc device not writable: $MISC_DEV"
[ -w "$BOOT_DEV" ] || die "boot device not writable: $BOOT_DEV"

# Step 1: Confirm `recovery` holds the verified FIT before arming BCB or writing `boot`.
if [ -n "$BOOTCTL_BIN" ]; then
  "$BOOTCTL_BIN" verify-fit "$RECOVERY_DEV" >/dev/null || die "rm1pe-bootctl verify-fit rejected $RECOVERY_DEV; refusing to promote"
fi
rec_sha="$(read_exact_sha256 "$RECOVERY_DEV" "$FIT_SIZE" 0)"
[ "$rec_sha" = "$FIT_SHA256" ] || die "recovery partition SHA-256 ($rec_sha) does not match --fit ($FIT_SHA256); refusing to promote"

WORKDIR="$(mktemp -d "${TMPDIR:-/tmp}/install-gl-rm1pe.XXXXXX")"
trap 'rm -rf "$WORKDIR"' EXIT

# Prepare exact 32-byte BCB payloads: "boot-recovery\0" padded with NULs, and 32 zero bytes.
printf 'boot-recovery\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0' > "$WORKDIR/bcb-set.bin"
dd if=/dev/zero of="$WORKDIR/bcb-clear.bin" bs=1 count="$BCB_FIELD_BYTES" status=none
EXPECTED_SET_HEX="$(od -An -tx1 -v < "$WORKDIR/bcb-set.bin" | tr -d ' \n')"
EXPECTED_CLEAR_HEX="$(od -An -tx1 -v < "$WORKDIR/bcb-clear.bin" | tr -d ' \n')"

# Step 2: Arm persistent boot-recovery BCB at misc + 16384 FIRST + sync + readback verify.
echo "Arming persistent boot-recovery BCB at $MISC_DEV+$BCB_OFFSET_BYTES..."
write_bcb_field "$MISC_DEV" "$WORKDIR/bcb-set.bin"
actual_bcb_hex="$(read_bcb_hex "$MISC_DEV")"
[ "$actual_bcb_hex" = "$EXPECTED_SET_HEX" ] || die "BCB readback verification failed before boot write; aborting without touching boot"

# Step 3: Copy verified FIT bytes from recovery -> boot + sync + SHA-256 readback verify.
echo "Promoting verified FIT ($FIT_SIZE bytes) from $RECOVERY_DEV to $BOOT_DEV..."
dd if="$RECOVERY_DEV" of="$WORKDIR/verified-fit.img" bs=4096 count="$(((FIT_SIZE + 4095) / 4096))" status=none
# Truncate staging copy to exact FIT_SIZE before hashing/writing.
dd if="$WORKDIR/verified-fit.img" of="$WORKDIR/verified-fit.exact" bs=1 count="$FIT_SIZE" status=none
staged_sha="$(sha256_file "$WORKDIR/verified-fit.exact")"
[ "$staged_sha" = "$FIT_SHA256" ] || die "staged recovery FIT SHA-256 mismatch; keeping boot-recovery BCB armed"

dd if="$WORKDIR/verified-fit.exact" of="$BOOT_DEV" bs=4096 conv=notrunc status=none
sync
boot_sha="$(read_exact_sha256 "$BOOT_DEV" "$FIT_SIZE" 0)"
[ "$boot_sha" = "$FIT_SHA256" ] || die "boot partition readback SHA-256 mismatch (expected $FIT_SHA256, got $boot_sha); keeping boot-recovery BCB armed for safe recovery boot"

if [ -n "$BOOTCTL_BIN" ]; then
  "$BOOTCTL_BIN" verify-fit "$BOOT_DEV" >/dev/null || die "rm1pe-bootctl verify-fit failed on $BOOT_DEV; keeping boot-recovery BCB armed"
fi

# Step 4: Clear ONLY the 32-byte BCB field at misc + 16384 + sync + readback verify.
echo "Clearing 32-byte BCB field at $MISC_DEV+$BCB_OFFSET_BYTES..."
write_bcb_field "$MISC_DEV" "$WORKDIR/bcb-clear.bin"
cleared_bcb_hex="$(read_bcb_hex "$MISC_DEV")"
[ "$cleared_bcb_hex" = "$EXPECTED_CLEAR_HEX" ] || die "failed to verify cleared BCB at $MISC_DEV+$BCB_OFFSET_BYTES"

echo "Promotion complete: $BOOT_DEV verified (sha256=$boot_sha) and BCB cleared."

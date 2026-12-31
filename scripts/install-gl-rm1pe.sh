#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Safe first-install and recovery-to-boot promotion script for GL.iNet Comet PoE (GL-RM1PE).
#
# Requires GNU/Linux, Bash 4+, GNU coreutils, util-linux blockdev, and rm1pe-bootctl.
# Supply sha256sum output for uboot, misc, boot, recovery, factory, rootfs, and gpt.
# Trial writes only the inactive rootfs half and recovery. The controller owns all
# primary writes, including BCB protection, readback, and persistent state.

set -euo pipefail

MAX_FIT_BYTES=33554432          # 32 MiB (boot / recovery partition size)
HALF_ROOTFS_BYTES=536870912     # 512 MiB (half of 1 GiB rootfs partition)
BOOT_STATE_DIR="/run/kvmkit-boot"
STATE_FILE="/persist/kvmkit/bootctl-state.json"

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
  install-gl-rm1pe.sh --confirm-board gl-rm1pe --backup-dir <dir> \
    --backup-manifest <sha256sums> --fit <boot.img> \
    (--trial-recovery-only --rootfs <rootfs.verity.img> [--slot a|b] | --promote-boot) \
    [--boot-dev <path>] [--recovery-dev <path>] [--misc-dev <path>] [--rootfs-dev <path>] \
    [--boot-state-dir <dir>] [--state-file <path>] [--bootctl <path>] [--dry-run]
EOF
  exit 2
}

die() {
  echo "install-gl-rm1pe.sh: ERROR: $*" >&2
  exit 1
}

verify_backup_manifest() {
  [[ -f "$BACKUP_MANIFEST" && -r "$BACKUP_MANIFEST" ]] || die "backup manifest not readable"
  [[ -d "$BACKUP_DIR" ]] || die "--backup-dir must name an existing directory"
  BACKUP_DIR=$(readlink -f -- "$BACKUP_DIR")
  local line name resolved part
  local pattern='^[[:xdigit:]]{64} [ *](.+)$'
  local -A covered=()
  local -a entries=()
  while IFS= read -r line || [[ -n "$line" ]]; do
    [[ "$line" =~ $pattern ]] || die "invalid sha256sum manifest entry"
    name=${BASH_REMATCH[1]}
    [[ "$name" != /* && "$name" != *..* && "$name" != - ]] || die "unsafe backup path: $name"
    resolved=$(readlink -f -- "$BACKUP_DIR/$name") || die "cannot resolve backup: $name"
    [[ "$resolved" == "${BACKUP_DIR%/}/"* && -f "$resolved" && -s "$resolved" ]] ||
      die "backup must be a nonempty file inside --backup-dir: $name"
    if [[ "${name##*/}" =~ ^(uboot|misc|boot|recovery|factory|rootfs|gpt)(\.[A-Za-z0-9._-]+)?$ ]]; then
      covered[${BASH_REMATCH[1]}]=1
    fi
    entries+=("$line")
  done < "$BACKUP_MANIFEST"
  for part in uboot misc boot recovery factory rootfs gpt; do
    [[ -n "${covered[$part]:-}" ]] || die "missing backup manifest entry for $part"
  done
  # Check exactly the entries inspected above, even if the manifest is replaced.
  (cd -- "$BACKUP_DIR" && printf '%s\n' "${entries[@]}" | sha256sum -c --strict --quiet) ||
    die "backup checksum verification failed in $BACKUP_DIR"
}

device_id() {
  if [[ -b "$1" ]]; then
    stat -Lc 'block:%t:%T' -- "$1"
  elif [[ -f "$1" ]]; then
    stat -Lc 'file:%d:%i' -- "$1"
  else
    die "expected a block device or regular file: $1"
  fi
}

device_size() {
  if [[ -b "$1" ]]; then
    blockdev --getsize64 "$1"
  else
    stat -Lc '%s' -- "$1"
  fi
}

validate_targets() {
  local role path canonical id label known known_id size devbase sysfs parent disk="" kind=""
  local -A stock_size=([boot]=$MAX_FIT_BYTES [recovery]=$MAX_FIT_BYTES [misc]=4194304 [rootfs]=1073741824)
  local -A seen=() targets=([boot]="$BOOT_DEV" [recovery]="$RECOVERY_DEV" [misc]="$MISC_DEV" [rootfs]="$ROOTFS_DEV")
  for role in boot recovery misc rootfs; do
    path=${targets[$role]}
    canonical=$(readlink -f -- "$path") || die "cannot resolve $role target: $path"
    case "$path:$canonical" in
      *uboot*|*factory*) die "refusing protected partition: $path" ;;
    esac
    id=$(device_id "$canonical")
    [[ -z "${seen[$id]:-}" ]] || die "$role and ${seen[$id]} target the same device"
    seen[$id]=$role
    [[ -z "$kind" || "${id%%:*}" == "$kind" ]] || die "cannot mix block devices and regular files"
    kind=${id%%:*}
    # Compare device numbers as well as names, including aliases under /dev.
    for label in uboot factory boot recovery misc rootfs; do
      known="/dev/disk/by-partlabel/$label"
      [[ "$role" != "$label" && -e "$known" ]] || continue
      known_id=$(device_id "$known")
      [[ "$known_id" != "$id" ]] || die "$role target resolves to $label"
    done
    size=$(device_size "$canonical")
    if [[ -b "$canonical" ]]; then
      devbase=${canonical##*/}
      sysfs="/sys/class/block/$devbase"
      [[ -f "$sysfs/partition" ]] || die "$role must be a partition: $canonical"
      [[ $(< "$sysfs/dev") == "$(stat -Lc '%Hr:%Lr' -- "$canonical")" ]] ||
        die "$role device number does not match $devbase"
      [[ $'\n'"$(< "$sysfs/uevent")"$'\n' == *$'\n'"PARTNAME=$role"$'\n'* ]] ||
        die "expected PARTNAME=$role on $canonical"
      parent=$(readlink -f -- "$sysfs/..") || die "cannot determine parent of $canonical"
      [[ -z "$disk" || "$disk" == "$parent" ]] || die "targets must share a parent disk"
      disk=$parent
      (( size == stock_size[$role] )) || die "unexpected $role partition size: $size"
    else
      case "$role" in
        boot|recovery)
          (( size >= FIT_SIZE && size <= MAX_FIT_BYTES )) || die "invalid $role device size: $size" ;;
        misc)
          (( size >= 32768 && size <= stock_size[misc] )) || die "invalid misc device size: $size" ;;
        rootfs)
          (( size >= ROOTFS_OFFSET_BYTES + ROOTFS_SIZE && size <= stock_size[rootfs] )) ||
            die "invalid rootfs device size for slot $SLOT: $size" ;;
      esac
    fi
    targets[$role]=$canonical
  done
  BOOT_DEV=${targets[boot]}
  RECOVERY_DEV=${targets[recovery]}
  MISC_DEV=${targets[misc]}
  ROOTFS_DEV=${targets[rootfs]}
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
    --boot-state-dir)
      BOOT_STATE_DIR="${2:-}"
      shift 2
      ;;
    --state-file)
      STATE_FILE="${2:-}"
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

[ -n "$BACKUP_DIR" ] || die "--backup-dir <dir> is required"
BOOTCTL_BIN=${BOOTCTL_BIN:-rm1pe-bootctl}
command -v -- "$BOOTCTL_BIN" >/dev/null || die "rm1pe-bootctl required on PATH or via --bootctl"
[[ -f "$FIT_PATH" && -r "$FIT_PATH" ]] || die "--fit must name a readable image"
FIT_SIZE=$(stat -Lc '%s' -- "$FIT_PATH")
(( FIT_SIZE > 0 && FIT_SIZE <= MAX_FIT_BYTES )) || die "invalid FIT size: $FIT_SIZE"
fit_json=$("$BOOTCTL_BIN" verify-fit "$FIT_PATH")
digest_pattern='"fit_sha256":"([0-9a-f]{64})"'
[[ "$fit_json" =~ $digest_pattern ]] || die "missing verified FIT SHA-256"
FIT_SHA256=${BASH_REMATCH[1]}
verify_backup_manifest

ROOTFS_OFFSET_BYTES=0
ROOTFS_SIZE=0
if [[ "$MODE" == trial ]]; then
  [[ -f "$ROOTFS_PATH" && -r "$ROOTFS_PATH" ]] || die "--rootfs must name a readable image"
  ROOTFS_SIZE=$(stat -Lc '%s' -- "$ROOTFS_PATH")
  (( ROOTFS_SIZE > 0 && ROOTFS_SIZE <= HALF_ROOTFS_BYTES )) || die "invalid rootfs size: $ROOTFS_SIZE"
  SLOT=${SLOT,,}
  case "$SLOT" in
    a) ;;
    b) ROOTFS_OFFSET_BYTES=$HALF_ROOTFS_BYTES ;;
    *) die "--slot must be a or b" ;;
  esac
  if (( DRY_RUN )) && [[ -e "$BOOT_STATE_DIR/active-slot" ]]; then
    active=$(< "$BOOT_STATE_DIR/active-slot")
    [[ "${active,,}" == a || "${active,,}" == b ]] || die "invalid active-slot"
    [[ "${active,,}" != "$SLOT" ]] || die "refusing to overwrite active slot $SLOT"
  fi
fi
validate_targets

if [[ "$MODE" == promote ]]; then
  if (( DRY_RUN )); then
    echo "[dry-run] Promote verified recovery $RECOVERY_DEV to $BOOT_DEV via rm1pe-bootctl (sha256=$FIT_SHA256)"
    exit 0
  fi
  exec "$BOOTCTL_BIN" --boot-dev "$BOOT_DEV" --recovery-dev "$RECOVERY_DEV" --misc-dev "$MISC_DEV" \
    --boot-state-dir "$BOOT_STATE_DIR" --persist-state-file "$STATE_FILE" \
    promote --expected-fit-sha256 "$FIT_SHA256" --allow-initial-boot
fi

if (( DRY_RUN )); then
  "$BOOTCTL_BIN" verify-trial-pair --fit "$FIT_PATH" --rootfs "$ROOTFS_PATH" >/dev/null
  "$BOOTCTL_BIN" --misc-dev "$MISC_DEV" check-safe-for-trial
  echo "[dry-run] Write $ROOTFS_SIZE rootfs bytes to $ROOTFS_DEV slot $SLOT at $ROOTFS_OFFSET_BYTES"
  echo "[dry-run] Write trial FIT to $RECOVERY_DEV (sha256=$FIT_SHA256)"
  exit 0
fi

"$BOOTCTL_BIN" --boot-dev "$BOOT_DEV" --recovery-dev "$RECOVERY_DEV" --misc-dev "$MISC_DEV" \
  --boot-state-dir "$BOOT_STATE_DIR" --persist-state-file "$STATE_FILE" \
  stage-trial --slot "$SLOT" --fit "$FIT_PATH" --rootfs "$ROOTFS_PATH" --rootfs-dev "$ROOTFS_DEV" >/dev/null

cat <<'EOF'
Trial staged. Verify recovery and the target root half before a one-shot boot.
From stock Linux follow the first-install guide before using --promote-boot.
From an installed kvmkit system follow the managed update guide. Verify access before confirming the trial.
EOF

#!/bin/busybox sh
# Minimal fail-closed dm-linear + dm-verity initramfs for kvmkit.
# Never reads dm-verity parameters from mutable bootloader bootargs and never
# drops to an interactive emergency shell.

b=/bin/busybox
export PATH=/bin
export DM_DISABLE_UDEV=1

$b mkdir -p /proc /sys /dev /run /n
$b mount -t proc proc /proc
$b mount -t sysfs sysfs /sys
$b mount -t devtmpfs devtmpfs /dev
$b mount -t tmpfs -o mode=0755,nosuid,nodev tmpfs /run
$b --install -s /bin

FAIL_PANIC=0

fail() {
  msg="kvmkit-init: FATAL: $*"
  echo "$msg" >&2
  [ -w /dev/console ] && echo "$msg" > /dev/console 2>/dev/null || true
  sync 2>/dev/null || true
  if [ "$FAIL_PANIC" = "1" ] && [ -w /proc/sysrq-trigger ]; then
    echo 1 > /proc/sys/kernel/sysrq 2>/dev/null || true
    echo c > /proc/sysrq-trigger 2>/dev/null || true
  fi
  reboot -f 2>/dev/null || true
  if [ -w /proc/sysrq-trigger ]; then
    echo 1 > /proc/sys/kernel/sysrq 2>/dev/null || true
    echo c > /proc/sysrq-trigger 2>/dev/null || true
  fi
  # Exiting PID 1 triggers a kernel panic (-> panic=1 reboot) even with CONFIG_MAGIC_SYSRQ=n.
  exit 1
}

# Load optional kernel modules baked for VM/generic kernels (board FIT kernels build drivers in).
if [ -r /modules.list ]; then
  while IFS= read -r mod; do
    [ -n "$mod" ] || continue
    modprobe "$mod" 2>/dev/null || true
  done < /modules.list
fi

[ -r /slot.env ] || fail "missing baked /slot.env"
[ -r /salt.bin ] || fail "missing baked /salt.bin"
# shellcheck disable=SC1091
. /slot.env

[ -n "${ROOT_HASH:-}" ] || fail "ROOT_HASH unset in /slot.env"
[ -n "${DATA_BLOCKS:-}" ] || fail "DATA_BLOCKS unset in /slot.env"
[ -n "${HASH_OFFSET:-}" ] || fail "HASH_OFFSET unset in /slot.env"
[ -n "${TOTAL_BYTES:-}" ] || fail "TOTAL_BYTES unset in /slot.env"
[ -n "${TOPLEVEL:-}" ] || fail "TOPLEVEL unset in /slot.env"

# The builder fixes the geometry before packaging this script.
MAX_SLOT_BYTES=@rootfsSlotBytes@
if [ "$TOTAL_BYTES" -gt "$MAX_SLOT_BYTES" ]; then
  fail "TOTAL_BYTES ($TOTAL_BYTES) exceeds $MAX_SLOT_BYTES byte slot ceiling"
fi

resolve_block_dev() {
  spec="$1"
  max_tenths="$2"
  i=0
  while [ "$i" -lt "$max_tenths" ]; do
    case "$spec" in
      PARTLABEL=*)
        wanted="${spec#PARTLABEL=}"
        for uev in /sys/class/block/*/uevent; do
          [ -r "$uev" ] || continue
          if grep -Fqx "PARTNAME=$wanted" "$uev" 2>/dev/null; then
            devname=$(sed -n 's/^DEVNAME=//p' "$uev" | head -n1)
            if [ -n "$devname" ] && [ -b "/dev/$devname" ]; then
              printf '/dev/%s\n' "$devname"
              return 0
            fi
          fi
        done
        ;;
      /dev/*)
        if [ -b "$spec" ]; then
          printf '%s\n' "$spec"
          return 0
        fi
        ;;
    esac
    sleep 0.1
    i=$((i + 1))
  done
  return 1
}

ROOTFS_SPEC="${ROOTFS_DEV:-PARTLABEL=rootfs}"
PERSIST_SPEC="${PERSIST_DEV:-PARTLABEL=userdata}"

rootfs_dev=$(resolve_block_dev "$ROOTFS_SPEC" 100) || fail "rootfs device not found: $ROOTFS_SPEC"

# Device mapper measures offsets and lengths in 512-byte sectors.
slot_sectors=$((MAX_SLOT_BYTES / 512))
device_bytes=$(blockdev --getsize64 "$rootfs_dev") || fail "cannot read rootfs device size"
expected_bytes=$((2 * MAX_SLOT_BYTES))
[ "$device_bytes" = "$expected_bytes" ] \
  || fail "rootfs device size does not match two slots (got $device_bytes bytes, expected $expected_bytes)"

# Both halves remain writable at the dm-linear layer so rugix-ctrl can write the inactive slot,
# while the active half is exclusively bound read-only underneath dm-verity (/dev/mapper/nix-store).
dmsetup create --noudevsync rootfs-a --table "0 $slot_sectors linear $rootfs_dev 0" \
  || fail "dmsetup create rootfs-a failed"
dmsetup create --noudevsync rootfs-b --table "0 $slot_sectors linear $rootfs_dev $slot_sectors" \
  || fail "dmsetup create rootfs-b failed"
dmsetup mknodes || fail "dmsetup mknodes failed"

# Probe both halves in userspace before opening panic-mode dm-verity so inspecting the
# non-matching half never triggers a kernel panic.
sb_block=$(( HASH_OFFSET / 4096 ))
root_block=$(( sb_block + 1 ))
match_a=0
match_b=0

for slot in a b; do
  dev="/dev/mapper/rootfs-$slot"
  [ -b "$dev" ] || continue
  magic=$(dd if="$dev" bs=4096 skip="$sb_block" count=1 2>/dev/null \
    | dd bs=1 count=8 2>/dev/null \
    | od -An -tx1 | tr -d ' \n')
  if [ "$magic" != "7665726974790000" ]; then
    continue
  fi
  got=$( { cat /salt.bin; dd if="$dev" bs=4096 skip="$root_block" count=1 2>/dev/null; } \
    | sha256sum | cut -d' ' -f1 )
  if [ "$got" = "$ROOT_HASH" ]; then
    if [ "$slot" = "a" ]; then
      match_a=1
    else
      match_b=1
    fi
  fi
done

mkdir -p /run/cryptsetup
matched_slot=""
if [ "$match_a" -eq 1 ] && [ "$match_b" -eq 0 ]; then
  matched_slot="a"
elif [ "$match_a" -eq 0 ] && [ "$match_b" -eq 1 ]; then
  matched_slot="b"
elif [ "$match_a" -eq 1 ] && [ "$match_b" -eq 1 ]; then
  # Both halves match the top root hash (e.g., an interrupted same-rootfs update).
  # Verify the full Merkle tree and data blocks in userspace before opening panic-mode
  # dm-verity so a torn Slot A falls back cleanly to intact Slot B without panicking.
  for slot in a b; do
    if veritysetup verify \
      --data-blocks="$DATA_BLOCKS" \
      --hash-offset="$HASH_OFFSET" \
      "/dev/mapper/rootfs-$slot" \
      "/dev/mapper/rootfs-$slot" \
      "$ROOT_HASH" >/dev/null 2>&1; then
      matched_slot="$slot"
      break
    fi
  done
  [ -n "$matched_slot" ] || fail "neither rootfs-a nor rootfs-b passes dm-verity verification"
else
  fail "neither rootfs-a nor rootfs-b passes dm-verity verification"
fi

veritysetup open \
  --panic-on-corruption \
  --error-as-corruption \
  --data-blocks="$DATA_BLOCKS" \
  --hash-offset="$HASH_OFFSET" \
  "/dev/mapper/rootfs-$matched_slot" \
  nix-store \
  "/dev/mapper/rootfs-$matched_slot" \
  "$ROOT_HASH" || fail "veritysetup open failed for slot $matched_slot"
dmsetup mknodes || true

[ -b /dev/mapper/nix-store ] || fail "/dev/mapper/nix-store missing after veritysetup open"

mount -t tmpfs -o mode=0755 tmpfs /n || fail "mount root tmpfs failed"
mkdir -p /n/nix/store /n/etc /n/persist /n/var /n/proc /n/sys /n/dev /n/run /n/tmp /n/root
chmod 1777 /n/tmp

mount -t erofs -o ro /dev/mapper/nix-store /n/nix/store || fail "mount erofs /nix/store failed"

# Record verified boot-slot state in root-owned /run/kvmkit-boot (0755 root:root).
mkdir -p /run/kvmkit-boot
chmod 0755 /run/kvmkit-boot
if [ "$matched_slot" = "a" ]; then
  printf 'A\n' > /run/kvmkit-boot/active-slot
else
  printf 'B\n' > /run/kvmkit-boot/active-slot
fi
printf '%s\n' "$ROOT_HASH" > /run/kvmkit-boot/verity-roothash
printf '%s\n' "${BOOT_FINGERPRINT:-$ROOT_HASH}" > /run/kvmkit-boot/boot-fingerprint
printf '0\n' > /run/kvmkit-boot/committed
chmod 0644 /run/kvmkit-boot/active-slot /run/kvmkit-boot/verity-roothash /run/kvmkit-boot/boot-fingerprint /run/kvmkit-boot/committed

# Mount writable /persist with non-interactive fsck; fall back to ephemeral tmpfs
# so degraded SSH recovery remains reachable if userdata is corrupt or missing.
persist_mounted=0
if [ -n "$PERSIST_SPEC" ] && [ "$PERSIST_SPEC" != "none" ]; then
  if persist_dev=$(resolve_block_dev "$PERSIST_SPEC" 30); then
    if [ -x /bin/e2fsck ]; then
      e2fsck -p "$persist_dev" >/dev/null 2>&1
      fsck_rc=$?
      # e2fsck returns 0 (clean) or 1 (errors corrected); >= 2 requires manual repair.
      if [ "$fsck_rc" -le 1 ]; then
        if mount -t ext4 -o nosuid,nodev,noexec "$persist_dev" /n/persist 2>/dev/null; then
          persist_mounted=1
        fi
      fi
    else
      if mount -t ext4 -o nosuid,nodev,noexec "$persist_dev" /n/persist 2>/dev/null; then
        persist_mounted=1
      fi
    fi
  fi
fi

if [ "$persist_mounted" -ne 1 ]; then
  mount -t tmpfs -o mode=0755,nosuid,nodev,noexec tmpfs /n/persist \
    || fail "degraded tmpfs mount for /persist failed"
  printf '1\n' > /run/kvmkit-boot/persist-degraded
  chmod 0644 /run/kvmkit-boot/persist-degraded
fi

[ -e /dev/fd ] || ln -sf /proc/self/fd /dev/fd
mount --move /proc /n/proc || fail "move /proc failed"
mount --move /sys /n/sys || fail "move /sys failed"
mount --move /dev /n/dev || fail "move /dev failed"
mount --move /run /n/run || fail "move /run failed"

exec switch_root /n "$TOPLEVEL/init"
fail "switch_root returned unexpectedly"

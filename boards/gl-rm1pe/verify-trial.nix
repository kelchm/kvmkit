# SPDX-License-Identifier: MIT
# Attach a real board pair as separate scratch devices in the ARM64 QEMU guest.
{ pkgs, packages, appliance, nixpkgs }:

let
  tests = import ../../os/tests/vm-verity-boot.nix {
    inherit pkgs nixpkgs;
    trial = {
      control = bootctl: import ./trial-control.nix { inherit pkgs bootctl; };
      drives = ''
        -drive file=${appliance.image}/boot.img,format=raw,if=virtio,readonly=on \
        -drive file=${appliance.image}/rootfs.verity.img,format=raw,if=virtio,snapshot=on'';
      verifyReadback = ''
        # Never touch the VM's own OS disks. Test a private, writable overlay
        # and a linear mapping with both open so last-close cannot hide stale data.
        raw=/dev/vdd
        mapped=/dev/mapper/slot-test
        sectors=$(blockdev --getsz "$raw") || fail "missing scratch disk"
        dmsetup create --noudevsync slot-test --table "0 $sectors linear $raw 0" || fail "map scratch disk"
        dmsetup mknodes slot-test || fail "scratch mapping unavailable"
        verify_pair() {
          ${packages.rm1pe-bootctl}/bin/rm1pe-bootctl verify-trial-pair \
            --fit /dev/vdc --rootfs "$1" >/dev/null
        }
        exec 7<"$mapped" 8<"$raw"
        dd if="$raw" of=/run/test-block bs=4096 count=1 status=none || fail "save test block"
        check_readback() {
          verify_pair "$1" || fail "invalid original pair via $1"
          dd if=/dev/zero of="$2" bs=4096 count=1 conv=notrunc,fsync status=none || fail "change via $2"
          if verify_pair "$1" 2>/run/verify-error; then fail "stale verified bytes via $1"; fi
          grep -Fq 'verity hash block' /run/verify-error || fail "unexpected readback failure"
          dd if=/run/test-block of="$2" bs=4096 count=1 conv=notrunc,fsync status=none || fail "restore via $2"
          verify_pair "$1" || fail "stale corruption via $1"
        }
        check_readback "$mapped" "$raw"
        check_readback "$raw" "$mapped"
        exec 7<&- 8<&-
        echo "VM_BLOCK_READBACK_PASS"
      '';
    };
  };
in
tests.vm-verity-boot

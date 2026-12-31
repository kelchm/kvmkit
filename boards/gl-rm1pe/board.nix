# SPDX-License-Identifier: MIT
# Composable NixOS board module for GL.iNet Comet PoE (GL-RM1PE, Rockchip RV1126B-P).
#
# Reference: docs/internals/boot-rm1pe.md, "BCB ordering" and "Factory MAC".

{ config, lib, pkgs, ... }:

let
  cfg = config.kvmkit.glRm1pe;
  bootctlBin = "${cfg.bootctlPackage}/bin/rm1pe-bootctl";

  factoryMacScript = pkgs.writeShellScript "rm1pe-factory-mac" ''
    set -euo pipefail

    factory_dev="/dev/disk/by-partlabel/factory"
    preferred_iface=${lib.escapeShellArg cfg.ethernetInterface}

    if [ ! -r "$factory_dev" ]; then
      echo "rm1pe-factory-mac: $factory_dev not present; skipping" >&2
      exit 0
    fi

    iface="$preferred_iface"
    if [ ! -d "/sys/class/net/$iface" ]; then
      if [ -d /sys/class/net/eth0 ]; then
        iface="eth0"
      else
        echo "rm1pe-factory-mac: neither $preferred_iface nor eth0 exists; skipping" >&2
        exit 0
      fi
    fi

    # Read-only extraction of 6-byte MAC at factory + 0x0a (never write to factory).
    raw_hex=$(${pkgs.coreutils}/bin/dd if="$factory_dev" bs=1 skip=10 count=6 status=none | ${pkgs.coreutils}/bin/od -An -tx1 -v | ${pkgs.coreutils}/bin/tr -d ' \n')
    if [ "''${#raw_hex}" -ne 12 ]; then
      echo "rm1pe-factory-mac: short read from $factory_dev at +0x0a; refusing to apply" >&2
      exit 1
    fi

    if [ "$raw_hex" = "000000000000" ] || [ "$raw_hex" = "ffffffffffff" ]; then
      echo "rm1pe-factory-mac: invalid zero or broadcast MAC ($raw_hex); refusing to apply" >&2
      exit 1
    fi

    first_octet=$((16#''${raw_hex:0:2}))
    if [ $((first_octet & 1)) -ne 0 ]; then
      echo "rm1pe-factory-mac: multicast MAC ($raw_hex) rejected" >&2
      exit 1
    fi

    mac="''${raw_hex:0:2}:''${raw_hex:2:2}:''${raw_hex:4:2}:''${raw_hex:6:2}:''${raw_hex:8:2}:''${raw_hex:10:2}"
    ${pkgs.iproute2}/bin/ip link set dev "$iface" address "$mac"
    echo "rm1pe-factory-mac: applied factory MAC to $iface"
  '';
in
{
  options.kvmkit.glRm1pe = {
    bootctlPackage = lib.mkOption {
      type = lib.types.package;
      default = pkgs.callPackage ./bootctl.nix { };
      description = "Package providing rm1pe-bootctl for Rugix custom boot-flow and BCB reconciliation.";
    };

    ethernetInterface = lib.mkOption {
      type = lib.types.str;
      default = "end0";
      description = "Primary Gigabit Ethernet interface name (falls back to eth0 if absent) receiving the read-only factory MAC.";
    };
  };

  config = {
    kvmkit.appliance = {
      boardId = lib.mkDefault "gl-rm1pe";
      persistDevice = lib.mkDefault "PARTLABEL=userdata";
      mediaDevice = lib.mkDefault "PARTLABEL=media";
      mediaFsType = lib.mkDefault "exfat";

      # Custom Rugix v1.5.1 boot-flow controller managing misc+16 KiB BCB and
      # recovery -> boot FIT promotion.
      rugixBootController = lib.mkDefault "/run/current-system/sw/bin/rm1pe-bootctl";
      healthCommit.trialControl = import ./trial-control.nix {
        inherit pkgs;
        bootctl = bootctlBin;
      };

      # Board-scoped Rugix slots: rootfs halves live on initramfs dm-linear
      # devices under boot groups a/b; the standalone gl-rm1pe-fit slot writes
      # directly to `recovery` outside boot groups (never overwriting `boot`
      # before a verified trial boot, and avoiding Rugix v1.5.1's active-slot
      # preflight rejection for slots shared across boot groups).
      rugixSlots = lib.mkDefault {
        rootfs-a = {
          type = "block";
          device = "/dev/mapper/rootfs-a";
        };
        rootfs-b = {
          type = "block";
          device = "/dev/mapper/rootfs-b";
        };
        "gl-rm1pe-fit" = {
          type = "block";
          device = "/dev/disk/by-partlabel/recovery";
        };
      };

      rugixBootGroups = lib.mkDefault {
        a.slots = {
          "gl-rm1pe-rootfs" = "rootfs-a";
        };
        b.slots = {
          "gl-rm1pe-rootfs" = "rootfs-b";
        };
      };
    };

    services.kvmkit = {
      enableUsbGadget = lib.mkDefault true;
      hardware.videoDevice = lib.mkDefault "/dev/kvmkit/capture";
      hardware.subdevDevice = lib.mkDefault "/dev/kvmkit/hdmi";
    };

    # Probe order assigns videoN and v4l-subdevN independently. Only the
    # LT6911C reports HDMI timings, while the first CIF stream supplies pixels.
    services.udev.extraRules = ''
      SUBSYSTEM=="video4linux", KERNEL=="v4l-subdev*", DRIVERS=="LT6911C", SYMLINK+="kvmkit/hdmi"
      SUBSYSTEM=="video4linux", KERNEL=="video*", DRIVERS=="rkcif", ATTR{name}=="stream_cif_mipi_id0", SYMLINK+="kvmkit/capture"
    '';

    # Apply permissions before systemd resolves the encoder's DeviceAllow path.
    systemd.services.kvmkitd = lib.mkIf config.services.kvmkit.enable {
      wants = [ "systemd-udev-settle.service" ];
      after = [ "systemd-udev-settle.service" ];
    };

    environment.systemPackages = [ cfg.bootctlPackage ];

    # Idempotently reconcile any interrupted misc+16 KiB BCB promotion on every boot
    # before multi-user.target and kvmkit-health-commit.service.
    systemd.services.rm1pe-bcb-reconcile = {
      description = "Reconcile GL-RM1PE misc BCB boot-recovery state";
      wantedBy = [ "multi-user.target" ];
      wants = [ "systemd-udev-settle.service" "systemd-tmpfiles-setup.service" ];
      requires = [
        "dev-disk-by\\x2dpartlabel-misc.device"
        "dev-disk-by\\x2dpartlabel-boot.device"
        "dev-disk-by\\x2dpartlabel-recovery.device"
      ];
      after = [
        "local-fs.target"
        "systemd-udev-settle.service"
        "systemd-tmpfiles-setup.service"
        "dev-disk-by\\x2dpartlabel-misc.device"
        "dev-disk-by\\x2dpartlabel-boot.device"
        "dev-disk-by\\x2dpartlabel-recovery.device"
      ];
      before = [ "multi-user.target" "kvmkit-health-commit.service" ];
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        ExecStart = "${bootctlBin} reconcile";
      };
    };

    systemd.services.kvmkit-health-commit = lib.mkIf config.kvmkit.appliance.healthCommit.enable {
      requires = [ "rm1pe-bcb-reconcile.service" ];
      after = [ "rm1pe-bcb-reconcile.service" ];
    };

    # Apply the board's factory MAC address from read-only factory+0x0a before
    # systemd-networkd brings up Ethernet. Never writes to the factory partition.
    systemd.services.rm1pe-factory-mac = {
      description = "Apply GL-RM1PE read-only factory MAC address";
      wantedBy = [ "network-pre.target" "multi-user.target" ];
      wants = [ "systemd-udev-settle.service" ];
      after = [ "systemd-udev-settle.service" ];
      before = [ "systemd-networkd.service" "network-pre.target" ];
      unitConfig = {
        ConditionPathExists = "/dev/disk/by-partlabel/factory";
      };
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        ExecStart = "${factoryMacScript}";
      };
    };
  };
}

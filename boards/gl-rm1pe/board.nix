# SPDX-License-Identifier: MIT
# Composable NixOS board module for GL.iNet Comet PoE (GL-RM1PE, Rockchip RV1126B-P).
#
# Reference: docs/internals/boot-rm1pe.md, "BCB ordering" and "Factory MAC".
# Kernel branch default is Rockchip develop-6.12; set
# `kvmkit.glRm1pe.kernelBranch = "develop-6.1";` if falling back during initial
# hardware bring-up (keeping the same GPT layout, FIT contract, and BCB flow).

{ config, lib, pkgs, ... }:

let
  cfg = config.kvmkit.glRm1pe;

  bootctlBin =
    if cfg.bootctlPackage != null then
      "${cfg.bootctlPackage}/bin/rm1pe-bootctl"
    else
      "/run/current-system/sw/bin/rm1pe-bootctl";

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
      type = lib.types.nullOr lib.types.package;
      default = null;
      description = "Package providing rm1pe-bootctl for Rugix custom boot-flow and BCB reconciliation.";
    };

    kernelBranch = lib.mkOption {
      type = lib.types.enum [ "develop-6.12" "develop-6.1" ];
      default = "develop-6.12";
      description = "Target Rockchip kernel branch metadata (develop-6.12 primary; develop-6.1 fallback option for hardware bring-up).";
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

      # Custom Rugix v1.5.1 boot-flow controller managing misc+16 KiB BCB and
      # recovery -> boot FIT promotion.
      rugixBootController = lib.mkDefault "/run/current-system/sw/bin/rm1pe-bootctl";

      # Board-scoped Rugix slots: rootfs halves live on initramfs dm-linear
      # devices; both boot groups stage trial FIT updates into `recovery`
      # (never overwriting `boot` directly before a verified trial boot).
      rugixSlots = lib.mkDefault {
        rootfs-a = {
          type = "block";
          device = "/dev/mapper/rootfs-a";
        };
        rootfs-b = {
          type = "block";
          device = "/dev/mapper/rootfs-b";
        };
        fit-recovery = {
          type = "block";
          device = "/dev/disk/by-partlabel/recovery";
        };
      };

      rugixBootGroups = lib.mkDefault {
        a.slots = {
          "gl-rm1pe-rootfs" = "rootfs-a";
          "gl-rm1pe-fit" = "fit-recovery";
        };
        b.slots = {
          "gl-rm1pe-rootfs" = "rootfs-b";
          "gl-rm1pe-fit" = "fit-recovery";
        };
      };
    };

    services.kvmkit = {
      enableUsbGadget = lib.mkDefault true;
      hardware = {
        videoDevice = lib.mkDefault "/dev/video0";
        subdevDevice = lib.mkDefault "/dev/v4l-subdev0";
        audioDevice = lib.mkDefault "hw:0,0";
        hidKeyboard = lib.mkDefault "/dev/hidg0";
        hidAbsMouse = lib.mkDefault "/dev/hidg1";
        hidRelMouse = lib.mkDefault "/dev/hidg2";
        gadgetRoot = lib.mkDefault "/sys/kernel/config/usb_gadget/kvmkit";
      };
    };

    environment.systemPackages = lib.optional (cfg.bootctlPackage != null) cfg.bootctlPackage;

    # Idempotently reconcile any interrupted misc+16 KiB BCB promotion on every boot
    # before multi-user.target and kvmkit-health-commit.service.
    systemd.services.rm1pe-bcb-reconcile = {
      description = "Reconcile GL-RM1PE misc BCB boot-recovery state";
      wantedBy = [ "multi-user.target" ];
      after = [ "local-fs.target" ];
      before = [ "multi-user.target" "kvmkit-health-commit.service" ];
      unitConfig = {
        ConditionPathExists = "/dev/disk/by-partlabel/misc";
      };
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        ExecStart = "${bootctlBin} reconcile";
      };
    };

    # Apply the board's factory MAC address from read-only factory+0x0a before
    # systemd-networkd brings up Ethernet. Never writes to the factory partition.
    systemd.services.rm1pe-factory-mac = {
      description = "Apply GL-RM1PE read-only factory MAC address";
      wantedBy = [ "network-pre.target" "multi-user.target" ];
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

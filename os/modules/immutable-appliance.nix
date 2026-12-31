{ config, lib, pkgs, modulesPath, ... }:

let
  cfg = config.kvmkit.appliance;
  tomlFormat = pkgs.formats.toml { };
  defaultRugixPkg = pkgs.callPackage ../packages/rugix.nix { };

  rootCertEntries = lib.imap0 (idx: certPath: {
    name = "rugix/roots/root-${toString idx}.crt";
    path = "/etc/rugix/roots/root-${toString idx}.crt";
    source = certPath;
  }) cfg.rugixRootCerts;

  rugixSystemConfig = {
    config-partition.disabled = true;
    data-partition.disabled = true;
    slots = cfg.rugixSlots;
    boot-groups = cfg.rugixBootGroups;
  }
  // lib.optionalAttrs (cfg.rugixBootController != null) {
    boot-flow = {
      type = "custom";
      controller = cfg.rugixBootController;
    };
  };

  rugixCtrlConfig = {
    install.auto-index = true;
    compatibility.require-bundle-components = true;
  }
  // lib.optionalAttrs (rootCertEntries != [ ]) {
    signatures = {
      roots = map (e: e.path) rootCertEntries;
      algorithms = cfg.rugixAllowedAlgorithms;
    };
  };

  # Rugix v1.5.1 forbids declaring both `version` and `value` on the same selector.
  rugixFloorComponent = {
    id = "kvmkit-appliance-floor";
    version = "${toString cfg.securityEpoch}.0.0";
    requires = [
      {
        id = "kvmkit.board";
        value = cfg.boardId;
      }
      {
        id = "kvmkit.security-epoch";
        version = ">=${toString cfg.securityEpoch}.0.0";
      }
    ];
  };

  clockFloorScript = pkgs.writeShellScript "kvmkit-clock-floor" ''
    set -euo pipefail

    build_epoch=0
    if [ -r /etc/os-release ]; then
      val=$(sed -n 's/^OS_BUILD_EPOCH="\?\([0-9][0-9]*\)"\?$/\1/p' /etc/os-release | head -n1 || true)
      if [ -n "$val" ]; then
        build_epoch="$val"
      fi
    fi

    floor="$build_epoch"

    # Only trust a saved epoch from root-owned /persist/kvmkit/clock-epoch (not symlinked,
    # owned by uid 0) so an unprivileged daemon cannot poison the monotonic clock floor.
    saved_file="/persist/kvmkit/clock-epoch"
    if [ ! -L "$saved_file" ] && [ -f "$saved_file" ]; then
      owner=$(stat -c '%u' "$saved_file" 2>/dev/null || echo "")
      if [ "$owner" = "0" ]; then
        saved=$(tr -d '[:space:]' < "$saved_file" 2>/dev/null || true)
        case "$saved" in
          ""|*[!0-9]*) ;;
          *)
            if [ "$saved" -gt "$floor" ]; then
              floor="$saved"
            fi
            ;;
        esac
      fi
    fi

    now=$(date -u +%s)
    if [ "$floor" -gt 0 ] && [ "$now" -lt "$floor" ]; then
      echo "kvmkit-clock-floor: clamping system clock forward from $now to $floor"
      date -u -s "@$floor" >/dev/null
    fi
  '';

  clockSaveScript = pkgs.writeShellScript "kvmkit-clock-save" ''
    set -euo pipefail

    # Skip saving when /persist booted in ephemeral degraded recovery mode.
    if [ -f /run/kvmkit-boot/persist-degraded ]; then
      exit 0
    fi
    if [ ! -d /persist/kvmkit ] || [ ! -w /persist/kvmkit ]; then
      exit 0
    fi

    now=$(date -u +%s)
    saved_file="/persist/kvmkit/clock-epoch"
    prev=0
    if [ ! -L "$saved_file" ] && [ -f "$saved_file" ]; then
      val=$(tr -d '[:space:]' < "$saved_file" 2>/dev/null || true)
      case "$val" in
        ""|*[!0-9]*) ;;
        *) prev="$val" ;;
      esac
    fi

    if [ "$now" -gt "$prev" ]; then
      tmp=$(mktemp /persist/kvmkit/.clock-epoch.XXXXXX)
      trap 'rm -f "$tmp"' EXIT
      printf '%s\n' "$now" > "$tmp"
      chmod 0644 "$tmp"
      chown root:root "$tmp"
      ${pkgs.coreutils}/bin/sync "$tmp"
      mv -f "$tmp" "$saved_file"
      ${pkgs.coreutils}/bin/sync /persist/kvmkit || true
      trap - EXIT
    fi
  '';

  trialControl = cfg.healthCommit.trialControl;

  healthCommitScript = pkgs.writeShellScript "kvmkit-health-commit" ''
    set -euo pipefail

    boot_dir="/run/kvmkit-boot"
    if [ -e "$boot_dir/persist-degraded" ]; then
      echo "kvmkit-health-commit: /persist is in degraded tmpfs recovery mode; refusing to commit" >&2
      exit 1
    fi

    if [ ! -s "$boot_dir/verity-roothash" ]; then
      echo "kvmkit-health-commit: missing $boot_dir/verity-roothash; refusing to commit" >&2
      exit 1
    fi

    if ! ${pkgs.gnugrep}/bin/grep -Eq '^/dev/mapper/nix-store /nix/store erofs ([^ ]*,)?ro(,| )' /proc/mounts; then
      echo "kvmkit-health-commit: /dev/mapper/nix-store is not mounted ro erofs at /nix/store; refusing to commit" >&2
      exit 1
    fi

    verity_status=$(DM_DISABLE_UDEV=1 ${pkgs.lvm2.bin}/bin/dmsetup status nix-store 2>/dev/null | ${pkgs.gnused}/bin/sed 's/[[:space:]]*$//' || true)
    case "$verity_status" in
      *" verity V"|*" verity "*" V") ;;
      *)
        echo "kvmkit-health-commit: nix-store dm-verity target is not valid ($verity_status); refusing to commit" >&2
        exit 1
        ;;
    esac

    ${lib.optionalString kvmEnabled ''
      # Wait for kvmkitd to serve /api/auth/session before committing the slot.
      ready=0
      i=0
      while [ "$i" -lt 60 ]; do
        # Allow a transient restart without waking a stopped socket service.
        if ${pkgs.systemd}/bin/systemctl is-active --quiet kvmkitd.service; then
          code=$(${pkgs.curl}/bin/curl -sSk -o /dev/null -w '%{http_code}' --max-time 2 ${lib.escapeShellArg cfg.healthCommit.probeUrl} || echo "000")
          if [ "$code" = "200" ]; then
            ready=1
            break
          fi
        fi
        sleep 0.5
        i=$((i + 1))
      done

      if [ "$ready" -ne 1 ]; then
        echo "kvmkit-health-commit: kvmkitd did not become healthy on ${cfg.healthCommit.probeUrl}" >&2
        exit 1
      fi
    ''}

    ${lib.optionalString config.networking.nftables.enable ''
      if ! ${pkgs.systemd}/bin/systemctl is-active --quiet nftables.service; then
        echo "kvmkit-health-commit: nftables.service is not active; refusing to commit" >&2
        exit 1
      fi
    ''}

    ${lib.optionalString cfg.sshEnable ''
      if ! ${pkgs.systemd}/bin/systemctl is-active --quiet sshd.service; then
        echo "kvmkit-health-commit: sshd.service is not active; refusing to commit" >&2
        exit 1
      fi
    ''}

    ${if cfg.rugixBootController != null then ''
      committed_file="$boot_dir/committed"
      current=$(tr -d '[:space:]' < "$committed_file" 2>/dev/null || echo "0")
      ${lib.optionalString (trialControl != null) ''
        # Only the confirmation unit supplies an argument. A failed board
        # check is a health failure, never a successful hold.
        if (( $# > 1 )) || { (( $# == 1 )) && ! [[ "$1" =~ ^[0-9a-f]{64}$ ]]; }; then
          echo "Expected the approved image SHA-256" >&2
          exit 1
        fi
        state=$(${trialControl} "$@")
        case "$state" in
          primary) ;;
          trial)
            if [ "$#" -ne 0 ] || [ "$current" != 0 ]; then
              echo "Unexpected unconfirmed trial state" >&2
              exit 1
            fi
            echo "Local checks passed. Trial is awaiting operator confirmation."
            exit 0
            ;;
          *) echo "Invalid trial status" >&2; exit 1 ;;
        esac
      ''}
      if [ "$current" != "1" ]; then
        ${cfg.rugixPackage}/bin/rugix-ctrl system commit
        tmp=$(mktemp "$boot_dir/.committed.XXXXXX")
        trap 'rm -f "$tmp"' EXIT
        printf '1\n' > "$tmp"
        chmod 0644 "$tmp"
        chown root:root "$tmp"
        mv -f "$tmp" "$committed_file"
        trap - EXIT
      fi
    '' else ''
      echo "kvmkit-health-commit: health checks passed, but no rugixBootController is configured; leaving /run/kvmkit-boot/committed at 0"
    ''}
  '';

  kvmEnabled = config.services.kvmkit.enable or false;
  httpsPort = cfg.firewall.httpsPort;
  webrtcUdpPort = cfg.firewall.webrtcUdpPort;
  probeHost =
    if !kvmEnabled then
      "127.0.0.1"
    else
      let
        addr = config.services.kvmkit.listenAddr;
        isBracketed = lib.hasPrefix "[" addr && lib.hasSuffix "]" addr;
      in
      if addr == "0.0.0.0" then
        "127.0.0.1"
      else if addr == "::" || addr == "[::]" then
        "[::1]"
      else if lib.hasInfix ":" addr && !isBracketed then
        "[${addr}]"
      else
        addr;
in
{
  imports = [
    "${modulesPath}/profiles/image-based-appliance.nix"
    "${modulesPath}/profiles/perlless.nix"
  ];

  options.kvmkit.appliance = {
    boardId = lib.mkOption {
      type = lib.types.str;
      default = "generic";
      description = "Board identifier baked into /etc/os-release and Rugix board-scoped slots.";
    };

    securityEpoch = lib.mkOption {
      type = lib.types.ints.positive;
      default = 1;
      description = "Monotonic anti-downgrade security epoch baked into /etc/os-release and Rugix floor checks.";
    };

    buildEpoch = lib.mkOption {
      type = lib.types.int;
      default = 1766707200;
      description = "Minimum Unix timestamp baked into /etc/os-release (OS_BUILD_EPOCH) for RTC-less clock clamping.";
    };

    persistDevice = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = "Optional block device path for /persist (mounted nosuid,nodev,noexec with initramfs degraded fallback).";
    };

    persistFsType = lib.mkOption {
      type = lib.types.enum [ "ext4" ];
      default = "ext4";
      description = "Filesystem type for /persist (matches initramfs e2fsck/ext4 recovery).";
    };

    mediaDevice = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = "Optional block device path for /var/lib/kvmkit/media (mounted nosuid,nodev,noexec,nofail).";
    };

    mediaFsType = lib.mkOption {
      type = lib.types.str;
      default = "ext4";
      description = "Filesystem type for /var/lib/kvmkit/media.";
    };

    sshEnable = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Enable key-only OpenSSH with persistent Ed25519 host key under /persist/ssh.";
    };

    chronyEnableNTS = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Enable Network Time Security (NTS) authentication in chrony.";
    };

    chronyServers = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [
        "time.cloudflare.com"
        "nts.netnod.se"
      ];
      description = "NTS-capable NTP servers configured for chrony.";
    };

    rugixPackage = lib.mkOption {
      type = lib.types.package;
      default = defaultRugixPkg;
      description = "Package providing userspace rugix-ctrl.";
    };

    rugixRootCerts = lib.mkOption {
      type = lib.types.listOf lib.types.path;
      default = [ ];
      description = "X.509 root CA certificates installed read-only under /etc/rugix/roots/ for CMS bundle verification.";
    };

    rugixAllowedAlgorithms = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ "ed25519" "ml-dsa-65" ];
      description = "Allowed CMS signature public-key algorithms for rugix-ctrl.";
    };

    rugixBootController = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = "Optional path to a custom Rugix boot-flow controller executable (type = custom).";
    };

    rugixSlots = lib.mkOption {
      type = lib.types.attrsOf (lib.types.attrsOf lib.types.anything);
      default = {
        rootfs-a = {
          type = "block";
          device = "/dev/mapper/rootfs-a";
        };
        rootfs-b = {
          type = "block";
          device = "/dev/mapper/rootfs-b";
        };
      };
      description = "Rugix slot table written to read-only /etc/rugix/system.toml.";
    };

    rugixBootGroups = lib.mkOption {
      type = lib.types.attrsOf (lib.types.attrsOf lib.types.anything);
      default = {
        a.slots = {
          "${cfg.boardId}-rootfs" = "rootfs-a";
        };
        b.slots = {
          "${cfg.boardId}-rootfs" = "rootfs-b";
        };
      };
      description = "Board-scoped Rugix boot groups written to read-only /etc/rugix/system.toml.";
    };

    firewall = {
      httpsPort = lib.mkOption {
        type = lib.types.port;
        default = if kvmEnabled then config.services.kvmkit.httpsPort else 443;
        description = "Inbound TCP port permitted for the KVM console.";
      };

      webrtcUdpPort = lib.mkOption {
        type = lib.types.port;
        default = if kvmEnabled then config.services.kvmkit.webrtcUdpPort else 3478;
        description = "Inbound UDP port permitted for single-port WebRTC ICE-lite.";
      };

      metricsPort = lib.mkOption {
        type = lib.types.nullOr lib.types.port;
        default = null;
        description = "Optional inbound TCP port for /metrics (only opened when metricsInterface is also set).";
      };

      metricsInterface = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        description = "Interface on which metricsPort is accepted by nftables.";
      };

      extraInputRules = lib.mkOption {
        type = lib.types.lines;
        default = "";
        description = "Additional nftables input chain rules contributed by feature modules.";
      };
    };

    healthCommit = {
      enable = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = "Enable post-boot health verification and Rugix slot commit service.";
      };

      trialControl = lib.mkOption {
        type = lib.types.nullOr lib.types.package;
        default = null;
        internal = true;
        description = "Immutable board helper that reports primary or trial after health checks, optionally confirming the supplied digest first.";
      };

      probeUrl = lib.mkOption {
        type = lib.types.str;
        default =
          let
            scheme = if (kvmEnabled && config.services.kvmkit.insecureHttp) then "http" else "https";
          in
          "${scheme}://${probeHost}:${toString httpsPort}/api/auth/session";
        description = "Local URL polled by kvmkit-health-commit.service to confirm kvmkitd readiness.";
      };
    };
  };

  config = {
    system.stateVersion = lib.mkDefault "26.11";
    system.etc.overlay.mutable = false;

    # Kernel and initramfs live outside the EROFS /nix/store image (inside the FIT or VM direct boot).
    boot.loader.grub.enable = lib.mkDefault false;
    boot.kernel.enable = lib.mkDefault false;
    boot.initrd.enable = lib.mkDefault false;
    boot.modprobeConfig.enable = lib.mkDefault false;
    environment.defaultPackages = lib.mkForce [ ];

    # Ephemeral tmpfs /, read-only dm-verity EROFS /nix/store, and restricted persistent partitions.
    fileSystems."/" = lib.mkDefault {
      device = "tmpfs";
      fsType = "tmpfs";
      options = [ "mode=0755" ];
    };

    fileSystems."/nix/store" = lib.mkDefault {
      device = "/dev/mapper/nix-store";
      fsType = "erofs";
      options = [ "ro" ];
      neededForBoot = true;
    };

    fileSystems."/persist" = lib.mkIf (cfg.persistDevice != null) (lib.mkDefault {
      device = cfg.persistDevice;
      fsType = cfg.persistFsType;
      options = [ "nosuid" "nodev" "noexec" "nofail" "x-systemd.device-timeout=5s" ];
    });

    fileSystems."/var/lib/kvmkit/media" = lib.mkIf (cfg.mediaDevice != null) (lib.mkDefault {
      device = cfg.mediaDevice;
      fsType = cfg.mediaFsType;
      # Mount existing exFAT media without unattended repairs. exFAT has no
      # Unix owners or mode bits, so assign them when mounting the volume.
      noCheck = cfg.mediaFsType == "exfat";
      options = [ "nosuid" "nodev" "noexec" "nofail" "x-systemd.device-timeout=10s" ]
        ++ lib.optionals (cfg.mediaFsType == "exfat") [ "dmask=0027" "fmask=0177" ]
        ++ lib.optionals (cfg.mediaFsType == "exfat" && kvmEnabled) [
          "uid=${toString config.users.users.kvmkit.uid}"
          "gid=${toString config.users.groups.kvmkit.gid}"
        ];
    });

    # Bake verified build epoch, anti-downgrade floor, and board ID into read-only /etc/os-release.
    system.nixos.extraOSReleaseArgs = {
      OS_BUILD_EPOCH = toString cfg.buildEpoch;
      KVMKIT_SECURITY_EPOCH = toString cfg.securityEpoch;
      KVMKIT_BOARD_ID = cfg.boardId;
    };

    # Hardware watchdog deadlines for automatic crash/hang recovery.
    systemd.settings.Manager = {
      RuntimeWatchdogSec = lib.mkDefault "30s";
      RebootWatchdogSec = lib.mkDefault "2min";
    };

    # Bound systemd-networkd-wait-online so an unplugged or air-gapped link never blocks boot.
    systemd.network.wait-online = {
      anyInterface = lib.mkDefault true;
      timeout = lib.mkDefault 10;
    };

    # Key-only OpenSSH with persistent Ed25519 host key under /persist/ssh.
    # Allow builds whose SSH keys are provisioned at runtime in /persist/ssh/authorized_keys
    # (password login remains strictly disabled via PasswordAuthentication = false).
    users.allowNoPasswordLogin = lib.mkDefault true;

    services.openssh = lib.mkIf cfg.sshEnable {
      enable = true;
      openFirewall = false;
      settings = {
        PasswordAuthentication = false;
        KbdInteractiveAuthentication = false;
        PermitRootLogin = "prohibit-password";
        AuthorizedKeysFile = "/persist/ssh/authorized_keys /etc/ssh/authorized_keys.d/%u";
      };
      hostKeys = lib.mkForce [
        {
          path = "/persist/ssh/ssh_host_ed25519_key";
          type = "ed25519";
        }
      ];
    };

    systemd.tmpfiles.rules =
      [ "d /persist/ssh 0700 root root -" ]
      ++ lib.optional (!kvmEnabled) "d /persist/kvmkit 0750 root root -";

    # NTS-capable chrony storing drift/NTS cookies under /persist/chrony.
    services.chrony = {
      enable = lib.mkDefault true;
      enableNTS = lib.mkDefault cfg.chronyEnableNTS;
      enableRTCTrimming = lib.mkDefault false;
      servers = lib.mkDefault cfg.chronyServers;
      directory = lib.mkDefault "/persist/chrony";
      makestep = {
        enable = true;
        threshold = 1.0;
        limit = 3;
      };
    };

    # Fail-closed nftables: allow only console ports + optional SSH/metrics/VPN,
    # drop all forwarding, and drop all new outbound traffic from UID kvmkit.
    networking.firewall.enable = false;
    networking.nftables.enable = true;
    systemd.services.nftables.after = [ "userborn.service" ];
    networking.nftables.tables.kvmkit = {
      family = "inet";
      content = ''
        chain input {
          type filter hook input priority filter; policy drop;
          iifname "lo" accept
          ct state established,related accept
          ct state invalid drop
          ip protocol icmp icmp type { echo-request, destination-unreachable, time-exceeded, parameter-problem } accept
          ip6 nexthdr icmpv6 icmpv6 type { echo-request, destination-unreachable, packet-too-big, time-exceeded, parameter-problem, nd-neighbor-solicit, nd-neighbor-advert, nd-router-advert } accept
          tcp dport ${toString httpsPort} accept
          udp dport ${toString webrtcUdpPort} accept
          ${lib.optionalString cfg.sshEnable "tcp dport 22 accept"}
          ${lib.optionalString (cfg.firewall.metricsPort != null && cfg.firewall.metricsInterface != null) ''iifname "${cfg.firewall.metricsInterface}" tcp dport ${toString cfg.firewall.metricsPort} accept''}
          ${cfg.firewall.extraInputRules}
        }

        chain forward {
          type filter hook forward priority filter; policy drop;
        }

        chain output {
          type filter hook output priority filter; policy accept;
          ct state established,related accept
          ${lib.optionalString kvmEnabled "meta skuid ${toString config.users.users.kvmkit.uid} drop"}
          oifname "lo" accept
        }
      '';
    };

    # Userspace-only rugix-ctrl configuration under read-only /etc/rugix/.
    environment.systemPackages = [
      cfg.rugixPackage
    ];

    environment.etc =
      {
        "rugix/system.toml".source = tomlFormat.generate "rugix-system.toml" rugixSystemConfig;
        "rugix/ctrl.toml".source = tomlFormat.generate "rugix-ctrl.toml" rugixCtrlConfig;
        "rugix/components/kvmkit-floor.toml".source = tomlFormat.generate "kvmkit-floor.toml" rugixFloorComponent;
      }
      // builtins.listToAttrs (map (entry: {
        name = entry.name;
        value = { source = entry.source; };
      }) rootCertEntries);

    # Monotonic RTC-less clock floor before kvmkitd, rugix-ctrl, and chronyd.
    systemd.services.kvmkit-clock-floor = {
      description = "Clamp RTC-less system clock forward to OS_BUILD_EPOCH / saved floor";
      wantedBy = [ "multi-user.target" ];
      after = [ "local-fs.target" ];
      before = [ "kvmkitd.service" "rugix-ctrl.service" "chronyd.service" ];
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        ExecStart = "${clockFloorScript}";
      };
    };

    systemd.services.kvmkit-clock-save = {
      description = "Persist monotonic clock floor to root-owned /persist/kvmkit/clock-epoch";
      wantedBy = [ "multi-user.target" ];
      after = [ "local-fs.target" "kvmkit-clock-floor.service" ];
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        ExecStart = "${clockSaveScript}";
        ExecStop = "${clockSaveScript}";
      };
    };

    systemd.timers.kvmkit-clock-save = {
      description = "Periodic monotonic clock floor save";
      wantedBy = [ "timers.target" ];
      timerConfig = {
        OnBootSec = "15min";
        OnUnitActiveSec = "1h";
        Unit = "kvmkit-clock-save-tick.service";
      };
    };

    systemd.services.kvmkit-clock-save-tick = {
      description = "Write monotonic clock floor tick";
      serviceConfig = {
        Type = "oneshot";
        ExecStart = "${clockSaveScript}";
      };
    };

    # A manual start must not start missing dependencies as a side effect.
    # The same local checks run again, even if the boot-time unit is active.
    systemd.services."kvmkit-confirm-trial@" = lib.mkIf
      (cfg.healthCommit.enable && cfg.rugixBootController != null && trialControl != null) {
      description = "Confirm a running kvmkit trial by image digest";
      after = [ "kvmkit-health-commit.service" ];
      unitConfig.Requisite = "kvmkit-health-commit.service";
      path = [ pkgs.coreutils ];
      serviceConfig = {
        Type = "oneshot";
        ExecStart = "${healthCommitScript} %i";
      };
    };

    # Post-boot health check and Rugix slot commit.
    systemd.services.kvmkit-health-commit = lib.mkIf cfg.healthCommit.enable {
      description = "Verify dm-verity, firewall, SSH, and kvmkitd readiness before committing active A/B slot";
      wantedBy = [ "multi-user.target" ];
      after =
        [ "kvmkit-clock-floor.service" ]
        ++ lib.optional config.networking.nftables.enable "nftables.service"
        ++ lib.optional cfg.sshEnable "sshd.service"
        ++ lib.optional kvmEnabled "kvmkitd.service";
      requires =
        [ "kvmkit-clock-floor.service" ]
        ++ lib.optional config.networking.nftables.enable "nftables.service"
        ++ lib.optional cfg.sshEnable "sshd.service"
        ++ lib.optional kvmEnabled "kvmkitd.service";
      path = [ pkgs.coreutils ];
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        ExecStart = "${healthCommitScript}";
      };
    };
  };
}

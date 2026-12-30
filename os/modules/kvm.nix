{ config, lib, pkgs, options, ... }:

let
  cfg = config.services.kvmkit;
  hasAppliance = options ? kvmkit && options.kvmkit ? appliance;
  applianceCfg = if hasAppliance then config.kvmkit.appliance else { };
  mediaMount = config.fileSystems."/var/lib/kvmkit/media" or null;
  defaultDaemonPkg = pkgs.callPackage ../packages/daemon.nix {
    kvmkitWeb = pkgs.callPackage ../packages/web.nix { };
  };

  formatHostPort = addr: port:
    let
      isBracketed = lib.hasPrefix "[" addr && lib.hasSuffix "]" addr;
      host = if lib.hasInfix ":" addr && !isBracketed then "[${addr}]" else addr;
    in
    "${host}:${toString port}";

  daemonConfigJson = pkgs.writeText "kvmkit-config.json" (builtins.toJSON {
    appliance_name = cfg.applianceName;
    board_id = cfg.boardId;
    listen_addr = formatHostPort cfg.listenAddr cfg.httpsPort;
    insecure_http = cfg.insecureHttp;
    metrics_listen_addr = cfg.metricsListenAddr;
    webrtc_udp_port = cfg.webrtcUdpPort;
    mock_mode = cfg.mockMode;
    auth = {
      auth_file = cfg.auth.authFile;
      declarative_path = cfg.auth.declarativePath;
      declarative_only = cfg.auth.declarativeOnly;
      totp_state_file = "/persist/kvmkit/state/totp-state.json";
      session_idle_secs = cfg.auth.sessionIdleSecs;
      session_max_age_secs = cfg.auth.sessionMaxAgeSecs;
      max_sessions = cfg.auth.maxSessions;
      enforce_file_permissions = cfg.auth.enforceFilePermissions;
    };
    tls = {
      cert_path = cfg.tls.certPath;
      key_path = cfg.tls.keyPath;
      fallback_dir = "/persist/kvmkit/state/tls";
      enforce_key_permissions = cfg.tls.enforceKeyPermissions;
    };
    switch = {
      kind = cfg.switch.kind;
      ports = cfg.switch.ports;
      hotkey_prefix = cfg.switch.hotkeyPrefix;
      key_hold_ms = cfg.switch.keyHoldMs;
      inter_key_ms = cfg.switch.interKeyMs;
      observe_timeout_ms = cfg.switch.observeTimeoutMs;
    };
    media = {
      enabled = cfg.media.enabled;
      directory = cfg.media.directory;
      min_free_bytes = cfg.media.minFreeBytes;
      max_upload_bytes = cfg.media.maxUploadBytes;
    };
    ipc_socket_path = "/run/kvmkit/control.sock";
    boot_state_dir = "/run/kvmkit-boot";
    state_dir = "/persist/kvmkit/state";
    hardware = {
      video_device = cfg.hardware.videoDevice;
      subdev_device = cfg.hardware.subdevDevice;
      audio_device = cfg.hardware.audioDevice;
      hid_keyboard = cfg.hardware.hidKeyboard;
      hid_abs_mouse = cfg.hardware.hidAbsMouse;
      hid_rel_mouse = cfg.hardware.hidRelMouse;
      gadget_root = cfg.hardware.gadgetRoot;
      udc_name = cfg.hardware.udcName;
    };
  });

  # USB HID report descriptors matching kvmkit_core::hid_keymap report sizes:
  # - hid.usb0: 8-byte boot keyboard
  # - hid.usb1: 6-byte absolute tablet mouse (5 buttons, 16-bit X/Y 0..32767, 8-bit wheel)
  # - hid.usb2: 4-byte relative mouse (5 buttons, 8-bit dX/dY/wheel)
  gadgetSetupScript = pkgs.writeShellScript "kvmkit-usb-gadget-setup" ''
    set -euo pipefail

    GADGET=${lib.escapeShellArg cfg.hardware.gadgetRoot}
    UDC_NAME=${lib.escapeShellArg (if cfg.hardware.udcName != null then cfg.hardware.udcName else "")}

    if [ ! -d /sys/kernel/config/usb_gadget ]; then
      echo "kvmkit-usb-gadget: /sys/kernel/config/usb_gadget unavailable" >&2
      exit 1
    fi

    if [ -z "$UDC_NAME" ]; then
      UDC_NAME=$(ls -1 /sys/class/udc 2>/dev/null | head -n1 || true)
    fi
    if [ -z "$UDC_NAME" ]; then
      echo "kvmkit-usb-gadget: no USB Device Controller found under /sys/class/udc" >&2
      exit 1
    fi

    mkdir -p "$GADGET"
    cd "$GADGET"

    # Unbind if already configured and unlink existing functions before updating descriptors
    # (Linux 6.12 f_hid returns -EBUSY when attributes are written while linked into a config).
    if [ -f UDC ] && [ -n "$(cat UDC)" ]; then
      printf '\n' > UDC
    fi
    rm -f \
      configs/c.1/hid.usb0 \
      configs/c.1/hid.usb1 \
      configs/c.1/hid.usb2 \
      configs/c.1/mass_storage.0

    # Pure HID class 00/00/00 (interface-defined); mass_storage stays unlinked by default.
    echo 0x1d6b > idVendor
    echo 0x0104 > idProduct
    echo 0x0100 > bcdDevice
    echo 0x0200 > bcdUSB
    echo 0x00 > bDeviceClass
    echo 0x00 > bDeviceSubClass
    echo 0x00 > bDeviceProtocol

    mkdir -p strings/0x409
    echo "kvmkit" > strings/0x409/manufacturer
    echo "kvmkit IP-KVM" > strings/0x409/product
    echo "00000001" > strings/0x409/serialnumber

    mkdir -p configs/c.1/strings/0x409
    echo "Pure HID" > configs/c.1/strings/0x409/configuration
    echo 250 > configs/c.1/MaxPower

    # Function 0: 8-byte boot keyboard (hidg0)
    mkdir -p functions/hid.usb0
    echo 1 > functions/hid.usb0/protocol
    echo 1 > functions/hid.usb0/subclass
    echo 8 > functions/hid.usb0/report_length
    printf '\x05\x01\x09\x06\xa1\x01\x05\x07\x19\xe0\x29\xe7\x15\x00\x25\x01\x75\x01\x95\x08\x81\x02\x95\x01\x75\x08\x81\x03\x95\x05\x75\x01\x05\x08\x19\x01\x29\x05\x91\x02\x95\x01\x75\x03\x91\x03\x95\x06\x75\x08\x15\x00\x25\x65\x05\x07\x19\x00\x29\x65\x81\x00\xc0' \
      > functions/hid.usb0/report_desc

    # Function 1: 6-byte absolute tablet mouse (hidg1)
    mkdir -p functions/hid.usb1
    echo 0 > functions/hid.usb1/protocol
    echo 0 > functions/hid.usb1/subclass
    echo 6 > functions/hid.usb1/report_length
    printf '\x05\x01\x09\x02\xa1\x01\x09\x01\xa1\x00\x05\x09\x19\x01\x29\x05\x15\x00\x25\x01\x95\x05\x75\x01\x81\x02\x95\x01\x75\x03\x81\x03\x05\x01\x09\x30\x09\x31\x15\x00\x26\xff\x7f\x35\x00\x46\xff\x7f\x75\x10\x95\x02\x81\x02\x09\x38\x15\x81\x25\x7f\x75\x08\x95\x01\x81\x06\xc0\xc0' \
      > functions/hid.usb1/report_desc

    # Function 2: 4-byte relative mouse (hidg2)
    mkdir -p functions/hid.usb2
    echo 2 > functions/hid.usb2/protocol
    echo 1 > functions/hid.usb2/subclass
    echo 4 > functions/hid.usb2/report_length
    printf '\x05\x01\x09\x02\xa1\x01\x09\x01\xa1\x00\x05\x09\x19\x01\x29\x05\x15\x00\x25\x01\x95\x05\x75\x01\x81\x02\x95\x01\x75\x03\x81\x03\x05\x01\x09\x30\x09\x31\x09\x38\x15\x81\x25\x7f\x75\x08\x95\x03\x81\x06\xc0\xc0' \
      > functions/hid.usb2/report_desc

    # Pre-create read-only mass_storage.0 (unlinked by default).
    # Keep lun.0/ro strictly root:root 0644 so unprivileged kvmkitd cannot flip it writable.
    mkdir -p functions/mass_storage.0/lun.0
    echo 1 > functions/mass_storage.0/lun.0/removable
    echo 1 > functions/mass_storage.0/lun.0/ro
    chown root:root functions/mass_storage.0/lun.0/ro
    chmod 0644 functions/mass_storage.0/lun.0/ro

    rm -f configs/c.1/mass_storage.0
    ln -sfn "$GADGET/functions/hid.usb0" configs/c.1/hid.usb0
    ln -sfn "$GADGET/functions/hid.usb1" configs/c.1/hid.usb1
    ln -sfn "$GADGET/functions/hid.usb2" configs/c.1/hid.usb2

    # Delegate only UDC, configs/c.1, and lun.0/file to kvmkit:kvmkit.
    chown kvmkit:kvmkit UDC configs/c.1 functions/mass_storage.0/lun.0/file
    chmod 0660 UDC functions/mass_storage.0/lun.0/file
    chmod 0750 configs/c.1

    printf '%s\n' "$UDC_NAME" > UDC
  '';
in
{
  options.services.kvmkit = {
    enable = lib.mkEnableOption "kvmkit IP-KVM daemon and local control socket";

    package = lib.mkOption {
      type = lib.types.package;
      default = defaultDaemonPkg;
      description = "Package providing kvmkitd and kvmkitctl.";
    };

    applianceName = lib.mkOption {
      type = lib.types.str;
      default = config.networking.hostName;
      description = "Human-readable appliance name shown in the web console.";
    };

    boardId = lib.mkOption {
      type = lib.types.str;
      default = applianceCfg.boardId or "generic";
      description = "Board identifier reported by kvmkitd.";
    };

    listenAddr = lib.mkOption {
      type = lib.types.str;
      default = "0.0.0.0";
      description = "IP address kvmkitd binds for HTTPS (or loopback HTTP in insecureHttp mode).";
    };

    httpsPort = lib.mkOption {
      type = lib.types.port;
      default = 443;
      description = "TCP port for HTTPS console and API.";
    };

    insecureHttp = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = "Allow plain HTTP (strictly loopback bind addresses only).";
    };

    webrtcUdpPort = lib.mkOption {
      type = lib.types.port;
      default = 3478;
      description = "Single UDP port for str0m WebRTC ICE-lite multiplexing.";
    };

    metricsListenAddr = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = "Optional separate bind address (host:port) for read-only Prometheus /metrics.";
    };

    mockMode = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = "Use mock capture, HID, gadget, and switch backends (for VM tests and development).";
    };

    enableUsbGadget = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = "Enable dedicated root oneshot kvmkit-usb-gadget.service for Linux configfs USB HID gadget.";
    };

    auth = {
      authFile = lib.mkOption {
        type = lib.types.str;
        default = "/persist/kvmkit/auth.json";
        description = "Mutable root-owned credential file (mode 0640 root:kvmkit).";
      };
      declarativePath = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        description = "Optional mandatory declarative credential JSON path (mode 0640/0440 root:kvmkit).";
      };
      declarativeOnly = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = "Ignore mutable authFile when true.";
      };
      sessionIdleSecs = lib.mkOption {
        type = lib.types.ints.positive;
        default = 8 * 3600;
        description = "Browser session idle timeout in seconds.";
      };
      sessionMaxAgeSecs = lib.mkOption {
        type = lib.types.ints.positive;
        default = 24 * 3600;
        description = "Browser session absolute lifetime in seconds.";
      };
      maxSessions = lib.mkOption {
        type = lib.types.ints.positive;
        default = 16;
        description = "Maximum concurrent browser sessions.";
      };
      enforceFilePermissions = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = "Enforce strict UID 0, GID kvmkit, mode 0640/0440 checks on auth files.";
      };
    };

    tls = {
      certPath = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        description = "Optional PEM certificate chain path.";
      };
      keyPath = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        description = "Optional PEM private key path (must be 0600 kvmkit:kvmkit).";
      };
      enforceKeyPermissions = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = "Enforce strict 0600 owner-only key permissions.";
      };
    };

    switch = {
      kind = lib.mkOption {
        type = lib.types.enum [ "none" "hid-hotkey" ];
        default = "none";
        description = "Downstream KVM switch control mode.";
      };
      ports = lib.mkOption {
        type = lib.types.listOf (lib.types.submodule {
          options = {
            port = lib.mkOption { type = lib.types.ints.between 1 255; };
            name = lib.mkOption { type = lib.types.str; };
          };
        });
        default = [ ];
        description = "Configured downstream KVM switch ports.";
      };
      hotkeyPrefix = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [ "ControlLeft" "ControlLeft" ];
        description = "DOM KeyboardEvent.code prefix sequence sent before the port digit.";
      };
      keyHoldMs = lib.mkOption {
        type = lib.types.ints.unsigned;
        default = 75;
        description = "Switch hotkey press duration in milliseconds.";
      };
      interKeyMs = lib.mkOption {
        type = lib.types.ints.unsigned;
        default = 250;
        description = "Delay between switch hotkey keystrokes in milliseconds.";
      };
      observeTimeoutMs = lib.mkOption {
        type = lib.types.ints.unsigned;
        default = 3500;
        description = "Video transition observation window in milliseconds.";
      };
    };

    media = {
      enabled = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = "Enable read-only virtual USB mass-storage media management.";
      };
      directory = lib.mkOption {
        type = lib.types.str;
        default = "/var/lib/kvmkit/media";
        description = "Directory containing read-only virtual media images.";
      };
      minFreeBytes = lib.mkOption {
        type = lib.types.ints.unsigned;
        default = 1024 * 1024 * 1024;
        description = "Minimum free bytes required on media filesystem after upload.";
      };
      maxUploadBytes = lib.mkOption {
        type = lib.types.ints.positive;
        default = 16 * 1024 * 1024 * 1024;
        description = "Maximum size in bytes for a single uploaded image.";
      };
    };

    hardware = {
      videoDevice = lib.mkOption {
        type = lib.types.str;
        default = "/dev/video0";
      };
      subdevDevice = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = "/dev/v4l-subdev0";
      };
      audioDevice = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = "hw:0,0";
      };
      hidKeyboard = lib.mkOption {
        type = lib.types.str;
        default = "/dev/hidg0";
      };
      hidAbsMouse = lib.mkOption {
        type = lib.types.str;
        default = "/dev/hidg1";
      };
      hidRelMouse = lib.mkOption {
        type = lib.types.str;
        default = "/dev/hidg2";
      };
      gadgetRoot = lib.mkOption {
        type = lib.types.str;
        default = "/sys/kernel/config/usb_gadget/kvmkit";
      };
      udcName = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
      };
    };
  };

  config = lib.mkIf cfg.enable {
    users.groups.kvmkit.gid = lib.mkDefault 988;
    users.users.kvmkit = {
      isSystemUser = true;
      uid = lib.mkDefault 988;
      group = "kvmkit";
      home = "/var/lib/kvmkit";
      createHome = false;
      shell = "${pkgs.util-linux}/bin/nologin";
    };

    environment.systemPackages = [ cfg.package ];

    environment.etc."kvmkit/config.json".source = daemonConfigJson;

    systemd.tmpfiles.rules = [
      "d /run/kvmkit 0750 root kvmkit -"
      "d /persist/kvmkit 0750 root kvmkit -"
      "d /persist/kvmkit/state 0700 kvmkit kvmkit -"
      "d /persist/kvmkit/tls 0750 root kvmkit -"
      "d /var/lib/kvmkit 0750 root kvmkit -"
    ] ++ lib.optional (mediaMount == null || mediaMount.fsType != "exfat")
      # exFAT supplies ownership at mount time. Leave the underlying tmpfs
      # directory unwritable by the daemon if the optional mount fails.
      "d /var/lib/kvmkit/media 0750 kvmkit kvmkit -";

    services.udev.extraRules = ''
      SUBSYSTEM=="hidg", KERNEL=="hidg*", OWNER="kvmkit", GROUP="kvmkit", MODE="0660"
      SUBSYSTEM=="video4linux", GROUP="video", MODE="0660"
      SUBSYSTEM=="media", GROUP="video", MODE="0660"
      SUBSYSTEM=="misc|mpp_class", KERNEL=="mpp_service", GROUP="video", MODE="0660"
      SUBSYSTEM=="misc", KERNEL=="rga", GROUP="video", MODE="0660"
      SUBSYSTEM=="dma_heap", GROUP="video", MODE="0660"
    '';

    systemd.services.kvmkit-usb-gadget = lib.mkIf cfg.enableUsbGadget {
      description = "Configure kvmkit pure-HID configfs USB gadget";
      unitConfig.RequiresMountsFor = "/sys/kernel/config";
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        ExecStart = gadgetSetupScript;
      };
    };

    systemd.sockets.kvmkitd = {
      description = "kvmkitd local administrative IPC socket";
      wantedBy = [ "sockets.target" ];
      socketConfig = {
        ListenStream = "/run/kvmkit/control.sock";
        DirectoryMode = "0750";
        SocketUser = "root";
        SocketGroup = "kvmkit";
        SocketMode = "0660";
      };
    };

    systemd.services.kvmkitd = {
      description = "kvmkit immutable IP-KVM daemon";
      wantedBy = [ "multi-user.target" ];
      # Wait for optional media before entering the service mount namespace.
      unitConfig.WantsMountsFor = lib.mkIf (cfg.media.enabled && mediaMount != null) mediaMount.mountPoint;
      requires =
        [ "kvmkitd.socket" ]
        ++ lib.optional config.networking.nftables.enable "nftables.service"
        ++ lib.optional hasAppliance "kvmkit-clock-floor.service"
        ++ lib.optional cfg.enableUsbGadget "kvmkit-usb-gadget.service";
      after =
        [ "network.target" "kvmkitd.socket" ]
        ++ lib.optional config.networking.nftables.enable "nftables.service"
        ++ lib.optional hasAppliance "kvmkit-clock-floor.service"
        ++ lib.optional cfg.enableUsbGadget "kvmkit-usb-gadget.service";

      serviceConfig = {
        Type = "simple";
        User = "kvmkit";
        Group = "kvmkit";
        SupplementaryGroups = [ "video" "audio" ];
        RuntimeDirectory = "kvmkit-daemon";
        RuntimeDirectoryMode = "0700";

        ExecStart = "${cfg.package}/bin/kvmkitd --config /etc/kvmkit/config.json";
        ExecReload = "${pkgs.coreutils}/bin/kill -HUP $MAINPID";
        Restart = "on-failure";
        RestartSec = "2s";

        ProtectSystem = "strict";
        ProtectHome = true;
        PrivateTmp = true;
        NoNewPrivileges = true;
        RestrictSUIDSGID = true;
        LockPersonality = true;
        RestrictNamespaces = true;
        SystemCallArchitectures = "native";
        SystemCallFilter = [ "@system-service" ];
        CapabilityBoundingSet = if cfg.httpsPort < 1024 then "CAP_NET_BIND_SERVICE" else "";
        AmbientCapabilities = if cfg.httpsPort < 1024 then "CAP_NET_BIND_SERVICE" else "";

        DevicePolicy = "closed";
        DeviceAllow = [
          "char-video4linux rw"
          "char-media rw"
          "char-hidg rw"
          "char-alsa rw"
          "char-dma_heap rw"
          "/dev/mpp_service rw"
        ];

        ReadWritePaths =
          [
            "/persist/kvmkit/state"
            "-/var/lib/kvmkit/media"
          ]
          ++ lib.optionals cfg.enableUsbGadget [
            "-${cfg.hardware.gadgetRoot}/UDC"
            "-${cfg.hardware.gadgetRoot}/configs/c.1"
            "-${cfg.hardware.gadgetRoot}/functions/mass_storage.0/lun.0/file"
          ];
      };
    };
  };
}

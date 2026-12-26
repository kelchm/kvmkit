{ config, lib, pkgs, ... }:

let
  cfg = config.kvmkit.features.vpnNetbird;
in
{
  options.kvmkit.features.vpnNetbird = {
    enable = lib.mkEnableOption "NetBird VPN overlay with persistent state under /persist/netbird";

    port = lib.mkOption {
      type = lib.types.port;
      default = 51820;
      description = "UDP port for NetBird WireGuard peer connections.";
    };

    interface = lib.mkOption {
      type = lib.types.str;
      default = "wt0";
      description = "NetBird tunnel interface name.";
    };

    setupKeyFile = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = "Optional path under /persist to a NetBird setup key file.";
    };

    trustInterface = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = "When true, allow all inbound traffic arriving on the NetBird interface.";
    };
  };

  config = lib.mkIf cfg.enable {
    services.netbird.ui.enable = false;
    services.netbird.clients.kvmkit = {
      name = "netbird";
      port = cfg.port;
      interface = cfg.interface;
      hardened = false;
      openFirewall = false;
      openInternalFirewall = false;
      environment = {
        NB_STATE_DIR = "/persist/netbird";
        NB_CONFIG = "/persist/netbird/config.json";
      };
      login = lib.mkIf (cfg.setupKeyFile != null) {
        enable = true;
        setupKeyFile = cfg.setupKeyFile;
      };
    };

    systemd.tmpfiles.rules = [
      "d /persist/netbird 0700 root root -"
    ];

    kvmkit.appliance.firewall.extraInputRules = ''
      udp dport ${toString cfg.port} accept
      ${lib.optionalString cfg.trustInterface ''iifname "${cfg.interface}" accept''}
    '';
  };
}

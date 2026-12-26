{ config, lib, pkgs, ... }:

let
  cfg = config.kvmkit.features.vpnTailscale;
in
{
  options.kvmkit.features.vpnTailscale = {
    enable = lib.mkEnableOption "Tailscale VPN overlay with persistent state under /persist/tailscale";

    port = lib.mkOption {
      type = lib.types.port;
      default = 41641;
      description = "UDP port for direct WireGuard peer connections.";
    };

    interfaceName = lib.mkOption {
      type = lib.types.str;
      default = "tailscale0";
      description = "Tailscale tunnel network interface name.";
    };

    authKeyFile = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = "Optional path under /persist to an auth key file for unattended login.";
    };

    extraUpFlags = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = "Extra flags passed to tailscale up when authKeyFile is configured.";
    };

    trustInterface = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = "When true, allow all inbound traffic arriving on the Tailscale interface.";
    };
  };

  config = lib.mkIf cfg.enable {
    services.tailscale = {
      enable = true;
      port = cfg.port;
      interfaceName = cfg.interfaceName;
      openFirewall = false;
      authKeyFile = cfg.authKeyFile;
      extraUpFlags = cfg.extraUpFlags;
      extraDaemonFlags = [
        "--state=/persist/tailscale/tailscaled.state"
        "--statedir=/persist/tailscale"
      ];
    };

    systemd.tmpfiles.rules = [
      "d /persist/tailscale 0700 root root -"
    ];

    systemd.services.tailscaled.serviceConfig.ReadWritePaths = [
      "/persist/tailscale"
    ];

    kvmkit.appliance.firewall.extraInputRules = ''
      udp dport ${toString cfg.port} accept
      ${lib.optionalString cfg.trustInterface ''iifname "${cfg.interfaceName}" accept''}
    '';
  };
}

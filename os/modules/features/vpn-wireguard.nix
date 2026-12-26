{ config, lib, pkgs, ... }:

let
  cfg = config.kvmkit.features.vpnWireguard;
in
{
  options.kvmkit.features.vpnWireguard = {
    enable = lib.mkEnableOption "WireGuard VPN tunnel with private key stored under /persist/wireguard";

    interface = lib.mkOption {
      type = lib.types.str;
      default = "wg0";
      description = "WireGuard network interface name.";
    };

    listenPort = lib.mkOption {
      type = lib.types.port;
      default = 51820;
      description = "UDP listen port for WireGuard.";
    };

    ips = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = "CIDR addresses assigned to the WireGuard interface.";
    };

    privateKeyFile = lib.mkOption {
      type = lib.types.str;
      default = "/persist/wireguard/private.key";
      description = "Path under /persist to the WireGuard private key file (0600 root:root).";
    };

    peers = lib.mkOption {
      type = lib.types.listOf (lib.types.submodule {
        options = {
          publicKey = lib.mkOption { type = lib.types.str; };
          presharedKeyFile = lib.mkOption {
            type = lib.types.nullOr lib.types.str;
            default = null;
          };
          allowedIPs = lib.mkOption {
            type = lib.types.listOf lib.types.str;
            default = [ ];
          };
          endpoint = lib.mkOption {
            type = lib.types.nullOr lib.types.str;
            default = null;
          };
          persistentKeepalive = lib.mkOption {
            type = lib.types.nullOr lib.types.int;
            default = 25;
          };
        };
      });
      default = [ ];
      description = "Configured WireGuard peers.";
    };

    trustInterface = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = "When true, allow all inbound traffic arriving on the WireGuard interface.";
    };
  };

  config = lib.mkIf cfg.enable {
    networking.wireguard.enable = true;
    networking.wireguard.interfaces.${cfg.interface} = {
      ips = cfg.ips;
      listenPort = cfg.listenPort;
      privateKeyFile = cfg.privateKeyFile;
      peers = cfg.peers;
    };

    systemd.tmpfiles.rules = [
      "d /persist/wireguard 0700 root root -"
    ];

    kvmkit.appliance.firewall.extraInputRules = ''
      udp dport ${toString cfg.listenPort} accept
      ${lib.optionalString cfg.trustInterface ''iifname "${cfg.interface}" accept''}
    '';
  };
}

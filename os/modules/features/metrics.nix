{ config, lib, ... }:

let
  cfg = config.kvmkit.features.metrics;
  parts = lib.splitString ":" cfg.listenAddr;
  port = lib.toInt (lib.last parts);
  rawHost = lib.concatStringsSep ":" (lib.init parts);
  host = lib.toLower (lib.removePrefix "[" (lib.removeSuffix "]" rawHost));
  isIpv6Loopback =
    builtins.match "(0{1,4}:){7}0{0,3}1" host != null
    || builtins.match "(:|(0{1,4}:)+):0{0,3}1" host != null
    || builtins.match "((0{1,4}:){5}|(:|(0{1,4}:)+):)ffff:127\\..*" host != null;
  isLoopback =
    host == "localhost"
    || lib.hasPrefix "127." host
    || isIpv6Loopback;
in
{
  options.kvmkit.features.metrics = {
    enable = lib.mkEnableOption "Read-only Prometheus /metrics listener scoped to an explicit interface";

    listenAddr = lib.mkOption {
      type = lib.types.str;
      default = "127.0.0.1:9100";
      description = "Explicit host:port bind address for the read-only /metrics listener.";
    };

    interface = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = "Network interface allowed by nftables to reach the /metrics port (null keeps it loopback-only).";
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = cfg.interface == null || !isLoopback;
        message = "kvmkit.features.metrics.interface cannot be set when listenAddr (${cfg.listenAddr}) binds a loopback address; bind the interface IP or a non-loopback address instead.";
      }
    ];

    services.kvmkit.metricsListenAddr = cfg.listenAddr;

    kvmkit.appliance.firewall = lib.mkIf (cfg.interface != null) {
      metricsPort = port;
      metricsInterface = cfg.interface;
    };
  };
}

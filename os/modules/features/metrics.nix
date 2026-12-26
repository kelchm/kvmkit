{ config, lib, ... }:

let
  cfg = config.kvmkit.features.metrics;
  port =
    let
      parts = lib.splitString ":" cfg.listenAddr;
    in
    lib.toInt (lib.last parts);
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
    services.kvmkit.metricsListenAddr = cfg.listenAddr;

    kvmkit.appliance.firewall = lib.mkIf (cfg.interface != null) {
      metricsPort = port;
      metricsInterface = cfg.interface;
    };
  };
}

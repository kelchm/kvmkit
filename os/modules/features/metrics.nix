{ config, lib, ... }:

let
  cfg = config.kvmkit.features.metrics;
  parts = lib.splitString ":" cfg.listenAddr;
  port = lib.toInt (lib.last parts);
  rawHost = lib.concatStringsSep ":" (lib.init parts);
  host = lib.toLower (lib.removePrefix "[" (lib.removeSuffix "]" rawHost));
  isZeroGroup = g: builtins.match "0{1,4}" g != null;
  isOneGroup = g: builtins.match "0{0,3}1" g != null;
  isHexGroup = g: builtins.match "[0-9a-f]{1,4}" g != null;
  isHex127Hi = g: builtins.match "7f[0-9a-f]{2}" g != null;
  isIpv4Loopback = s: builtins.match "127\\.[0-9]{1,3}\\.[0-9]{1,3}\\.[0-9]{1,3}" s != null;
  isIpv6Loopback =
    let
      halves = lib.splitString "::" host;
      groupsOf = s: if s == "" then [ ] else lib.splitString ":" s;
    in
    if builtins.length halves == 1 then
      let gs = groupsOf host; in
      (builtins.length gs == 8 && lib.all isZeroGroup (lib.init gs) && isOneGroup (lib.last gs))
      || (builtins.length gs == 7 && lib.all isZeroGroup (lib.take 6 gs) && builtins.elemAt gs 6 == "0.0.0.1")
      || (builtins.length gs == 7 && lib.all isZeroGroup (lib.take 5 gs) && builtins.elemAt gs 5 == "ffff" && isIpv4Loopback (builtins.elemAt gs 6))
      || (builtins.length gs == 8 && lib.all isZeroGroup (lib.take 5 gs) && builtins.elemAt gs 5 == "ffff" && isHex127Hi (builtins.elemAt gs 6) && isHexGroup (builtins.elemAt gs 7))
    else if builtins.length halves == 2 then
      let
        left = groupsOf (builtins.elemAt halves 0);
        right = groupsOf (builtins.elemAt halves 1);
        rlen = builtins.length right;
        total = builtins.length left + rlen;
      in
      (total <= 7 && rlen >= 1 && lib.all isZeroGroup (left ++ lib.init right) && isOneGroup (lib.last right))
      || (total <= 6 && rlen >= 1 && lib.all isZeroGroup (left ++ lib.init right) && lib.last right == "0.0.0.1")
      || (total <= 6 && rlen >= 2 && lib.all isZeroGroup (left ++ lib.take (rlen - 2) right) && builtins.elemAt right (rlen - 2) == "ffff" && isIpv4Loopback (lib.last right))
      || (total <= 7 && rlen >= 3 && lib.all isZeroGroup (left ++ lib.take (rlen - 3) right) && builtins.elemAt right (rlen - 3) == "ffff" && isHex127Hi (builtins.elemAt right (rlen - 2)) && isHexGroup (lib.last right))
    else
      false;
  isLoopback =
    host == "localhost"
    || isIpv4Loopback host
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

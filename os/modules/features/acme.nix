{ config, lib, pkgs, ... }:

let
  cfg = config.kvmkit.features.acme;

  installTlsHook = pkgs.writeShellScript "kvmkit-acme-install" ''
    set -euo pipefail
    src_dir="/persist/acme/${cfg.domain}"
    dst_dir="/persist/kvmkit/tls"

    install -d -m 0750 -o root -g kvmkit "$dst_dir"

    # Stage certificate and 0600 kvmkit:kvmkit private key atomically before SIGHUP reload.
    tmp_cert=$(mktemp "$dst_dir/.cert.pem.XXXXXX")
    tmp_key=$(mktemp "$dst_dir/.key.pem.XXXXXX")
    trap 'rm -f "$tmp_cert" "$tmp_key"' EXIT

    install -m 0644 -o root -g kvmkit "$src_dir/fullchain.pem" "$tmp_cert"
    install -m 0600 -o kvmkit -g kvmkit "$src_dir/key.pem" "$tmp_key"

    mv -f "$tmp_cert" "$dst_dir/cert.pem"
    mv -f "$tmp_key" "$dst_dir/key.pem"
    trap - EXIT

    if systemctl is-active --quiet kvmkitd.service; then
      systemctl reload kvmkitd.service
    fi
  '';
in
{
  options.kvmkit.features.acme = {
    enable = lib.mkEnableOption "Automated TLS certificate management via lego / security.acme";

    domain = lib.mkOption {
      type = lib.types.str;
      description = "FQDN for the appliance TLS certificate.";
    };

    email = lib.mkOption {
      type = lib.types.str;
      description = "Contact email address for ACME registration.";
    };

    dnsProvider = lib.mkOption {
      type = lib.types.str;
      description = "lego DNS-01 provider name (recommended for private LAN/VPN appliances).";
    };

    environmentFile = lib.mkOption {
      type = lib.types.str;
      default = "/persist/acme/dns.env";
      description = "Path under /persist to environment variables for the lego DNS provider (mode 0600 root:root).";
    };

    server = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = "Optional custom ACME directory URL (for example a private Step-CA server).";
    };
  };

  config = lib.mkIf cfg.enable {
    security.acme = {
      acceptTerms = true;
      defaults.email = cfg.email;
      defaults.server = lib.mkIf (cfg.server != null) cfg.server;
      certs.${cfg.domain} = {
        dnsProvider = cfg.dnsProvider;
        environmentFile = cfg.environmentFile;
        reloadServices = [ "kvmkit-acme-sync.service" ];
      };
    };

    # Privileged oneshot triggered by security.acme's root reloadServices hook so
    # the unprivileged acme unit never needs root privileges or access to kvmkit TLS dir.
    systemd.services.kvmkit-acme-sync = {
      description = "Install ACME certificate with 0600 kvmkit key and reload kvmkitd";
      wantedBy = [ "multi-user.target" ];
      before = [ "kvmkitd.service" ];
      unitConfig.ConditionPathExists = "/persist/acme/${cfg.domain}/fullchain.pem";
      serviceConfig = {
        Type = "oneshot";
        ExecStart = "${installTlsHook}";
      };
    };

    # Bind persistent ACME state into /var/lib/acme so renewals survive ephemeral tmpfs / reboots.
    systemd.tmpfiles.rules = [
      "d /persist/acme 0750 acme acme -"
      "d /var/lib/acme 0750 acme acme -"
    ];

    fileSystems."/var/lib/acme" = {
      device = "/persist/acme";
      fsType = "none";
      options = [ "bind" "nosuid" "nodev" "noexec" "nofail" ];
    };

    services.kvmkit.tls = {
      certPath = lib.mkDefault "/persist/kvmkit/tls/cert.pem";
      keyPath = lib.mkDefault "/persist/kvmkit/tls/key.pem";
    };
  };
}

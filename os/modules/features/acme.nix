{ config, lib, pkgs, ... }:

let
  cfg = config.kvmkit.features.acme;

  installTlsHook = pkgs.writeShellScript "kvmkit-acme-install" ''
    set -euo pipefail
    src_dir="/var/lib/acme/${cfg.domain}"
    dst_dir="/persist/kvmkit/tls"

    ${pkgs.coreutils}/bin/install -d -m 0750 -o root -g kvmkit "$dst_dir"

    # Stage certificate and 0600 kvmkit:kvmkit private key atomically with fsync before SIGHUP reload.
    tmp_cert=$(${pkgs.coreutils}/bin/mktemp "$dst_dir/.cert.pem.XXXXXX")
    tmp_key=$(${pkgs.coreutils}/bin/mktemp "$dst_dir/.key.pem.XXXXXX")
    trap '${pkgs.coreutils}/bin/rm -f "$tmp_cert" "$tmp_key"' EXIT

    ${pkgs.coreutils}/bin/install -m 0644 -o root -g kvmkit "$src_dir/fullchain.pem" "$tmp_cert"
    ${pkgs.coreutils}/bin/install -m 0600 -o kvmkit -g kvmkit "$src_dir/key.pem" "$tmp_key"
    ${pkgs.coreutils}/bin/sync "$tmp_cert" "$tmp_key"

    ${pkgs.coreutils}/bin/mv -f "$tmp_cert" "$dst_dir/cert.pem"
    ${pkgs.coreutils}/bin/mv -f "$tmp_key" "$dst_dir/key.pem"
    trap - EXIT

    if ${pkgs.systemd}/bin/systemctl is-active --quiet kvmkitd.service; then
      ${pkgs.systemd}/bin/systemctl reload kvmkitd.service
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
        # nixpkgs runs postRun as root (ExecStartPost=+) whenever a certificate is issued or renewed.
        postRun = "${installTlsHook}";
      };
    };

    # Allow acme-order-renew's root ExecStartPost=+ hook to write into /persist/kvmkit/tls under
    # ProtectSystem=strict; directory permissions (0750 root:kvmkit) still keep unprivileged acme out.
    systemd.services."acme-order-renew-${cfg.domain}".serviceConfig.ReadWritePaths = [
      "/persist/kvmkit/tls"
    ];

    # Create /persist/acme and /var/lib/acme via tmpfiles before bind-mounting /var/lib/acme,
    # avoiding any mount race against local-fs.target on a fresh /persist filesystem.
    systemd.tmpfiles.rules = [
      "d /persist/acme 0750 acme acme -"
      "d /var/lib/acme 0750 acme acme -"
    ];

    systemd.mounts = [
      {
        description = "Bind-mount persistent ACME state directory onto /var/lib/acme";
        what = "/persist/acme";
        where = "/var/lib/acme";
        type = "none";
        options = "bind,nosuid,nodev,noexec";
        unitConfig.DefaultDependencies = false;
        after = [ "local-fs.target" "systemd-tmpfiles-setup.service" ];
        requires = [ "systemd-tmpfiles-setup.service" ];
        conflicts = [ "umount.target" ];
        before = [
          "umount.target"
          "acme-setup.service"
          "acme-${cfg.domain}.service"
          "acme-order-renew-${cfg.domain}.service"
          "kvmkit-acme-sync.service"
        ];
        requiredBy = [
          "acme-setup.service"
          "acme-${cfg.domain}.service"
          "acme-order-renew-${cfg.domain}.service"
          "kvmkit-acme-sync.service"
        ];
      }
    ];

    # Sync the bootstrap or persisted ACME certificate into /persist/kvmkit/tls before kvmkitd starts.
    systemd.services.kvmkit-acme-sync = {
      description = "Install ACME certificate with 0600 kvmkit key before kvmkitd starts";
      wantedBy = [ "multi-user.target" ];
      after = [ "var-lib-acme.mount" "acme-${cfg.domain}.service" ];
      requires = [ "var-lib-acme.mount" ];
      wants = [ "acme-${cfg.domain}.service" ];
      before = [ "kvmkitd.service" ];
      unitConfig.ConditionPathExists = "/var/lib/acme/${cfg.domain}/fullchain.pem";
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
        ExecStart = "${installTlsHook}";
      };
    };

    systemd.services.kvmkitd = {
      after = [ "acme-${cfg.domain}.service" "kvmkit-acme-sync.service" ];
      wants = [ "acme-${cfg.domain}.service" "kvmkit-acme-sync.service" ];
    };

    services.kvmkit.tls = {
      certPath = lib.mkDefault "/persist/kvmkit/tls/cert.pem";
      keyPath = lib.mkDefault "/persist/kvmkit/tls/key.pem";
    };
  };
}

{ config, lib, pkgs, ... }:

let
  cfg = config.kvmkit.features.acme;

  installTlsHook = pkgs.writeShellScript "kvmkit-acme-install" ''
    set -euo pipefail
    src_dir="''${KVMKIT_ACME_SRC_DIR:-/var/lib/acme/${cfg.domain}}"
    dst_dir="''${KVMKIT_ACME_DST_DIR:-/persist/kvmkit/tls}"
    owner_user="''${KVMKIT_ACME_OWNER:-kvmkit}"
    owner_group="''${KVMKIT_ACME_GROUP:-kvmkit}"
    root_user="''${KVMKIT_ACME_ROOT_USER:-root}"
    skip_reload="''${KVMKIT_ACME_SKIP_RELOAD:-0}"

    tmp_cert=""
    tmp_key=""
    backup_cert=""
    boot_cert=""
    boot_key=""
    cleanup() {
      ${pkgs.coreutils}/bin/rm -f \
        ''${tmp_cert:+"$tmp_cert"} \
        ''${tmp_key:+"$tmp_key"} \
        ''${backup_cert:+"$backup_cert"} \
        ''${boot_cert:+"$boot_cert"} \
        ''${boot_key:+"$boot_key"}
    }
    trap cleanup EXIT

    verify_pair() {
      local cert_file="$1"
      local key_file="$2"
      [ -s "$cert_file" ] && [ -s "$key_file" ] || return 1
      ${pkgs.openssl}/bin/openssl x509 -in "$cert_file" -noout -checkend 0 >/dev/null 2>&1 || return 1
      local cert_pub key_pub
      cert_pub=$(${pkgs.openssl}/bin/openssl x509 -in "$cert_file" -pubkey -noout 2>/dev/null) || return 1
      key_pub=$(${pkgs.openssl}/bin/openssl pkey -in "$key_file" -pubout 2>/dev/null) || return 1
      [ -n "$cert_pub" ] && [ "$cert_pub" = "$key_pub" ]
    }

    install_pair() {
      local in_cert="$1"
      local in_key="$2"
      tmp_cert=$(${pkgs.coreutils}/bin/mktemp "$dst_dir/.cert.pem.XXXXXX")
      tmp_key=$(${pkgs.coreutils}/bin/mktemp "$dst_dir/.key.pem.XXXXXX")
      backup_cert=""

      ${pkgs.coreutils}/bin/install -m 0644 -o "$root_user" -g "$owner_group" "$in_cert" "$tmp_cert"
      ${pkgs.coreutils}/bin/install -m 0600 -o "$owner_user" -g "$owner_group" "$in_key" "$tmp_key"
      verify_pair "$tmp_cert" "$tmp_key"
      ${pkgs.coreutils}/bin/sync "$tmp_cert" "$tmp_key"

      if [ -f "$dst_dir/cert.pem" ] && [ ! -L "$dst_dir/cert.pem" ]; then
        backup_cert=$(${pkgs.coreutils}/bin/mktemp "$dst_dir/.cert.pem.prev.XXXXXX")
        ${pkgs.coreutils}/bin/install -m 0644 -o "$root_user" -g "$owner_group" "$dst_dir/cert.pem" "$backup_cert"
        ${pkgs.coreutils}/bin/sync "$backup_cert"
      fi

      ${pkgs.coreutils}/bin/mv -f "$tmp_cert" "$dst_dir/cert.pem"
      tmp_cert=""
      if ! ${pkgs.coreutils}/bin/mv -f "$tmp_key" "$dst_dir/key.pem"; then
        if [ -n "$backup_cert" ] && [ -f "$backup_cert" ]; then
          ${pkgs.coreutils}/bin/mv -f "$backup_cert" "$dst_dir/cert.pem" || true
          backup_cert=""
        else
          ${pkgs.coreutils}/bin/rm -f "$dst_dir/cert.pem" || true
        fi
        ${pkgs.coreutils}/bin/sync "$dst_dir" || true
        return 1
      fi
      tmp_key=""
      if [ -n "$backup_cert" ]; then
        ${pkgs.coreutils}/bin/rm -f "$backup_cert"
        backup_cert=""
      fi
      ${pkgs.coreutils}/bin/sync "$dst_dir" || true
    }

    ${pkgs.coreutils}/bin/install -d -m 0750 -o "$root_user" -g "$owner_group" "$dst_dir"

    if [ -r "$src_dir/fullchain.pem" ] && [ -r "$src_dir/key.pem" ] \
      && verify_pair "$src_dir/fullchain.pem" "$src_dir/key.pem"; then
      # Run install_pair outside the `if` condition so `set -e` stays active on all I/O and renames.
      install_pair "$src_dir/fullchain.pem" "$src_dir/key.pem"
      if [ "$skip_reload" != "1" ] && ${pkgs.systemd}/bin/systemctl is-active --quiet kvmkitd.service; then
        ${pkgs.systemd}/bin/systemctl reload kvmkitd.service
      fi
      exit 0
    fi

    # Upstream ACME files are missing or mismatched (for example after power loss between copies).
    # Remove broken upstream copies so the next ACME run re-provisions cleanly, never clobbering
    # an existing valid identity in $dst_dir.
    echo "WARNING: ACME certificate/key pair in $src_dir is incomplete or mismatched; triggering recovery" >&2
    ${pkgs.coreutils}/bin/rm -f "$src_dir/fullchain.pem" "$src_dir/cert.pem" "$src_dir/key.pem" "$src_dir/full.pem"

    if verify_pair "$dst_dir/cert.pem" "$dst_dir/key.pem"; then
      echo "WARNING: Keeping existing valid TLS identity in $dst_dir" >&2
      exit 0
    fi

    # Initial issuance was interrupted before any valid identity existed; install a short-lived
    # self-signed ECDSA P-256 bootstrap certificate so kvmkitd can still start until ACME recovers.
    boot_cert=$(${pkgs.coreutils}/bin/mktemp "$dst_dir/.bootstrap-cert.XXXXXX")
    boot_key=$(${pkgs.coreutils}/bin/mktemp "$dst_dir/.bootstrap-key.XXXXXX")
    ${pkgs.openssl}/bin/openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 \
      -nodes -days 7 -subj "/CN=${cfg.domain}" \
      -keyout "$boot_key" -out "$boot_cert" >/dev/null 2>&1
    install_pair "$boot_cert" "$boot_key"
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
      "-/persist/kvmkit/tls"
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

    # Sync the bootstrap or persisted ACME certificate into /persist/kvmkit/tls before kvmkitd starts,
    # recovering cleanly even if initial issuance was interrupted before fullchain.pem existed.
    systemd.services.kvmkit-acme-sync = {
      description = "Install ACME certificate with 0600 kvmkit key before kvmkitd starts";
      wantedBy = [ "multi-user.target" ];
      after = [ "var-lib-acme.mount" "acme-${cfg.domain}.service" ];
      requires = [ "var-lib-acme.mount" ];
      wants = [ "acme-${cfg.domain}.service" ];
      before = [ "kvmkitd.service" ];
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

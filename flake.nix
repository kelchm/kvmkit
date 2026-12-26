{
  description = "kvmkit — immutable dm-verity A/B IP-KVM OS, Rust KVM daemon, and Svelte 5 console";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/cdaea047fcab9e534ffff5011e32872ec500665d";
  };

  outputs = { self, nixpkgs }:
    let
      lib = nixpkgs.lib;
      devSystems = [ "aarch64-darwin" "aarch64-linux" "x86_64-linux" ];
      forAllSystems = lib.genAttrs devSystems;
      mkAppliance = import ./os/image/mk-appliance.nix { inherit nixpkgs; };
    in
    {
      lib = {
        inherit mkAppliance;
      };

      nixosModules = {
        immutable-appliance = ./os/modules/immutable-appliance.nix;
        kvm = ./os/modules/kvm.nix;
        vpn-tailscale = ./os/modules/features/vpn-tailscale.nix;
        vpn-netbird = ./os/modules/features/vpn-netbird.nix;
        vpn-wireguard = ./os/modules/features/vpn-wireguard.nix;
        acme = ./os/modules/features/acme.nix;
        metrics = ./os/modules/features/metrics.nix;
        board-gl-rm1pe = ./boards/gl-rm1pe/board.nix;
      };

      packages = forAllSystems (system:
        let
          pkgs = import nixpkgs { inherit system; };
          rugix = pkgs.callPackage ./os/packages/rugix.nix { };
          kvmkit-web = pkgs.callPackage ./os/packages/web.nix { };
          kvmkit-daemon = pkgs.callPackage ./os/packages/daemon.nix {
            kvmkitWeb = kvmkit-web;
          };
          rm1pe-bootctl = pkgs.callPackage ./boards/gl-rm1pe/bootctl.nix { };

          arm64Packages = lib.optionalAttrs (system == "aarch64-linux") (
            let
              rockchip-mpp = pkgs.callPackage ./platforms/rockchip-rv1126b/rockchip-mpp.nix { };
              rv1126b-kernel = pkgs.callPackage ./platforms/rockchip-rv1126b/kernel.nix { };
              mkRockchipFit = pkgs.callPackage ./platforms/rockchip-rv1126b/fit.nix { };
              kvmkit-daemon-rkmpp = pkgs.callPackage ./os/packages/daemon.nix {
                kvmkitWeb = kvmkit-web;
                enableRkmpp = true;
                rockchipMpp = rockchip-mpp;
              };
              glRm1peAppliance = mkAppliance {
                inherit system;
                boardId = "gl-rm1pe";
                rootfsDev = "PARTLABEL=rootfs";
                persistDev = "PARTLABEL=userdata";
                failPanic = true;
                boardModules = [
                  ./boards/gl-rm1pe/board.nix
                  ({ ... }: {
                    kvmkit.glRm1pe.bootctlPackage = rm1pe-bootctl;
                    services.kvmkit.package = kvmkit-daemon-rkmpp;
                  })
                ];
              };
              gl-rm1pe-fit = mkRockchipFit {
                name = "gl-rm1pe-fit";
                kernelImage = "${rv1126b-kernel}/Image";
                dtb = "${rv1126b-kernel}/rv1126bp-gl-rm1pe.dtb";
                initramfs = "${glRm1peAppliance.initramfs}/initramfs.cpio.zst";
              };
              gl-rm1pe-bundle = glRm1peAppliance.mkBundle {
                fitImage = "${gl-rm1pe-fit}/boot.img";
                version = "0.1.0";
              };
            in
            {
              inherit
                rockchip-mpp
                rv1126b-kernel
                kvmkit-daemon-rkmpp
                gl-rm1pe-fit
                gl-rm1pe-bundle;
              gl-rm1pe-rootfs = glRm1peAppliance.rootfsImage;
              gl-rm1pe-initramfs = glRm1peAppliance.initramfs;
            }
          );
        in
        {
          inherit rugix kvmkit-web kvmkit-daemon rm1pe-bootctl;
          default = kvmkit-daemon;
        } // arm64Packages);

      devShells = forAllSystems (system:
        let
          pkgs = import nixpkgs { inherit system; };
        in
        {
          default = pkgs.mkShell {
            packages = with pkgs; [
              cargo
              rustc
              rustfmt
              clippy
              cargo-deny
              nodejs_26
              pnpm
              git
            ] ++ lib.optionals pkgs.stdenv.hostPlatform.isLinux [
              erofs-utils
              cryptsetup
              e2fsprogs
              ubootTools
              dtc
            ];
          };
        });

      checks = forAllSystems (system:
        let
          pkgs = import nixpkgs { inherit system; };
          baseChecks = {
            public-ready-script-syntax = pkgs.runCommand "check-public-ready-syntax" {
              nativeBuildInputs = [ pkgs.bash pkgs.python3 ];
            } ''
              bash -n ${./scripts/check-public-ready.sh}
              bash -n ${./os/updater/sign-bundle.sh}
              bash -n ${./platforms/rockchip-rv1126b/scripts/mk-rockchip-fit.sh}
              bash -n ${./scripts/install-gl-rm1pe.sh}
              python3 -m py_compile ${./platforms/rockchip-rv1126b/scripts/mk-resource-img.py}
              touch $out
            '';
          };
          vmTests = import ./os/tests/vm-verity-boot.nix { inherit pkgs nixpkgs; };
          featureModulesEval =
            let
              featureAppliance = mkAppliance {
                inherit system;
                boardId = "eval-test";
                securityEpoch = 2;
                extraModules = [
                  {
                    networking.hostName = "kvm-feature-eval";
                    services.kvmkit = {
                      enable = true;
                      listenAddr = "::";
                      enableUsbGadget = true;
                    };
                    kvmkit.features = {
                      vpnTailscale = {
                        enable = true;
                        trustInterface = true;
                      };
                      vpnNetbird = {
                        enable = true;
                        trustInterface = true;
                      };
                      vpnWireguard = {
                        enable = true;
                        ips = [ "192.0.2.2/24" ];
                        peers = [
                          {
                            publicKey = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
                            allowedIPs = [ "192.0.2.0/24" ];
                          }
                        ];
                      };
                      acme = {
                        enable = true;
                        domain = "kvm.example.test";
                        email = "admin@example.test";
                        dnsProvider = "cloudflare";
                      };
                      metrics = {
                        enable = true;
                        listenAddr = "0.0.0.0:9100";
                        interface = "tailscale0";
                      };
                    };
                  }
                ];
              };
              cfg = featureAppliance.config;
              acmeCert = cfg.security.acme.certs."kvm.example.test";
              netbirdClient = cfg.services.netbird.clients.kvmkit;
              kvmkitTmpfiles = lib.filter (r: lib.hasPrefix "d /persist/kvmkit " r) cfg.systemd.tmpfiles.rules;
              toplevelDrv = builtins.unsafeDiscardStringContext featureAppliance.toplevel.drvPath;
            in
            assert acmeCert.postRun != "";
            assert acmeCert.reloadServices == [ ];
            assert netbirdClient.dir.state == "/persist/netbird";
            assert netbirdClient.environment.NB_STATE_DIR == "/persist/netbird";
            assert builtins.length kvmkitTmpfiles == 1;
            assert lib.elem "nftables.service" cfg.systemd.services.kvmkitd.requires;
            assert lib.elem "kvmkit-clock-floor.service" cfg.systemd.services.kvmkitd.requires;
            assert lib.elem "kvmkit-usb-gadget.service" cfg.systemd.services.kvmkitd.requires;
            assert lib.elem "acme-kvm.example.test.service" cfg.systemd.services.kvmkitd.after;
            assert lib.elem "kvmkit-acme-sync.service" cfg.systemd.services.kvmkitd.after;
            assert cfg.kvmkit.appliance.healthCommit.probeUrl == "https://[::1]:443/api/auth/session";
            assert cfg.systemd.services.kvmkitd.serviceConfig.CapabilityBoundingSet == "CAP_NET_BIND_SERVICE";
            assert cfg.systemd.services.kvmkitd.serviceConfig.AmbientCapabilities == "CAP_NET_BIND_SERVICE";
            assert !(cfg.boot.kernel.sysctl ? "net.ipv4.ip_unprivileged_port_start");
            pkgs.runCommand "kvmkit-feature-modules-eval" {
              nativeBuildInputs = [ pkgs.openssl pkgs.coreutils ];
            } ''
              # Exercise the evaluated ACME install hook across valid issuance,
              # interrupted renewal (mismatched upstream pair), and interrupted initial issuance.
              hook=${lib.escapeShellArg acmeCert.postRun}
              work="$TMPDIR/acme-test"
              mkdir -p "$work/src" "$work/dst" "$work/dst-init"
              me=$(id -un)
              grp=$(id -gn)

              openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 \
                -nodes -days 30 -subj "/CN=kvm.example.test" \
                -keyout "$work/k1.pem" -out "$work/c1.pem" 2>/dev/null
              openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 \
                -nodes -days 30 -subj "/CN=kvm.example.test" \
                -keyout "$work/k2.pem" -out "$work/c2.pem" 2>/dev/null

              # 1. Valid matching pair installs cleanly with 0600 private key.
              cp "$work/c1.pem" "$work/src/fullchain.pem"
              cp "$work/k1.pem" "$work/src/key.pem"
              KVMKIT_ACME_SRC_DIR="$work/src" \
              KVMKIT_ACME_DST_DIR="$work/dst" \
              KVMKIT_ACME_OWNER="$me" \
              KVMKIT_ACME_GROUP="$grp" \
              KVMKIT_ACME_ROOT_USER="$me" \
              KVMKIT_ACME_SKIP_RELOAD=1 \
                "$hook"
              cmp -s "$work/c1.pem" "$work/dst/cert.pem"
              cmp -s "$work/k1.pem" "$work/dst/key.pem"
              [ "$(stat -c '%a' "$work/dst/key.pem")" = "600" ]

              # 2. Interrupted renewal (c2 cert + k1 key mismatch) preserves working dst identity
              #    and cleans broken upstream fullchain.pem so ACME repairs on next run.
              cp "$work/c2.pem" "$work/src/fullchain.pem"
              cp "$work/k1.pem" "$work/src/key.pem"
              KVMKIT_ACME_SRC_DIR="$work/src" \
              KVMKIT_ACME_DST_DIR="$work/dst" \
              KVMKIT_ACME_OWNER="$me" \
              KVMKIT_ACME_GROUP="$grp" \
              KVMKIT_ACME_ROOT_USER="$me" \
              KVMKIT_ACME_SKIP_RELOAD=1 \
                "$hook"
              cmp -s "$work/c1.pem" "$work/dst/cert.pem"
              cmp -s "$work/k1.pem" "$work/dst/key.pem"
              [ ! -e "$work/src/fullchain.pem" ]

              # 3. Interrupted initial issuance (mismatched src, empty dst) generates a valid
              #    matching bootstrap pair so kvmkitd startup is never permanently wedged.
              cp "$work/c2.pem" "$work/src/fullchain.pem"
              cp "$work/k1.pem" "$work/src/key.pem"
              KVMKIT_ACME_SRC_DIR="$work/src" \
              KVMKIT_ACME_DST_DIR="$work/dst-init" \
              KVMKIT_ACME_OWNER="$me" \
              KVMKIT_ACME_GROUP="$grp" \
              KVMKIT_ACME_ROOT_USER="$me" \
              KVMKIT_ACME_SKIP_RELOAD=1 \
                "$hook"
              [ ! -e "$work/src/fullchain.pem" ]
              [ "$(stat -c '%a' "$work/dst-init/key.pem")" = "600" ]
              pub_c=$(openssl x509 -in "$work/dst-init/cert.pem" -pubkey -noout)
              pub_k=$(openssl pkey -in "$work/dst-init/key.pem" -pubout)
              [ "$pub_c" = "$pub_k" ]

              printf '%s\n' ${lib.escapeShellArg toplevelDrv} > "$out"
            '';
          glRm1peFitVerify =
            let
              armPkgs = self.packages.${system};
            in
            pkgs.runCommand "gl-rm1pe-fit-verify" {
              nativeBuildInputs = [ pkgs.bash pkgs.binutils pkgs.coreutils pkgs.gnugrep pkgs.jq ];
            } ''
              set -euo pipefail

              # 1. Confirm kvmkitd --features rkmpp dynamically linked against real librockchip_mpp.so.
              readelf -d ${armPkgs.kvmkit-daemon-rkmpp}/bin/kvmkitd | grep -Fq "librockchip_mpp.so"

              # 2. Verify the real GL-RM1PE FIT image with the real rm1pe-bootctl binary.
              verify_json=$(${armPkgs.rm1pe-bootctl}/bin/rm1pe-bootctl verify-fit ${armPkgs.gl-rm1pe-fit}/boot.img)
              # shellcheck disable=SC1091
              . ${armPkgs.gl-rm1pe-rootfs}/verity.env
              actual_hash=$(printf '%s\n' "$verify_json" | jq -r '.verity_roothash')
              [ "$actual_hash" = "$ROOT_HASH" ]
              [ "$(printf '%s\n' "$verify_json" | jq -r '.dtb_matches_resource')" = "true" ]

              # 3. Verify the generated Rugix bundle contains both board-scoped slots.
              test -s ${armPkgs.gl-rm1pe-bundle}/update.rugixb
              grep -Fq '"gl-rm1pe"' ${armPkgs.gl-rm1pe-bundle}/metadata.json

              # 4. Exercise install-gl-rm1pe.sh end-to-end on mock partitions with real FIT + bootctl.
              work="$TMPDIR/install-test"
              mkdir -p "$work/backup" "$work/dev"
              for p in uboot misc boot recovery factory; do
                printf 'mock-%s\n' "$p" > "$work/backup/$p.img"
              done
              (cd "$work/backup" && sha256sum uboot.img misc.img boot.img recovery.img factory.img > "$work/backup.sha256")

              fit_size=$(stat -c '%s' ${armPkgs.gl-rm1pe-fit}/boot.img)
              truncate -s $((32 * 1024 * 1024)) "$work/dev/boot" "$work/dev/recovery"
              truncate -s $((4 * 1024 * 1024)) "$work/dev/misc"
              # Place sentinel bytes right around misc + 16384..16416 to verify 32-byte isolation.
              printf 'PRE!' | dd of="$work/dev/misc" bs=1 seek=16380 count=4 conv=notrunc status=none
              printf 'POST' | dd of="$work/dev/misc" bs=1 seek=16416 count=4 conv=notrunc status=none
              truncate -s $((600 * 1024 * 1024)) "$work/dev/rootfs"
              printf 'fake-rootfs-payload\n' > "$work/rootfs.img"

              # Trial recovery-only writes only rootfs Slot B + recovery (boot untouched).
              bash ${./scripts/install-gl-rm1pe.sh} \
                --confirm-board gl-rm1pe \
                --backup-manifest "$work/backup.sha256" \
                --backup-dir "$work/backup" \
                --trial-recovery-only \
                --rootfs "$work/rootfs.img" \
                --fit ${armPkgs.gl-rm1pe-fit}/boot.img \
                --rootfs-dev "$work/dev/rootfs" \
                --recovery-dev "$work/dev/recovery" \
                --bootctl ${armPkgs.rm1pe-bootctl}/bin/rm1pe-bootctl

              # Promote copies verified recovery FIT -> boot with BCB ordering and clears only 32 B.
              bash ${./scripts/install-gl-rm1pe.sh} \
                --confirm-board gl-rm1pe \
                --backup-manifest "$work/backup.sha256" \
                --backup-dir "$work/backup" \
                --promote-boot \
                --fit ${armPkgs.gl-rm1pe-fit}/boot.img \
                --boot-dev "$work/dev/boot" \
                --recovery-dev "$work/dev/recovery" \
                --misc-dev "$work/dev/misc" \
                --bootctl ${armPkgs.rm1pe-bootctl}/bin/rm1pe-bootctl

              ${armPkgs.rm1pe-bootctl}/bin/rm1pe-bootctl verify-fit "$work/dev/boot" >/dev/null
              [ "$(dd if="$work/dev/misc" bs=1 skip=16380 count=4 status=none)" = "PRE!" ]
              [ "$(dd if="$work/dev/misc" bs=1 skip=16416 count=4 status=none)" = "POST" ]
              [ "$(dd if="$work/dev/misc" bs=1 skip=16384 count=32 status=none | tr -d '\0' | wc -c)" -eq 0 ]

              # Confirm protected partitions (uboot, factory) are rejected.
              if bash ${./scripts/install-gl-rm1pe.sh} \
                --confirm-board gl-rm1pe \
                --backup-manifest "$work/backup.sha256" \
                --promote-boot \
                --fit ${armPkgs.gl-rm1pe-fit}/boot.img \
                --boot-dev "$work/dev/uboot" \
                --recovery-dev "$work/dev/recovery" \
                --misc-dev "$work/dev/misc" \
                --dry-run 2>/dev/null; then
                echo "ERROR: install script accepted uboot target" >&2
                exit 1
              fi
              if bash ${./scripts/install-gl-rm1pe.sh} \
                --confirm-board gl-rm1pe \
                --backup-manifest "$work/backup.sha256" \
                --promote-boot \
                --fit ${armPkgs.gl-rm1pe-fit}/boot.img \
                --boot-dev "$work/dev/factory" \
                --recovery-dev "$work/dev/recovery" \
                --misc-dev "$work/dev/misc" \
                --dry-run 2>/dev/null; then
                echo "ERROR: install script accepted factory target" >&2
                exit 1
              fi

              printf '%s\n' "$verify_json" > "$out"
            '';
        in
        baseChecks
        // lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
          feature-modules-eval = featureModulesEval;
        }
        // lib.optionalAttrs (system == "aarch64-linux") {
          inherit (vmTests) vm-verity-boot vm-verity-corruption vm-persist-degraded rugix-bundle-check;
          gl-rm1pe-fit-verify = glRm1peFitVerify;
        });
    };
}

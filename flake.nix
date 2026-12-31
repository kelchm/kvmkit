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
      mkBoardSet = definitions: import ./os/image/board-set.nix {
        inherit nixpkgs mkAppliance definitions;
        packages = components;
      };
      targets = mkBoardSet (import ./boards/registry.nix);
      components = forAllSystems (system:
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
              kvmkit-daemon-rkmpp = pkgs.callPackage ./os/packages/daemon.nix {
                kvmkitWeb = kvmkit-web;
                enableRkmpp = true;
                rockchipMpp = rockchip-mpp;
              };
            in
            {
              inherit rockchip-mpp rv1126b-kernel kvmkit-daemon-rkmpp;
            }
          );
        in
        {
          inherit rugix kvmkit-web kvmkit-daemon rm1pe-bootctl;
          default = kvmkit-daemon;
        } // arm64Packages);

    in
    {
      lib = {
        inherit mkAppliance;
        inherit (targets) boards mkBoard;
        mkGlRm1pe = { extraModules ? [ ] }: targets.mkBoard {
          boardId = "gl-rm1pe";
          inherit extraModules;
        };
      };

      inherit (targets) templates;

      nixosModules = {
        immutable-appliance = ./os/modules/immutable-appliance.nix;
        kvm = ./os/modules/kvm.nix;
        vpn-tailscale = ./os/modules/features/vpn-tailscale.nix;
        vpn-netbird = ./os/modules/features/vpn-netbird.nix;
        vpn-wireguard = ./os/modules/features/vpn-wireguard.nix;
        acme = ./os/modules/features/acme.nix;
        metrics = ./os/modules/features/metrics.nix;
      } // targets.modules;

      packages = forAllSystems targets.packagesFor;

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
            release-staging = import ./os/tests/release-staging.nix {
              inherit pkgs;
              inherit (components.${system}) rugix;
            };
            board-registry = import ./os/tests/board-registry.nix {
              inherit pkgs mkBoardSet;
              project = self;
            };
            public-ready-script-syntax = pkgs.runCommand "check-public-ready-syntax" {
              nativeBuildInputs = [ pkgs.bash pkgs.python3 ];
            } ''
              bash -n ${./scripts/check-public-ready.sh}
              bash -n ${./os/updater/sign-bundle.sh}
              bash -n ${./platforms/rockchip-rv1126b/scripts/mk-rockchip-fit.sh}
              bash -n ${./scripts/install-gl-rm1pe.sh}
              PYTHONPYCACHEPREFIX="$TMPDIR/pycache" python3 -m py_compile ${./platforms/rockchip-rv1126b/scripts/mk-resource-img.py}
              touch $out
            '';
          };
          vmTests = import ./os/tests/vm-verity-boot.nix { inherit pkgs nixpkgs; };
          alternateSlots = import ./os/tests/vm-verity-boot.nix {
            inherit pkgs nixpkgs;
            rootfsSlotMiB = 384;
          };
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
          commonChecks = baseChecks
            // lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
              feature-modules-eval = featureModulesEval;
            }
            // lib.optionalAttrs (system == "aarch64-linux") {
              inherit (vmTests) vm-verity-boot vm-verity-corruption vm-persist-degraded vm-same-rootfs-fallback
                vm-slot-size-mismatch rugix-bundle-check;
              vm-alternate-slot-size = alternateSlots.vm-verity-boot;
              vm-confirm-trial = (import ./os/tests/vm-verity-boot.nix {
                inherit pkgs nixpkgs;
                operatorTrial = true;
              }).vm-verity-boot;
            };
        in
        targets.checksFor {
          inherit system commonChecks;
          sourceRevision = self.rev or null;
        });
    };
}

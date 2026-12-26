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
      };

      packages = forAllSystems (system:
        let
          pkgs = import nixpkgs { inherit system; };
          rugix = pkgs.callPackage ./os/packages/rugix.nix { };
          kvmkit-web = pkgs.callPackage ./os/packages/web.nix { };
          kvmkit-daemon = pkgs.callPackage ./os/packages/daemon.nix {
            kvmkitWeb = kvmkit-web;
          };
        in
        {
          inherit rugix kvmkit-web kvmkit-daemon;
          default = kvmkit-daemon;
        });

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
              nativeBuildInputs = [ pkgs.bash ];
            } ''
              bash -n ${./scripts/check-public-ready.sh}
              touch $out
            '';
          };
          vmTests = import ./os/tests/vm-verity-boot.nix { inherit pkgs nixpkgs; };
        in
        baseChecks
        // lib.optionalAttrs (system == "aarch64-linux") {
          inherit (vmTests) vm-verity-boot vm-verity-corruption rugix-bundle-check;
        });
    };
}

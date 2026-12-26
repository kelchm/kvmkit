{ nixpkgs }:

{ system ? "aarch64-linux"
, boardId ? "generic"
, securityEpoch ? 1
, buildEpoch ? 1766707200
, rootfsDev ? "PARTLABEL=rootfs"
, persistDev ? "PARTLABEL=userdata"
, failPanic ? false
, kernel ? null
, initramfsModules ? [ ]
, initramfsCompression ? "zstd"
, boardModules ? [ ]
, extraModules ? [ ]
}:

let
  pkgs = import nixpkgs { inherit system; };
  rugix = pkgs.callPackage ../packages/rugix.nix { };
  kvmkitWeb = pkgs.callPackage ../packages/web.nix { };
  kvmkitDaemon = pkgs.callPackage ../packages/daemon.nix { inherit kvmkitWeb; };

  mkErofsVerity = pkgs.callPackage ../verity/mk-erofs-verity.nix { };
  mkInitramfs = pkgs.callPackage ../initramfs/mk-initramfs.nix { };
  mkBundleFn = pkgs.callPackage ../updater/mk-bundle.nix { inherit rugix; };

  nixos = nixpkgs.lib.nixosSystem {
    inherit system;
    modules =
      [
        ../modules/immutable-appliance.nix
        ../modules/kvm.nix
        ../modules/features/vpn-tailscale.nix
        ../modules/features/vpn-netbird.nix
        ../modules/features/vpn-wireguard.nix
        ../modules/features/acme.nix
        ../modules/features/metrics.nix
        ({ lib, ... }: {
          kvmkit.appliance = {
            boardId = lib.mkDefault boardId;
            securityEpoch = lib.mkDefault securityEpoch;
            buildEpoch = lib.mkDefault buildEpoch;
            rugixPackage = lib.mkDefault rugix;
          };
          services.kvmkit = {
            enable = lib.mkDefault true;
            package = lib.mkDefault kvmkitDaemon;
          };
        })
      ]
      ++ boardModules
      ++ extraModules;
  };

  toplevel = nixos.config.system.build.toplevel;
  resolvedBoardId = nixos.config.kvmkit.appliance.boardId;
  resolvedSecurityEpoch = nixos.config.kvmkit.appliance.securityEpoch;

  rootfsImage = mkErofsVerity {
    name = "kvmkit-${resolvedBoardId}";
    inherit toplevel;
    boardId = resolvedBoardId;
    securityEpoch = resolvedSecurityEpoch;
  };

  initramfs = mkInitramfs {
    name = "kvmkit-${resolvedBoardId}-initramfs";
    inherit rootfsImage rootfsDev persistDev failPanic kernel;
    extraModules = initramfsModules;
    compression = initramfsCompression;
  };

  mkBundle =
    { fitImage ? null
    , version ? "0.1.0"
    , signCert ? null
    , signKey ? null
    , intermediateCerts ? [ ]
    }:
    mkBundleFn {
      boardId = resolvedBoardId;
      securityEpoch = resolvedSecurityEpoch;
      inherit rootfsImage fitImage version signCert signKey intermediateCerts;
    };
in
{
  inherit nixos toplevel rootfsImage initramfs mkBundle;
  inherit (nixos) config;
}

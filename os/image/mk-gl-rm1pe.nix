# SPDX-License-Identifier: MIT
# One board recipe for the shipped packages and downstream NixOS modules.
{ nixpkgs, packages, mkAppliance }:

{ extraModules ? [ ] }:

let
  system = "aarch64-linux";
  pkgs = import nixpkgs { inherit system; };
  kernelImage = "${packages.rv1126b-kernel}/Image";
  dtb = "${packages.rv1126b-kernel}/dtbs/rockchip/rv1126bp-gl-rm1pe.dtb";
  mkFit = pkgs.callPackage ../../platforms/rockchip-rv1126b/fit.nix { };

  appliance = mkAppliance {
    inherit system extraModules;
    boardId = "gl-rm1pe";
    rootfsDev = "PARTLABEL=rootfs";
    persistDev = "PARTLABEL=userdata";
    failPanic = true;
    fitKernel = kernelImage;
    fitDtb = dtb;
    boardModules = [
      ../../boards/gl-rm1pe/board.nix
      {
        kvmkit.glRm1pe.bootctlPackage = packages.rm1pe-bootctl;
        services.kvmkit.package = packages.kvmkit-daemon-rkmpp;
      }
    ];
  };

  fit = mkFit {
    inherit kernelImage dtb;
    initramfs = "${appliance.initramfs}/initramfs.cpio.zst";
  };
in
assert nixpkgs.lib.assertMsg (appliance.config.kvmkit.appliance.boardId == "gl-rm1pe")
  "mkGlRm1pe requires the gl-rm1pe board ID for its update slots. Set networking.hostName for a site name.";
appliance // {
  inherit fit;

  # Copy both files so an operator can transfer the directory without store symlinks.
  image = pkgs.runCommand "gl-rm1pe-image" {
    nativeBuildInputs = [ packages.rm1pe-bootctl ];
  } ''
    mkdir -p "$out"
    cd "$out"
    cp ${fit}/boot.img .
    cp ${appliance.rootfsImage}/rootfs.verity.img .
    rm1pe-bootctl verify-trial-pair --fit boot.img --rootfs rootfs.verity.img
    sha256sum boot.img rootfs.verity.img > SHA256SUMS
  '';

  mkBundle = { version ? packages.kvmkit-daemon-rkmpp.version }: appliance.mkBundle {
    inherit version;
    fitImage = "${fit}/boot.img";
  };
}

# SPDX-License-Identifier: MIT
# Only real board targets belong here. Keep metadata free of site-specific values.
{
  gl-rm1pe = {
    manufacturer = "GL.iNet";
    model = "Comet PoE (GL-RM1PE)";
    platform = "rockchip-rv1126b";
    system = "aarch64-linux";
    supportLevel = "preview";
    bootFormat = "rockchip-fit";
    identification = "manual";
    layoutVersion = 1;
    rootfsSlotMiB = 512;

    module = ./gl-rm1pe/board.nix;
    builder = import ./gl-rm1pe/image.nix;
    template = ../examples/gl-rm1pe;
    extraPackages = board: { fit = board.fit; };
    checks.fit-verify = import ./gl-rm1pe/verify.nix;
    checks.vm-confirm-trial = import ./gl-rm1pe/verify-trial.nix;
    staging = {
      # The board check must tie the listed install files to the update and emit the image identity.
      verificationCheck = "fit-verify";
      identityField = "boot_fingerprint";
      installFiles = {
        "boot.img" = "boot";
        "rootfs.verity.img" = "rootfs";
      };
    };
  };
}

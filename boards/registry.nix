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
    staging = checks: {
      verification = checks.gl-rm1pe-fit-verify;
      identityField = "boot_fingerprint";
      installFiles = {
        "boot.img" = "boot";
        "rootfs.verity.img" = "rootfs";
      };
    };
  };
}

# SPDX-License-Identifier: MIT
# Nix derivation wrapper around scripts/mk-rockchip-fit.sh producing a verified
# GL-RM1PE external-data FIT image (boot.img) and its SHA-256 checksum.

{ lib
, runCommand
, bash
, coreutils
, ubootTools
, dtc
, python3
}:

{ name ? "gl-rm1pe-fit"
, kernelImage
, dtb
, initramfs
}:

runCommand name {
  nativeBuildInputs = [
    bash
    coreutils
    ubootTools
    dtc
    python3
  ];
} ''
  set -euo pipefail
  mkdir -p "$out"

  MK_RESOURCE_IMG=${./scripts/mk-resource-img.py} \
  bash ${./scripts/mk-rockchip-fit.sh} \
    --kernel ${lib.escapeShellArg kernelImage} \
    --dtb ${lib.escapeShellArg dtb} \
    --initramfs ${lib.escapeShellArg initramfs} \
    --output "$out/boot.img"

  (cd "$out" && sha256sum boot.img > boot.img.sha256)
''

{ lib
, runCommand
, replaceVars
, pkgsStatic
, cpio
, zstd
, gzip
, makeModulesClosure
}:

{ name ? "kvmkit-initramfs"
, rootfsImage
, rootfsDev ? "PARTLABEL=rootfs"
, persistDev ? "PARTLABEL=userdata"
, failPanic ? false
, kernel ? null
, fitKernel ? null
, fitDtb ? null
, extraModules ? [ ]
, compression ? "zstd" # "zstd" | "gzip" | "none"
}:

assert lib.assertMsg ((import ../image/slot-size.nix).validBytes (rootfsImage.maxBytes or null))
  "Expected a root filesystem with a valid slot size in bytes";

let
  # Bake the packer's exact limit into /init, which the FIT boot fingerprint covers.
  initScript = replaceVars ./init.sh { rootfsSlotBytes = toString rootfsImage.maxBytes; };

  emptyFirmware = runCommand "kvmkit-empty-firmware" { } "mkdir -p $out/lib/firmware";

  # pkgsStatic.lvm2 defaults to onlyLib = true (libdevmapper.a only); build static dmsetup directly.
  dmsetupStatic = pkgsStatic.lvm2.overrideAttrs (_old: {
    pname = "dmsetup-static";
    buildPhase = ''
      runHook preBuild
      make -j "$NIX_BUILD_CORES" libdm.device-mapper
      make -j "$NIX_BUILD_CORES" -C libdm/dm-tools dmsetup.static
      runHook postBuild
    '';
    installPhase = ''
      mkdir -p "$out/bin"
      install -m 0755 libdm/dm-tools/dmsetup.static "$out/bin/dmsetup"
    '';
    postInstall = "";
    doInstallCheck = false;
  });

  modulesClosure =
    if kernel != null && extraModules != [ ] then
      makeModulesClosure {
        rootModules = extraModules;
        kernel = kernel.modules or kernel;
        firmware = emptyFirmware;
        allowMissing = true;
      }
    else
      null;

  ext =
    if compression == "zstd" then "cpio.zst"
    else if compression == "gzip" then "cpio.gz"
    else if compression == "none" then "cpio"
    else throw "Unsupported initramfs compression: ${compression}";

  compressCmd =
    if compression == "zstd" then "zstd -19 -T1 --quiet"
    else if compression == "gzip" then "gzip -n -9"
    else "cat";
in
if (fitKernel == null) != (fitDtb == null) then
  throw "mk-initramfs: fitKernel and fitDtb must both be null or both be set"
else
runCommand "${name}" {
  passthru = { inherit initScript; };
  nativeBuildInputs = [
    cpio
    zstd
    gzip
  ];
} ''
  set -euo pipefail

  mkdir -p root/bin root/etc root/lib "$out"

  cat > root/etc/e2fsck.conf <<'EOF'
[options]
broken_system_clock = true
EOF
  chmod 0444 root/etc/e2fsck.conf

  install -m 0755 ${initScript} root/init
  install -m 0755 ${pkgsStatic.busybox}/bin/busybox root/bin/busybox
  install -m 0755 ${pkgsStatic.cryptsetup.bin}/bin/veritysetup root/bin/veritysetup
  install -m 0755 ${dmsetupStatic}/bin/dmsetup root/bin/dmsetup
  install -m 0755 ${pkgsStatic.e2fsprogs.bin}/bin/e2fsck root/bin/e2fsck

  install -m 0444 ${rootfsImage}/salt.bin root/salt.bin
  # shellcheck disable=SC1091
  . ${rootfsImage}/verity.env
  ${if (fitKernel != null && fitDtb != null) then ''
    BOOT_FINGERPRINT=$( { cat ${lib.escapeShellArg fitKernel} ${lib.escapeShellArg fitDtb} root/init; printf '%s' "$ROOT_HASH"; } | sha256sum | cut -d' ' -f1 )
  '' else ''
    BOOT_FINGERPRINT="$ROOT_HASH"
  ''}
  cat ${rootfsImage}/verity.env > root/slot.env
  cat >> root/slot.env <<EOF
BOOT_FINGERPRINT=$BOOT_FINGERPRINT
ROOTFS_DEV=${rootfsDev}
PERSIST_DEV=${persistDev}
FAIL_PANIC=${if failPanic then "1" else "0"}
EOF
  chmod 0444 root/slot.env

  ${lib.optionalString (modulesClosure != null) ''
    cp -a ${modulesClosure}/lib/modules root/lib/
    cat > root/modules.list <<'EOF'
${lib.concatStringsSep "\n" extraModules}
EOF
  ''}

  # Normalize timestamps and build a byte-for-byte reproducible newc cpio archive.
  (
    cd root
    find . -exec touch -h -d @0 {} +
    find . -print0 | LC_ALL=C sort -z | cpio --null --reproducible -o -H newc -R 0:0 --quiet
  ) | ${compressCmd} > "$out/initramfs.${ext}"

  ln -s "initramfs.${ext}" "$out/initramfs"
  stat -c 'initramfs_bytes=%s' "$out/initramfs.${ext}" > "$out/size.txt"
''

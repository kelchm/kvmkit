# SPDX-License-Identifier: MIT
# Builds the Rockchip RV1126B Linux 6.12 kernel Image and board DTB from
# rockchip-linux/kernel develop-6.12 with isolated GPL-2.0-only patches and
# strict build-time Kconfig assertions.

{ lib
, gcc14Stdenv
, fetchurl
, flex
, bison
, bc
, perl
, python3
, openssl
, elfutils
, lz4
, zstd
, kmod
, rsync
, cpio
, which
, dtc
, boardDts ? ../../boards/gl-rm1pe/dts/rv1126bp-gl-rm1pe.dts
, boardDtbName ? "rv1126bp-gl-rm1pe.dtb"
}:

let
  boardDtsName = builtins.baseNameOf (toString boardDts);

  requiredEnabled = [
    "EXPERT"
    "HWSPINLOCK_ROCKCHIP"
    "ROCKCHIP_DVBM"
    "DM_VERITY"
    "BLK_DEV_DM"
    "MD"
    "DM_INIT"
    "EROFS_FS"
    "EROFS_FS_XATTR"
    "EROFS_FS_ZIP"
    "EROFS_FS_ZIP_ZSTD"
    "OVERLAY_FS"
    "EXT4_FS"
    "EXFAT_FS"
    "BLK_DEV_INITRD"
    "RD_ZSTD"
    "CGROUPS"
    "CGROUP_BPF"
    "CGROUP_PIDS"
    "MEMCG"
    "CGROUP_SCHED"
    "BPF_SYSCALL"
    "BPF_JIT"
    "SECCOMP"
    "NAMESPACES"
    "USER_NS"
    "NET_NS"
    "FHANDLE"
    "AUTOFS_FS"
    "TMPFS_XATTR"
    "TMPFS_POSIX_ACL"
    "PSI"
    "AUDIT"
    "TUN"
    "WIREGUARD"
    "IPV6"
    "NETFILTER"
    "NF_CONNTRACK"
    "NF_TABLES"
    "NF_TABLES_INET"
    "NFT_CT"
    "NFT_NAT"
    "NFT_MASQ"
    "NFT_REJECT"
    "NFT_LOG"
    "NFT_FIB_INET"
    "ROCKCHIP_MPP_SERVICE"
    "ROCKCHIP_MPP_RKVENC2"
    "ROCKCHIP_MPP_RKVDEC2"
    "ROCKCHIP_MULTI_RGA"
    "VIDEO_LT6911C"
    "USB_CONFIGFS"
    "USB_CONFIGFS_F_HID"
    "USB_CONFIGFS_MASS_STORAGE"
    "I2C_CHARDEV"
    "WATCHDOG"
    "DW_WATCHDOG"
    "PSTORE"
    "PSTORE_RAM"
    "DEBUG_LIST"
    "SCHED_STACK_END_CHECK"
  ];

  requiredDisabled = [
    "EMBEDDED"
    "IO_URING"
    "WERROR"
  ];
in
gcc14Stdenv.mkDerivation {
  pname = "linux-rockchip-rv1126b";
  version = "6.12.69-rk-470f9dcc";

  src = fetchurl {
    url = "https://github.com/rockchip-linux/kernel/archive/470f9dccbdc42e7b8a824d0a5c5640a10e9457d2.tar.gz";
    hash = "sha256-O22oZxQtJLfQKCdj3rwHKZL107zMjD3XyeaBhrAoSZA=";
  };

  patches = [
    ./patches/0001-media-lt6911c-port-dv-timings-to-pad-ops-and-version-sysfs.patch
    ./patches/0002-media-rkcif-guard-null-format-in-queue-setup.patch
    ./patches/0003-media-rkcif-vicap-buffer-init-fix.patch
    ./patches/0004-usb-gadget-f_hid-fix-get-report-reply-buffer-on-disable.patch
    ./patches/0005-media-lt6911c-measure-hdmi-timings-and-report-signal-loss.patch
  ];

  nativeBuildInputs = [
    flex
    bison
    bc
    perl
    python3
    openssl
    elfutils
    lz4
    zstd
    kmod
    rsync
    cpio
    which
    dtc
  ];

  buildInputs = [
    openssl
    elfutils
  ];

  hardeningDisable = [ "all" ];

  postPatch = ''
    patchShebangs scripts tools/bpf 2>/dev/null || true
    cp ${boardDts} "arch/arm64/boot/dts/rockchip/${boardDtsName}"
    if ! grep -Fqx "dtb-\$(CONFIG_ARCH_ROCKCHIP) += ${boardDtbName}" arch/arm64/boot/dts/rockchip/Makefile; then
      printf '\ndtb-$(CONFIG_ARCH_ROCKCHIP) += %s\n' ${lib.escapeShellArg boardDtbName} >> arch/arm64/boot/dts/rockchip/Makefile
    fi
  '';

  configurePhase = ''
    runHook preConfigure
    export ARCH=arm64
    export KBUILD_BUILD_TIMESTAMP="1970-01-01 00:00:00 UTC"
    export KBUILD_BUILD_USER="kvmkit"
    export KBUILD_BUILD_HOST="kvmkit"
    export HOME="$TMPDIR"

    make rv1126b_defconfig
    ./scripts/kconfig/merge_config.sh -m .config ${./config/appliance-6.12.config}
    make olddefconfig

    echo "Verifying resolved Kconfig symbols..."
    failed=0
    for sym in ${lib.concatStringsSep " " requiredEnabled}; do
      if ! grep -Fqx "CONFIG_$sym=y" .config; then
        echo "ERROR: expected CONFIG_$sym=y in resolved .config" >&2
        grep -E "^(# )?CONFIG_$sym[ =]" .config >&2 || true
        failed=1
      fi
    done

    for sym in ${lib.concatStringsSep " " requiredDisabled}; do
      if grep -Fqx "CONFIG_$sym=y" .config || grep -Fqx "CONFIG_$sym=m" .config; then
        echo "ERROR: expected CONFIG_$sym to be disabled in resolved .config" >&2
        grep -E "^CONFIG_$sym=" .config >&2 || true
        failed=1
      fi
    done

    if [ "$failed" -ne 0 ]; then
      exit 1
    fi
    runHook postConfigure
  '';

  buildPhase = ''
    runHook preBuild
    make -j"$NIX_BUILD_CORES" "rockchip/${boardDtbName}"
    make -j"$NIX_BUILD_CORES" Image KCFLAGS="-Wno-error"
    runHook postBuild
  '';

  installPhase = ''
    runHook preInstall
    mkdir -p "$out/dtbs/rockchip"
    cp arch/arm64/boot/Image "$out/Image"
    cp "arch/arm64/boot/dts/rockchip/${boardDtbName}" "$out/dtbs/rockchip/${boardDtbName}"
    cp .config "$out/config"
    runHook postInstall
  '';

  dontFixup = true;

  meta = with lib; {
    description = "Rockchip RV1126B Linux 6.12 kernel Image and board DTB for kvmkit";
    homepage = "https://github.com/rockchip-linux/kernel";
    license = licenses.gpl2Only;
    platforms = [ "aarch64-linux" ];
  };
}

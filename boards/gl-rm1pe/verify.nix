# SPDX-License-Identifier: MIT
# Verify the default board build, including a file-backed trial update and promotion.
{ pkgs, packages, appliance, ... }:

let
  inherit (pkgs) lib;
  inherit (appliance) image fit initramfs rootfsImage;
  bundle = appliance.mkBundle { };
  cfg = appliance.config;
  generatedSystemToml = cfg.environment.etc."rugix/system.toml".source;
  generatedCtrlToml = cfg.environment.etc."rugix/ctrl.toml".source;
  generatedFloorToml = cfg.environment.etc."rugix/components/kvmkit-floor.toml".source;
  captureConfig = cfg.environment.etc."kvmkit/config.json".source;
  media = cfg.fileSystems."/var/lib/kvmkit/media";
in
assert cfg.kvmkit.appliance.healthCommit.trialControl != null;
assert lib.elem "rm1pe-bcb-reconcile.service" cfg.systemd.services.kvmkit-health-commit.requires;
assert cfg.systemd.services."kvmkit-confirm-trial@".unitConfig.Requisite == "kvmkit-health-commit.service";
assert media.device == "PARTLABEL=media" && media.fsType == "exfat";
assert !media.autoFormat && media.noCheck;
assert lib.all (option: lib.elem option media.options) [
  "nosuid" "nodev" "noexec" "nofail"
  "uid=${toString cfg.users.users.kvmkit.uid}"
  "gid=${toString cfg.users.groups.kvmkit.gid}"
  "dmask=0027" "fmask=0177"
];
assert cfg.systemd.services.kvmkitd.unitConfig.WantsMountsFor == media.mountPoint;
assert !(lib.any (lib.hasPrefix "d ${media.mountPoint} ") cfg.systemd.tmpfiles.rules);
pkgs.runCommand "gl-rm1pe-fit-verify" {
  nativeBuildInputs = [
    pkgs.bash
    pkgs.binutils
    pkgs.bubblewrap
    pkgs.coreutils
    pkgs.cpio
    pkgs.dtc
    pkgs.gnugrep
    pkgs.gnused
    pkgs.jq
    pkgs.openssl
    pkgs.python3
    pkgs.ubootTools
    pkgs.util-linux
    pkgs.zstd
    packages.rugix
  ];
} ''
  set -euo pipefail

  (cd ${image} && sha256sum -c SHA256SUMS)

  # Verify the exact first-install files against the unsigned update,
  # independently of the file-backed installation and promotion below.
  rugix-bundler unpack ${bundle}/update.rugixb unpacked
  cmp ${image}/boot.img unpacked/payloads/boot.fit
  cmp ${image}/rootfs.verity.img unpacked/payloads/rootfs.verity.img
  test "$(ls -A unpacked/payloads)" = "$(printf '%s\n' boot.fit rootfs.verity.img)"
  rm -r unpacked

  # 1. Confirm kvmkitd --features rkmpp dynamically linked against real librockchip_mpp.so.
  readelf -d ${packages.kvmkit-daemon-rkmpp}/bin/kvmkitd | grep -Fq "librockchip_mpp.so"
  jq -e '.hardware | .video_device == "/dev/kvmkit/capture" and .subdev_device == "/dev/kvmkit/hdmi"' ${captureConfig} >/dev/null

  # 2. Verify the real GL-RM1PE FIT image with the real rm1pe-bootctl binary,
  #    including cryptographic BOOT_FINGERPRINT binding kernel + DTB + /init + ROOT_HASH
  #    and full dm-verity Merkle tree + extent validation.
  verify_json=$(${packages.rm1pe-bootctl}/bin/rm1pe-bootctl verify-fit ${fit}/boot.img)
  # shellcheck disable=SC1091
  . ${rootfsImage}/verity.env
  expected_fp=$( { cat ${packages.rv1126b-kernel}/Image ${packages.rv1126b-kernel}/dtbs/rockchip/rv1126bp-gl-rm1pe.dtb ${initramfs.initScript}; printf '%s' "$ROOT_HASH"; } | sha256sum | cut -d' ' -f1 )
  actual_hash=$(printf '%s\n' "$verify_json" | jq -r '.verity_roothash')
  actual_fp=$(printf '%s\n' "$verify_json" | jq -r '.boot_fingerprint')
  [ "$actual_hash" = "$ROOT_HASH" ]
  [ "$actual_fp" = "$expected_fp" ]
  [ "$(printf '%s\n' "$verify_json" | jq -r '.dtb_matches_resource')" = "true" ]
  ${packages.rm1pe-bootctl}/bin/rm1pe-bootctl verify-trial-pair \
    --fit ${image}/boot.img \
    --rootfs ${image}/rootfs.verity.img >/dev/null

  # Confirm a truncated rootfs preserving superblock + top hash block fails full Merkle verification.
  trunc_rootfs="$TMPDIR/truncated-rootfs.verity.img"
  dd if=${rootfsImage}/rootfs.verity.img of="$trunc_rootfs" bs=4096 count=$(( HASH_OFFSET / 4096 + 2 )) status=none
  if ${packages.rm1pe-bootctl}/bin/rm1pe-bootctl verify-trial-pair \
    --fit ${fit}/boot.img \
    --rootfs "$trunc_rootfs" 2>/dev/null; then
    echo "ERROR: verify-trial-pair accepted a truncated dm-verity tree" >&2
    exit 1
  fi

  # 3. Verify generated GL-RM1PE Rugix system.toml defines standalone gl-rm1pe-fit slot
  #    outside boot-groups, and exercise REAL rugix-ctrl v1.5.1 update install + reboot + commit
  #    promoting the new FIT cleanly over a valid prior kvmkit FIT.
  grep -Fq '[slots.gl-rm1pe-fit]' ${generatedSystemToml}
  if grep -Eq '^[[:space:]]*"gl-rm1pe-fit"[[:space:]]*=' ${generatedSystemToml}; then
    echo "ERROR: gl-rm1pe-fit must not appear inside [boot-groups.*.slots]" >&2
    exit 1
  fi

  rugix_work="$TMPDIR/rugix-e2e"
  mkdir -p "$rugix_work"/{keys,etc/components,etc/roots,run-rugix,var-rugix,boot-state,persist,slots,prior-initrd}

  # Build an authentic valid prior FIT (different kernel bytes -> distinct BOOT_FINGERPRINT)
  # so Rugix OTA promotion runs from a real valid prior Slot A FIT without corrupting boot.
  printf 'prior-kernel-image-v0\n' > "$rugix_work/prior-Image"
  prior_fp=$( { cat "$rugix_work/prior-Image" ${packages.rv1126b-kernel}/dtbs/rockchip/rv1126bp-gl-rm1pe.dtb ${initramfs.initScript}; printf '%s' "$ROOT_HASH"; } | sha256sum | cut -d' ' -f1 )
  [ "$prior_fp" != "$expected_fp" ]
  install -m 0755 ${initramfs.initScript} "$rugix_work/prior-initrd/init"
  install -m 0444 ${rootfsImage}/salt.bin "$rugix_work/prior-initrd/salt.bin"
  cat ${rootfsImage}/verity.env > "$rugix_work/prior-initrd/slot.env"
  printf 'BOOT_FINGERPRINT=%s\n' "$prior_fp" >> "$rugix_work/prior-initrd/slot.env"
  (
    cd "$rugix_work/prior-initrd"
    find . -exec touch -h -d @0 {} +
    find . -print0 | LC_ALL=C sort -z | cpio --null --reproducible -o -H newc -R 0:0 --quiet
  ) | zstd -19 -T1 --quiet > "$rugix_work/prior-initramfs.cpio.zst"
  MK_RESOURCE_IMG=${../../platforms/rockchip-rv1126b/scripts/mk-resource-img.py} \
  bash ${../../platforms/rockchip-rv1126b/scripts/mk-rockchip-fit.sh} \
    --kernel "$rugix_work/prior-Image" \
    --dtb ${packages.rv1126b-kernel}/dtbs/rockchip/rv1126bp-gl-rm1pe.dtb \
    --initramfs "$rugix_work/prior-initramfs.cpio.zst" \
    --output "$rugix_work/prior-boot.img"

  openssl genpkey -algorithm ED25519 -out "$rugix_work/keys/root.key" 2>/dev/null
  openssl req -new -x509 -key "$rugix_work/keys/root.key" \
    -out "$rugix_work/keys/root.crt" -days 30 \
    -subj "/CN=kvmkit-gl-rm1pe-test-root" \
    -addext "basicConstraints=critical,CA:TRUE" \
    -addext "keyUsage=critical,keyCertSign,cRLSign" 2>/dev/null
  openssl genpkey -algorithm ED25519 -out "$rugix_work/keys/leaf.key" 2>/dev/null
  openssl req -new -key "$rugix_work/keys/leaf.key" \
    -out "$rugix_work/keys/leaf.csr" \
    -subj "/CN=kvmkit-gl-rm1pe-test-signer" 2>/dev/null
  openssl x509 -req -in "$rugix_work/keys/leaf.csr" \
    -CA "$rugix_work/keys/root.crt" -CAkey "$rugix_work/keys/root.key" \
    -CAcreateserial -out "$rugix_work/keys/leaf.crt" -days 30 \
    -extfile <(printf 'basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\n') 2>/dev/null

  bash ${../../os/updater/sign-bundle.sh} \
    ${bundle}/update.rugixb \
    "$rugix_work/keys/leaf.crt" "$rugix_work/keys/leaf.key" \
    "$rugix_work/signed-gl-rm1pe.rugixb"

  # Seed Slot A as committed with the valid prior FIT so pre_install verifies boot cleanly.
  truncate -s $((32 * 1024 * 1024)) "$rugix_work/slots/boot" "$rugix_work/slots/recovery"
  truncate -s $((4 * 1024 * 1024)) "$rugix_work/slots/misc"
  printf 'PRE!' | dd of="$rugix_work/slots/misc" bs=1 seek=16380 count=4 conv=notrunc status=none
  printf 'POST' | dd of="$rugix_work/slots/misc" bs=1 seek=16416 count=4 conv=notrunc status=none
  dd if="$rugix_work/prior-boot.img" of="$rugix_work/slots/boot" bs=1M conv=notrunc status=none
  cp ${rootfsImage}/rootfs.verity.img "$rugix_work/slots/rootfs-a.img"
  : > "$rugix_work/slots/rootfs-b.img"
  ln -s rootfs-a.img "$rugix_work/slots/rootfs-a"
  ln -s rootfs-b.img "$rugix_work/slots/rootfs-b"

  printf 'A\n' > "$rugix_work/boot-state/active-slot"
  printf '%s\n' "$ROOT_HASH" > "$rugix_work/boot-state/verity-roothash"
  printf '%s\n' "$prior_fp" > "$rugix_work/boot-state/boot-fingerprint"
  printf '{"default_group":"a","try_next":null}\n' > "$rugix_work/persist/bootctl-state.json"

  cat > "$rugix_work/bootctl-wrap.sh" <<EOF
  #!${pkgs.bash}/bin/bash
  printf '%s\n' "\$*" >> "$rugix_work/bootctl.log"
  exec ${packages.rm1pe-bootctl}/bin/rm1pe-bootctl \
    --boot-dev "$rugix_work/slots/boot" \
    --recovery-dev "$rugix_work/slots/recovery" \
    --misc-dev "$rugix_work/slots/misc" \
    --slot-dir "$rugix_work/slots" \
    --boot-state-dir "$rugix_work/boot-state" \
    --persist-state-file "$rugix_work/persist/bootctl-state.json" \
    --dry-run-reboot=dry-run \
    "\$@"
  EOF
  chmod 0755 "$rugix_work/bootctl-wrap.sh"

  cp "$rugix_work/keys/root.crt" "$rugix_work/etc/roots/root-0.crt"
  cp ${generatedFloorToml} "$rugix_work/etc/components/kvmkit-floor.toml"
  cat ${generatedCtrlToml} > "$rugix_work/etc/ctrl.toml"
  cat >> "$rugix_work/etc/ctrl.toml" <<'EOF'

  [signatures]
  roots = ["/etc/rugix/roots/root-0.crt"]
  algorithms = ["ed25519", "ml-dsa-65"]
  EOF

  # Transform the real evaluated GL-RM1PE system.toml block devices to sandboxed files
  # while preserving its exact slot and boot-group structure.
  sed \
    -e "s|controller = \"/run/current-system/sw/bin/rm1pe-bootctl\"|controller = \"$rugix_work/bootctl-wrap.sh\"|" \
    -e "s|type = \"block\"|type = \"file\"|g" \
    -e "s|device = \"/dev/mapper/rootfs-a\"|path = \"$rugix_work/slots/rootfs-a.img\"|" \
    -e "s|device = \"/dev/mapper/rootfs-b\"|path = \"$rugix_work/slots/rootfs-b.img\"|" \
    -e "s|device = \"/dev/disk/by-partlabel/recovery\"|path = \"$rugix_work/slots/recovery\"|" \
    ${generatedSystemToml} > "$rugix_work/etc/system.toml"

  run_rugix() {
    bwrap \
      --unshare-user \
      --uid 0 \
      --gid 0 \
      --tmpfs / \
      --ro-bind /nix /nix \
      --proc /proc \
      --dev /dev \
      --bind "$TMPDIR" "$TMPDIR" \
      --bind "$rugix_work/etc" /etc/rugix \
      --bind "$rugix_work/run-rugix" /run/rugix \
      --bind "$rugix_work/var-rugix" /var/lib/rugix \
      -- ${packages.rugix}/bin/rugix-ctrl "$@"
  }

  # Install both gl-rm1pe-rootfs (into rootfs-b) and gl-rm1pe-fit (into standalone recovery).
  run_rugix update install --reboot no "$rugix_work/signed-gl-rm1pe.rugixb"
  fit_bytes=$(stat -c '%s' ${fit}/boot.img)
  cmp -s ${rootfsImage}/rootfs.verity.img "$rugix_work/slots/rootfs-b.img"
  cmp -n "$fit_bytes" ${fit}/boot.img "$rugix_work/slots/recovery"
  ${packages.rm1pe-bootctl}/bin/rm1pe-bootctl verify-fit "$rugix_work/slots/recovery" >/dev/null
  grep -Fqx 'pre_install b' "$rugix_work/bootctl.log"
  grep -Fqx 'post_install b' "$rugix_work/bootctl.log"

  # Rebooting into the spare slot invokes set_try_next b + reboot and clears try_next.
  run_rugix system reboot --spare
  grep -Fqx 'set_try_next b' "$rugix_work/bootctl.log"
  grep -Fqx 'reboot' "$rugix_work/bootctl.log"
  [ "$(jq -r '.default_group' "$rugix_work/persist/bootctl-state.json")" = "a" ]
  [ "$(jq -r '.try_next' "$rugix_work/persist/bootctl-state.json")" = "null" ]

  # Simulate trial boot on Slot B (with valid prior-boot.img still in boot) and run real rugix-ctrl system commit.
  printf 'B\n' > "$rugix_work/boot-state/active-slot"
  printf '%s\n' "$expected_fp" > "$rugix_work/boot-state/boot-fingerprint"
  ctl="$rugix_work/bootctl-wrap.sh"
  [ "$("$ctl" trial-status)" = trial ]
  sha256sum "$rugix_work/slots/"{boot,misc} "$rugix_work/persist/bootctl-state.json" > unchanged
  if run_rugix system commit > bare-commit.log 2>&1; then
    echo "An unapproved trial was committed" >&2
    exit 1
  fi
  grep -Fqx 'commit b' "$rugix_work/bootctl.log"
  sha256sum -c unchanged
  "$ctl" promote --expected-fit-sha256 "$(sha256sum ${image}/boot.img | cut -d' ' -f1)" >/dev/null
  [ "$("$ctl" trial-status)" = primary ]
  run_rugix system commit

  # Simulate a power cut after BCB clear and before the new default was saved.
  # Rugix skips its commit callback when get_default already matches get_active.
  printf '{"default_group":"a","try_next":null}\n' > "$rugix_work/persist/bootctl-state.json"
  "$ctl" reconcile
  run_rugix system commit
  promoted_json=$(${packages.rm1pe-bootctl}/bin/rm1pe-bootctl verify-fit "$rugix_work/slots/boot")
  [ "$(printf '%s\n' "$promoted_json" | jq -r '.boot_fingerprint')" = "$expected_fp" ]
  [ "$(jq -r '.default_group' "$rugix_work/persist/bootctl-state.json")" = "b" ]
  [ "$(jq -r '.try_next' "$rugix_work/persist/bootctl-state.json")" = "null" ]
  [ "$(dd if="$rugix_work/slots/misc" bs=1 skip=16380 count=4 status=none)" = "PRE!" ]
  [ "$(dd if="$rugix_work/slots/misc" bs=1 skip=16416 count=4 status=none)" = "POST" ]
  [ "$(dd if="$rugix_work/slots/misc" bs=1 skip=16384 count=32 status=none | tr -d '\0' | wc -c)" -eq 0 ]

  # 4. Exercise install-gl-rm1pe.sh end-to-end on mock partitions with real rootfs + FIT + bootctl.
  work="$TMPDIR/install-test"
  mkdir -p "$work/backup" "$work/dev" "$work/boot-state" "$work/persist"
  for p in uboot misc boot recovery factory rootfs gpt; do
    printf 'mock-%s\n' "$p" > "$work/backup/$p.img"
  done
  (cd "$work/backup" && sha256sum uboot.img misc.img boot.img recovery.img factory.img rootfs.img gpt.img > "$work/backup.sha256")

  truncate -s $((32 * 1024 * 1024)) "$work/dev/boot" "$work/dev/recovery" "$work/dev/uboot" "$work/dev/factory"
  ln -s "$work/dev/uboot" "$work/dev/sneaky-link"
  truncate -s $((4 * 1024 * 1024)) "$work/dev/misc"
  printf 'PRE!' | dd of="$work/dev/misc" bs=1 seek=16380 count=4 conv=notrunc status=none
  printf 'POST' | dd of="$work/dev/misc" bs=1 seek=16416 count=4 conv=notrunc status=none
  truncate -s $((1024 * 1024 * 1024)) "$work/dev/rootfs"

  # Trial recovery-only delegates locked staging to rm1pe-bootctl stage-trial.
  bash ${../../scripts/install-gl-rm1pe.sh} \
    --confirm-board gl-rm1pe \
    --backup-manifest "$work/backup.sha256" \
    --backup-dir "$work/backup" \
    --trial-recovery-only \
    --rootfs ${rootfsImage}/rootfs.verity.img \
    --fit ${fit}/boot.img \
    --boot-dev "$work/dev/boot" \
    --recovery-dev "$work/dev/recovery" \
    --misc-dev "$work/dev/misc" \
    --rootfs-dev "$work/dev/rootfs" \
    --boot-state-dir "$work/boot-state" \
    --state-file "$work/persist/bootctl-state.json" \
    --bootctl ${packages.rm1pe-bootctl}/bin/rm1pe-bootctl

  # Simulate booted trial on Slot B while boot still contains non-kvmkit (zero/stock) data.
  printf 'B\n' > "$work/boot-state/active-slot"
  printf '%s\n' "$ROOT_HASH" > "$work/boot-state/verity-roothash"
  printf '%s\n' "$expected_fp" > "$work/boot-state/boot-fingerprint"

  # Automatic commit MUST refuse to overwrite stock/non-kvmkit boot EVEN IF state.json exists.
  printf '{"default_group":"a","try_next":null}\n' > "$work/persist/bootctl-state.json"
  if ${packages.rm1pe-bootctl}/bin/rm1pe-bootctl \
    --boot-dev "$work/dev/boot" \
    --recovery-dev "$work/dev/recovery" \
    --misc-dev "$work/dev/misc" \
    --boot-state-dir "$work/boot-state" \
    --persist-state-file "$work/persist/bootctl-state.json" \
    commit b 2>/dev/null; then
    echo "ERROR: rm1pe-bootctl commit overwrote stock boot when state.json existed" >&2
    exit 1
  fi
  rm -f "$work/persist/bootctl-state.json"

  # Explicit --promote-boot delegates to rm1pe-bootctl promote and updates boot + state.
  bash ${../../scripts/install-gl-rm1pe.sh} \
    --confirm-board gl-rm1pe \
    --backup-manifest "$work/backup.sha256" \
    --backup-dir "$work/backup" \
    --promote-boot \
    --fit ${fit}/boot.img \
    --boot-dev "$work/dev/boot" \
    --recovery-dev "$work/dev/recovery" \
    --misc-dev "$work/dev/misc" \
    --rootfs-dev "$work/dev/rootfs" \
    --boot-state-dir "$work/boot-state" \
    --state-file "$work/persist/bootctl-state.json" \
    --bootctl ${packages.rm1pe-bootctl}/bin/rm1pe-bootctl

  ${packages.rm1pe-bootctl}/bin/rm1pe-bootctl verify-fit "$work/dev/boot" >/dev/null
  [ "$(jq -r '.default_group' "$work/persist/bootctl-state.json")" = "b" ]
  [ "$(dd if="$work/dev/misc" bs=1 skip=16380 count=4 status=none)" = "PRE!" ]
  [ "$(dd if="$work/dev/misc" bs=1 skip=16416 count=4 status=none)" = "POST" ]
  [ "$(dd if="$work/dev/misc" bs=1 skip=16384 count=32 status=none | tr -d '\0' | wc -c)" -eq 0 ]

  # Negative installer safety checks: symlink to uboot, recovery==boot alias, active-slot overwrite,
  # missing --backup-dir, mismatched/truncated rootfs, and oversized rootfs target must all fail closed.
  for bad_case in uboot-symlink recovery-is-boot active-slot missing-backup-dir mismatched-rootfs truncated-rootfs; do
    case "$bad_case" in
      uboot-symlink)
        if bash ${../../scripts/install-gl-rm1pe.sh} \
          --confirm-board gl-rm1pe --backup-manifest "$work/backup.sha256" --backup-dir "$work/backup" \
          --promote-boot --fit ${fit}/boot.img \
          --boot-dev "$work/dev/sneaky-link" --recovery-dev "$work/dev/recovery" \
          --misc-dev "$work/dev/misc" --rootfs-dev "$work/dev/rootfs" \
          --bootctl ${packages.rm1pe-bootctl}/bin/rm1pe-bootctl --dry-run 2>/dev/null; then
          echo "ERROR: accepted symlink to uboot" >&2; exit 1
        fi ;;
      recovery-is-boot)
        if bash ${../../scripts/install-gl-rm1pe.sh} \
          --confirm-board gl-rm1pe --backup-manifest "$work/backup.sha256" --backup-dir "$work/backup" \
          --trial-recovery-only --slot a --rootfs ${rootfsImage}/rootfs.verity.img \
          --fit ${fit}/boot.img \
          --boot-dev "$work/dev/boot" --recovery-dev "$work/dev/boot" \
          --misc-dev "$work/dev/misc" --rootfs-dev "$work/dev/rootfs" \
          --boot-state-dir "$work/boot-state" \
          --bootctl ${packages.rm1pe-bootctl}/bin/rm1pe-bootctl --dry-run 2>/dev/null; then
          echo "ERROR: accepted recovery aliasing boot" >&2; exit 1
        fi ;;
      active-slot)
        if bash ${../../scripts/install-gl-rm1pe.sh} \
          --confirm-board gl-rm1pe --backup-manifest "$work/backup.sha256" --backup-dir "$work/backup" \
          --trial-recovery-only --slot b --rootfs ${rootfsImage}/rootfs.verity.img \
          --fit ${fit}/boot.img \
          --boot-dev "$work/dev/boot" --recovery-dev "$work/dev/recovery" \
          --misc-dev "$work/dev/misc" --rootfs-dev "$work/dev/rootfs" \
          --boot-state-dir "$work/boot-state" \
          --bootctl ${packages.rm1pe-bootctl}/bin/rm1pe-bootctl --dry-run 2>/dev/null; then
          echo "ERROR: accepted overwriting active slot b" >&2; exit 1
        fi ;;
      missing-backup-dir)
        if bash ${../../scripts/install-gl-rm1pe.sh} \
          --confirm-board gl-rm1pe --backup-manifest "$work/backup.sha256" \
          --promote-boot --fit ${fit}/boot.img \
          --boot-dev "$work/dev/boot" --recovery-dev "$work/dev/recovery" \
          --misc-dev "$work/dev/misc" --rootfs-dev "$work/dev/rootfs" \
          --bootctl ${packages.rm1pe-bootctl}/bin/rm1pe-bootctl --dry-run 2>/dev/null; then
          echo "ERROR: accepted missing --backup-dir" >&2; exit 1
        fi ;;
      mismatched-rootfs)
        printf 'wrong-rootfs\n' > "$work/wrong-rootfs.img"
        if bash ${../../scripts/install-gl-rm1pe.sh} \
          --confirm-board gl-rm1pe --backup-manifest "$work/backup.sha256" --backup-dir "$work/backup" \
          --trial-recovery-only --slot a --rootfs "$work/wrong-rootfs.img" \
          --fit ${fit}/boot.img \
          --boot-dev "$work/dev/boot" --recovery-dev "$work/dev/recovery" \
          --misc-dev "$work/dev/misc" --rootfs-dev "$work/dev/rootfs" \
          --boot-state-dir "$work/boot-state" \
          --bootctl ${packages.rm1pe-bootctl}/bin/rm1pe-bootctl --dry-run 2>/dev/null; then
          echo "ERROR: accepted mismatched rootfs+FIT pair" >&2; exit 1
        fi ;;
      truncated-rootfs)
        if bash ${../../scripts/install-gl-rm1pe.sh} \
          --confirm-board gl-rm1pe --backup-manifest "$work/backup.sha256" --backup-dir "$work/backup" \
          --trial-recovery-only --slot a --rootfs "$trunc_rootfs" \
          --fit ${fit}/boot.img \
          --boot-dev "$work/dev/boot" --recovery-dev "$work/dev/recovery" \
          --misc-dev "$work/dev/misc" --rootfs-dev "$work/dev/rootfs" \
          --boot-state-dir "$work/boot-state" \
          --bootctl ${packages.rm1pe-bootctl}/bin/rm1pe-bootctl --dry-run 2>/dev/null; then
          echo "ERROR: accepted truncated rootfs" >&2; exit 1
        fi ;;
    esac
  done

  printf '%s\n' "$verify_json" > "$out"
''

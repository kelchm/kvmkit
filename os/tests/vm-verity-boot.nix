{ pkgs, nixpkgs, rootfsSlotMiB ? 512, trial ? null }:

let
  lib = pkgs.lib;
  operatorTrial = trial != null;
  slotBytes = rootfsSlotMiB * 1024 * 1024;
  mkAppliance = import ../image/mk-appliance.nix { inherit nixpkgs; };
  mkBundleFn = pkgs.callPackage ../updater/mk-bundle.nix { inherit rugix; };
  kernel = pkgs.linuxPackages_6_12.kernel;
  rugix = pkgs.callPackage ../packages/rugix.nix { };

  # Modules required by the generic NixOS 6.12 kernel inside QEMU virtio VMs
  # (board FIT builds compile these into the kernel and pass an empty module list).
  vmInitramfsModules = [
    "virtio_pci"
    "virtio_mmio"
    "virtio_blk"
    "virtio_net"
    "ext4"
    "dm_mod"
    "dm_verity"
    "dm_bufio"
    "erofs"
    "overlay"
    "sha256_generic"
    "sha256_arm64"
    "zstd_decompress"
    "nf_tables"
    "nf_conntrack"
    "nft_ct"
    "nf_defrag_ipv4"
    "nf_defrag_ipv6"
    "nf_reject_ipv4"
    "nf_reject_ipv6"
    "nft_reject"
    "nft_reject_inet"
    "tun"
  ];

  # Minimal custom Rugix boot-flow controller for VM tests so kvmkit-health-commit.service
  # exercises real `rugix-ctrl system commit` end-to-end (default starts on group "a" while
  # the VM boots Slot B, forcing a real commit transition a -> b).
  approvedDigest = lib.concatStrings (lib.replicate 64 "e");
  vmTestBootController = pkgs.writeShellScript "kvmkit-vm-test-bootctl" ''
    set -euo pipefail
    op="''${1:-}"
    shift || true

    state_dir="/run/kvmkit-boot/test-bootctl"
    ${pkgs.coreutils}/bin/mkdir -p "$state_dir"
    default_file="$state_dir/default-group"
    log_file="$state_dir/ops.log"

    if [ ! -f "$default_file" ]; then
      printf 'a\n' > "$default_file"
    fi

    active_group="a"
    if [ -r /run/kvmkit-boot/active-slot ]; then
      slot_raw=$(${pkgs.coreutils}/bin/tr -d '[:space:]' < /run/kvmkit-boot/active-slot)
      if [ "$slot_raw" = "B" ] || [ "$slot_raw" = "b" ]; then
        active_group="b"
      fi
    fi

    printf '%s %s\n' "$op" "$*" >> "$log_file"

    case "$op" in
      capabilities)
        printf '{"userspaceFailureRecovery":true}\n'
        ;;
      get_active)
        printf '{"group":"%s"}\n' "$active_group"
        ;;
      get_default)
        def=$(${pkgs.coreutils}/bin/tr -d '[:space:]' < "$default_file")
        printf '{"group":"%s"}\n' "$def"
        ;;
      trial-status)
        if [ "$active_group" = "$(${pkgs.coreutils}/bin/cat "$default_file")" ]; then echo primary; else echo trial; fi
        ;;
      promote)
        [ "$1" = "--expected-fit-sha256=${approvedDigest}" ] || exit 1
        printf '%s\n' "$active_group" > "$default_file"
        ;;
      commit)
        target="''${1:-$active_group}"
        printf '%s\n' "$target" > "$default_file"
        printf '{}\n'
        ;;
      set_try_next|pre_install|post_install|mark_good|mark_bad|reboot)
        printf '{}\n'
        ;;
      *)
        exit 2
        ;;
    esac
  '';

  appliance = mkAppliance {
    inherit rootfsSlotMiB;
    system = pkgs.stdenv.hostPlatform.system;
    boardId = "vm-test";
    securityEpoch = 2;
    buildEpoch = 1766707200;
    rootfsDev = "/dev/vda";
    persistDev = "/dev/vdb";
    failPanic = true;
    inherit kernel;
    initramfsModules = vmInitramfsModules;
    extraModules = [
      ({ pkgs, ... }: {
        networking.hostName = "kvm-vm-test";
        kvmkit.appliance.persistDevice = "/dev/vdb";
        kvmkit.appliance.rugixBootController = "${vmTestBootController}";
        kvmkit.appliance.healthCommit.trialControl = lib.mkIf operatorTrial (trial.control vmTestBootController);

        # Exercise production auth permission checks, TLS on 443, socket activation,
        # and embedded Svelte 5 UI with mock video/HID backends inside QEMU.
        services.kvmkit = {
          enable = true;
          mockMode = true;
        };

        # Prevent agetty vhangup() on ttyAMA0 from sending SIGHUP to the VM test harness.
        systemd.services."serial-getty@ttyAMA0".enable = false;

        systemd.services.kvmkit-vm-verify = {
          description = "Run end-to-end kvmkit appliance boot verification checks";
          wantedBy = [ "multi-user.target" ];
          after = [
            "kvmkitd.socket"
            "kvmkitd.service"
            "kvmkit-health-commit.service"
            "nftables.service"
            "sshd.service"
            "kvmkit-clock-floor.service"
          ];
          wants = [
            "kvmkitd.socket"
            "kvmkitd.service"
            "kvmkit-health-commit.service"
            "nftables.service"
            "sshd.service"
          ];
          path = [
            pkgs.coreutils
            pkgs.curl
            pkgs.gnugrep
            pkgs.gnused
            pkgs.jq
            pkgs.lvm2.bin
            pkgs.nftables
            pkgs.systemd
            pkgs.util-linux
            rugix
          ];
          serviceConfig = {
            Type = "oneshot";
            StandardOutput = "tty";
            StandardError = "tty";
            TTYPath = "/dev/ttyAMA0";
          };
          script = ''
            set -u
            trap 'systemctl poweroff --force' EXIT
            fail() {
              echo "VM_VERIFY_FAIL: $*"
              systemctl --failed --no-legend || true
              journalctl -u kvmkitd.service -u kvmkit-health-commit.service -u nftables.service -u sshd.service --no-pager -n 40 || true
              exit 1
            }

            if grep -qw 'kvmkit.test_expect=persist-degraded' /proc/cmdline; then
              echo "=== KVMKIT VM PERSIST DEGRADED VERIFY START ==="

              [ -f /run/kvmkit-boot/persist-degraded ] \
                || fail "expected /run/kvmkit-boot/persist-degraded to exist"
              degraded_val=$(tr -d '[:space:]' < /run/kvmkit-boot/persist-degraded)
              [ "$degraded_val" = "1" ] \
                || fail "expected /run/kvmkit-boot/persist-degraded=1, got $degraded_val"

              persist_line=$(grep ' /persist ' /proc/mounts || true)
              echo "PERSIST_MOUNT=$persist_line"
              echo "$persist_line" | grep -q ' tmpfs ' || fail "/persist not tmpfs in degraded mode: $persist_line"
              echo "$persist_line" | grep -q 'nosuid' || fail "/persist missing nosuid: $persist_line"
              echo "$persist_line" | grep -q 'nodev' || fail "/persist missing nodev: $persist_line"
              echo "$persist_line" | grep -q 'noexec' || fail "/persist missing noexec: $persist_line"

              for unit in sshd.service nftables.service; do
                state=$(systemctl is-active "$unit" || true)
                [ "$state" = "active" ] || fail "$unit expected active in degraded mode, got $state"
              done

              hc_state=$(systemctl is-active kvmkit-health-commit.service || true)
              echo "HEALTH_COMMIT_STATE=$hc_state"
              [ "$hc_state" = "failed" ] \
                || fail "kvmkit-health-commit.service must fail in degraded mode, got $hc_state"

              committed=$(tr -d '[:space:]' < /run/kvmkit-boot/committed)
              [ "$committed" = "0" ] \
                || fail "committed must stay 0 in degraded mode, got $committed"

              if [ -f /run/kvmkit-boot/test-bootctl/ops.log ] && grep -q '^commit ' /run/kvmkit-boot/test-bootctl/ops.log; then
                fail "boot controller unexpectedly received commit during degraded /persist boot"
              fi

              echo "=== KVMKIT VM PERSIST DEGRADED VERIFY PASS ==="
              echo "VM_PERSIST_DEGRADED_PASS"
              systemctl poweroff --force
              exit 0
            fi

            echo "=== KVMKIT VM VERIFY START ==="

            # 1. Verify root-owned /run/kvmkit-boot metadata, Slot B selection, and real Rugix commit.
            [ ! -e /run/kvmkit-boot/persist-degraded ] || fail "unexpected /run/kvmkit-boot/persist-degraded"

            boot_stat=$(stat -c '%u:%g:%a' /run/kvmkit-boot 2>/dev/null || echo "missing")
            [ "$boot_stat" = "0:0:755" ] || fail "/run/kvmkit-boot stat expected 0:0:755, got $boot_stat"

            active_slot=$(tr -d '[:space:]' < /run/kvmkit-boot/active-slot)
            [ "$active_slot" = "B" ] || fail "active-slot expected B, got $active_slot"

            for dev in /dev/mapper/rootfs-a /dev/mapper/rootfs-b; do
              measured=$(blockdev --getsize64 "$dev") || fail "cannot measure $dev"
              echo "OBSERVED_SLOT_BYTES $dev=$measured"
              [ "$measured" = "${toString slotBytes}" ] || fail "$dev has $measured bytes, expected ${toString slotBytes}"
            done

            roothash=$(tr -d '[:space:]' < /run/kvmkit-boot/verity-roothash)
            echo "OBSERVED_ROOTHASH=$roothash"
            [ "''${#roothash}" -eq 64 ] || fail "verity-roothash invalid length: $roothash"

            hc_state=$(systemctl is-active kvmkit-health-commit.service || true)
            [ "$hc_state" = "active" ] || fail "kvmkit-health-commit.service expected active, got $hc_state"

            ${lib.optionalString operatorTrial ''
              echo "=== OPERATOR CONFIRMATION ==="
              state=/run/kvmkit-boot
              unit=kvmkit-confirm-trial@${approvedDigest}.service
              assert_held() {
                [ "$(cat "$state/committed")" = 0 ] || fail "trial auto-committed"
                [ "$(cat "$state/test-bootctl/default-group")" = a ] || fail "trial changed default"
                ! grep -q '^commit ' "$state/test-bootctl/ops.log" || fail "bare commit attempted"
                /run/current-system/sw/bin/kvmkitctl status --json | jq -e '.os.committed == false' >/dev/null \
                  || fail "unconfirmed trial reported as committed"
              }
              assert_held
              systemctl restart kvmkit-health-commit.service || fail "hold failed when repeated"
              assert_held
              # The manual unit must not start a dead dependency or trust a stale health result.
              systemctl stop sshd.service || fail "could not stop test sshd"
              if systemctl start "$unit"; then fail "confirmed without sshd"; fi
              if systemctl is-active --quiet sshd.service; then fail "approval started sshd"; fi
              systemctl start kvmkit-health-commit.service || fail "could not restore local checks"
              assert_held
              touch "$state/persist-degraded"
              if systemctl start "$unit"; then fail "confirmed with degraded storage"; fi
              rm "$state/persist-degraded"
              if grep -q '^promote ' "$state/test-bootctl/ops.log"; then fail "health failure reached promotion"; fi
              if systemctl start "kvmkit-confirm-trial@${lib.concatStrings (lib.replicate 64 "f")}.service"; then
                fail "accepted another image"
              fi
              assert_held
              systemctl start "$unit" || fail "explicit confirmation failed"
              grep -Fxq 'promote --expected-fit-sha256=${approvedDigest}' "$state/test-bootctl/ops.log" \
                || fail "approval did not name the tested image"
              ${trial.verifyReadback}
              echo "VM_CONFIRM_PASS"
            ''}

            committed=$(tr -d '[:space:]' < /run/kvmkit-boot/committed)
            [ "$committed" = "1" ] || fail "committed expected 1, got $committed"

            ${lib.optionalString (!operatorTrial) ''
              grep -qx 'commit b' /run/kvmkit-boot/test-bootctl/ops.log \
                || fail "custom boot controller did not record 'commit b': $(cat /run/kvmkit-boot/test-bootctl/ops.log 2>/dev/null || true)"
            ''}

            rugix_info=$(rugix-ctrl system info --json) || fail "rugix-ctrl system info --json failed"
            echo "RUGIX_INFO=$rugix_info"
            echo "$rugix_info" | jq -e '.boot.activeGroup == "b" and .boot.defaultGroup == "b"' >/dev/null \
              || fail "unexpected rugix-ctrl system info JSON: $rugix_info"

            # 2. Verify /nix/store is read-only EROFS over valid dm-verity, /etc is read-only,
            #    and /persist is ext4 with nosuid,nodev,noexec.
            grep -Eq '^/dev/mapper/nix-store /nix/store erofs ([^ ]*,)?ro(,| )' /proc/mounts \
              || fail "/nix/store not mounted ro erofs from /dev/mapper/nix-store: $(grep '/nix/store' /proc/mounts || true)"

            verity_status=$(DM_DISABLE_UDEV=1 dmsetup status nix-store | sed 's/[[:space:]]*$//')
            echo "VERITY_STATUS=$verity_status"
            case "$verity_status" in
              *" verity V"|*" verity "*" V") ;;
              *) fail "unexpected dmsetup status nix-store: $verity_status" ;;
            esac

            if touch /etc/probe 2>/dev/null; then
              fail "/etc is writable; expected read-only overlay"
            fi

            persist_line=$(grep ' /persist ' /proc/mounts || true)
            echo "PERSIST_MOUNT=$persist_line"
            echo "$persist_line" | grep -q ' ext4 ' || fail "/persist not ext4: $persist_line"
            echo "$persist_line" | grep -q 'nosuid' || fail "/persist missing nosuid: $persist_line"
            echo "$persist_line" | grep -q 'nodev' || fail "/persist missing nodev: $persist_line"
            echo "$persist_line" | grep -q 'noexec' || fail "/persist missing noexec: $persist_line"

            # 3. Verify /etc/os-release epochs and monotonic clock floor.
            grep -q '^OS_BUILD_EPOCH=' /etc/os-release || fail "OS_BUILD_EPOCH missing in /etc/os-release"
            grep -q '^KVMKIT_SECURITY_EPOCH=2$' /etc/os-release || fail "KVMKIT_SECURITY_EPOCH mismatch"
            grep -q '^KVMKIT_BOARD_ID=' /etc/os-release || fail "KVMKIT_BOARD_ID missing"
            build_epoch=$(sed -n 's/^OS_BUILD_EPOCH="\?\([0-9][0-9]*\)"\?$/\1/p' /etc/os-release | head -n1)
            now_epoch=$(date -u +%s)
            [ "$now_epoch" -ge "$build_epoch" ] || fail "clock $now_epoch < OS_BUILD_EPOCH $build_epoch"

            # 4. Verify core systemd units are active.
            for unit in kvmkitd.socket kvmkitd.service nftables.service sshd.service; do
              state=$(systemctl is-active "$unit" || true)
              [ "$state" = "active" ] || fail "$unit expected active, got $state"
            done

            # 5. Verify nftables table inet kvmkit output chain ordering:
            #    established/related -> skuid kvmkit drop -> lo accept.
            nft_out=$(nft list table inet kvmkit) || fail "nft list table inet kvmkit failed"
            out_chain=$(printf '%s\n' "$nft_out" | sed -n '/chain output {/,/}/p')
            est_line=$(printf '%s\n' "$out_chain" | grep -n 'ct state established,related accept' | head -n1 | cut -d: -f1)
            drop_line=$(printf '%s\n' "$out_chain" | grep -nE 'meta skuid ("kvmkit"|988) drop' | head -n1 | cut -d: -f1)
            lo_line=$(printf '%s\n' "$out_chain" | grep -n 'oifname "lo" accept' | head -n1 | cut -d: -f1)
            [ -n "$est_line" ] && [ -n "$drop_line" ] && [ -n "$lo_line" ] \
              || fail "missing output chain rules in nftables: $out_chain"
            [ "$est_line" -lt "$drop_line" ] && [ "$drop_line" -lt "$lo_line" ] \
              || fail "unexpected output chain rule order (est=$est_line drop=$drop_line lo=$lo_line): $out_chain"

            # 6. Verify kvmkitctl over systemd-activated /run/kvmkit/control.sock as root.
            status_json=$(/run/current-system/sw/bin/kvmkitctl status --json) \
              || fail "kvmkitctl status --json failed"
            echo "$status_json" | jq -e '.os.active_slot == "B" and .os.dm_verity == "verified" and .os.committed == true' >/dev/null \
              || fail "unexpected kvmkitctl status JSON: $status_json"

            # 7. Verify HTTPS /api/auth/session, strict CSP header, and embedded Svelte 5 UI.
            session_json=$(curl -fsSk -D /tmp/api-hdrs https://127.0.0.1:443/api/auth/session) \
              || fail "curl /api/auth/session failed"
            echo "SESSION_JSON=$session_json"
            echo "$session_json" | jq -e '.authenticated == false and .configured == true' >/dev/null \
              || fail "unexpected /api/auth/session payload: $session_json"
            grep -qi "^content-security-policy:.*default-src 'self'" /tmp/api-hdrs \
              || fail "missing default-src 'self' in Content-Security-Policy header"
            grep -qi "^content-security-policy:.*script-src 'self'" /tmp/api-hdrs \
              || fail "missing script-src 'self' in Content-Security-Policy header"

            index_html=$(curl -fsSk https://127.0.0.1:443/) || fail "curl GET / failed"
            echo "$index_html" | grep -q '/assets/' \
              || fail "GET / missing built Svelte asset links"
            if echo "$index_html" | grep -q 'Web console assets have not been built'; then
              fail "GET / served placeholder HTML instead of embedded Svelte 5 bundle"
            fi

            # 8. Verify userspace rugix-ctrl binary and version.
            rugix_ver=$(rugix-ctrl --version) || fail "rugix-ctrl --version failed"
            echo "RUGIX_VERSION=$rugix_ver"
            echo "$rugix_ver" | grep -q '1\.5\.1' || fail "unexpected rugix-ctrl version: $rugix_ver"

            echo "=== KVMKIT VM VERIFY PASS ==="
            echo "VM_VERIFY_PASS"
            systemctl poweroff --force
          '';
        };
      })
    ];
  };

  # Valid Argon2id PHC hash for a synthetic test-only placeholder (non-secret fixture).
  testAuthJson = pkgs.writeText "vm-test-auth.json" (builtins.toJSON {
    version = 1;
    password_hash = "$argon2id$v=19$m=65536,t=3,p=1$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    tokens = [ ];
  });

  # Shared raw rootfs disk (Slot A zeroed/junk, Slot B = verified EROFS+dm-verity)
  # plus ext4 /persist disk pre-populated with root:kvmkit (0:988) 0640 auth.json.
  vmDisks = pkgs.runCommand "kvmkit-vm-disks" {
    nativeBuildInputs = [
      pkgs.coreutils
      pkgs.e2fsprogs
    ];
  } ''
    set -euo pipefail
    mkdir -p "$out" persist/kvmkit/state persist/kvmkit/tls persist/ssh persist/chrony

    # Slot A deliberately contains junk. The verified image starts at slot B.
    truncate -s ${toString (2 * slotBytes)} "$out/rootfs.img"
    printf 'SLOT_A_INTENTIONALLY_INVALID' | dd of="$out/rootfs.img" bs=1 seek=0 conv=notrunc status=none
    dd if=${appliance.rootfsImage}/rootfs.verity.img \
       of="$out/rootfs.img" \
       bs=1048576 seek=${toString rootfsSlotMiB} conv=notrunc status=none

    # Build ext4 /persist disk and fix inode ownership/modes to root:kvmkit (0:988) 0640.
    install -m 0640 ${testAuthJson} persist/kvmkit/auth.json
    chmod 0750 persist/kvmkit persist/kvmkit/tls
    chmod 0700 persist/kvmkit/state persist/ssh
    mke2fs -q -t ext4 -d persist "$out/persist.ext4" 64M

    debugfs -w "$out/persist.ext4" -R "set_inode_field /kvmkit uid 0" >/dev/null
    debugfs -w "$out/persist.ext4" -R "set_inode_field /kvmkit gid 988" >/dev/null
    debugfs -w "$out/persist.ext4" -R "set_inode_field /kvmkit/auth.json uid 0" >/dev/null
    debugfs -w "$out/persist.ext4" -R "set_inode_field /kvmkit/auth.json gid 988" >/dev/null
    debugfs -w "$out/persist.ext4" -R "set_inode_field /kvmkit/state uid 988" >/dev/null
    debugfs -w "$out/persist.ext4" -R "set_inode_field /kvmkit/state gid 988" >/dev/null
    debugfs -w "$out/persist.ext4" -R "set_inode_field /kvmkit/tls uid 0" >/dev/null
    debugfs -w "$out/persist.ext4" -R "set_inode_field /kvmkit/tls gid 988" >/dev/null
    debugfs -w "$out/persist.ext4" -R "set_inode_field /ssh uid 0" >/dev/null
    debugfs -w "$out/persist.ext4" -R "set_inode_field /ssh gid 0" >/dev/null
  '';

  # Shared QEMU/KVM runner used across all [vm] boot verification derivations.
  runQemuVm =
    { name
    , timeoutSecs ? 180
    , extraKernelArgs ? ""
    , prepareDisks ? ""
    , checkSerialLog
    }:
    pkgs.runCommand name {
      nativeBuildInputs = [
        pkgs.qemu_kvm
        pkgs.coreutils
        pkgs.gnugrep
      ];
      requiredSystemFeatures = [ "kvm" ];
    } ''
      set -euo pipefail
      mkdir -p "$out"

      cp ${vmDisks}/rootfs.img rootfs.img
      cp ${vmDisks}/persist.ext4 persist.ext4
      chmod +w rootfs.img persist.ext4

      ${prepareDisks}

      if [ -r /dev/kvm ] && [ -w /dev/kvm ]; then
        accel_args=(-machine virt,gic-version=max -accel kvm -cpu host)
      else
        accel_args=(-machine virt -accel tcg -cpu cortex-a72)
      fi

      qemu_rc=0
      timeout ${toString timeoutSecs} qemu-system-aarch64 \
        "''${accel_args[@]}" \
        -m 1024 \
        -smp 2 \
        -display none \
        -monitor none \
        -serial stdio \
        -no-reboot \
        -kernel ${kernel}/Image \
        -initrd ${appliance.initramfs}/initramfs \
        -append "console=ttyAMA0 panic=1 ${extraKernelArgs}" \
        -drive file=rootfs.img,format=raw,if=virtio \
        -drive file=persist.ext4,format=raw,if=virtio \
        ${lib.optionalString operatorTrial trial.drives} \
        -netdev user,id=net0 \
        -device virtio-net-pci,netdev=net0 \
        </dev/null > serial.raw 2>&1 || qemu_rc=$?

      tr -d '\r' < serial.raw > "$out/serial.log"

      ${checkSerialLog}
    '';

  vm-verity-boot = runQemuVm {
    name = if operatorTrial then "kvmkit-vm-confirm-trial" else "kvmkit-vm-verity-boot";
    timeoutSecs = 180;
    checkSerialLog = ''
      # shellcheck disable=SC1091
      . ${appliance.rootfsImage}/verity.env

      cp ${appliance.rootfsImage}/sizes.txt "$out/rootfs-sizes.txt"
      cp ${appliance.initramfs}/size.txt "$out/initramfs-size.txt"

      ${lib.optionalString operatorTrial ''
        for marker in VM_BLOCK_READBACK_PASS VM_CONFIRM_PASS; do
          grep -Fxq "$marker" "$out/serial.log" || { tail -n 100 "$out/serial.log" >&2; exit 1; }
        done
      ''}
      if ! grep -q '^VM_VERIFY_PASS$' "$out/serial.log"; then
        echo "ERROR: vm-verity-boot failed (qemu_rc=$qemu_rc)! Non-blank serial log tail:" >&2
        grep -v '^[[:space:]]*$' "$out/serial.log" | tail -n 120 >&2 || true
        exit 1
      fi

      for dev in /dev/mapper/rootfs-a /dev/mapper/rootfs-b; do
        grep -Fxq "OBSERVED_SLOT_BYTES $dev=${toString slotBytes}" "$out/serial.log"
      done
      if ! grep -qx "OBSERVED_ROOTHASH=$ROOT_HASH" "$out/serial.log"; then
        echo "ERROR: observed verity-roothash did not match expected $ROOT_HASH" >&2
        grep -v '^[[:space:]]*$' "$out/serial.log" | tail -n 60 >&2 || true
        exit 1
      fi
    '';
  };

  # Keep B at the correct offset, but change the disk length by a single block.
  # A short disk must trip the size check before device mapper rejects the second mapping.
  wrongSize = delta: runQemuVm {
    name = "kvmkit-vm-slot-size${delta}";
    timeoutSecs = 90;
    prepareDisks = "truncate -s ${delta} rootfs.img";
    checkSerialLog = ''
      grep -Fq 'kvmkit-init: FATAL: rootfs device size does not match two slots' "$out/serial.log" ||
        { tail -100 "$out/serial.log" >&2; exit 1; }
      if [ "$qemu_rc" -ne 0 ] || ! grep -Fq 'Kernel panic' "$out/serial.log" || grep -q 'VM_VERIFY_PASS' "$out/serial.log"; then
        echo "Expected a reset with mismatched slot geometry (qemu_rc=$qemu_rc)" >&2
        exit 1
      fi
    '';
  };

  vm-slot-size-mismatch = pkgs.linkFarm "kvmkit-vm-slot-size-mismatch" {
    oversized = wrongSize "+4096";
    undersized = wrongSize "-4096";
  };

  vm-verity-corruption = runQemuVm {
    name = "kvmkit-vm-verity-corruption";
    timeoutSecs = 90;
    prepareDisks = ''
      # Flip 1 byte inside data block 0 (EROFS superblock at +1024 inside Slot B).
      # The Merkle tree at HASH_OFFSET is untouched, so initramfs userspace root-hash selection
      # chooses Slot B, opens kernel dm-verity in --panic-on-corruption mode, and the very first
      # kernel read during EROFS mount must trigger a dm-verity corruption kernel panic.
      tamper_offset=$(( ${toString slotBytes} + 1024 ))
      orig_hex=$(dd if=rootfs.img bs=1 skip="$tamper_offset" count=1 2>/dev/null | od -An -tx1 | tr -d ' \n')
      flipped_val=$(( 0x$orig_hex ^ 0xff ))
      printf "\\$(printf '%03o' "$flipped_val")" \
        | dd of=rootfs.img bs=1 seek="$tamper_offset" count=1 conv=notrunc status=none
    '';
    checkSerialLog = ''
      if grep -q '^VM_VERIFY_PASS$' "$out/serial.log"; then
        echo "ERROR: corrupted rootfs unexpectedly booted and passed!" >&2
        exit 1
      fi

      if ! grep -q 'device-mapper: verity:' "$out/serial.log"; then
        echo "ERROR: serial log missing 'device-mapper: verity:' message (qemu_rc=$qemu_rc)! Non-blank tail:" >&2
        grep -v '^[[:space:]]*$' "$out/serial.log" | tail -n 100 >&2 || true
        exit 1
      fi

      if ! grep -qi 'corrupted' "$out/serial.log"; then
        echo "ERROR: serial log missing dm-verity corruption detection (qemu_rc=$qemu_rc)! Non-blank tail:" >&2
        grep -v '^[[:space:]]*$' "$out/serial.log" | tail -n 100 >&2 || true
        exit 1
      fi

      if ! grep -qi 'Kernel panic' "$out/serial.log"; then
        echo "ERROR: serial log missing Kernel panic on dm-verity corruption (qemu_rc=$qemu_rc)! Non-blank tail:" >&2
        grep -v '^[[:space:]]*$' "$out/serial.log" | tail -n 100 >&2 || true
        exit 1
      fi
    '';
  };

  vm-same-rootfs-fallback = runQemuVm {
    name = "kvmkit-vm-same-rootfs-fallback";
    timeoutSecs = 180;
    prepareDisks = ''
      # Copy the identical verified rootfs into Slot A so BOTH Slot A and Slot B
      # contain matching dm-verity superblocks and top root hash blocks, then flip 1 byte at
      # byte 0 of Slot A's data area (simulating power loss after the top hash block landed
      # before the rest of Slot A finished). init.sh must detect the ambiguous dual match,
      # run userspace veritysetup verify without panicking, skip torn Slot A, and boot Slot B.
      dd if=${appliance.rootfsImage}/rootfs.verity.img \
         of=rootfs.img \
         bs=1048576 seek=0 conv=notrunc status=none
      orig_hex=$(dd if=rootfs.img bs=1 skip=0 count=1 2>/dev/null | od -An -tx1 | tr -d ' \n')
      flipped_val=$(( 0x$orig_hex ^ 0xff ))
      printf "\\$(printf '%03o' "$flipped_val")" \
        | dd of=rootfs.img bs=1 seek=0 count=1 conv=notrunc status=none
    '';
    checkSerialLog = ''
      # shellcheck disable=SC1091
      . ${appliance.rootfsImage}/verity.env

      if ! grep -q '^VM_VERIFY_PASS$' "$out/serial.log"; then
        echo "ERROR: vm-same-rootfs-fallback failed (qemu_rc=$qemu_rc)! Non-blank serial log tail:" >&2
        grep -v '^[[:space:]]*$' "$out/serial.log" | tail -n 120 >&2 || true
        exit 1
      fi

      for dev in /dev/mapper/rootfs-a /dev/mapper/rootfs-b; do
        grep -Fxq "OBSERVED_SLOT_BYTES $dev=${toString slotBytes}" "$out/serial.log"
      done
      if ! grep -qx "OBSERVED_ROOTHASH=$ROOT_HASH" "$out/serial.log"; then
        echo "ERROR: observed verity-roothash did not match expected $ROOT_HASH" >&2
        grep -v '^[[:space:]]*$' "$out/serial.log" | tail -n 60 >&2 || true
        exit 1
      fi
    '';
  };

  vm-persist-degraded = runQemuVm {
    name = "kvmkit-vm-persist-degraded";
    timeoutSecs = 180;
    extraKernelArgs = "kvmkit.test_expect=persist-degraded";
    prepareDisks = ''
      # Overwrite the entire /dev/vdb persist image with non-ext4 bytes so e2fsck -p fails
      # and initramfs falls back to ephemeral tmpfs /persist + /run/kvmkit-boot/persist-degraded.
      dd if=/dev/zero of=persist.ext4 bs=1M count=4 conv=notrunc status=none
      printf 'CORRUPT_PERSIST_SUPERBLOCK' | dd of=persist.ext4 bs=1 seek=1024 conv=notrunc status=none
    '';
    checkSerialLog = ''
      if ! grep -q '^VM_PERSIST_DEGRADED_PASS$' "$out/serial.log"; then
        echo "ERROR: vm-persist-degraded failed (qemu_rc=$qemu_rc)! Non-blank serial log tail:" >&2
        grep -v '^[[:space:]]*$' "$out/serial.log" | tail -n 120 >&2 || true
        exit 1
      fi
    '';
  };

  # Verify unsigned mkBundle output, out-of-band CMS signing via os/updater/sign-bundle.sh,
  # rugix-bundler signature verification, AND real rugix-ctrl v1.5.1 signature + component
  # compatibility enforcement (matching, downgraded epoch, wrong board, componentless, unsigned).
  rugix-bundle-check =
    let
      tinyRootfs = pkgs.runCommand "kvmkit-tiny-test-rootfs" { } ''
        mkdir -p "$out"
        dd if=/dev/zero of="$out/rootfs.verity.img" bs=4096 count=16 status=none
      '';
      unsignedBundle = appliance.mkBundle { version = "0.1.0"; };
      downgradeBundle = mkBundleFn {
        name = "kvmkit-downgrade";
        boardId = "vm-test";
        securityEpoch = 1;
        rootfsImage = tinyRootfs;
        version = "0.0.9";
      };
      wrongBoardBundle = mkBundleFn {
        name = "kvmkit-wrong-board";
        boardId = "other-board";
        securityEpoch = 2;
        rootfsImage = tinyRootfs;
        version = "0.1.0";
      };
      generatedCtrlToml = appliance.config.environment.etc."rugix/ctrl.toml".source;
      generatedFloorToml = appliance.config.environment.etc."rugix/components/kvmkit-floor.toml".source;
      signBundleScript = ../updater/sign-bundle.sh;
      dummyBootctl = pkgs.writeShellScript "kvmkit-bundle-check-bootctl" ''
        set -euo pipefail
        case "''${1:-}" in
          capabilities) printf '{"userspaceFailureRecovery":true}\n' ;;
          get_active|get_default) printf '{"group":"a"}\n' ;;
          *) printf '{}\n' ;;
        esac
      '';
    in
    pkgs.runCommand "kvmkit-rugix-bundle-check" {
      nativeBuildInputs = [
        rugix
        pkgs.bash
        pkgs.bubblewrap
        pkgs.coreutils
        pkgs.gnugrep
        pkgs.openssl
      ];
    } ''
      set -euo pipefail
      mkdir -p "$out"

      # Verify generated /etc/rugix/ctrl.toml requires bundle components.
      grep -q 'require-bundle-components = true' ${generatedCtrlToml}

      # 1. Inspect unsigned mkBundle output and verify its hash matches update.rugixb-hash.
      bundle_hash=$(tr -d '[:space:]' < ${unsignedBundle}/update.rugixb-hash)
      rugix-bundler inspect --bundle-hash "$bundle_hash" ${unsignedBundle}/update.rugixb > "$out/inspect.txt"
      grep -q 'slot="vm-test-rootfs"' "$out/inspect.txt"
      grep -q 'sha512-256:' "$out/inspect.txt"

      # 2. Generate ephemeral Ed25519 Root CA -> Leaf code-signing keys strictly in $TMPDIR
      #    (never written to $out or /nix/store) and sign out-of-band via os/updater/sign-bundle.sh.
      key_dir="$TMPDIR/signing-keys"
      mkdir -p "$key_dir"
      openssl genpkey -algorithm ed25519 -out "$key_dir/root.key" 2>/dev/null
      openssl req -x509 -new -key "$key_dir/root.key" -out "$key_dir/root.crt" -days 365 \
        -subj "/CN=kvmkit-test-root" \
        -addext "basicConstraints=critical,CA:TRUE" \
        -addext "keyUsage=critical,keyCertSign,cRLSign" 2>/dev/null
      openssl genpkey -algorithm ed25519 -out "$key_dir/leaf.key" 2>/dev/null
      openssl req -new -key "$key_dir/leaf.key" -out "$key_dir/leaf.csr" -subj "/CN=kvmkit-test-signer" 2>/dev/null
      cat > "$key_dir/leaf.ext" <<'EOF'
      basicConstraints=critical,CA:FALSE
      keyUsage=critical,digitalSignature
      extendedKeyUsage=codeSigning
      EOF
      openssl x509 -req -in "$key_dir/leaf.csr" -CA "$key_dir/root.crt" -CAkey "$key_dir/root.key" -CAcreateserial \
        -out "$key_dir/leaf.crt" -days 365 -extfile "$key_dir/leaf.ext" 2>/dev/null

      work="$TMPDIR/bundles"
      mkdir -p "$work"

      bash ${signBundleScript} \
        ${unsignedBundle}/update.rugixb \
        "$key_dir/leaf.crt" "$key_dir/leaf.key" \
        "$work/signed-valid.rugixb"
      test -s "$work/signed-valid.rugixb-hash"

      rugix-bundler signatures verify "$work/signed-valid.rugixb" "$key_dir/root.crt" > "$out/verify.txt"
      grep -q 'Found valid signature!' "$out/verify.txt"

      # Sign negative-test bundles (downgraded epoch, wrong board, and componentless).
      bash ${signBundleScript} \
        ${downgradeBundle}/update.rugixb \
        "$key_dir/leaf.crt" "$key_dir/leaf.key" \
        "$work/signed-downgrade.rugixb"
      bash ${signBundleScript} \
        ${wrongBoardBundle}/update.rugixb \
        "$key_dir/leaf.crt" "$key_dir/leaf.key" \
        "$work/signed-wrong-board.rugixb"

      mkdir -p "$work/no-comp/payloads"
      cp ${tinyRootfs}/rootfs.verity.img "$work/no-comp/payloads/rootfs.verity.img"
      cat > "$work/no-comp/rugix-bundle.toml" <<'EOF'
      update-type = "full"
      hash-algorithm = "sha512-256"

      [[payloads]]
      filename = "rootfs.verity.img"
      delivery = { type = "slot", slot = "vm-test-rootfs" }
      block-encoding = { hash-algorithm = "sha512-256", chunker = "casync-64", deduplicate = true }
      EOF
      rugix-bundler bundle "$work/no-comp" "$work/unsigned-no-comp.rugixb"
      bash ${signBundleScript} \
        "$work/unsigned-no-comp.rugixb" \
        "$key_dir/leaf.crt" "$key_dir/leaf.key" \
        "$work/signed-no-comp.rugixb"

      # 3. Exercise real rugix-ctrl v1.5.1 in a mount-isolated sandbox with the generated
      #    /etc/rugix/ctrl.toml, /etc/rugix/components/kvmkit-floor.toml, and CMS root cert.
      etc_rugix="$TMPDIR/etc-rugix"
      run_rugix="$TMPDIR/run-rugix"
      var_rugix="$TMPDIR/var-lib-rugix"
      slots_dir="$TMPDIR/slots"
      mkdir -p "$etc_rugix/components" "$etc_rugix/roots" "$run_rugix" "$var_rugix" "$slots_dir"

      cp "$key_dir/root.crt" "$etc_rugix/roots/root-0.crt"
      cp ${generatedFloorToml} "$etc_rugix/components/kvmkit-floor.toml"

      cat ${generatedCtrlToml} > "$etc_rugix/ctrl.toml"
      cat >> "$etc_rugix/ctrl.toml" <<'EOF'

      [signatures]
      roots = ["/etc/rugix/roots/root-0.crt"]
      algorithms = ["ed25519", "ml-dsa-65"]
      EOF

      cat > "$etc_rugix/system.toml" <<EOF
      [config-partition]
      disabled = true

      [data-partition]
      disabled = true

      [boot-flow]
      type = "custom"
      controller = "${dummyBootctl}"

      [slots.rootfs-a]
      type = "file"
      path = "$slots_dir/rootfs-a.img"

      [slots.rootfs-b]
      type = "file"
      path = "$slots_dir/rootfs-b.img"

      [boot-groups.a.slots]
      "vm-test-rootfs" = "rootfs-a"

      [boot-groups.b.slots]
      "vm-test-rootfs" = "rootfs-b"
      EOF

      run_rugix_ctrl() {
        bwrap \
          --unshare-user \
          --uid 0 \
          --gid 0 \
          --tmpfs / \
          --ro-bind /nix /nix \
          --proc /proc \
          --dev /dev \
          --bind "$TMPDIR" "$TMPDIR" \
          --bind "$etc_rugix" /etc/rugix \
          --bind "$run_rugix" /run/rugix \
          --bind "$var_rugix" /var/lib/rugix \
          -- ${rugix}/bin/rugix-ctrl "$@"
      }

      # 3a. Valid signed matching bundle must pass signature + component compatibility checks.
      if ! run_rugix_ctrl update install --reboot no "$work/signed-valid.rugixb" > "$out/ctrl-valid.log" 2>&1; then
        echo "ERROR: rugix-ctrl rejected valid signed bundle:" >&2
        cat "$out/ctrl-valid.log" >&2
        exit 1
      fi
      cmp -s ${appliance.rootfsImage}/rootfs.verity.img "$slots_dir/rootfs-b.img"

      # 3b. Unsigned bundle must be rejected by signature verification.
      if run_rugix_ctrl update install --reboot no ${unsignedBundle}/update.rugixb > "$out/ctrl-unsigned.log" 2>&1; then
        echo "ERROR: rugix-ctrl accepted an unsigned bundle" >&2
        exit 1
      fi
      if ! grep -qi 'verification failed' "$out/ctrl-unsigned.log"; then
        echo "ERROR: unexpected error output for unsigned bundle:" >&2
        cat "$out/ctrl-unsigned.log" >&2
        exit 1
      fi

      # 3c. Downgraded security epoch (1 < floor 2) must be rejected by component compatibility.
      if run_rugix_ctrl update install --reboot no "$work/signed-downgrade.rugixb" > "$out/ctrl-downgrade.log" 2>&1; then
        echo "ERROR: rugix-ctrl accepted a downgraded security-epoch bundle" >&2
        exit 1
      fi
      if ! grep -qi 'compatibility' "$out/ctrl-downgrade.log"; then
        echo "ERROR: unexpected error output for downgraded bundle:" >&2
        cat "$out/ctrl-downgrade.log" >&2
        exit 1
      fi

      # 3d. Wrong board ID must be rejected by component compatibility.
      if run_rugix_ctrl update install --reboot no "$work/signed-wrong-board.rugixb" > "$out/ctrl-wrong-board.log" 2>&1; then
        echo "ERROR: rugix-ctrl accepted a wrong-board bundle" >&2
        exit 1
      fi
      if ! grep -qi 'compatibility' "$out/ctrl-wrong-board.log"; then
        echo "ERROR: unexpected error output for wrong-board bundle:" >&2
        cat "$out/ctrl-wrong-board.log" >&2
        exit 1
      fi

      # 3e. Componentless bundle must be rejected by compatibility.require-bundle-components = true.
      if run_rugix_ctrl update install --reboot no "$work/signed-no-comp.rugixb" > "$out/ctrl-no-comp.log" 2>&1; then
        echo "ERROR: rugix-ctrl accepted a bundle without component metadata" >&2
        exit 1
      fi
      if ! grep -qi 'component metadata' "$out/ctrl-no-comp.log"; then
        echo "ERROR: unexpected error output for componentless bundle:" >&2
        cat "$out/ctrl-no-comp.log" >&2
        exit 1
      fi

      cp ${unsignedBundle}/metadata.json "$out/metadata.json"
      cp ${unsignedBundle}/update.rugixb-hash "$out/update.rugixb-hash"
    '';
in
{
  inherit vm-verity-boot vm-slot-size-mismatch vm-verity-corruption vm-same-rootfs-fallback vm-persist-degraded rugix-bundle-check appliance;
}

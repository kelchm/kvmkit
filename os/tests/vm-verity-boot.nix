{ pkgs, nixpkgs }:

let
  lib = pkgs.lib;
  mkAppliance = import ../image/mk-appliance.nix { inherit nixpkgs; };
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

  appliance = mkAppliance {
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

        # Exercise production auth permission checks, TLS on 443, socket activation,
        # and embedded Svelte 5 UI with mock video/HID backends inside QEMU.
        services.kvmkit = {
          enable = true;
          mockMode = true;
        };

        systemd.services.kvmkit-vm-verify = {
          description = "Run end-to-end kvmkit appliance boot verification checks";
          wantedBy = [ "multi-user.target" ];
          after = [
            "kvmkitd.socket"
            "kvmkitd.service"
            "kvmkit-health-commit.service"
            "nftables.service"
            "kvmkit-clock-floor.service"
          ];
          requires = [
            "kvmkitd.socket"
            "kvmkitd.service"
            "kvmkit-health-commit.service"
            "nftables.service"
          ];
          path = [
            pkgs.coreutils
            pkgs.curl
            pkgs.gnugrep
            pkgs.gnused
            pkgs.jq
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
              journalctl -u kvmkitd.service -u kvmkit-health-commit.service -u nftables.service --no-pager -n 40 || true
              exit 1
            }

            echo "=== KVMKIT VM VERIFY START ==="

            # 1. Verify root-owned /run/kvmkit-boot metadata and Slot B selection.
            boot_stat=$(stat -c '%u:%g:%a' /run/kvmkit-boot 2>/dev/null || echo "missing")
            [ "$boot_stat" = "0:0:755" ] || fail "/run/kvmkit-boot stat expected 0:0:755, got $boot_stat"

            active_slot=$(tr -d '[:space:]' < /run/kvmkit-boot/active-slot)
            [ "$active_slot" = "B" ] || fail "active-slot expected B, got $active_slot"

            roothash=$(tr -d '[:space:]' < /run/kvmkit-boot/verity-roothash)
            echo "OBSERVED_ROOTHASH=$roothash"
            [ "''${#roothash}" -eq 64 ] || fail "verity-roothash invalid length: $roothash"

            committed=$(tr -d '[:space:]' < /run/kvmkit-boot/committed)
            [ "$committed" = "1" ] || fail "committed expected 1, got $committed"

            # 2. Verify /nix/store is read-only EROFS over dm-verity, /etc is read-only,
            #    and /persist is ext4 with nosuid,nodev,noexec.
            grep -q '^/dev/mapper/nix-store /nix/store erofs ro,' /proc/mounts \
              || fail "/nix/store not mounted ro erofs from /dev/mapper/nix-store: $(grep '/nix/store' /proc/mounts || true)"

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
            for unit in kvmkitd.socket kvmkitd.service nftables.service; do
              state=$(systemctl is-active "$unit" || true)
              [ "$state" = "active" ] || fail "$unit expected active, got $state"
            done

            # 5. Verify nftables table inet kvmkit has UID kvmkit outbound drop rule.
            nft_out=$(nft list table inet kvmkit) || fail "nft list table inet kvmkit failed"
            echo "$nft_out" | grep -E 'meta skuid ("kvmkit"|988) drop' >/dev/null \
              || fail "missing UID kvmkit outbound drop rule in nftables: $nft_out"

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
              || fail "missing strict Content-Security-Policy header"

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

  # Shared 1 GiB raw rootfs disk (Slot A zeroed/junk, Slot B = verified EROFS+dm-verity)
  # plus ext4 /persist disk pre-populated with root:kvmkit (0:988) 0640 auth.json.
  vmDisks = pkgs.runCommand "kvmkit-vm-disks" {
    nativeBuildInputs = [
      pkgs.coreutils
      pkgs.e2fsprogs
    ];
  } ''
    set -euo pipefail
    mkdir -p "$out" persist/kvmkit/state persist/kvmkit/tls persist/ssh persist/chrony

    # 1 GiB raw disk: Slot A (0..512 MiB) deliberately junk; Slot B (512 MiB..1 GiB) valid image.
    truncate -s 1073741824 "$out/rootfs.img"
    printf 'SLOT_A_INTENTIONALLY_INVALID' | dd of="$out/rootfs.img" bs=1 seek=0 conv=notrunc status=none
    dd if=${appliance.rootfsImage}/rootfs.verity.img \
       of="$out/rootfs.img" \
       bs=1048576 seek=512 conv=notrunc status=none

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

  vm-verity-boot = pkgs.runCommand "kvmkit-vm-verity-boot" {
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

    # shellcheck disable=SC1091
    . ${appliance.rootfsImage}/verity.env

    if [ -r /dev/kvm ] && [ -w /dev/kvm ]; then
      accel_args=(-machine virt,gic-version=max -accel kvm -cpu host)
    else
      accel_args=(-machine virt -accel tcg -cpu cortex-a72)
    fi

    qemu_rc=0
    timeout 180 qemu-system-aarch64 \
      "''${accel_args[@]}" \
      -m 1024 \
      -smp 2 \
      -display none \
      -monitor none \
      -serial stdio \
      -no-reboot \
      -kernel ${kernel}/Image \
      -initrd ${appliance.initramfs}/initramfs \
      -append "console=ttyAMA0 panic=1" \
      -drive file=rootfs.img,format=raw,if=virtio \
      -drive file=persist.ext4,format=raw,if=virtio \
      -netdev user,id=net0 \
      -device virtio-net-pci,netdev=net0 \
      </dev/null > serial.raw 2>&1 || qemu_rc=$?

    tr -d '\r' < serial.raw > "$out/serial.log"
    cp ${appliance.rootfsImage}/sizes.txt "$out/rootfs-sizes.txt"
    cp ${appliance.initramfs}/size.txt "$out/initramfs-size.txt"

    if ! grep -q '^VM_VERIFY_PASS$' "$out/serial.log"; then
      echo "ERROR: vm-verity-boot failed (qemu_rc=$qemu_rc)! Non-blank serial log tail:" >&2
      grep -v '^[[:space:]]*$' "$out/serial.log" | tail -n 120 >&2 || true
      exit 1
    fi

    if ! grep -qx "OBSERVED_ROOTHASH=$ROOT_HASH" "$out/serial.log"; then
      echo "ERROR: observed verity-roothash did not match expected $ROOT_HASH" >&2
      grep -v '^[[:space:]]*$' "$out/serial.log" | tail -n 60 >&2 || true
      exit 1
    fi
  '';

  vm-verity-corruption = pkgs.runCommand "kvmkit-vm-verity-corruption" {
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

    # Flip 1 byte inside data block 0 (EROFS superblock at +1024 inside Slot B at 512 MiB).
    # The Merkle tree at HASH_OFFSET is untouched, so initramfs userspace root-hash selection
    # chooses Slot B, opens kernel dm-verity in --panic-on-corruption mode, and the very first
    # kernel read during EROFS mount must trigger a dm-verity corruption kernel panic.
    tamper_offset=$(( 536870912 + 1024 ))
    orig_hex=$(dd if=rootfs.img bs=1 skip="$tamper_offset" count=1 2>/dev/null | od -An -tx1 | tr -d ' \n')
    flipped_val=$(( 0x$orig_hex ^ 0xff ))
    printf "\\$(printf '%03o' "$flipped_val")" \
      | dd of=rootfs.img bs=1 seek="$tamper_offset" count=1 conv=notrunc status=none

    if [ -r /dev/kvm ] && [ -w /dev/kvm ]; then
      accel_args=(-machine virt,gic-version=max -accel kvm -cpu host)
    else
      accel_args=(-machine virt -accel tcg -cpu cortex-a72)
    fi

    qemu_rc=0
    timeout 90 qemu-system-aarch64 \
      "''${accel_args[@]}" \
      -m 1024 \
      -smp 2 \
      -display none \
      -monitor none \
      -serial stdio \
      -no-reboot \
      -kernel ${kernel}/Image \
      -initrd ${appliance.initramfs}/initramfs \
      -append "console=ttyAMA0 panic=1" \
      -drive file=rootfs.img,format=raw,if=virtio \
      -drive file=persist.ext4,format=raw,if=virtio \
      -netdev user,id=net0 \
      -device virtio-net-pci,netdev=net0 \
      </dev/null > serial.raw 2>&1 || qemu_rc=$?

    tr -d '\r' < serial.raw > "$out/serial.log"

    if grep -q '^VM_VERIFY_PASS$' "$out/serial.log"; then
      echo "ERROR: corrupted rootfs unexpectedly booted and passed!" >&2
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

  # Verify rugix-bundler v1.5.1 builds and CMS-signs a real board-scoped casync-64 bundle.
  rugix-bundle-check =
    let
      unsignedBundle = appliance.mkBundle { version = "0.1.0"; };
    in
    pkgs.runCommand "kvmkit-rugix-bundle-check" {
      nativeBuildInputs = [
        rugix
        pkgs.openssl
        pkgs.gnugrep
      ];
    } ''
      set -euo pipefail
      mkdir -p "$out"

      bundle_hash=$(tr -d '[:space:]' < ${unsignedBundle}/bundle-hash.txt)
      rugix-bundler inspect --bundle-hash "$bundle_hash" ${unsignedBundle}/update.rugixb > "$out/inspect.txt"
      grep -q 'slot="vm-test-rootfs"' "$out/inspect.txt"
      grep -q 'sha512-256:' "$out/inspect.txt"

      # Generate an ephemeral Ed25519 Root CA -> Leaf code-signing cert chain and verify CMS signing.
      openssl genpkey -algorithm ed25519 -out root.key 2>/dev/null
      openssl req -x509 -new -key root.key -out root.crt -days 365 \
        -subj "/CN=kvmkit-test-root" \
        -addext "basicConstraints=critical,CA:TRUE" \
        -addext "keyUsage=critical,keyCertSign,cRLSign" 2>/dev/null
      openssl genpkey -algorithm ed25519 -out leaf.key 2>/dev/null
      openssl req -new -key leaf.key -out leaf.csr -subj "/CN=kvmkit-test-signer" 2>/dev/null
      cat > leaf.ext <<'EOF'
      basicConstraints=critical,CA:FALSE
      keyUsage=critical,digitalSignature
      extendedKeyUsage=codeSigning
      EOF
      openssl x509 -req -in leaf.csr -CA root.crt -CAkey root.key -CAcreateserial \
        -out leaf.crt -days 365 -extfile leaf.ext 2>/dev/null

      rugix-bundler signatures sign \
        ${unsignedBundle}/update.rugixb \
        leaf.crt leaf.key \
        ./signed.rugixb

      rugix-bundler signatures verify ./signed.rugixb root.crt > "$out/verify.txt"
      grep -q 'Found valid signature!' "$out/verify.txt"
      cp ${unsignedBundle}/metadata.json "$out/metadata.json"
      cp ${unsignedBundle}/bundle-hash.txt "$out/bundle-hash.txt"
    '';
in
{
  inherit vm-verity-boot vm-verity-corruption rugix-bundle-check appliance;
}

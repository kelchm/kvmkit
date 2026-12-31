# Build a GL-RM1PE image

Build a matched boot image and root filesystem for a GL.iNet Comet PoE (GL-RM1PE). You need Nix with `nix-command` and `flakes` enabled, a native or remote `aarch64-linux` builder, an SSH public key you control and a network with DHCP for the first connection. You can evaluate the flake on another architecture.

Building and checking the files does not write to a board.

## Create a site flake

Start in a new directory outside the kvmkit checkout. The [template](../../../examples/gl-rm1pe) enables DHCP and authorizes the supplied public key for root. The generic packages include no operator key.

```sh
mkdir example-kvm
cd example-kvm
nix flake init --template github:kelchm/kvmkit#gl-rm1pe
cp ~/.ssh/id_ed25519.pub operator.pub
ssh-keygen -lf operator.pub
```

Use your own public key path. The template expects one plain OpenSSH public key on a single line. The image build checks it with `ssh-keygen`. Compare the fingerprint with your SSH client or agent. Keep the corresponding private key on your workstation. Everything in a flake source can enter the Nix store. Keep passwords, private keys, tokens and live device state out of this directory. A key baked into an image remains authorized until you replace the image.

Edit `configuration.nix` to choose a unique hostname. Keep the board ID at `gl-rm1pe` so bundles match its update slots. For optional services, see the [NixOS feature modules](../../../os/modules/features) under `kvmkit.features`, including `acme`, `vpnNetbird` and `metrics`. The appliance owns its nftables rules. Use `kvmkit.appliance.firewall` for site rules, including `extraInputRules`, instead of the disabled standard NixOS firewall.

For a direct connection to one computer, leave the switch disabled. For a compatible keyboard-controlled switch you can add a block like this inside the module.

```nix
services.kvmkit.switch = {
  kind = "hid-hotkey";
  ports = [
    { port = 1; name = "Atlas"; }
    { port = 2; name = "Cedar"; }
  ];
  hotkeyPrefix = [ "ControlLeft" "ControlLeft" ];
  observeTimeoutMs = 10000;
};
```

Match the prefix and port numbers to your switch. Connect its keyboard or hotkey socket to the USB-C data port beside HDMI on the GL-RM1PE. An ordinary USB sharing socket can pass the shortcut directly to a computer. The video timeout controls how long the console watches for a transition. Check the displayed host before entering commands. A shortcut has [no active-port readback](../../internals/hid-and-switch.md).

## Pin and build

```sh
nix flake lock
nix build .#packages.aarch64-linux.image
(cd result && sha256sum -c SHA256SUMS)
```

On macOS, use `(cd result && shasum -a 256 -c SHA256SUMS)` for the last step. Save `flake.nix`, `flake.lock`, `configuration.nix` and `operator.pub` together in your site repository. If the site is already in Git, stage new inputs before building so Nix sees them. Review the lock diff after `nix flake update kvmkit` and rebuild before applying an update. Updating the lock does not change a running board.

The template calls `kvmkit.lib.mkGlRm1pe { extraModules = [ ./configuration.nix ]; }`. Its `image` output is a directory with three files.

| File | Purpose |
| --- | --- |
| `boot.img` | Rockchip FIT with kernel, device tree, resource image and initramfs |
| `rootfs.verity.img` | Matching EROFS filesystem and verification tree |
| `SHA256SUMS` | Transfer checksums for the two files |

The build runs `rm1pe-bootctl verify-trial-pair` over both files. Keep the pair together. A checksum lists the contents of this build and does not authenticate its source. The builder also exposes `fit`, `rootfsImage`, `initramfs`, `config`, `toplevel` and `mkBundle { }` for an [unsigned update bundle](../../internals/os-and-updates.md).

## Plan the first connection

**Never write either output to the whole disk.** The board keeps the vendor partition table, bootloader and factory data. The [boot contract](../../internals/boot-rm1pe.md) explains the recovery slot, root filesystem halves and primary promotion. Check both physical recovery modes, a working serial console and a complete verified backup before attempting an installation. The [installer](../../../scripts/install-gl-rm1pe.sh) requires GNU/Linux, Bash 4+, GNU coreutils, `blockdev`, a backup manifest and a matching `rm1pe-bootctl`. The normal Nix package needs its Nix store closure. Copying just that executable to stock Linux leaves it without its dynamic loader.

For a standalone controller, run the following in a kvmkit source checkout at the revision recorded in the site lock file. This path uses rustup and Rust’s bundled linker.

```sh
rustup target add aarch64-unknown-linux-musl
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
  cargo build --locked --release -p rm1pe-bootctl --target aarch64-unknown-linux-musl
file target/aarch64-unknown-linux-musl/release/rm1pe-bootctl
```

Check that the result is a statically linked ARM64 Linux executable. Supply that file with the installer's `--bootctl` option when staging from stock Linux. Start with a dry run. The kvmkit trial already includes the controller. Keep your backup and a tested recovery route available.

After a one-shot recovery boot, find the appliance in your DHCP leases. Verify its SSH host fingerprint independently if possible. For trust on first use, use an isolated network you control and record the host key before connecting the appliance to a shared network. Connect as root using the key corresponding to `operator.pub`. A web password cannot log in over SSH.

```sh
ssh root@YOUR_APPLIANCE_ADDRESS
```

In the appliance shell, inspect the boot and set the first web password interactively.

```sh
kvmkitctl status
kvmkitctl auth set-password
```

Confirm the expected trial slot and verified root, then check HTTPS, video and USB input. The default TLS certificate is self-signed. From your workstation, use the trusted SSH connection to display the public certificate fingerprint. The fallback file also contains private material, so keep it on the device.

```sh
ssh root@YOUR_APPLIANCE_ADDRESS \
  "sed -n '/^-----BEGIN .*KEY-----/q; /^-----BEGIN CERTIFICATE-----/,/^-----END CERTIFICATE-----/p' /persist/kvmkit/state/tls/fallback.pem" |
  openssl x509 -noout -fingerprint -sha256
```

Compare that fingerprint to the browser's certificate before entering credentials. A first recovery trial leaves the stock primary in place until explicit promotion. An ordinary reboot after that promotion boots kvmkit. See [BCB ordering](../../internals/boot-rm1pe.md#bcb-ordering) for the conditions that protect the primary write.

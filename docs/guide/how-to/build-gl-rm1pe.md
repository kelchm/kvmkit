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

Edit `configuration.nix` to choose a unique hostname. Keep the board ID at `gl-rm1pe` so bundles match its update slots. For optional services, see the [NixOS feature modules](../../../os/modules/features) under `kvmkit.features`, including `vpnTailscale`, `vpnNetbird`, `vpnWireguard`, `acme` and `metrics`. The appliance owns its nftables rules. Use `kvmkit.appliance.firewall` for site rules, including `extraInputRules`, instead of the disabled standard NixOS firewall.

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

The template calls `kvmkit.lib.mkBoard { boardId = "gl-rm1pe"; extraModules = [ ./configuration.nix ]; }`. Existing flakes can keep using `lib.mkGlRm1pe`. Both builders reject overrides that change either `kvmkit.appliance.boardId` or `services.kvmkit.boardId` to another value. Name your installation with `networking.hostName`. In a kvmkit checkout, `nix eval --json .#lib.boards` lists the registered targets and their build systems. Check the model label on your unit before selecting a target. The registry does not probe hardware.

The `image` output is a directory with three files.

| File | Purpose |
| --- | --- |
| `boot.img` | Rockchip FIT with kernel, device tree, resource image and initramfs |
| `rootfs.verity.img` | Matching EROFS filesystem and verification tree |
| `SHA256SUMS` | Transfer checksums for the two files |

The build runs `rm1pe-bootctl verify-trial-pair` over both files. Keep the pair together. A checksum lists the contents of this build and does not authenticate its source. The builder also exposes `fit`, `rootfsImage`, `initramfs`, `config`, `toplevel` and `mkBundle { }` for an [unsigned update bundle](../../internals/os-and-updates.md).

## Next step

Read the [GL-RM1PE installation guide](install-gl-rm1pe.md) before transferring the files to a board.

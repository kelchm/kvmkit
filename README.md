# kvmkit

`kvmkit` replaces the stock firmware on a **GL.iNet Comet PoE (GL-RM1PE)** with an immutable Linux IP-KVM OS and an agentless browser console for HDMI video, USB keyboard and mouse input, read-only virtual media, and hotkey KVM switching.

The GL-RM1PE is the only [preview target](docs/design/board-releases.md#qualification-and-publication). This is a source preview. Try the local mock demo before touching hardware. Installation requires a spare unit, off-board eMMC backups, and verified hardware recovery.

## Try the mock demo

Mock mode runs `kvmkitd` and the embedded web console on Apple-silicon macOS, ARM64 Linux, or x86-64 Linux with a generated test pattern and in-memory input state. Because mock mode simulates hardware, it cannot capture video or control another computer.

Run this from a local checkout with Nix (`nix-command` and `flakes` enabled).

```sh
KVMKIT_MOCK_PASSWORD=local-demo nix run .#kvmkit-daemon -- \
  --mock --insecure-http --listen 127.0.0.1:8080 --metrics-listen none --webrtc-udp-port 0
```

Open `http://127.0.0.1:8080/` in Chromium and sign in with `local-demo`. See the [demo guide](docs/guide/getting-started/demo.md) to build from source with Rust 1.89+, Node.js, and `pnpm`, or to run from GitHub with Nix.

## GL-RM1PE support and limits

Other GL.iNet models, Raspberry Pi boards, and other single-board computers are not supported yet.

- **Installation and updates.** One GL-RM1PE completed first installation and a [site-built A/B update](docs/internals/os-and-updates.md#known-limits). Before confirmation, a normal reboot returned to the previous image. After confirmation, a normal reboot selected the new image. Stock U-Boot and the partition layout stayed intact.
- **Video.** [Hardware tests](docs/internals/daemon.md#known-limits) covered 640×480, 1080p, and 1440p. A Direct client (WebCodecs over WebSocket) decoded about 59.8 fps at 1080p60. Capture at 1440p60 delivered fewer than 60 fps. WebRTC uses one UDP port (3478 by default) with no external relays. PNG snapshots work on demand.
- **USB input and media.** Keyboard, absolute and relative mouse, and read-only ISO attach and detach passed against a Linux target (read-only `.img` files are also accepted, without a recorded hardware attach). USB stays keyboard-and-mouse only until an image is attached.
- **Hotkey switches.** Tests requested all eight ports on [one switch](docs/internals/hid-and-switch.md#known-limits) and captured video after each request. The console shows the last requested port and any observed HDMI transition. The switch cannot report which computer is selected. Verify the picture before typing.
- **Missing or unverified.** Hardware HDMI audio is unavailable. Factory backup restore, power loss during writes, hardware watchdog reset, firmware setup screens, and signed bundle installation remain unverified on hardware. Root corruption and degraded persistence have been tested in a VM.

## Build, install, and operate

Generic images ship without an SSH key, so GL-RM1PE builds start from a site flake built with Nix and an `aarch64-linux` builder.

1. [Build a GL-RM1PE image](docs/guide/how-to/build-gl-rm1pe.md) configures your SSH public key, optional switch ports, and optional NixOS modules (Tailscale, NetBird, WireGuard, ACME, metrics) from the [site template](examples/gl-rm1pe).
2. [Install kvmkit on a GL-RM1PE](docs/guide/how-to/install-gl-rm1pe.md) covers recovery checks, eMMC backups, staging a one-shot recovery trial from stock Linux, initial SSH access, and explicit promotion.
3. [Try an update](docs/guide/how-to/update-gl-rm1pe.md) explains one-shot boot, return to the previous primary and operator confirmation. New GL-RM1PE trials wait for explicit approval before replacing primary boot. Older builds can promote automatically.
4. [Use the console](docs/guide/how-to/use-the-console.md) covers cabling, video, input capture, switching, virtual media, troubleshooting, and `kvmkitctl`.

## Repository and license

| Path | Contents |
| --- | --- |
| `daemon/` | Rust workspace (`kvmkit-core`, `kvmkitd`, `kvmkitctl`) |
| `web/` | Svelte 5 and TypeScript browser console embedded into `kvmkitd` |
| `os/` | Immutable NixOS appliance modules, verified rootfs builder, initramfs, and QEMU boot tests |
| `platforms/` | Rockchip RV1126B kernel build, isolated kernel patches, MPP packaging, and FIT tooling |
| `boards/` | GL-RM1PE board module, device tree, and boot controller (`rm1pe-bootctl`) |
| `examples/`, `scripts/`, `docs/` | Site template, first-install script, operator guides, and internals |

See [ARCHITECTURE.md](ARCHITECTURE.md) for system boundaries and guarantees, [docs/internals/](docs/internals/) for subsystem details, [SECURITY.md](SECURITY.md) to report vulnerabilities, and [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request.

`kvmkit` is MIT-licensed by default ([LICENSE](LICENSE)), covering `daemon/`, `web/`, `os/`, `docs/`, and `scripts/`. Kernel patches under `platforms/*/patches/` are `GPL-2.0-only`, and device trees under `boards/*/dts/` are `GPL-2.0-or-later OR MIT`. See [REUSE.toml](REUSE.toml) and [LICENSES/](LICENSES/) for full mappings and texts.

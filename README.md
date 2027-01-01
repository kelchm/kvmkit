# <img src="web/console.svg" width="30" height="30" alt=""> kvmkit

`kvmkit` is a clean-room, MIT-licensed IP-KVM stack—an immutable NixOS appliance, Rust daemon, and browser console you build and operate end to end without vendor firmware, mutable root images, or cloud portals.

[Try the demo](#try-the-mock-demo) · [Use the console](docs/guide/how-to/use-the-console.md) · [Build an image](docs/guide/how-to/build-gl-rm1pe.md) · [Architecture](ARCHITECTURE.md)

![Desktop console and phone keypad showing the same simulated Linux boot menu](docs/images/console.png)

*The desktop and phone consoles with a simulated video feed. The local demo uses a moving test pattern.*

## Why kvmkit

- **You own the OS and updates.** Images build declaratively from your own Nix flake onto an integrity-checked, read-only root filesystem (EROFS + `dm-verity`) over an ephemeral `/`, with A/B updates via `rugix-ctrl` and operator-confirmed promotion. Updates come from your own builds, root filesystems stay immutable, and an unconfirmed update leaves the previous primary boot image in place so a reboot (or independent power cycle if the trial is unreachable) returns to it.
- **You own the network and remote access.** `kvmkit` has no vendor portal, telemetry, or built-in relay. `kvmkitd` runs unprivileged behind fail-closed `nftables` with no outbound network access, supports Argon2id password sign-in, optional TOTP, and scoped Bearer tokens, and keeps the USB gadget keyboard-and-mouse only until you attach a read-only image. Tailscale, NetBird, WireGuard, and ACME TLS compose as opt-in NixOS modules separate from the KVM daemon, and Prometheus `/metrics` is opt-in on the NixOS appliance (standalone `kvmkitd` binds `127.0.0.1:9100` by default).
- **Clean-room, auditable stack.** A single Rust daemon binary (`kvmkitd`) embeds the desktop-and-mobile Svelte 5 console (Direct WebCodecs over WebSocket and single-port WebRTC), paired with the `kvmkitctl` CLI—all MIT-licensed. Web and CLI share one serialized HID coordinator so disconnects do not leave stuck keys, and for external hotkey switches without port readback, `kvmkit` reports observed video transitions rather than pretending active-port state is known.
- **Not locked to one device.** SoC kernels and board boot adapters stay isolated under `platforms/` and `boards/`, hardware I/O sits behind traits in `daemon/`, and site-specific keys, switch ports, and modules live in your downstream flake.

## Status and supported hardware

`kvmkit` is an early [source preview](docs/design/board-releases.md#qualification-and-publication), in active homelab use on the **GL.iNet Comet PoE (GL-RM1PE)**. Hardware tests on one unit (and one eight-port hotkey switch) cover first installation, [a site-built A/B update](docs/internals/os-and-updates.md#known-limits) (returning to the previous image on a normal reboot before confirmation, and promoting after explicit approval), [640×480, 1080p, and 1440p video](docs/internals/daemon.md#known-limits) over Direct WebCodecs (about 60 fps at 1080p; 1440p60 capture delivers fewer than 60 fps) and PNG snapshots, keyboard and mouse HID, read-only ISO attach and detach, and [multi-port hotkey switching](docs/internals/hid-and-switch.md#known-limits) without modifying stock U-Boot or the partition layout.

**Current limits.** Hardware HDMI audio is unavailable. WebRTC playback, factory backup restore, power loss during writes, hardware watchdog reset, firmware setup screens, and signed bundle installation remain unverified on hardware (root corruption and degraded persistence are tested in QEMU). Installation is source-built and requires a spare unit, off-board eMMC backups, and verified hardware recovery.

**More hardware welcome.** The GL-RM1PE is the only target supported today—other GL.iNet models, Raspberry Pi boards, and other single-board computers are not supported yet—but it is not the only intended board. SoC kernels and board support live under `platforms/` and `boards/`, and the daemon reaches capture, encoding, and HID through traits, so additional 64-bit IP-KVM devices and SBCs can be added without forking shared code. Contributions for new targets are welcome. See [Add a board](CONTRIBUTING.md#add-a-board) and the [board release policy](docs/design/board-releases.md).

## Try the mock demo

Run the daemon and its embedded web console on Apple silicon macOS, ARM64 Linux or x86-64 Linux. The demo simulates eight switch ports and keeps input in memory. It cannot control another computer.

Run this from a local checkout with Nix (`nix-command` and `flakes` enabled).

```sh
KVMKIT_MOCK_PASSWORD=local-demo nix run .#kvmkit-daemon -- \
  --mock --insecure-http --listen 127.0.0.1:8080 --metrics-listen none --webrtc-udp-port 0
```

Open [the local console](http://127.0.0.1:8080/) in Chromium and sign in with `local-demo`. See the [demo guide](docs/guide/getting-started/demo.md) to build from source with Rust 1.89+, Node.js, and `pnpm`, or to run from GitHub with Nix.

## Build, install, and operate

Generic images ship without an SSH key, so GL-RM1PE builds start from a site flake built with Nix and an `aarch64-linux` builder.

1. [Build a GL-RM1PE image](docs/guide/how-to/build-gl-rm1pe.md) configures your SSH public key, optional switch ports, and optional NixOS modules (Tailscale, NetBird, WireGuard, ACME, metrics) from the [site template](examples/gl-rm1pe).
2. [Install kvmkit on a GL-RM1PE](docs/guide/how-to/install-gl-rm1pe.md) covers recovery checks, eMMC backups, staging a one-shot recovery trial from stock Linux, initial SSH access, and explicit promotion.
3. [Try an update](docs/guide/how-to/update-gl-rm1pe.md) explains one-shot boot, return to the previous primary and operator confirmation. New GL-RM1PE trials wait for explicit approval before replacing primary boot. Older builds can promote automatically.
4. [Use the console](docs/guide/how-to/use-the-console.md) covers cabling, video, input capture, switching, virtual media, troubleshooting, and `kvmkitctl`.

## Repository and license

<details>
<summary>Source tree</summary>

| Path | Contents |
| --- | --- |
| `daemon/` | Rust workspace (`kvmkit-core`, `kvmkitd`, `kvmkitctl`) |
| `web/` | Svelte 5 and TypeScript browser console embedded into `kvmkitd` |
| `os/` | Immutable NixOS appliance modules, verified rootfs builder, initramfs, and QEMU boot tests |
| `platforms/` | Rockchip RV1126B kernel build, isolated kernel patches, MPP packaging, and FIT tooling |
| `boards/` | GL-RM1PE board module, device tree, and boot controller (`rm1pe-bootctl`) |
| `examples/`, `scripts/`, `docs/` | Site template, first-install script, operator guides, and internals |

</details>

See [ARCHITECTURE.md](ARCHITECTURE.md) for system boundaries and guarantees, [docs/internals/](docs/internals/) for subsystem details, [SECURITY.md](SECURITY.md) to report vulnerabilities, and [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request.

`kvmkit` is MIT-licensed by default ([LICENSE](LICENSE)), covering `daemon/`, `web/`, `os/`, `docs/`, and `scripts/`. Kernel patches under `platforms/*/patches/` are `GPL-2.0-only`, and device trees under `boards/*/dts/` are `GPL-2.0-or-later OR MIT`. See [REUSE.toml](REUSE.toml) and [LICENSES/](LICENSES/) for full mappings and texts.

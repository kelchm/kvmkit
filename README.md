# kvmkit

Turn a GL.iNet Comet PoE (GL-RM1PE) into a self-hosted IP-KVM. The web console streams HDMI video, sends keyboard and pointer input, mounts read-only virtual media and operates downstream switches through keyboard shortcuts. The appliance runs a Rust daemon on a NixOS image with a read-only, `dm-verity`-verified root filesystem.

## Try it

- **Build for your board.** [Build a GL-RM1PE image](docs/guide/how-to/build-gl-rm1pe.md) with your own SSH public key, network settings and optional services. Keep the site configuration in a separate flake.
- **Work on the console.** See [Contributing](CONTRIBUTING.md) and the [web console guide](docs/internals/web-console.md).
- **Review the boot path.** Read the [board and recovery contract](docs/internals/boot-rm1pe.md) before writing any storage. The build produces two matched files. They are not a whole-disk image.

## Hardware support

GL.iNet Comet PoE (GL-RM1PE, Rockchip RV1126B-P) is the first hardware target. One unit completed a recovery trial, primary installation and normal reboots with a committed, verified root filesystem. On that unit we tested automatic HDMI detection, [direct video capture](docs/internals/daemon.md#known-limits), USB input, read-only virtual media and a downstream hotkey switch.

This is a pre-release project. A full restore from backup and an in-service A/B update with physical power loss still need hardware verification. See [board verification limits](docs/internals/boot-rm1pe.md#known-limits). Other hardware has no supported installation procedure here.

## Layout

- `daemon/` — Clean-room Rust workspace (`kvmkit-core`, `kvmkitd`, `kvmkitctl`, and `rm1pe-bootctl`) with board-agnostic capture, encoder, HID, and switch traits and optional Rockchip MPP hardware encoding (`--features rkmpp`).
- `web/` — Svelte 5, strict TypeScript, and Vite web console embedded into `kvmkitd` via `rust-embed`.
- `os/` — NixOS `image-based-appliance` (`perlless`) image definitions, minimal BusyBox + `veritysetup` initramfs, `dm-verity` packaging, `rugix-ctrl` integration, composable optional modules (`vpn-tailscale`, `vpn-netbird`, `vpn-wireguard`, `acme`, `metrics`), and QEMU VM verification tests.
- `platforms/` — Per-SoC kernel recipes, config fragments, Rockchip MPP packaging, FIT tooling, and isolated Linux kernel patches (`GPL-2.0-only`).
- `boards/` — Per-board device trees (`GPL-2.0-or-later OR MIT`), boot controllers, FIT/storage layouts, and safe install tooling.
- `docs/` — Shipped subsystem guides ([`daemon.md`](docs/internals/daemon.md), [`hid-and-switch.md`](docs/internals/hid-and-switch.md), [`web-console.md`](docs/internals/web-console.md), [`os-and-updates.md`](docs/internals/os-and-updates.md), and [`boot-rm1pe.md`](docs/internals/boot-rm1pe.md)) and security design ([`security-architecture.md`](docs/design/security-architecture.md)).

See [`ARCHITECTURE.md`](ARCHITECTURE.md) for system boundaries, core guarantees, and settled technical decisions, and [`AGENTS.md`](AGENTS.md) for engineering rules and review standards.

## Contributing

See [`CONTRIBUTING.md`](CONTRIBUTING.md).

## Licence

MIT by default; see [`LICENSE`](LICENSE), [`REUSE.toml`](REUSE.toml), and [`LICENSES/README.md`](LICENSES/README.md).

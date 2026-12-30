# kvmkit

An immutable, `dm-verity`-verified A/B operating system, Rust KVM daemon, and web console for ARM64 and x86_64 IP-KVM appliances.

`kvmkit` splits an IP-KVM cleanly into two halves: a small Rust KVM daemon (`kvmkitd` + `kvmkitctl`) that owns video capture, encoding, USB HID/read-only virtual media, audio, and KVM switch hotkeys, and an immutable NixOS appliance image with `dm-verity` root verification and `rugix-ctrl` A/B updates that owns networking, firewalling, SSH, VPN overlays, TLS certificates, and updates.

## Where it stands

`kvmkit` v1 is implemented across the daemon (`kvmkitd` + `kvmkitctl`), Svelte 5 web console, NixOS immutable `dm-verity` / `rugix-ctrl` OS base, and Rockchip RV1126B-P / GL-RM1PE platform, FIT, and `rm1pe-bootctl` stack. Static checks, Rust unit/integration suites, Playwright console tests, and `aarch64-linux` QEMU `dm-verity` / A/B commit / corruption-panic / degraded-`/persist` VM runs pass.

A physical GL-RM1PE booted the one-shot `recovery` slot under stock U-Boot with a verified root filesystem. The GL-RM1PE image includes automatic HDMI timing detection and device selection. See [board verification limits](docs/internals/boot-rm1pe.md#known-limits) and [capture test conditions](docs/internals/daemon.md#known-limits).

First target hardware: **GL.iNet Comet PoE (GL-RM1PE, Rockchip RV1126B-P)**, with multi-board abstractions designed from day one for additional 64-bit boards.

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

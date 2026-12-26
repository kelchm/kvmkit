# kvmkit

An immutable, `dm-verity`-verified A/B operating system, Go KVM daemon, and web console for ARM64 and x86_64 IP-KVM appliances.

`kvmkit` splits an IP-KVM cleanly into two halves: a small KVM daemon (`kvmkitd` + `kvmkitctl`) that owns video capture, encoding, USB HID/virtual media, audio, and KVM switch hotkeys, and an immutable NixOS appliance image with `dm-verity` root verification and `rugix-ctrl` A/B updates that owns networking, firewalling, SSH, VPN overlays, TLS certificates, and updates.

## Where it stands

`kvmkit` is pre-scaffold. Repository structure, licensing, architecture boundaries, and engineering guardrails are in place; the kernel packaging, NixOS image builder, Go daemon, and Svelte 5 console have not been implemented yet. There are no published images or builds.

First target hardware: **GL.iNet Comet PoE (GL-RM1PE, Rockchip RV1126B-P)**, with multi-board abstractions designed from day one for additional 64-bit boards.

## Planned layout

- `daemon/` — Clean-room Go KVM daemon (`kvmkitd`) and CLI (`kvmkitctl`) with board-agnostic capture, encoder, HID, and switch interfaces and optional Rockchip MPP hardware encoding (`-tags rkmpp`).
- `web/` — Svelte 5, strict TypeScript, and Vite web console embedded into `kvmkitd` via `//go:embed`.
- `os/` — NixOS `image-based-appliance` (`perlless`) image definitions, minimal initramfs, `dm-verity` packaging, `rugix-ctrl` integration, and composable optional modules (`vpn-tailscale`, `vpn-netbird`, `vpn-wireguard`, `acme`, `metrics`).
- `platforms/` — Per-SoC kernel trees, config fragments, and isolated Linux kernel patches (`GPL-2.0-only`).
- `boards/` — Per-board device trees (`GPL-2.0-or-later OR MIT`), boot/FIT image packagers, and storage layouts.
- `docs/` — Shipped subsystem guides (`docs/internals/`) and pre-implementation design notes (`docs/design/`).

See [`ARCHITECTURE.md`](ARCHITECTURE.md) for system boundaries, core guarantees, and settled technical decisions, and [`AGENTS.md`](AGENTS.md) for engineering rules and review standards.

## Contributing

See [`CONTRIBUTING.md`](CONTRIBUTING.md).

## Licence

MIT by default; see [`LICENSE`](LICENSE), [`REUSE.toml`](REUSE.toml), and [`LICENSES/README.md`](LICENSES/README.md).

# Architecture

> Status: **Initial Day-0 architecture (pre-scaffold).** This document records the system boundaries, guarantees, and settled technical decisions before code is written. As subsystems land, replace planned sections with shipped truth and move detailed subsystem rationale into `docs/internals/<area>.md`.

`kvmkit` separates appliance OS management from KVM data-plane handling so each layer stays small, testable, and reusable across 64-bit hardware.

## System boundaries

```text
+-------------------------------------------------------------------+
|  web/  (Svelte 5 + TypeScript + Vite, embedded via //go:embed)    |
+---------------------------------+---------------------------------+
                                  | HTTP / WebSocket / WebRTC
+---------------------------------v---------------------------------+
|  daemon/  (kvmkitd + kvmkitctl, Go + optional cgo -tags rkmpp)    |
|  - Video capture & H.264 encode   - USB HID & read-only media     |
|  - Audio capture & Opus encode    - Switch hotkeys & evidence     |
|  - /api/capabilities, /api/snapshot, /metrics, SIGHUP TLS reload  |
+---------------------------------+---------------------------------+
                                  | Linux V4L2, ALSA, /dev/hidgN, configfs
+---------------------------------v---------------------------------+
|  os/  (NixOS image-based-appliance + perlless, EROFS + dm-verity) |
|  - Network, nftables, chrony, SSH, ACME, optional VPN modules     |
|  - rugix-ctrl (userspace-only) verified A/B updates & deltas      |
|  - Minimal BusyBox + veritysetup initramfs                        |
+---------------------------------+---------------------------------+
                                  | Boot / FIT / Storage contract
+---------------------------------v---------------------------------+
|  platforms/<soc>/  &  boards/<board>/                             |
|  - SoC kernel, config fragments, isolated GPL-2.0-only patches    |
|  - Board DTS (GPL-2.0-or-later OR MIT), FIT packager, slot layout |
+-------------------------------------------------------------------+
```

Dependencies point strictly downward and inward:

- `web/` talks only to `daemon/` over documented HTTP, WebSocket, and WebRTC endpoints and discovers hardware features via `/api/capabilities`.
- `daemon/` owns KVM hardware I/O and session control only. It never manages system networking, firewall rules, SSH keys, VPNs, ACME renewals, or OS updates.
- `os/` composes NixOS system profiles, optional feature modules, and `rugix-ctrl` update packaging. It consumes `daemon` and `web` as packages without coupling OS lifecycle to KVM protocol internals.
- `platforms/` and `boards/` isolate SoC- and board-specific kernel patches, device trees, FIT layout, and slot boot adapters so new boards add a directory rather than branching shared code.

## Core guarantees

Every non-trivial change and review is measured against five guarantees:

1. **Power-loss safe updates:** A power cut, kernel panic, or failed health check during or after an update never leaves a board unbootable. On boards without a bootloader boot counter (such as GL-RM1PE), the persistent fallback BCB is set before any write to the primary boot slot.
2. **Verified immutable root:** Production root filesystems run read-only under `dm-verity` with corruption set to trigger reboot/fallback (`restart_cmd`). Unverified root blocks are never silently executed.
3. **Honest switch state:** When an external KVM switch offers no port readback, the daemon and UI report *last requested port* plus *observed video-transition evidence*, never claiming confirmed active port truth.
4. **No stuck HID state:** Client disconnects, browser tab losses, input-switch sequences, and cancelled macros deterministically release held modifier and regular keys under a single serialized HID lock shared with `kvmkitctl`.
5. **Strict secret and network hygiene:** Credentials, private keys, and session tokens never appear in logs, `/metrics`, or unauthenticated endpoints, and never leave persistent device storage into images or backups.

## Settled technical decisions

- **Immutable OS base:** NixOS (`image-based-appliance` + `perlless`), EROFS with Zstd compression (`--hard-dereference` for deterministic builds), and `dm-verity` root verification.
- **A/B updater:** `rugix-ctrl` (v1.5+) in userspace-only mode (PID-1 init disabled), using native `casync` HTTP Range deltas and signed bundles (`Ed25519`/`ML-DSA` CMS) with a small board-specific `type = "custom"` boot controller where U-Boot lacks a native boot counter.
- **First board (GL-RM1PE / RV1126B-P):**
  - Keep stock vendor U-Boot untouched; package FIT images with `mkimage -E -p 0x800 -B 0x200` and matching `rk-kernel.dtb` in `resource.img`.
  - Preserve stock GPT layout with zero repartitioning by splitting the 1 GiB raw `rootfs` partition into two 512 MiB `dm-linear` halves (`/dev/mapper/rootfs-a` and `/dev/mapper/rootfs-b`) mapped in a small BusyBox + static `veritysetup` initramfs.
  - Start kernel bring-up on Rockchip `develop-6.12` (merged past 6.12.123 to avoid the 6.12.69 `f_hid` `GET_REPORT` bug, with the `lt6911c` pad-ops fix, `vicap` buffer-init fix, and `CONFIG_EXPERT=y` + `CONFIG_DM_INIT=y` + `CONFIG_TUN=y` + `CONFIG_WIREGUARD=y` + `CONFIG_NF_TABLES=y`), validated first via one-shot `recovery`-slot trial boot; keep `develop-6.1` as the documented fallback if hardware bring-up reveals a 6.12 blocker.
- **KVM daemon (`daemon/`):** Clean-room Go with board-agnostic interfaces (`capture.Source`, `encode.Encoder`, `hid.Sink`, `switch.Controller`). Rockchip MPP zero-copy H.264 sits behind a thin `cgo` shim guarded by `-tags rkmpp` so the daemon builds and runs tests cleanly on macOS and x86_64/ARM64 Linux without board SDKs. HID writes use raw `O_NONBLOCK` syscalls on `/dev/hidgN` (avoiding the Go runtime epoll issue with `f_hid`). USB gadget defaults to pure HID (`00/00/00`) and links read-only `mass_storage` only on demand.
- **Web console (`web/`):** Svelte 5 (`runes: true`, `svelte-check`), strict TypeScript, Vite, and `pnpm`. Transport, WebCodecs worker, WebRTC, and HID modules live in framework-free `src/lib/*.ts`. Styling uses plain scoped CSS and custom properties with zero external CDNs and strict CSP.
- **User customization:** Composable NixOS feature modules (`vpn-tailscale`, `vpn-netbird`, `vpn-wireguard`, `acme`, `metrics`) on top of a shared kernel/base binary cache, supporting zero-build official presets, small downstream `flake.nix` compositions (`lib.mkAppliance`), and strict `/persist` runtime configuration without arbitrary boot hooks.

## Licence boundaries

The repository is MIT-licensed by default (`REUSE.toml`). Linux kernel patches (`platforms/*/patches/**`, `GPL-2.0-only`) and device trees (`boards/*/dts/**`, `GPL-2.0-or-later OR MIT`) are isolated by directory. See [`LICENSES/README.md`](LICENSES/README.md).

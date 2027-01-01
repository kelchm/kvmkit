# Architecture

> **Preview status:** The GL.iNet Comet PoE (GL-RM1PE) is the first preview target; additional 64-bit hardware follows the same layered boundaries below. This document maps the repository boundaries, core guarantees, and settled technical decisions. Detailed subsystem behavior lives in [`docs/internals/daemon.md`](docs/internals/daemon.md), [`docs/internals/hid-and-switch.md`](docs/internals/hid-and-switch.md), [`docs/internals/web-console.md`](docs/internals/web-console.md), [`docs/internals/os-and-updates.md`](docs/internals/os-and-updates.md), and [`docs/internals/boot-rm1pe.md`](docs/internals/boot-rm1pe.md).

`kvmkit` separates appliance OS management from KVM data-plane handling so each layer stays small, testable, and reusable across 64-bit hardware.

## System boundaries

```text
+-------------------------------------------------------------------+
|  web/  (Svelte 5 + TypeScript + Vite, embedded via rust-embed)    |
+---------------------------------+---------------------------------+
                                  | HTTPS / WSS / WebRTC (str0m)
+---------------------------------v---------------------------------+
|  daemon/  (kvmkitd + kvmkitctl, Rust + optional --features rkmpp) |
|  - Video capture & H.264 encode   - USB HID & read-only media     |
|  - Mock audio (Opus silence)      - Switch hotkeys & evidence     |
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

1. **Power-loss safe updates:** A power cut, kernel panic, or failed health check during or after an update never leaves a board unbootable. On boards without a bootloader boot counter (such as GL-RM1PE), the persistent fallback BCB is set before any write to the primary boot slot, and boot-time reconciliation completes any interrupted promotion idempotently.
2. **Verified immutable root:** Production `/nix/store` images run read-only under `dm-verity` over an ephemeral `tmpfs` `/` with corruption and I/O errors set to panic and reboot (`veritysetup open --panic-on-corruption --error-as-corruption` + `panic=1` + hardware watchdog). Unverified blocks are never silently executed.
3. **Honest switch state:** When an external KVM switch offers no port readback, the daemon and UI report *last requested port* plus *observed video-transition evidence*, never claiming confirmed active port truth.
4. **No stuck HID state:** Client disconnects, tab takeovers, browser blurs, input-switch sequences, credential revocations, and cancelled jobs deterministically release held modifier and regular keys under a single generation-tracked HID coordinator shared with `kvmkitctl`.
5. **Strict secret and network hygiene:** Credentials, private keys, session tokens, and pasted text never appear in logs, `/metrics`, error responses, or unauthenticated endpoints, and never leave persistent device storage into images or backups.

## Settled technical decisions

- **Immutable OS base:** NixOS (`image-based-appliance` + `perlless`), ephemeral `tmpfs` `/` with EROFS Zstd (`--hard-dereference`) `/nix/store`, and `dm-verity` root verification.
- **A/B updater:** `rugix-ctrl` (`v1.5+`) in userspace-only mode (PID-1 init disabled), using native `casync` HTTP Range deltas and signed bundles (`Ed25519`/`ML-DSA-65` CMS) with board-scoped signed slot names and a small Rust `type = "custom"` boot controller where U-Boot lacks a native boot counter.
- **First board (GL-RM1PE / RV1126B-P):**
  - Keep stock vendor U-Boot untouched; package FIT images with `mkimage -E -p 0x800 -B 0x200`, `multi = "resource"`, and matching `rk-kernel.dtb` in `resource.img`.
  - Preserve stock GPT layout with zero repartitioning by splitting the 1 GiB raw `rootfs` partition into two 512 MiB `dm-linear` halves (`/dev/mapper/rootfs-a` and `/dev/mapper/rootfs-b`) mapped in a small BusyBox + static `veritysetup` initramfs that cryptographically binds the target half to the FIT-embedded `dm-verity` root hash.
  - Build on Rockchip `develop-6.12` (`470f9dccbdc42e7b8a824d0a5c5640a10e9457d2`) with five isolated GPL kernel patches and build-time Kconfig assertions. The [board guide](docs/internals/boot-rm1pe.md#kernel-device-tree-and-mpp) covers HDMI detection, capture and USB fixes. The [update test](docs/internals/os-and-updates.md#known-limits) verified fallback before confirmation and normal boot after promotion. Keep `develop-6.1` as a fallback if further hardware testing reveals a 6.12 blocker.
- **KVM daemon (`daemon/`):** Clean-room Rust workspace (`kvmkit-core`, `kvmkitd`, `kvmkitctl`, `rm1pe-bootctl`) with board-agnostic traits (`CaptureSource`, `VideoEncoder`, `AudioSource`, `HidSink`, `SwitchController`). Direct WebCodecs video runs over binary WebSocket, and WebRTC ICE-lite runs on `str0m` over a single UDP port with zero STUN/TURN. Rockchip MPP hardware H.264 encoding (currently fed from V4L2 MMAP capture into aligned MPP buffers, with DMABUF zero-copy export planned for later work) sits behind a thin FFI module gated by `--features rkmpp` so default `cargo test` builds and passes cleanly on macOS and x86_64/ARM64 Linux without board SDKs. HID writes use raw `O_NONBLOCK` syscalls (`open`/`write`/`poll`) on `/dev/hidgN`. USB gadget defaults to pure HID (`00/00/00`) and links read-only `mass_storage` only on demand.
- **Web console (`web/`):** Svelte 5 (`runes: true`, `svelte-check`), strict TypeScript, Vite, and `pnpm`. Transport, WebCodecs worker, WebRTC, and HID modules live in framework-free `src/lib/*.ts`. Styling uses plain scoped CSS and custom properties with zero external CDNs and strict CSP, embedded into `kvmkitd` via `rust-embed`.
- **User customization:** A downstream flake selects a registered board with `lib.mkBoard` and supplies site-specific NixOS modules. `lib.mkGlRm1pe` remains available for existing sites. The board builder uses `lib.mkAppliance` for the immutable OS and binds the matching kernel, DTB, initramfs and verified root filesystem into the [image pair](docs/guide/how-to/build-gl-rm1pe.md). VPN, ACME and metrics are optional modules. The template embeds the operator’s SSH public key. Private keys, passwords and tokens stay outside build inputs. Persistent data under `/persist` cannot supply arbitrary boot hooks.

## Licence boundaries

The repository is MIT-licensed by default (`REUSE.toml`). Linux kernel patches (`platforms/*/patches/**`, `GPL-2.0-only`) and device trees (`boards/*/dts/**`, `GPL-2.0-or-later OR MIT`) are isolated by directory. See [the file mappings](REUSE.toml) and [licence texts](LICENSES/).

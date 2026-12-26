---
name: kvmkit-hardware
description: >-
  Hardware, bootloader, kernel, dm-verity, and A/B update safety contract for
  kvmkit boards (starting with GL.iNet Comet PoE / GL-RM1PE). Read before
  touching platforms/, boards/, os/initramfs/, os/updater/, os/verity/, or
  running any live-board operation.
---

# kvmkit hardware and boot safety contract

A mistake in bootloader packaging, partition offsets, BCB state, or bridge drivers can render an out-of-band appliance unreachable without physical intervention. Follow this contract strictly on every board change.

## Verification taxonomy

Always label hardware-relevant claims and test results with their actual proof level:

- **`[static]`** — Read in source, disassembled, Kconfig-resolved, or cross-compiled only.
- **`[vm]`** — Booted and exercised end to end in QEMU/VM (including corruption/fallback tests where possible).
- **`[hardware]`** — Booted and verified on the physical target board.

Never describe a `[static]` or `[vm]` result as hardware-proven.

## Live-device rules

1. **Explicit authorization per operation:** Never SSH into, reboot, or write to a physical KVM board unless the user explicitly authorized that operation.
2. **Pre-flash prerequisites (first bring-up on a new unit):**
   - Verify physical recovery entry works before modifying flash (on GL-RM1PE, confirm the reset button enters `rockusb` loader mode at 9–20 s and shows up in `rkdeveloptool ld`, and confirm U-Boot web failsafe at 4–8 s).
   - Take and checksum a full read-only eMMC backup (including `uboot`, `misc`, `boot`, `recovery`, `factory`, and GPT) before any first write.
3. **Never touch `uboot` or `factory` in routine installs or updates:** Stock vendor U-Boot stays untouched on GL-RM1PE; `factory` holds the board's MAC address (6 bytes at offset `0x0a`).
4. **Always protect the primary boot slot before writing it:** Before *every* write to `boot` (including first install and every A/B promotion), verify the `recovery` slot boots cleanly and write the persistent `boot-recovery` BCB to `misc` (NUL-terminated at offset 16 KiB) first, syncing to storage. Clear only those 32 bytes after the new primary `boot` image is written and verified. Never leave an unprotected overwrite window.

## GL-RM1PE (RV1126B-P) verified contracts

These hardware facts come from static inspection of GL.iNet 1.10.3 firmware, Rockchip `u-boot` (`next-dev`), and Rockchip `develop-6.12` / `develop-6.1` trees; re-verify partition geometry against each physical unit before first flash.

### Stock GPT layout (untouched)

| Partition | Start LBA | Size | `kvmkit` role |
|---|---|---|---|
| `uboot` | `0x4000` | 4 MiB | Untouched vendor U-Boot (two 2 MiB FIT copies) |
| `misc` | `0x6000` | 4 MiB | BCB at offset 16 KiB (`boot-recovery\0`, clear only those 32 bytes) |
| `boot` | `0x8000` | 32 MiB | Slot A FIT (`Image` + initramfs + DTB + `resource.img`) |
| `recovery` | `0x18000` | 32 MiB | Slot B / trial FIT (`reboot recovery` one-shot or BCB persistent) |
| `backup` | `0x28000` | 32 MiB | Reserved (unused by NixOS slots) |
| `rootfs` | `0x38000` | 1 GiB | Split via initramfs `dm-linear` into two 512 MiB A/B EROFS + `dm-verity` halves |
| `oem` | `0x238000` | 192 MiB | Unused |
| `userdata` | `0x298000` | 1 GiB | Persistent appliance state (`/persist`, config, keys, Rugix state) |
| `factory` | `0x498000` | 1 MiB | Read-only vendor MAC at `+0x0a` |
| `media` | `0x498800` | ~26.8 GiB | Virtual media ISO storage |

### FIT image contract

- Build with `mkimage -E -p 0x800 -B 0x200`; all FIT payloads use `compression = "none"` with `sha256` hash nodes.
- Keep the FIT header under 4 KiB (`fit.c` limit).
- **`-B 0x200` is mandatory:** U-Boot truncates offsets to 512-byte sectors, silently losing a misaligned `resource` image.
- **Matching DTB in both places:** Stock U-Boot loads `rk-kernel.dtb` from the embedded `resource` image rather than the FIT `fdt` node, and uses that DTB for both U-Boot recovery modes and Linux boot. Embed the exact same DTB in both the FIT `fdt` node and `resource.img`.
- Preserve the 1 MiB `ramoops` reserved-memory node at `0x7f000000`, enable `&wdt` (disabled by default in `develop-6.12` DTSI), and read the factory MAC in userspace/init rather than mutating `factory`.

### Boot selection and recovery

- **One-shot trial boot (Slot B):** `reboot recovery` writes register `0x20130220 = 0x5242c303`; stock U-Boot clears it on read so any crash, watchdog reset, or power cut returns to Slot A (`boot`).
- **No automatic FIT fallback:** A corrupt FIT in the selected slot drops to U-Boot rather than trying the other slot.
- **Physical reset button (GPIO 188):**
  - Hold 4–8 s on power-up → U-Boot HTTP failsafe (`192.168.1.1`).
  - Hold 9–20 s on power-up → `rockusb` loader mode (`rkdeveloptool ld` over the HDMI-side USB-C OTG port).
  - Both paths depend on the DTB inside the booted FIT; if both slots are damaged, MaskROM recovery requires opening the enclosure.

### Kernel hazards (Rockchip `develop-6.12` and `develop-6.1`)

- **`lt6911c` SPI-flash hazard:** Never boot a kernel whose `lt6911c` driver omits the `version` sysfs attribute into stock GL.iNet userspace; stock `S23hdmi` assumes a missing attribute means blank firmware and flashes the bridge SPI.
- **`lt6911c` on `develop-6.12`:** Requires the pad-ops `*_dv_timings` patch to compile, plus cherry-picking Rockchip 6.1 commit `e8f86e3809` (`vicap` buffer init fix).
- **`f_hid` `GET_REPORT` bug in `6.12.69`:** Merge `develop-6.12` past upstream `6.12.123` (or backport the `f_hid` reply-buffer fix) so USB disable during a pending `GET_REPORT` does not wedge subsequent requests.
- **Required Kconfig options:** Explicitly enable `CONFIG_EXPERT=y` (never rely on `CONFIG_EMBEDDED=y`, which silently weakens hardening and alters `IO_URING`), `CONFIG_DM_VERITY=y`, `CONFIG_EROFS_FS=y`, `CONFIG_EROFS_FS_ZIP_ZSTD=y`, `CONFIG_OVERLAY_FS=y`, `CONFIG_TUN=y`, `CONFIG_WIREGUARD=y`, and `CONFIG_NF_TABLES=y`.
- **Verity block requirement:** `dm-verity` requires block devices (`dm-linear` halves of raw `rootfs`, or loop devices); it cannot wrap 6.12 `EROFS_FS_BACKED_BY_FILE` directly (`lookup_bdev` returns `-ENOTBLK`). Configure `dm-verity` corruption and I/O error handling with `veritysetup open --panic-on-corruption --error-as-corruption` (cryptsetup ≥ 2.8.0, Linux ≥ 6.12) + `panic=1` + early `&wdt` watchdog (during a one-shot `recovery` trial, panic/reset automatically falls back to `boot` because U-Boot already cleared `0x20130220`), and verify corruption handling in VM tests by flipping a data block.

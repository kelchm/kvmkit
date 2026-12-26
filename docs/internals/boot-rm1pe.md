# GL-RM1PE boot and platform support

The `platforms/rockchip-rv1126b/` tree, `boards/gl-rm1pe/` board definition, and `scripts/install-gl-rm1pe.sh` implement Rockchip RV1126B-P platform packaging, kernel build and patch isolation, device tree definition, FIT and `resource.img` assembly, safe first-install promotion, and NixOS board integration for the GL.iNet Comet PoE (GL-RM1PE). Shared immutable OS image building, initramfs `dm-verity` probing, and `rugix-ctrl` bundle verification live in [`os-and-updates.md`](os-and-updates.md), daemon internals live in [`daemon.md`](daemon.md), and HID/switch mechanics live in [`hid-and-switch.md`](hid-and-switch.md).

## How it works

GL-RM1PE keeps stock vendor U-Boot and the stock eMMC GPT layout untouched. Each OS build produces an `aarch64-linux` kernel `Image`, a compiled `rv1126bp-gl-rm1pe.dtb`, a deterministic `dm-verity`-protected EROFS `/nix/store` image (`<= 512 MiB`), and a minimal Zstd initramfs with baked `dm-verity` metadata, then packages the kernel, DTB, initramfs, and a Rockchip `RSCE` `resource.img` into a single external-data FIT image (`<= 32 MiB`) for the `boot` and `recovery` partitions.

### Stock GPT layout

| Partition | Start LBA | Size | `kvmkit` role |
|---|---|---|---|
| `uboot` | `0x4000` | 4 MiB | Untouched vendor U-Boot (two 2 MiB FIT copies) |
| `misc` | `0x6000` | 4 MiB | Persistent BCB at byte offset `16384` (`boot-recovery\0`, 32-byte field) |
| `boot` | `0x8000` | 32 MiB | Primary FIT (`Image` + initramfs + DTB + `resource.img`) |
| `recovery` | `0x18000` | 32 MiB | Trial FIT (`reboot recovery` one-shot or BCB persistent) |
| `backup` | `0x28000` | 32 MiB | Reserved (unused) |
| `rootfs` | `0x38000` | 1 GiB | Split via initramfs `dm-linear` into two 512 MiB A/B EROFS + `dm-verity` halves |
| `oem` | `0x238000` | 192 MiB | Unused |
| `userdata` | `0x298000` | 1 GiB | Writable `/persist` (`nosuid,nodev,noexec`) |
| `factory` | `0x498000` | 1 MiB | Read-only vendor MAC (6 bytes at offset `0x0a`) |
| `media` | `0x498800` | ~26.8 GiB | Read-only virtual media ISO storage (`/var/lib/kvmkit/media`) |

### FIT contract

`platforms/rockchip-rv1126b/scripts/mk-resource-img.py` builds a deterministic Rockchip `RSCE` v0 `resource.img` (512-byte header block with `RSCE` magic and 1-byte C alignment padding at offset 11 before `tbl_entry_num`, followed by 512-byte `ENTR` index blocks carrying SHA-256 digests and 512-byte-aligned payloads) embedding the board DTB as `rk-kernel.dtb`, and immediately reads back and verifies the written image.

`platforms/rockchip-rv1126b/scripts/mk-rockchip-fit.sh` (wrapped by `platforms/rockchip-rv1126b/fit.nix`) assembles the external-data FIT with `SOURCE_DATE_EPOCH=0 mkimage -f fit.its -E -p 0x800 -B 0x200` using stock Rockchip placeholder load addresses (`fdt = 0xffffff00`, `kernel = 0xffffff01`, `ramdisk = 0xffffff02`), `compression = "none"`, `sha256` hash nodes on all four images (`kernel`, `fdt`, `ramdisk`, `resource`), and `multi = "resource"` in the default configuration node to match Rockchip U-Boot's `FIT_MULTI_PROP` lookup. Post-build verification rejects any FIT whose FDT header `totalsize >= 4096` bytes (`fit.c` limit), whose external `data-position`/`data-offset` is not a multiple of `512` bytes (`-B 0x200`), whose `rk-kernel.dtb` inside `resource.img` differs from the FIT `fdt` node, or whose total size exceeds `32 MiB` (`33554432` bytes).

### Rootfs dm-linear halves

Because `dm-verity` requires block devices and cannot wrap file-backed EROFS directly, the initramfs (`os/initramfs/init.sh`) splits the 1 GiB `rootfs` partition into `/dev/mapper/rootfs-a` (sectors `0..1048576`) and `/dev/mapper/rootfs-b` (sectors `1048576..2097152`), probes both halves in userspace against the baked `dm-verity` salt and root hash, and opens only the matched half with `veritysetup open --panic-on-corruption --error-as-corruption`. Combined with `panic=1` in `/chosen/bootargs` and the enabled `&wdt` watchdog, a data corruption fault triggers panic and reset rather than exposing unverified blocks; during a one-shot `recovery` trial, stock U-Boot has already cleared the one-shot register so the reset automatically returns to `boot`.

### BCB ordering

Stock U-Boot does not fall back automatically between `boot` and `recovery` if a selected FIT is torn. `boards/gl-rm1pe/board.nix` configures board-scoped Rugix slots (`gl-rm1pe-rootfs` mapped to `rootfs-a`/`rootfs-b`, and `gl-rm1pe-fit` mapped to `fit-recovery` on `/dev/disk/by-partlabel/recovery`) and sets `[boot-flow] type = "custom"` pointing to `/run/current-system/sw/bin/rm1pe-bootctl`. Every write to `boot`—both A/B promotion in `rm1pe-bootctl commit` and first-install promotion in `scripts/install-gl-rm1pe.sh --promote-boot`—follows the same power-loss safe sequence:

1. Verify that `recovery` contains a valid FIT matching the target image (header `< 4096` bytes, 512-byte sector alignment, valid `sha256` nodes, identical `rk-kernel.dtb`, and matching `dm-verity` root hash).
2. Write the 32-byte `boot-recovery\0` BCB field at `misc + 16384` (`0x4000`), sync to storage, and verify by readback before modifying `boot`.
3. Copy the verified FIT byte extent from `recovery` to `boot`, sync to storage, and verify SHA-256 readback.
4. Clear only those 32 bytes at `misc + 16384`, sync to storage, and verify the cleared readback.

If power fails while `boot` is being written, stock U-Boot sees `boot-recovery\0` in `misc`, boots `recovery`, and `rm1pe-bcb-reconcile.service` (ordered `Before=multi-user.target kvmkit-health-commit.service`) runs `rm1pe-bootctl reconcile` to complete the `recovery` to `boot` copy and clear the 32-byte BCB field. For first installation, `scripts/install-gl-rm1pe.sh` requires `--confirm-board gl-rm1pe` and a `--backup-manifest` with verified SHA-256 digests covering `uboot`, `misc`, `boot`, `recovery`, and `factory`, refuses any target referencing `uboot` or `factory`, and supports `--trial-recovery-only` to write only the inactive 512 MiB `rootfs` half (default Slot B) and `recovery` FIT before running `reboot recovery`.

### Kernel, device tree, and MPP

`platforms/rockchip-rv1126b/kernel.nix` builds `Image` and `rv1126bp-gl-rm1pe.dtb` from `rockchip-linux/kernel` `develop-6.12` (`470f9dccbdc42e7b8a824d0a5c5640a10e9457d2`), merging `platforms/rockchip-rv1126b/config/appliance-6.12.config` over `rv1126b_defconfig` and asserting at build time that required symbols resolve to `y` while `CONFIG_EMBEDDED`, `CONFIG_IO_URING`, and `CONFIG_WERROR` remain disabled. Four isolated `GPL-2.0-only` patches under `platforms/rockchip-rv1126b/patches/` apply cleanly:

- `0001-media-lt6911c-port-dv-timings-to-pad-ops-and-version-sysfs.patch` ports `s_dv_timings`, `g_dv_timings`, and `query_dv_timings` to `v4l2_subdev_pad_ops`, treats `xvclk` as optional for boards with a dedicated crystal, and reads registers `0xD20C..0xD210` to expose the read-only `version` sysfs attribute (`%x.%x.%x.%x.%x\n`) so stock vendor `S23hdmi` never triggers a destructive SPI re-flash if booted against vendor userspace.
- `0002-media-rkcif-guard-null-format-in-queue-setup.patch` guards `rkcif_queue_setup()` against NULL format pointers and zero frame height so `VIDIOC_REQBUFS` before `VIDIOC_S_FMT` returns `-EINVAL`.
- `0003-media-rkcif-vicap-buffer-init-fix.patch` cherry-picks Rockchip 6.1 commit `e8f86e3809` fixing duplicate buffer initialization in `rkcif` `vicap`.
- `0004-usb-gadget-f_hid-fix-get-report-reply-buffer-on-disable.patch` backports upstream Linux commit `b9fdbe5124cf` (`linux-6.12.y` `7bfd01b2299e`) so `hidg_disable()` keeps `hidg->get_req` allocated across USB resets instead of wedging subsequent `GET_REPORT` requests.

`boards/gl-rm1pe/dts/rv1126bp-gl-rm1pe.dts` (`GPL-2.0-or-later OR MIT`) extends `rv1126bp.dtsi`, preserving the 1 MiB `ramoops` region at `0x7f000000`, enabling `&wdt` and `&fiq_debugger`, and wiring 8-bit HS200 `&emmc`, RGMII `&gmac`, I2C1 `lt6911c@2b` through `&csi2_dphy0` and `&mipi0_csi2` to `&rkcif`, `&sai2` HDMI audio, `&mpp_srv`/`&rkvenc`/`&rkvdec`/`&rga2_core0`, peripheral-mode `&usb_drd_dwc3` with `tx-fifo-resize`, PWM regulators (`vdd_arm`, `vdd_logic`), `&tsadc`, and the GPIO 188 (`gpio5 RK_PD4`) reset button. `platforms/rockchip-rv1126b/rockchip-mpp.nix` builds Apache-2.0 `rockchip-linux/mpp` (`9b56348cc61393c84662e6d6dd78feae67773a36`) via CMake, installing `librockchip_mpp.so`, headers under `include/rockchip/`, and `rockchip_mpp.pc`.

### Factory MAC

`boards/gl-rm1pe/board.nix` defines `rm1pe-factory-mac.service` ordered `Before=systemd-networkd.service`. It reads 6 bytes read-only from `/dev/disk/by-partlabel/factory` at offset `0x0a`, rejects zero, broadcast, or multicast addresses, and applies the MAC to `end0` (falling back to `eth0`) via `ip link set` without ever opening `factory` for writing.

## Decisions

**Untouched stock U-Boot and GPT layout.** Replacing vendor U-Boot on GL-RM1PE risks losing the 9–20 s GPIO 188 `rockusb` recovery path and provides no cryptographic boot boundary without irreversible SoC OTP fuse programming. Keeping stock U-Boot and splitting raw `rootfs` in initramfs keeps installation reversible and compatible with vendor recovery tooling.

**Matching DTB in both FIT `fdt` and `resource.img`.** Stock Rockchip U-Boot overrides the FIT `fdt` payload with `rk-kernel.dtb` loaded from the FIT `resource` node during `board_fit_image_post_process()` and also relies on that DTB for U-Boot Ethernet and GPIO5–7 recovery handling. Embedding the exact same DTB in both locations and asserting byte-for-byte equality at build and commit time prevents silent DTB divergence.

**No `dm_verity.restart_cmd` kernel patch.** Mainline Linux 6.12 `veritysetup --panic-on-corruption --error-as-corruption` paired with `panic=1` and `&wdt` achieves fail-closed corruption fallback during one-shot `recovery` trials without carrying an out-of-tree `dm-verity` patch across stable merges.

**Explicit `CONFIG_EXPERT=y` without `CONFIG_EMBEDDED=y`.** Enabling `CONFIG_EMBEDDED=y` silently drops `CONFIG_DEBUG_LIST` and `CONFIG_SCHED_STACK_END_CHECK` and re-enables `CONFIG_IO_URING`. `kernel.nix` asserts both the enabled appliance symbols and the disabled hardening exclusions at build time.

**Clean-room `mk-resource-img.py` in MIT space.** Re-implementing the minimal Rockchip `RSCE` v0 binary container in Python keeps `platforms/rockchip-rv1126b/scripts/` strictly MIT-licensed and independent of GPL host C tools while enforcing deterministic output and immediate readback verification.

## Later

`boards/gl-rm1pe/board.nix` exposes `kvmkit.glRm1pe.kernelBranch` (`"develop-6.12"` default, `"develop-6.1"` fallback option) so hardware bring-up can fall back to Rockchip's 6.1 branch without changing the GPT layout, FIT contract, or BCB promotion flow. A Linux `gpio-leds` node for the board's status LED is intentionally omitted from `rv1126bp-gl-rm1pe.dts` until the exact GPIO is probed on physical hardware.

## Known limits

- `[static]` only for physical GL-RM1PE bring-up: `rockchip-mpp.nix`, `kernel.nix` (`Image` + `rv1126bp-gl-rm1pe.dtb` + all four kernel patches + Kconfig assertions), `mk-resource-img.py`, and `fit.nix` / `mk-rockchip-fit.sh` are compiled and verified on `aarch64-linux` (`[static]`), while live boot under stock GL-RM1PE U-Boot, `lt6911c` HDMI capture, H.264 MPP encoding, DWC3 USB gadget enumeration, HS200 eMMC tuning, `&wdt` reset behavior, and live `install-gl-rm1pe.sh` flashing remain unverified on physical hardware (`[hardware]`).
- Unsigned stock U-Boot cannot defend against physical flash replacement or root-level eMMC writes; `dm-verity` and signed Rugix bundles protect against update-channel tampering, unprivileged daemon persistence, and storage corruption.
- `scripts/install-gl-rm1pe.sh` validates manifest structure and checksums (`--backup-dir`) before flashing, but proving physical `rockusb` recovery entry (9–20 s GPIO 188 hold) and UART console pinout on each unit remains a manual pre-flash operator prerequisite.

# GL-RM1PE boot and platform support

The `platforms/rockchip-rv1126b/` tree, `boards/gl-rm1pe/` board definition, and `scripts/install-gl-rm1pe.sh` implement Rockchip RV1126B-P platform packaging, kernel build and patch isolation, device tree definition, FIT and `resource.img` assembly, safe first-install promotion, and NixOS board integration for the GL.iNet Comet PoE (GL-RM1PE). Shared immutable OS image building, initramfs `dm-verity` probing, and `rugix-ctrl` bundle verification live in [`os-and-updates.md`](os-and-updates.md), daemon internals live in [`daemon.md`](daemon.md), and HID/switch mechanics live in [`hid-and-switch.md`](hid-and-switch.md).

## How it works

GL-RM1PE keeps stock vendor U-Boot and the stock eMMC GPT layout untouched. Each OS build produces an `aarch64-linux` kernel `Image`, a compiled `rv1126bp-gl-rm1pe.dtb`, a deterministic `dm-verity`-protected EROFS `/nix/store` image (`<= 512 MiB`), and a minimal Zstd initramfs with baked `dm-verity` metadata, then packages the kernel, DTB, initramfs, and a Rockchip `RSCE` `resource.img` into a single external-data FIT image (`<= 32 MiB`) for the `boot` and `recovery` partitions.

The [image build guide](../guide/how-to/build-gl-rm1pe.md) covers downstream configuration and provisioning the first SSH public key. The generic package has no built-in operator key.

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
| `media` | `0x498800` | ~26.8 GiB | exFAT storage for virtual media (`/var/lib/kvmkit/media`) |

### Virtual media storage

The GL-RM1PE image mounts the existing `PARTLABEL=media` volume as exFAT. The kernel build requires `CONFIG_EXFAT_FS=y`. This is separate from the ext4 `userdata` partition mounted at `/persist`. If the media partition already uses ext4, set `kvmkit.appliance.mediaFsType = "ext4"` when building the image. Changing the option neither converts nor formats the partition.

The appliance writes uploaded images to this volume. The target sees only the selected image, exposed as [read-only USB storage](hid-and-switch.md#raw-nonblocking-linux-hid-and-pure-hid-gadget-linux_hidg-linux_gadget).

### FIT contract

`platforms/rockchip-rv1126b/scripts/mk-resource-img.py` builds a deterministic Rockchip `RSCE` v0 `resource.img` (512-byte header block with `RSCE` magic and 1-byte C alignment padding at offset 11 before `tbl_entry_num`, followed by 512-byte `ENTR` index blocks carrying SHA-256 digests and 512-byte-aligned payloads) embedding the board DTB as `rk-kernel.dtb`, and immediately reads back and verifies the written image.

`platforms/rockchip-rv1126b/scripts/mk-rockchip-fit.sh` (wrapped by `platforms/rockchip-rv1126b/fit.nix`) assembles the external-data FIT with `SOURCE_DATE_EPOCH=0 mkimage -f fit.its -E -p 0x800 -B 0x200` using stock Rockchip placeholder load addresses (`fdt = 0xffffff00`, `kernel = 0xffffff01`, `ramdisk = 0xffffff02`), `compression = "none"`, `sha256` hash nodes on all four images (`kernel`, `fdt`, `ramdisk`, `resource`), and `multi = "resource"` in the default configuration node to match Rockchip U-Boot's `FIT_MULTI_PROP` lookup. Post-build verification rejects any FIT whose FDT header `totalsize >= 4096` bytes (`fit.c` limit), whose external `data-position`/`data-offset` is not a multiple of `512` bytes (`-B 0x200`), whose `rk-kernel.dtb` inside `resource.img` differs from the FIT `fdt` node, or whose total size exceeds `32 MiB` (`33554432` bytes).

To distinguish kernel-only, DTB-only, or initramfs `/init` updates that share an unchanged rootfs `dm-verity` root hash, `os/initramfs/mk-initramfs.nix` computes `BOOT_FINGERPRINT = SHA-256(kernel || fdt || /init || verity_roothash)` over the raw kernel `Image` bytes, raw board DTB bytes, initramfs `/init` bytes, and 64 lowercase ASCII hex bytes of `ROOT_HASH` (with no separator or trailing newline, falling back to `ROOT_HASH` when no FIT kernel/DTB is supplied) and bakes it into `/slot.env`. At boot, `os/initramfs/init.sh` writes `/run/kvmkit-boot/boot-fingerprint` (`0644` inside `0755 root:root` `/run/kvmkit-boot`), allowing `rm1pe-bootctl` to confirm that the running kernel, DTB, initramfs `/init`, and rootfs match the FIT staged in `recovery` so a fallback boot to `boot` never promotes a stale `recovery` image.

### Rootfs dm-linear halves

Because `dm-verity` requires block devices and cannot wrap file-backed EROFS directly, the initramfs (`os/initramfs/init.sh`) splits the 1 GiB `rootfs` partition into `/dev/mapper/rootfs-a` (sectors `0..1048576`) and `/dev/mapper/rootfs-b` (sectors `1048576..2097152`), probes both halves in userspace against the baked `dm-verity` superblock magic, salt, and top root hash block, and opens only the matched half with `veritysetup open --panic-on-corruption --error-as-corruption`. When only one half matches, initramfs opens it directly with zero extra boot latency; when both halves match the top root hash (for example after an interrupted same-rootfs update whose top hash block landed before the remaining data or lower hash blocks finished), `os/initramfs/init.sh` runs userspace `veritysetup verify` on `rootfs-a` then `rootfs-b` without panicking the kernel and selects the first fully verified half. Combined with `panic=1` in `/chosen/bootargs` and the enabled `&wdt` watchdog, a data corruption fault on the opened slot triggers panic and reset rather than exposing unverified blocks; during a one-shot `recovery` trial, stock U-Boot has already cleared the one-shot register so the reset automatically returns to `boot`.

### BCB ordering

Stock U-Boot does not fall back automatically between `boot` and `recovery` if a selected FIT is torn. `boards/gl-rm1pe/board.nix` configures board-scoped Rugix slots (`gl-rm1pe-rootfs` mapped to `rootfs-a`/`rootfs-b` inside boot groups `a` and `b`, and a standalone `"gl-rm1pe-fit"` slot mapped directly to `/dev/disk/by-partlabel/recovery` outside boot groups so Rugix v1.5.1's active-slot preflight does not reject a shared FIT slot referenced by both boot groups) and sets `[boot-flow] type = "custom"` pointing to `/run/current-system/sw/bin/rm1pe-bootctl`. First installation, operator-confirmed promotion and the completion of an interrupted promotion use the same protected sequence.

1. Verify that `recovery` contains a valid FIT matching the target image under the strict `rm1pe-bootctl` FIT/RSCE contract: FDT header `< 4096` bytes, 512-byte sector alignment, valid `/configurations` with `default` and `multi` referencing the `resource` node, `compression = "none"` on all payloads, valid FIT `sha256` nodes, valid RSCE SHA-256 digests with byte-for-byte identical `rk-kernel.dtb`, and matching `dm-verity` root hash and `BOOT_FINGERPRINT` (`SHA-256(kernel || fdt || /init || verity_roothash)`).
2. Write the 32-byte `boot-recovery\0` BCB field at `misc + 16384` (`0x4000`), sync to storage, and verify by readback before modifying `boot`.
3. Copy the verified FIT byte extent from `recovery` to `boot`, sync to storage, and verify SHA-256 readback.
4. Clear only those 32 bytes at `misc + 16384` (and clear any pending `try_next` state), sync to storage, and verify the cleared readback.

If power fails while `boot` is being written, stock U-Boot sees `boot-recovery\0` in `misc`, boots `recovery`, and `rm1pe-bcb-reconcile.service` (requiring `dev-disk-by\x2dpartlabel-misc.device`, `dev-disk-by\x2dpartlabel-boot.device`, and `dev-disk-by\x2dpartlabel-recovery.device` alongside `systemd-udev-settle.service` and `systemd-tmpfiles-setup.service`, ordered `Before=multi-user.target kvmkit-health-commit.service`) runs `rm1pe-bootctl reconcile` to complete the `recovery` to `boot` copy, clear the 32-byte BCB field, and clear `try_next`. `kvmkit-health-commit.service` requires `rm1pe-bcb-reconcile.service` so a failed reconciliation blocks health commit. During any boot whose `boot` partition holds an unrecognized or stock vendor image while `misc` is not armed with `boot-recovery\0`, `rm1pe-bootctl commit` unconditionally refuses automatic promotion—independent of `bootctl-state.json`—until the operator explicitly runs `scripts/install-gl-rm1pe.sh --promote-boot`. For first installation, `scripts/install-gl-rm1pe.sh` requires GNU/Linux coreutils, `--confirm-board gl-rm1pe`, `--backup-dir`, and a 7-entry `--backup-manifest` with verified SHA-256 digests covering `uboot`, `misc`, `boot`, `recovery`, `factory`, `rootfs`, and `gpt`, enforces canonical device checks refusing any target referencing `uboot` or `factory`, enforces Linux partition identity (`PARTNAME`, shared parent block device, and exact partition sizes for real block devices), and delegates both `--trial-recovery-only` (`rm1pe-bootctl stage-trial`, which holds `flock(misc)` across the entire staging transaction, verifies the full `dm-verity` Merkle tree and `TOTAL_BYTES` against the FIT before writing, and protects both the active slot and any committed fallback slot) and `--promote-boot` (`rm1pe-bootctl promote`) to `rm1pe-bootctl`.

### Managed trials

The [update procedure](../guide/how-to/update-gl-rm1pe.md) uses an explicit digest to approve the running recovery FIT. The board’s [trial helper](../../boards/gl-rm1pe/trial-control.nix) runs after the local checks. `rm1pe-bootctl trial-status` reports `primary` for a matching primary or `trial` for a valid different primary and a recovery FIT matching the running identity. An unknown or armed BCB, degraded persistence, invalid primary or mismatched trial fails the check. `get_default` alone cannot make that distinction.

A bare `commit` verifies the active group, primary and BCB under lock. It never copies a FIT. After interrupted promotion, reconciliation completes an armed write or repairs a stale default when the BCB is clear and the running identity matches the primary. Rugix can skip the commit callback when its two groups already agree. Repeating explicit confirmation of the exact same installed FIT repairs state without rewriting `boot` or `misc`.

The controller verifies the recovery FIT against the selected root mapping during `post_install`, `set_try_next` and a managed one-shot reboot. Raw staging and Rugix installation refuse an outstanding one-shot selection. Each controller operation uses the `misc` lock. Keep other installers stopped across the entire operation because the lock does not span Rugix’s own writes between callbacks.

The raw root partition and the `dm-linear` halves have separate page caches. An open mapping can return stale bytes after a raw write, and raw reads can miss writes through the mapping. Before inspecting fallback data, verifying root blocks or reading back a raw root filesystem write, the controller refreshes the block device being read with Linux `BLKFLSBUF`. This requires administrative privileges. Regular image files need no such operation. The [QEMU check](../../boards/gl-rm1pe/verify-trial.nix) keeps both paths open and tests corruption and repair in each direction.

### Kernel, device tree, and MPP

`platforms/rockchip-rv1126b/kernel.nix` builds `Image` and `$out/dtbs/rockchip/rv1126bp-gl-rm1pe.dtb` from `rockchip-linux/kernel` `develop-6.12` (`470f9dccbdc42e7b8a824d0a5c5640a10e9457d2`), merging `platforms/rockchip-rv1126b/config/appliance-6.12.config` over `rv1126b_defconfig` and asserting at build time that required symbols resolve to `y` while `CONFIG_EMBEDDED`, `CONFIG_IO_URING`, and `CONFIG_WERROR` remain disabled. Five isolated `GPL-2.0-only` patches under `platforms/rockchip-rv1126b/patches/` apply cleanly:

- `0001-media-lt6911c-port-dv-timings-to-pad-ops-and-version-sysfs.patch` ports `s_dv_timings`, `g_dv_timings`, and `query_dv_timings` to `v4l2_subdev_pad_ops`, treats `xvclk` as optional for boards with a dedicated crystal, reads registers `0xD20C..0xD210` via checked `i2c_transfer()` calls (failing probe on I2C transfer error so a zeroed placeholder version is never exposed), exposes the read-only `version` sysfs attribute (`%x.%x.%x.%x.%x\n`, failing probe cleanly if `device_create_file()` fails) to match the sysfs attribute expected by stock vendor `S23hdmi`, and quiesces registered IRQs via `devm_free_irq()` before cancelling delayed work on both probe failure and driver removal; this mitigates the missing-attribute SPI re-flash path when the driver probes, though booting an unverified kernel against stock vendor userspace remains unsafe and unsupported.
- `0002-media-rkcif-guard-null-format-in-queue-setup.patch` guards `rkcif_queue_setup()` against NULL format pointers and zero frame height so `VIDIOC_REQBUFS` before `VIDIOC_S_FMT` returns `-EINVAL`.
- `0003-media-rkcif-vicap-buffer-init-fix.patch` cherry-picks Rockchip 6.1 commit `e8f86e3809` fixing duplicate buffer initialization in `rkcif` `vicap`.
- `0004-usb-gadget-f_hid-fix-get-report-reply-buffer-on-disable.patch` backports upstream Linux commit `b9fdbe5124cf` (`linux-6.12.y` `7bfd01b2299e`) so `hidg_disable()` keeps `hidg->get_req` allocated across USB resets instead of wedging subsequent `GET_REPORT` requests.
- `0005-media-lt6911c-measure-hdmi-timings-and-report-signal-loss.patch` selects the HDMI receiver for timing measurements. On the GL-RM1PE the DisplayPort selector returned a horizontal total of `0xffff` pixel pairs. The driver samples at probe and on input interrupts. It polls once per second while unlocked or when no interrupt is available. Reprogramming the timing meter periodically on a locked GL-RM1PE caused signal interruptions. The driver checks the pixel clock, active size and both frame totals, confirms a loss with a second reading and returns `ENOLINK` from `QUERY_DV_TIMINGS` until the input locks again. Configured timings remain separate from the measured input.

For a 640×480 console at about 60 Hz, the nominal frame totals are 800×525 and the pixel clock is about 25.2 MHz. Each measured total must equal the active size plus the front porch, sync width and back porch. To test a mode change, switch a working HD source to 640×480 and back. Check both the reported size in `kvmkitctl status` and a moving picture in the viewer at each step.

The board module gives the LT6911C subdevice and the first CIF stream stable udev links at `/dev/kvmkit/hdmi` and `/dev/kvmkit/capture`. The daemon probes the former for timings and reads pixels from the latter. Device numbers can vary across boots. The `mpp_class` rule gives the daemon's `video` group read/write access to `/dev/mpp_service` before the service starts.

`boards/gl-rm1pe/dts/rv1126bp-gl-rm1pe.dts` (`GPL-2.0-or-later OR MIT`) extends `rv1126bp.dtsi`, preserving the 1 MiB `ramoops` region at `0x7f000000`, enabling `&wdt` and `&fiq_debugger`, and wiring 8-bit HS200 `&emmc`, RGMII `&gmac`, I2C1 `lt6911c@2b` through `&csi2_dphy0` and `&mipi0_csi2` to `&rkcif`, stereo `&sai2` HDMI audio (`sai2m1_lrck_pins`, `sai2m1_sclk_pins`, and `sai2m1_sdi0_pins`, omitting unused `sai2m1_sdi1_pins` to avoid pinmux conflict with `&gmac` reset on `gpio5 RK_PA2`), `&mpp_srv`/`&rkvenc`/`&rkvdec`/`&rga2_core0`, peripheral-mode `&usb_drd_dwc3` with `tx-fifo-resize`, PWM regulators (`vdd_arm`, `vdd_logic`), `&tsadc`, and the GPIO 188 (`gpio5 RK_PD4`) reset button. `platforms/rockchip-rv1126b/rockchip-mpp.nix` builds Apache-2.0 `rockchip-linux/mpp` (`9b56348cc61393c84662e6d6dd78feae67773a36`) via CMake, installing `librockchip_mpp.so`, headers under `include/rockchip/`, and `rockchip_mpp.pc`.

### Factory MAC

`boards/gl-rm1pe/board.nix` defines `rm1pe-factory-mac.service` ordered `Before=systemd-networkd.service` (with `Wants=systemd-udev-settle.service` and `After=systemd-udev-settle.service`). It reads 6 bytes read-only from `/dev/disk/by-partlabel/factory` at offset `0x0a`, rejects zero, broadcast, or multicast addresses, and applies the MAC to `end0` (falling back to `eth0`) via `ip link set` without ever opening `factory` for writing.

## Decisions

**Untouched stock U-Boot and GPT layout.** Replacing vendor U-Boot on GL-RM1PE risks losing the 9–20 s GPIO 188 `rockusb` recovery path and provides no cryptographic boot boundary without irreversible SoC OTP fuse programming. Keeping stock U-Boot and splitting raw `rootfs` in initramfs keeps installation reversible and compatible with vendor recovery tooling.

**Matching DTB in both FIT `fdt` and `resource.img`.** Stock Rockchip U-Boot overrides the FIT `fdt` payload with `rk-kernel.dtb` loaded from the FIT `resource` node during `board_fit_image_post_process()` and also relies on that DTB for U-Boot Ethernet and GPIO5–7 recovery handling. Embedding the exact same DTB in both locations and asserting byte-for-byte equality at build and commit time prevents silent DTB divergence.

**No `dm_verity.restart_cmd` kernel patch.** Mainline Linux 6.12 `veritysetup --panic-on-corruption --error-as-corruption` paired with `panic=1` and `&wdt` achieves fail-closed corruption fallback during one-shot `recovery` trials without carrying an out-of-tree `dm-verity` patch across stable merges.

**Explicit `CONFIG_EXPERT=y` without `CONFIG_EMBEDDED=y`.** Enabling `CONFIG_EMBEDDED=y` silently drops `CONFIG_DEBUG_LIST` and `CONFIG_SCHED_STACK_END_CHECK` and re-enables `CONFIG_IO_URING`. `kernel.nix` asserts both the enabled appliance symbols and the disabled hardening exclusions at build time.

**Clean-room `mk-resource-img.py` in MIT space.** Re-implementing the minimal Rockchip `RSCE` v0 binary container in Python keeps `platforms/rockchip-rv1126b/scripts/` strictly MIT-licensed and independent of GPL host C tools while enforcing deterministic output and immediate readback verification.

## Later

A Linux `gpio-leds` node for the board's status LED is intentionally omitted from `rv1126bp-gl-rm1pe.dts` until the exact GPIO is probed on physical hardware.

## Known limits

- `[hardware]` One GL-RM1PE entered both physical recovery modes and booted a one-shot trial staged by `install-gl-rm1pe.sh --trial-recovery-only`. The trial used HS200 eMMC and verified rootfs B with `dm-verity`. See [direct video verification](daemon.md#known-limits) for the capture test conditions. A Linux target received keyboard and both pointer reports and mounted a staged ISO read-only. A separate [hotkey test](hid-and-switch.md#known-limits) exercised two switch channels. After explicit promotion, both FITs matched the verified trial. The board rebooted normally with rootfs B committed. This first installation did not populate the other half with a second kvmkit system. Firmware setup screens, watchdog reset, a later A/B update and restoration from backup remain unverified on hardware.
- Once locked, the GL-RM1PE relies on the LT6911C interrupt to detect signal loss or a mode change. A missed interrupt can leave the previous status visible until the next edge.
- On the trial unit, USB loader reads returned `0xCC` filler starting 32 MiB into the disk. The full backup used stock Linux. Verify the backup against the device before staging a trial.
- Unsigned stock U-Boot cannot defend against physical flash replacement or root-level eMMC writes; `dm-verity` and signed Rugix bundles protect against update-channel tampering, unprivileged daemon persistence, and storage corruption.
- Default images ship without baked CMS trust anchors (`kvmkit.appliance.rugixRootCerts = []`), so `rugix-ctrl` fails closed on updates unless an operator configures trusted root certificates or supplies an explicit `--bundle-hash`.
- `daemon/crates/kvmkitd/src/capture/v4l2.rs` currently uses V4L2 MMAP capture (including `V4L2_CAP_VIDEO_CAPTURE_MPLANE` for `rkcif`) copied into aligned Rockchip MPP buffers rather than DMABUF zero-copy export.
- `scripts/install-gl-rm1pe.sh` validates the 7-entry backup manifest and SHA-256 checksums (`--backup-dir`) before flashing, but proving physical `rockusb` recovery entry (9–20 s GPIO 188 hold) and UART console pinout on each unit remains a manual pre-flash operator prerequisite.

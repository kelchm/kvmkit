# Install kvmkit on a GL-RM1PE

This is an **experimental first installation** for the GL.iNet Comet PoE (GL-RM1PE) with the original partition layout. The procedure requires a root shell on stock Linux, local access to the hardware and recovery equipment. It replaces the vendor recovery image and part of the stock root partition before changing the normal boot path.

**Use a spare unit and arrange local recovery before writing storage.** One device completed this procedure. Restoring a full factory backup and recovering from a real power cut during promotion have not been demonstrated. A normal reboot is a way out of the initial trial only while the original primary and its filesystem are still usable.

| Phase | What changes | Next normal boot |
| --- | --- | --- |
| Build and check | Files on the workstation | Stock |
| Stage the trial | Upper half of `rootfs` and the `recovery` partition | Stock, provided the stock root fits in the first half |
| Boot recovery once | Boot selection for one restart. The trial can write persistent state in `userdata`. | Stock until you promote |
| Promote | Verified trial FIT becomes the primary `boot` image | kvmkit |

Keep stable power and management Ethernet available throughout. Never flash a whole disk with either output file. Never write to `uboot` or `factory`.

## Prepare recovery and backups

1. **Identify the unit.** Confirm the model on the enclosure and compare the board’s partition labels, offsets and byte sizes with the [stock GPT layout](../../internals/boot-rm1pe.md#stock-gpt-layout). Verify the UART pinout and serial console on your unit. Do not guess the pinout.
2. **Prove both recovery paths without writing.** Remove all sources of power, including PoE, before each cold start. With Reset held at power-on, the GL-RM1PE’s fifth blue flash is the cue for [U-Boot recovery](https://docs.gl-inet.com/kvm/en/faq/debrick/). On a separate start, hold for about 10–12 seconds with the HDMI-side USB-C data cable attached to a computer and confirm [Rockchip Loader mode](https://docs.gl-inet.com/kvm/en/tutorials/how_to_unbrick_kvm_via_rkdevtool/). Only confirm detection. Do not load a firmware file, start an upgrade or use a tool configured to flash automatically. Return to stock with a normal power cycle.
3. **Save the entire original eMMC off the board.** Include the user area with both GPT copies and the two eMMC hardware boot areas. Use a quiescent source and verify lengths and hashes against independent reads. Store the backup privately. The tested USB loader returned filler beyond 32 MiB, so a successful loader read alone does not establish a usable backup. The verified backup used stock Linux.
4. **Confirm that slot B is disposable.** On the tested stock image the SquashFS ended within the first 512 MiB of the 1 GiB `rootfs` partition and the entire upper half was zero. Check your own image. The installer cannot establish which bytes another stock release uses. Stop if the upper half is in use or its contents are unknown.
5. **Prepare the installer inputs.** Make verified files for `uboot`, `misc`, `boot`, `recovery`, `factory`, `rootfs` and `gpt`. The first six are complete partition copies. The tested `gpt.img` held the first 64 sectors of the disk, with the secondary GPT preserved in the full backup. The installer needs the files themselves on both the stock system and the trial system, for example on separate mounted storage. Preserve an independent off-board copy.

From the directory containing those seven verified files, create and check the manifest using GNU coreutils.

```sh
sha256sum uboot.img misc.img boot.img recovery.img factory.img rootfs.img gpt.img > backup.sha256
sha256sum --strict --check backup.sha256
```

This checks the saved files against the manifest. It cannot prove that the files came from the right board or that a restore will work. Keep the backup directory separate from the new build. Both contain a file named `boot.img`.

## Prepare the tools

[Build the image](build-gl-rm1pe.md) with an SSH key you can use, and keep the site's lock file. Use the same upstream revision for the image, [installer](../../../scripts/install-gl-rm1pe.sh) and controller. The installation environment needs Bash 4+, GNU coreutils and util-linux `blockdev`. The stock system cannot run a standalone copy of the dynamically linked Nix package without its Nix store closure.

For a standalone controller, run the following in a kvmkit source checkout at the revision recorded in the site lock file. This path uses rustup, Rust 1.89 or newer and Rust’s bundled linker.

```sh
rustup target add aarch64-unknown-linux-musl
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld \
  cargo build --locked --release -p rm1pe-bootctl --target aarch64-unknown-linux-musl
file target/aarch64-unknown-linux-musl/release/rm1pe-bootctl
```

Check that the result is a statically linked ARM64 Linux executable. Supply that file with the installer's `--bootctl` option when staging from stock Linux. Start with a dry run. The kvmkit trial already includes the controller. Keep your backup and a tested recovery route available.

## Stage a recovery trial

On **stock Linux**, make the new pair, `SHA256SUMS`, `install-gl-rm1pe.sh` and the executable standalone `rm1pe-bootctl` available in one working directory. Run the following there as root. Set `BACKUP` to the actual directory containing the verified backup files. Do not place the files on a partition you are about to replace.

```sh
export BACKUP=/mnt/backup/partitions
sha256sum --check SHA256SUMS
./rm1pe-bootctl verify-trial-pair --fit boot.img --rootfs rootfs.verity.img
./rm1pe-bootctl check-safe-for-trial
```

Record the FIT hash, boot fingerprint and verity root hash. Check the device names and output of the dry run. Stop on any error or unexpected target.

```sh
bash ./install-gl-rm1pe.sh --confirm-board gl-rm1pe \
  --backup-dir "$BACKUP" --backup-manifest "$BACKUP/backup.sha256" \
  --bootctl ./rm1pe-bootctl --trial-recovery-only --slot b \
  --fit boot.img --rootfs rootfs.verity.img --dry-run
```

The expected targets are slot B at offset 536870912 of `rootfs` and the `recovery` partition. If the backup, recovery checks and targets are correct, repeat that command **without `--dry-run`** to stage the trial. The controller checks the pair and reads back both writes. Compare the staged FIT hash with the recorded hash.

```sh
./rm1pe-bootctl verify-fit /dev/disk/by-partlabel/recovery
```

## Boot recovery once

The installer prints `reboot recovery`. This works only with a reboot utility that forwards the recovery reason to the kernel. An ordinary reboot selects the stock primary. Do not edit the persistent boot control block to request a trial.

The tested GL-RM1PE used the standalone controller to request one recovery boot. The following command set is specific to a **first install with stock primary and a verified trial in B**. Keep the request in a new temporary directory. Never write this trial request to the persistent controller state. The final command reboots the appliance immediately.

```sh
(
  set -eu
  umask 077
  ./rm1pe-bootctl check-safe-for-trial
  once=$(mktemp -d /tmp/kvmkit-once.XXXXXXXX)
  printf '%s\n' '{"default_group":"a","try_next":"b"}' > "$once/request.json"
  ./rm1pe-bootctl --persist-state-file "$once/request.json" reboot
)
```

The controller consumes this temporary request before asking Linux to reboot into recovery. If the boot fails, remove all power and power up normally with Reset released. Do not promote a trial that cannot be reached and verified.

## Sign in to the trial

After a one-shot recovery boot, find the appliance in your DHCP leases. Verify its SSH host fingerprint independently if possible. For trust on first use, use an isolated network you control and record the host key before connecting the appliance to a shared network. Connect as root using the key corresponding to `operator.pub`. A web password cannot log in over SSH.

```sh
ssh root@YOUR_APPLIANCE_ADDRESS
```

In the appliance shell, inspect the boot and set the first web password interactively.

```sh
kvmkitctl status
kvmkitctl auth set-password
```

Confirm the expected trial slot and verified root, then check HTTPS, video and USB input. The default TLS certificate is self-signed. From your workstation, use the trusted SSH connection to display the public certificate fingerprint. The fallback file also contains private material, so keep it on the device.

```sh
ssh root@YOUR_APPLIANCE_ADDRESS \
  "sed -n '/^-----BEGIN .*KEY-----/q; /^-----BEGIN CERTIFICATE-----/,/^-----END CERTIFICATE-----/p' /persist/kvmkit/state/tls/fallback.pem" |
  openssl x509 -noout -fingerprint -sha256
```

Compare that fingerprint to the browser’s certificate before entering credentials. If you configured ACME, check the trusted certificate for the configured hostname instead.

## Decide whether to promote

On **the running kvmkit trial**, check its identity and persistent mount.

```sh
cat /run/kvmkit-boot/active-slot
cat /run/kvmkit-boot/boot-fingerprint
cat /run/kvmkit-boot/verity-roothash
findmnt /persist
systemctl is-active kvmkitd.service
kvmkitctl status
```

Expect slot B, the recorded fingerprint and root hash, verified `dm-verity`, the real `userdata` filesystem on `/persist` and an active daemon. Stop if `/run/kvmkit-boot/persist-degraded` exists or `/persist` is temporary. The first trial refuses to commit automatically over vendor firmware. Confirm SSH, web sign-in, video and [input](use-the-console.md) on a safe target. To leave the original primary in place, stop here and reboot normally. This does not undo the staged writes or changes to shared data.

**Promotion replaces the stock primary.** To proceed, make the same installer, original backup files and matching new FIT available again. Paths and temporary files from stock Linux may no longer exist. Re-establish `BACKUP` and run this dry run from the directory with the installer and new FIT.

```sh
export BACKUP=/mnt/backup/partitions
bash ./install-gl-rm1pe.sh --confirm-board gl-rm1pe \
  --backup-dir "$BACKUP" --backup-manifest "$BACKUP/backup.sha256" \
  --promote-boot --fit boot.img --dry-run
```

A dry run previews the operation. The actual promotion verifies the running trial against recovery, arms and reads back the persistent recovery request, writes and verifies the primary, and clears the request. Read [BCB ordering](../../internals/boot-rm1pe.md#bcb-ordering) before continuing. Only after all checks pass, repeat the promotion command **without `--dry-run`**. Stop on errors. Never clear an armed recovery request by hand.

After successful promotion, reboot normally. Reconnect and check `kvmkitctl status` for committed B and verified `dm-verity`. Confirm that SSH, HTTPS and input work again. Keep the original backup. Both boot images initially select the same verified filesystem. The other half is not yet a second kvmkit installation.

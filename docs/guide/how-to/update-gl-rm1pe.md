# Try an update on a GL-RM1PE

Use this procedure on a working kvmkit installation with a verified primary. For a stock unit, follow [first installation](install-gl-rm1pe.md). A trial interrupts the console and disconnects the target’s USB devices. Schedule a maintenance window with independent power control or someone at the board.

**Check the candidate before starting.** A trial boots its own health service. Older images can automatically replace a managed primary as soon as local checks pass. Use a [site build](build-gl-rm1pe.md) with the operator confirmation unit and the same management settings and update authority. A generic release rehearsal lacks an operator key.

## Record the current system

Keep the off-board backup, the current verified boot and root files, the configuration and the lockfile. Confirm both builds can use the same persistent data. Collect the following state on the board as root.

```sh
kvmkitctl status
cat /proc/sys/kernel/random/boot_id
systemctl is-active kvmkit-health-commit.service
rm1pe-bootctl get_active
rm1pe-bootctl get_default
rm1pe-bootctl check-safe-for-trial
rm1pe-bootctl verify-fit /dev/disk/by-partlabel/boot
rm1pe-bootctl verify-fit /dev/disk/by-partlabel/recovery
cat /run/kvmkit-boot/{boot-fingerprint,verity-roothash,committed}
cat /persist/kvmkit/bootctl-state.json
findmnt /persist
```

Stop if any command fails, the groups disagree, `try_next` is set, the live fingerprint or verity root differs from primary, the commitment marker is not `1`, verity is unhealthy, or persistence is degraded. Confirm the [partition sizes](../../internals/boot-rm1pe.md#stock-gpt-layout) and retain the original primary identifiers for the return test. Resolve any unknown recovery image before overwriting it. Release control, detach media and disconnect viewers.

## Stage one verified update

Use only one writer. Never mix the two procedures or reboot during transfer. Record the **expected FIT SHA-256** from the trusted build’s `verify-trial-pair` output or authenticated inventory. Use the digest of the verified FIT extent. The running fingerprint, a hash of the padded partition and a digest read only from the candidate are unsuitable.

- For a deployment with configured Rugix roots, use its authorized signed bundle and run `rugix-ctrl update install --reboot no /path/to/update.rugixb`. Stop if verification fails.
- For a locally administered site without a signed channel, transfer the verified site pair over an authenticated connection into a root-only staging directory. Check its provenance, board, layout, profile and epoch independently. The raw installer does not enforce signatures or an epoch floor. It overwrites the inactive half, which may still contain stock data. Follow the [backup requirements](install-gl-rm1pe.md#make-room-for-verification) and use the pinned installer’s `--trial-recovery-only` mode with the inactive slot. Try `--dry-run` first. It checks the supplied files and device layout. Check the live state separately because the dry run cannot establish that all managed staging conditions hold. Never use `--promote-boot` for a managed update.

For loose site files, verify the supplied pair against the trusted build before staging.

```sh
rm1pe-bootctl verify-trial-pair --fit boot.img --rootfs rootfs.verity.img
```

After either installation path, verify the readback on the appliance as root. **Use the following example only with B active and committed**, so A is the inactive target. If staging raw files with an older controller, run `blockdev --flushbufs /dev/mapper/rootfs-a` on that inactive mapping before the readback. Current controllers refresh the block cache during verification.

```sh
rm1pe-bootctl verify-trial-pair --fit /dev/disk/by-partlabel/recovery --rootfs /dev/mapper/rootfs-a
```

With A active and committed, substitute `rootfs-b` for the inactive mapping in both commands. The new digest, fingerprint and verity root must match the trusted build. Recheck that primary and the running system are unchanged. The one-shot selection is separate from the persistent recovery request. Never set the latter by hand.

## Test the one-shot boot

Run `rugix-ctrl system reboot --spare`. Reconnect using the existing SSH host pin. Compare the new boot ID with the old one and verify both expected identifiers. Inspect the health result on the trial.

```sh
cat /proc/sys/kernel/random/boot_id
cat /run/kvmkit-boot/{boot-fingerprint,verity-roothash,committed}
rm1pe-bootctl trial-status
systemctl is-active kvmkit-health-commit.service
journalctl -b -u kvmkit-health-commit.service --no-pager
kvmkitctl status
```

Expect `trial`, an active health unit waiting for confirmation, verified storage and `committed=0`. A zero marker by itself can also mean a failed or unfinished health check. After resolving a transient failure, run `systemctl restart kvmkit-health-commit.service` and check the result again. If the same root exists on both halves, the slot letter alone cannot identify the running build.

Verify a fresh pinned SSH login, trusted HTTPS sign-in, video, USB and the independent remote route. Check input only with a safe target. An unreachable trial has no automatic timeout. Before any confirmation, an independent reset returns to the unchanged primary.

**To decline or test fallback**, reboot normally with `systemctl reboot`. Verify the original fingerprint, root, access and commitment before continuing. This leaves the staged pair in place and does not revert shared data. To repeat the trial, recheck recovery and its root half against the same expected pair, then use `rugix-ctrl system reboot --spare` again. Repeat the access checks.

## Confirm the running trial

Only after verifying access, set `FIT_SHA256` to the previously recorded 64 lowercase hexadecimal digits. The next command authorizes the primary write. Run it on the verified trial.

```sh
systemctl start "kvmkit-confirm-trial@${FIT_SHA256:?Set the trusted FIT digest}.service"
```

Keep power connected. If SSH drops, systemd continues running the job. An error can occur after the primary has already changed. Reconnect and inspect the unit journal, both FITs, `rm1pe-bootctl check-safe-for-trial` and `kvmkitctl status`. If persistent recovery is armed, stop staging. For a known interrupted promotion, verify that recovery still matches the approved digest and the running identity. With no job in progress, `systemctl restart rm1pe-bcb-reconcile.service` resumes the [protected write](../../internals/boot-rm1pe.md#bcb-ordering). Recheck the two images, the recovery flag and the health unit. For an unknown request or mismatched image, stop and arrange recovery. Never clear the BCB manually. With a clear BCB and both images verified against the same approved digest, a repeat confirmation can finish bookkeeping without rewriting primary.

Verify `rm1pe-bootctl trial-status` now reports `primary`, the active and default groups match, and the commitment marker is `1`. Reboot normally and repeat the storage, access and console checks. Once promoted, both boot images select the candidate. A later rollback requires a separate verified reinstall under the applicable trust policy. Power cycling alone cannot restore the previous build.

//! The BCB is the durable indication that boot might be torn. Never clear it
//! on an error path, even if the write itself appeared to succeed.

use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, ErrorKind, Read, Seek, SeekFrom, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{FileExt, FileTypeExt, MetadataExt},
    },
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::{Controller, Group, RunningIdentity, State, fit, initramfs};

const INITIAL_BOOT: &str = "boot does not hold a kvmkit FIT (initial trial boot); run install-gl-rm1pe.sh --promote-boot after verifying the trial";
const OFFSET: u64 = 16 * 1024;
const RECOVERY: &[u8] = b"boot-recovery\0";
const CLEAR: [u8; 32] = [0; 32];
const FIT_PARTITION_BYTES: u64 = 32 * 1024 * 1024;
const MISC_PARTITION_BYTES: u64 = 4 * 1024 * 1024;
const ROOTFS_PARTITION_BYTES: u64 = 2 * initramfs::SLOT_BYTES;

#[derive(Clone, Copy, PartialEq, Eq)]
enum TargetRole {
    Boot,
    Recovery,
    Misc,
    Rootfs,
}

impl TargetRole {
    fn partname(self) -> &'static str {
        match self {
            Self::Boot => "boot",
            Self::Recovery => "recovery",
            Self::Misc => "misc",
            Self::Rootfs => "rootfs",
        }
    }

    fn exact_block_bytes(self) -> u64 {
        match self {
            Self::Boot | Self::Recovery => FIT_PARTITION_BYTES,
            Self::Misc => MISC_PARTITION_BYTES,
            Self::Rootfs => ROOTFS_PARTITION_BYTES,
        }
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn validate_block_partition(
    sysfs_root: &Path,
    major: u32,
    minor: u32,
    role: TargetRole,
) -> Result<PathBuf> {
    let dev_id = format!("{major}:{minor}");
    let dev_dir = fs::canonicalize(sysfs_root.join(&dev_id)).with_context(|| {
        format!(
            "resolving sysfs block node for {} ({dev_id})",
            role.partname()
        )
    })?;
    ensure!(
        dev_dir.join("partition").is_file(),
        "{} target ({dev_id}) is not a partition (refusing whole-disk device)",
        role.partname()
    );
    let actual_dev = fs::read_to_string(dev_dir.join("dev"))
        .with_context(|| format!("reading sysfs dev for {}", role.partname()))?;
    ensure!(
        actual_dev.trim() == dev_id,
        "{} sysfs dev mismatch: expected {dev_id}, got {}",
        role.partname(),
        actual_dev.trim()
    );
    let uevent = fs::read_to_string(dev_dir.join("uevent"))
        .with_context(|| format!("reading sysfs uevent for {}", role.partname()))?;
    let expected_part = format!("PARTNAME={}", role.partname());
    ensure!(
        uevent.lines().any(|line| line == expected_part),
        "{} target partition label does not match {}",
        role.partname(),
        expected_part
    );
    let sectors: u64 = fs::read_to_string(dev_dir.join("size"))
        .with_context(|| format!("reading sysfs size for {}", role.partname()))?
        .trim()
        .parse()
        .with_context(|| format!("parsing sysfs sector count for {}", role.partname()))?;
    let bytes = sectors
        .checked_mul(512)
        .context("partition size overflow")?;
    ensure!(
        bytes == role.exact_block_bytes(),
        "{} partition size {bytes} does not match expected {} bytes",
        role.partname(),
        role.exact_block_bytes()
    );
    dev_dir
        .parent()
        .map(Path::to_path_buf)
        .with_context(|| format!("missing parent disk for {}", role.partname()))
}

// The CLI can also be called directly without install-gl-rm1pe.sh. Enforce distinctness,
// no block/file mixing, regular-file upper bounds, and Linux partition identity + geometry
// on physical block devices so a whole disk (such as /dev/mmcblk0) or protected partition
// (uboot/factory) can never be written.
fn validate_targets(targets: &[(&File, TargetRole)]) -> Result<()> {
    let mut seen = HashSet::new();
    let mut kind_is_block: Option<bool> = None;
    let mut parent_disk: Option<PathBuf> = None;

    for &(file, role) in targets {
        let meta = file.metadata()?;
        let is_block = meta.file_type().is_block_device();
        if let Some(prev) = kind_is_block {
            ensure!(
                prev == is_block,
                "cannot mix block devices and regular files"
            );
        } else {
            kind_is_block = Some(is_block);
        }

        let id = if is_block {
            #[cfg(target_os = "linux")]
            {
                let rdev = meta.rdev();
                let major = libc::major(rdev) as u32;
                let minor = libc::minor(rdev) as u32;
                let parent =
                    validate_block_partition(Path::new("/sys/dev/block"), major, minor, role)?;
                if let Some(ref prev_parent) = parent_disk {
                    ensure!(
                        *prev_parent == parent,
                        "{} target does not share the same parent block device",
                        role.partname()
                    );
                } else {
                    parent_disk = Some(parent);
                }
                (None, rdev)
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = &mut parent_disk;
                anyhow::bail!(
                    "block device target for {} is only supported on Linux",
                    role.partname()
                );
            }
        } else {
            ensure!(meta.is_file(), "invalid target for {}", role.partname());
            ensure!(
                meta.len() <= role.exact_block_bytes(),
                "{} target file size {} exceeds {} byte limit",
                role.partname(),
                meta.len(),
                role.exact_block_bytes()
            );
            (Some(meta.dev()), meta.ino())
        };
        ensure!(seen.insert(id), "targets must be distinct");
    }
    Ok(())
}

struct Bcb(File);

impl Bcb {
    fn read(&self) -> Result<[u8; 32]> {
        let mut bytes = CLEAR;
        self.0
            .read_exact_at(&mut bytes, OFFSET)
            .context("reading misc BCB")?;
        Ok(bytes)
    }

    fn armed(&self) -> Result<bool> {
        let bytes = self.read()?;
        ensure!(
            bytes == CLEAR || bytes.starts_with(RECOVERY),
            "unknown misc BCB command"
        );
        Ok(bytes != CLEAR)
    }

    fn write(&self, armed: bool) -> Result<()> {
        let mut bytes = CLEAR;
        if armed {
            bytes[..RECOVERY.len()].copy_from_slice(RECOVERY);
        }
        self.0.write_all_at(&bytes, OFFSET)?;
        self.0.sync_all()?;
        ensure!(self.read()? == bytes, "misc BCB readback mismatch");
        Ok(())
    }
}

impl Group {
    fn offset(self) -> u64 {
        match self {
            Self::A => 0,
            Self::B => initramfs::SLOT_BYTES,
        }
    }
}

impl Controller {
    fn bcb(&self) -> Result<Bcb> {
        let file = File::options()
            .read(true)
            .write(true)
            .open(&self.misc_dev)
            .context("opening misc")?;
        // Serialize staging, promotion and reconciliation on the same device. Closing
        // the descriptor releases this lock, including on process death.
        // SAFETY: file owns the descriptor for the duration of flock.
        while unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
            let err = io::Error::last_os_error();
            if err.kind() != ErrorKind::Interrupted {
                return Err(err).context("locking misc");
            }
        }
        Ok(Bcb(file))
    }

    fn storage_default(&self, armed: bool) -> Result<Group> {
        let running = self.running_identity()?;
        if !armed && fit::read(&self.boot_dev).is_ok_and(|boot| running.matches(&boot)) {
            Ok(running.active)
        } else {
            Ok(running.active.other())
        }
    }

    pub fn get_default(&self) -> Result<Group> {
        let bcb = self.bcb()?;
        self.storage_default(bcb.armed()?)
    }

    pub fn check_safe_for_trial(&self) -> Result<()> {
        self.trial_lock().map(|_| ())
    }

    fn trial_lock(&self) -> Result<Bcb> {
        let bcb = self.bcb()?;
        ensure!(
            !bcb.armed()?,
            "recovery armed; inspect both images before running rm1pe-bootctl reconcile"
        );
        Ok(bcb)
    }

    fn check_persist(&self) -> Result<()> {
        ensure!(
            !self.boot_state_dir.join("persist-degraded").try_exists()?,
            "persistent storage is degraded"
        );
        Ok(())
    }

    fn require_primary(&self, running: &RunningIdentity) -> Result<()> {
        let boot = fit::read(&self.boot_dev).context("invalid managed primary FIT")?;
        ensure!(
            running.matches(&boot),
            "boot does not match running identity"
        );
        Ok(())
    }

    // get_default also returns the other group for a missing or torn primary.
    // Only report a hold if both sides of a managed trial are accounted for.
    pub fn trial_status(&self) -> Result<&'static str> {
        let _bcb = self.trial_lock()?;
        self.check_persist()?;
        let running = self.running_identity()?;
        let boot = self.managed_primary()?;
        if running.matches(&boot) {
            return Ok("primary");
        }
        ensure!(
            running.matches(&fit::read(&self.recovery_dev)?),
            "recovery does not match running identity"
        );
        Ok("trial")
    }

    fn managed_primary(&self) -> Result<fit::VerifiedFit> {
        match fit::primary(&File::open(&self.boot_dev)?)? {
            Some(boot) => Ok(boot),
            None if !self.persist_state_file.try_exists()? => anyhow::bail!(INITIAL_BOOT),
            None => anyhow::bail!("invalid managed primary FIT"),
        }
    }

    fn staging_state(&self) -> Result<Option<State>> {
        let state = self.state()?;
        ensure!(
            state.as_ref().and_then(|s| s.try_next).is_none(),
            "one-shot request pending; complete or cancel it before staging"
        );
        Ok(state)
    }

    pub fn stage_trial(
        &self,
        slot: Group,
        fit_path: &Path,
        rootfs_path: &Path,
        rootfs_dev: &Path,
    ) -> Result<()> {
        let bcb = self.trial_lock()?;
        let image = fit::read(fit_path)?;
        let (source, expected) = image.verified_rootfs(rootfs_path)?;
        let managed = self.boot_state_dir.join("active-slot").try_exists()?;
        if managed {
            self.check_persist()?;
            ensure!(slot != self.active()?, "refusing to overwrite active slot");
        }
        let state = self.staging_state()?;
        let mut target = File::options().read(true).write(true).open(rootfs_dev)?;
        let mut recovery = File::options().write(true).open(&self.recovery_dev)?;
        let primary = File::open(&self.boot_dev)?;
        validate_targets(&[
            (&primary, TargetRole::Boot),
            (&recovery, TargetRole::Recovery),
            (&bcb.0, TargetRole::Misc),
            (&target, TargetRole::Rootfs),
        ])?;
        let boot = if managed || state.is_some() {
            Some(
                fit::read_file(&primary)
                    .context("managed boot partition does not hold a valid kvmkit FIT")?,
            )
        } else {
            fit::primary(&primary)?
        };
        if let Some(boot) = boot {
            ensure!(
                !state.is_some_and(|state| state.default_group == slot),
                "refusing to overwrite committed slot"
            );
            if managed {
                ensure!(
                    self.running_identity()?.matches(&boot),
                    "boot does not match running identity"
                );
            }
            fit::refresh_block_cache(&target)?;
            if boot.matches_slot(&target, slot.offset())? {
                let other = slot.other().offset();
                ensure!(
                    boot.matches_slot(&target, other)?,
                    "refusing to overwrite sole fallback rootfs for boot"
                );
                // A torn same-root update can leave both top hashes intact.
                boot.verify_rootfs_at(&target, other)
                    .context("invalid fallback rootfs for boot")?;
            }
        }

        let offset = SeekFrom::Start(slot.offset());
        target.seek(offset)?;
        let len = image.rootfs_bytes;
        ensure!(
            io::copy(&mut source.take(len), &mut target)? == len,
            "short rootfs copy"
        );
        target.sync_all()?;
        fit::refresh_block_cache(&target)?;
        target.seek(offset)?;
        ensure!(
            sha256_exact(&mut target, len).context("reading back rootfs")? == expected,
            "rootfs readback SHA-256 mismatch"
        );

        recovery.write_all(&image.bytes)?;
        recovery.sync_all()?;
        ensure!(
            fit::read(&self.recovery_dev)?.fit_sha256 == image.fit_sha256,
            "recovery FIT readback SHA-256 mismatch"
        );
        println!(
            "{}",
            json!({
                "slot": slot,
                "fit_sha256": image.fit_sha256,
                "verity_roothash": image.verity_roothash,
                "boot_fingerprint": image.boot_fingerprint,
            })
        );
        Ok(())
    }

    // Keep the misc lock across verification and selection. A valid FIT alone
    // does not establish that the requested half contains its root filesystem.
    fn verify_spare(&self, group: Group) -> Result<()> {
        let name = match group {
            Group::A => "rootfs-a",
            Group::B => "rootfs-b",
        };
        fit::read(&self.recovery_dev)?
            .verify_rootfs_at(&File::open(self.slot_dir.join(name))?, 0)
            .context("recovery FIT does not match target rootfs")?;
        Ok(())
    }

    pub fn post_install(&self, group: Group) -> Result<()> {
        let _bcb = self.trial_lock()?;
        self.check_persist()?;
        let running = self.running_identity()?;
        ensure!(group != running.active, "refusing install on active slot");
        self.require_primary(&running)?;
        self.verify_spare(group)
    }

    pub fn set_try_next(&self, group: Group) -> Result<()> {
        let _bcb = self.trial_lock()?;
        self.check_persist()?;
        let running = self.running_identity()?;
        self.require_primary(&running)?;
        let trial = (group != running.active).then_some(group);
        if trial.is_some() {
            self.verify_spare(group)?;
        }
        self.save(running.active, trial)
    }

    pub fn reboot(&self) -> Result<bool> {
        let _bcb = self.trial_lock()?;
        let Some(state) = self.state()? else {
            return Ok(false);
        };
        let Some(group) = state.try_next else {
            return Ok(false);
        };
        let trial = group != state.default_group;
        if trial {
            if self.boot_state_dir.join("active-slot").try_exists()? {
                self.check_persist()?;
                let running = self.running_identity()?;
                ensure!(
                    running.active == state.default_group,
                    "stale one-shot request"
                );
                self.require_primary(&running)?;
                self.verify_spare(group)?;
            } else {
                // Stock Linux has neither kvmkit boot metadata nor slot mappings.
                fit::read(&self.recovery_dev)?;
            }
        }
        self.save(state.default_group, None)?;
        if trial {
            self.reboot.reboot_recovery()?;
        }
        Ok(trial)
    }

    pub fn reconcile(&self) -> Result<()> {
        let bcb = self.bcb()?;
        self.reconcile_locked(&bcb)
    }

    fn reconcile_locked(&self, bcb: &Bcb) -> Result<()> {
        if bcb.armed()? {
            self.promote(
                bcb,
                &self.running_identity()?,
                &fit::read(&self.recovery_dev)?,
            )?;
        } else if let Some(state) = self.state()? {
            // After a cut between BCB clear and state save, Rugix sees the new
            // primary as default and skips the controller's commit callback.
            let running = self.running_identity()?;
            if state.default_group != running.active && running.matches(&fit::read(&self.boot_dev)?)
            {
                self.save(running.active, None)?;
            } else if state.try_next.is_some() {
                self.save(state.default_group, None)?;
            }
        }
        Ok(())
    }

    pub fn pre_install(&self, group: Group) -> Result<()> {
        let bcb = self.bcb()?;
        let running = self.running_identity()?;
        ensure!(group != running.active, "refusing install on active slot");
        self.check_persist()?;
        if !bcb.armed()? {
            self.staging_state()?;
        }
        self.reconcile_locked(&bcb)?;
        ensure!(!bcb.armed()?, "recovery still armed");
        self.require_primary(&running)?;
        self.save(running.active, None)
    }

    // A bare Rugix commit only records a verified primary. It must never be
    // possible for a health probe or service restart to promote a trial.
    pub fn commit(&self, group: Group) -> Result<()> {
        let bcb = self.bcb()?;
        let running = self.running_identity()?;
        ensure!(group == running.active, "cannot commit inactive slot");
        ensure!(!bcb.armed()?, "recovery armed; reconcile before committing");
        self.check_persist()?;
        ensure!(
            running.matches(&self.managed_primary()?),
            "trial requires operator confirmation"
        );
        self.save(group, None)
    }

    pub fn promote_explicit(
        &self,
        expected: &str,
        allow_initial_boot: bool,
    ) -> Result<fit::VerifiedFit> {
        let bcb = self.trial_lock()?;
        self.check_persist()?;
        initramfs::validate_hash(expected).context("invalid expected FIT SHA-256")?;
        let image = fit::read(&self.recovery_dev)?;
        ensure!(
            image.fit_sha256 == expected,
            "unexpected recovery FIT SHA-256"
        );
        let running = self.running_identity()?;
        if !allow_initial_boot {
            let primary = self.managed_primary()?;
            if primary.fit_sha256 == expected {
                ensure!(
                    running.matches(&primary),
                    "boot does not match running identity"
                );
                self.save(running.active, None)?;
                return Ok(image);
            }
            ensure!(
                !running.matches(&primary),
                "already running the primary image"
            );
        }
        self.promote(&bcb, &running, &image)?;
        Ok(image)
    }

    fn promote(&self, bcb: &Bcb, running: &RunningIdentity, fit: &fit::VerifiedFit) -> Result<()> {
        ensure!(
            running.matches(fit),
            "recovery does not match running identity"
        );
        let mut boot = File::options()
            .read(true)
            .write(true)
            .open(&self.boot_dev)
            .context("opening boot")?;
        let recovery = File::open(&self.recovery_dev).context("opening recovery")?;
        validate_targets(&[
            (&boot, TargetRole::Boot),
            (&recovery, TargetRole::Recovery),
            (&bcb.0, TargetRole::Misc),
        ])?;
        if !bcb.armed()? {
            bcb.write(true)?;
        }
        boot.write_all(&fit.bytes)?;
        boot.sync_all()?;
        boot.rewind()?;
        let len = fit.bytes.len() as u64;
        ensure!(
            Sha256::digest(&fit.bytes)
                == sha256_exact(&mut boot, len).context("reading back boot")?,
            "boot readback mismatch"
        );
        bcb.write(false)?;
        self.save(running.active, None)
    }
}

// Hash exactly `len` bytes from the current position. A short read is an error.
fn sha256_exact(source: &mut impl Read, len: u64) -> io::Result<[u8; 32]> {
    let mut digest = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut remaining = len;
    while remaining > 0 {
        let size = remaining.min(buffer.len() as u64) as usize;
        source.read_exact(&mut buffer[..size])?;
        digest.update(&buffer[..size]);
        remaining -= size as u64;
    }
    Ok(digest.finalize().into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    #[test]
    fn readback_hash_covers_exactly_the_requested_extent() {
        let data: Vec<u8> = (0..150_000u32).map(|n| n as u8).collect();
        for len in [0, 1, 64 * 1024, 64 * 1024 + 1, data.len()] {
            let mut source = data.as_slice();
            assert_eq!(
                Sha256::digest(&data[..len]),
                sha256_exact(&mut source, len as u64).unwrap()
            );
            assert_eq!(source.len(), data.len() - len);
        }
        let short = sha256_exact(&mut data.as_slice(), data.len() as u64 + 1).unwrap_err();
        assert_eq!(short.kind(), ErrorKind::UnexpectedEof);
    }

    fn add_sysfs_block(
        root: &Path,
        parent: &str,
        node: Option<&str>,
        major: u32,
        minor: u32,
        partname: Option<&str>,
        bytes: u64,
    ) {
        let base = root.join("devices").join(parent);
        let dir = match node {
            Some(part) => base.join(part),
            None => base,
        };
        fs::create_dir_all(&dir).unwrap();
        if node.is_some() {
            fs::write(dir.join("partition"), "1\n").unwrap();
        }
        fs::write(dir.join("dev"), format!("{major}:{minor}\n")).unwrap();
        fs::write(dir.join("size"), format!("{}\n", bytes / 512)).unwrap();
        let uevent = match partname {
            Some(name) => format!("MAJOR={major}\nMINOR={minor}\nPARTNAME={name}\n"),
            None => format!("MAJOR={major}\nMINOR={minor}\n"),
        };
        fs::write(dir.join("uevent"), uevent).unwrap();
        let dev_block = root.join("dev-block");
        fs::create_dir_all(&dev_block).unwrap();
        symlink(&dir, dev_block.join(format!("{major}:{minor}"))).unwrap();
    }

    #[test]
    fn sysfs_block_validator_accepts_gl_rm1pe_layout_and_rejects_whole_disk_or_wrong_role() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        let sysfs = root.join("dev-block");

        // Whole eMMC disk (no `partition` file).
        add_sysfs_block(root, "mmcblk0", None, 179, 0, None, 32 * 1024 * 1024 * 1024);
        // Stock partitions on mmcblk0.
        add_sysfs_block(
            root,
            "mmcblk0",
            Some("mmcblk0p1"),
            179,
            1,
            Some("uboot"),
            4 * 1024 * 1024,
        );
        add_sysfs_block(
            root,
            "mmcblk0",
            Some("mmcblk0p2"),
            179,
            2,
            Some("misc"),
            MISC_PARTITION_BYTES,
        );
        add_sysfs_block(
            root,
            "mmcblk0",
            Some("mmcblk0p3"),
            179,
            3,
            Some("boot"),
            FIT_PARTITION_BYTES,
        );
        add_sysfs_block(
            root,
            "mmcblk0",
            Some("mmcblk0p4"),
            179,
            4,
            Some("recovery"),
            FIT_PARTITION_BYTES,
        );
        add_sysfs_block(
            root,
            "mmcblk0",
            Some("mmcblk0p6"),
            179,
            6,
            Some("rootfs"),
            ROOTFS_PARTITION_BYTES,
        );
        add_sysfs_block(
            root,
            "mmcblk0",
            Some("mmcblk0p9"),
            179,
            9,
            Some("factory"),
            1024 * 1024,
        );
        // Wrong size and different parent disk cases.
        add_sysfs_block(
            root,
            "mmcblk0",
            Some("mmcblk0p10"),
            179,
            10,
            Some("rootfs"),
            512 * 1024 * 1024,
        );
        add_sysfs_block(
            root,
            "mmcblk1",
            Some("mmcblk1p6"),
            179,
            22,
            Some("rootfs"),
            ROOTFS_PARTITION_BYTES,
        );

        let p_boot = validate_block_partition(&sysfs, 179, 3, TargetRole::Boot).unwrap();
        let p_rec = validate_block_partition(&sysfs, 179, 4, TargetRole::Recovery).unwrap();
        let p_misc = validate_block_partition(&sysfs, 179, 2, TargetRole::Misc).unwrap();
        let p_root = validate_block_partition(&sysfs, 179, 6, TargetRole::Rootfs).unwrap();
        assert_eq!(p_boot, p_rec);
        assert_eq!(p_boot, p_misc);
        assert_eq!(p_boot, p_root);

        // Whole disk rejected for rootfs.
        let err = validate_block_partition(&sysfs, 179, 0, TargetRole::Rootfs).unwrap_err();
        assert!(err.to_string().contains("not a partition"), "{err}");

        // Protected partitions and swapped roles rejected.
        for (minor, role) in [
            (1, TargetRole::Misc),
            (9, TargetRole::Boot),
            (3, TargetRole::Recovery),
            (4, TargetRole::Boot),
        ] {
            let err = validate_block_partition(&sysfs, 179, minor, role).unwrap_err();
            assert!(err.to_string().contains("PARTNAME="), "{err}");
        }

        // Wrong geometry rejected.
        let err = validate_block_partition(&sysfs, 179, 10, TargetRole::Rootfs).unwrap_err();
        assert!(err.to_string().contains("partition size"), "{err}");

        // Distinct parent disk detected.
        let other_parent = validate_block_partition(&sysfs, 179, 22, TargetRole::Rootfs).unwrap();
        assert_ne!(other_parent, p_boot);
    }

    #[test]
    fn regular_file_target_validator_enforces_distinctness_and_size_bounds() {
        let tmp = TempDir::new().unwrap();
        let make = |name: &str, len: u64| {
            let f = File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(true)
                .open(tmp.path().join(name))
                .unwrap();
            f.set_len(len).unwrap();
            f
        };
        let boot = make("boot", 4096);
        let recovery = make("recovery", 4096);
        let misc = make("misc", 32768);
        let rootfs = make("rootfs", 4096);

        validate_targets(&[
            (&boot, TargetRole::Boot),
            (&recovery, TargetRole::Recovery),
            (&misc, TargetRole::Misc),
            (&rootfs, TargetRole::Rootfs),
        ])
        .unwrap();

        let err = validate_targets(&[
            (&boot, TargetRole::Boot),
            (&boot, TargetRole::Recovery),
            (&misc, TargetRole::Misc),
            (&rootfs, TargetRole::Rootfs),
        ])
        .unwrap_err();
        assert!(err.to_string().contains("distinct"), "{err}");

        let oversized_rootfs = make("big-rootfs", ROOTFS_PARTITION_BYTES + 1);
        let err = validate_targets(&[
            (&boot, TargetRole::Boot),
            (&recovery, TargetRole::Recovery),
            (&misc, TargetRole::Misc),
            (&oversized_rootfs, TargetRole::Rootfs),
        ])
        .unwrap_err();
        assert!(err.to_string().contains("exceeds"), "{err}");
    }
}

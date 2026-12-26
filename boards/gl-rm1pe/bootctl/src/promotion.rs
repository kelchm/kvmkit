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

use crate::{Controller, Group, RunningIdentity, fit, initramfs};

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
            "recovery armed; run rm1pe-bootctl reconcile before installing a trial"
        );
        Ok(bcb)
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
        if self.boot_state_dir.join("active-slot").try_exists()? {
            ensure!(slot != self.active()?, "refusing to overwrite active slot");
        }
        let mut target = File::options().read(true).write(true).open(rootfs_dev)?;
        let mut recovery = File::options().write(true).open(&self.recovery_dev)?;
        let primary = File::open(&self.boot_dev)?;
        validate_targets(&[
            (&primary, TargetRole::Boot),
            (&recovery, TargetRole::Recovery),
            (&bcb.0, TargetRole::Misc),
            (&target, TargetRole::Rootfs),
        ])?;
        let state = self.state()?;
        let boot = if state.is_some() {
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
        target.seek(offset)?;
        let mut digest = Sha256::new();
        ensure!(
            io::copy(&mut target.take(len), &mut digest)? == len
                && digest.finalize()[..] == expected,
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

    pub fn set_try_next(&self, group: Group) -> Result<()> {
        let bcb = self.bcb()?;
        let armed = bcb.armed()?;
        ensure!(!armed, "recovery armed");
        let default = self.storage_default(armed)?;
        let trial = (group != default).then_some(group);
        if trial.is_some() {
            fit::read(&self.recovery_dev)?;
        }
        self.save(default, trial)
    }

    pub fn reboot(&self) -> Result<bool> {
        let _bcb = self.bcb()?;
        let Some(state) = self.state()? else {
            return Ok(false);
        };
        let trial = state.try_next.is_some_and(|g| g != state.default_group);
        if state.try_next.is_some() {
            self.save(state.default_group, None)?;
        }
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
        } else if let Some(state) = self.state()?
            && state.try_next.is_some()
        {
            self.save(state.default_group, None)?;
        }
        Ok(())
    }

    pub fn pre_install(&self, group: Group) -> Result<()> {
        let bcb = self.bcb()?;
        let running = self.running_identity()?;
        ensure!(group != running.active, "refusing install on active slot");
        self.reconcile_locked(&bcb)?;
        ensure!(!bcb.armed()?, "recovery still armed");
        ensure!(
            running.matches(&fit::read(&self.boot_dev)?),
            "boot does not match running identity"
        );
        self.save(running.active, None)
    }

    pub fn commit(&self, group: Group) -> Result<()> {
        let bcb = self.bcb()?;
        let armed = bcb.armed()?;
        let running = self.running_identity()?;
        ensure!(group == running.active, "cannot commit inactive slot");
        if !armed {
            match fit::read(&self.boot_dev) {
                // Also repairs a crash between clearing the BCB and saving state.
                Ok(boot) if running.matches(&boot) => return self.save(group, None),
                Err(_) => anyhow::bail!(INITIAL_BOOT),
                _ => {}
            }
        }
        self.promote(&bcb, &running, &fit::read(&self.recovery_dev)?)
    }

    pub fn promote_explicit(
        &self,
        expected: &str,
        allow_initial_boot: bool,
    ) -> Result<fit::VerifiedFit> {
        let bcb = self.bcb()?;
        let armed = bcb.armed()?;
        initramfs::validate_hash(expected).context("invalid expected FIT SHA-256")?;
        let image = fit::read(&self.recovery_dev)?;
        ensure!(
            image.fit_sha256 == expected,
            "unexpected recovery FIT SHA-256"
        );
        if !armed && !allow_initial_boot && fit::read(&self.boot_dev).is_err() {
            anyhow::bail!(INITIAL_BOOT);
        }
        self.promote(&bcb, &self.running_identity()?, &image)?;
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
        let mut readback = Sha256::new();
        let len = fit.bytes.len() as u64;
        let read = std::io::copy(&mut boot.take(len), &mut readback)?;
        ensure!(
            read == len && readback.finalize() == Sha256::digest(&fit.bytes),
            "boot readback mismatch"
        );
        bcb.write(false)?;
        self.save(running.active, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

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

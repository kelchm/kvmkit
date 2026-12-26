//! The BCB is the durable indication that boot might be torn. Never clear it
//! on an error path, even if the write itself appeared to succeed.

use std::{
    fs::File,
    io::{Read, Seek, Write},
    os::{fd::AsRawFd, unix::fs::FileExt},
};

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};

use crate::{Controller, Group, RunningIdentity, fit, initramfs};

const INITIAL_BOOT: &str = "boot does not hold a kvmkit FIT (initial trial boot); run install-gl-rm1pe.sh --promote-boot after verifying the trial";
const OFFSET: u64 = 16 * 1024;
const RECOVERY: &[u8] = b"boot-recovery\0";
const CLEAR: [u8; 32] = [0; 32];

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

impl Controller {
    fn bcb(&self) -> Result<Bcb> {
        let file = File::options()
            .read(true)
            .write(true)
            .open(&self.misc_dev)
            .context("opening misc")?;
        // Serialize promotion and reconciliation on the same device. Closing
        // the descriptor releases this lock, including on process death.
        // SAFETY: file owns the descriptor for the duration of flock.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(std::io::Error::last_os_error()).context("locking misc");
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
        let bcb = self.bcb()?;
        ensure!(
            !bcb.armed()?,
            "recovery armed; run rm1pe-bootctl reconcile before installing a trial"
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
                Err(_) if self.state()?.is_none() => anyhow::bail!(INITIAL_BOOT),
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
            format!("{:x}", Sha256::digest(&image.bytes)) == expected,
            "unexpected recovery FIT SHA-256"
        );
        if !armed
            && !allow_initial_boot
            && self.state()?.is_none()
            && fit::read(&self.boot_dev).is_err()
        {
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

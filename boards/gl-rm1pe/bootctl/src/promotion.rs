//! The BCB is the durable indication that boot might be torn. Never clear it
//! on an error path, even if the write itself appeared to succeed.

use std::{
    fs::File,
    io::{Read, Seek, Write},
    os::{fd::AsRawFd, unix::fs::FileExt},
};

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};

use crate::{Controller, Group, fit};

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

    pub fn reconcile(&self) -> Result<()> {
        let bcb = self.bcb()?;
        self.reconcile_locked(&bcb)
    }

    fn reconcile_locked(&self, bcb: &Bcb) -> Result<()> {
        if bcb.armed()? {
            self.promote(bcb, self.active()?, &self.running_hash()?, true)?;
        }
        Ok(())
    }

    pub fn pre_install(&self, active: Group) -> Result<()> {
        let bcb = self.bcb()?;
        self.reconcile_locked(&bcb)?;
        ensure!(!bcb.armed()?, "recovery still armed");
        ensure!(
            fit::read(&self.boot_dev)?.verity_roothash == self.running_hash()?,
            "boot does not match running verity-roothash"
        );
        // Also repairs a cut between clearing the BCB and saving the default.
        self.save(active, None)
    }

    pub fn commit(&self, active: Group) -> Result<()> {
        let bcb = self.bcb()?;
        let armed = bcb.armed()?;
        let hash = self.running_hash()?;
        if !armed
            && self.state()?.default_group == active
            && fit::read(&self.boot_dev).is_ok_and(|boot| boot.verity_roothash == hash)
        {
            return self.save(active, None);
        }
        self.promote(&bcb, active, &hash, armed)
    }

    fn promote(&self, bcb: &Bcb, active: Group, hash: &str, armed: bool) -> Result<()> {
        let fit = fit::read(&self.recovery_dev)?;
        ensure!(
            fit.verity_roothash == hash,
            "recovery does not match running verity-roothash"
        );
        let mut boot = File::options()
            .read(true)
            .write(true)
            .open(&self.boot_dev)
            .context("opening boot")?;
        if !armed {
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
        self.save(active, None)
    }
}

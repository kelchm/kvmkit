//! Rugix v1.5.1 custom boot flow. The initramfs owns active-slot, and the
//! health service owns committed. Only the default and pending trial persist.

mod fit;
mod initramfs;
mod promotion;
mod resource;

use std::{
    fs::{self, File},
    io::{ErrorKind, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tempfile::NamedTempFile;

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Group {
    A,
    B,
}

impl Group {
    fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }
}

struct RunningIdentity {
    active: Group,
    verity_roothash: String,
    boot_fingerprint: String,
}

impl RunningIdentity {
    fn matches(&self, fit: &fit::VerifiedFit) -> bool {
        self.verity_roothash == fit.verity_roothash && self.boot_fingerprint == fit.boot_fingerprint
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    default_group: Group,
    try_next: Option<Group>,
}

#[derive(Parser)]
struct Controller {
    #[arg(
        long,
        global = true,
        env = "RM1PE_BOOT_DEV",
        default_value = "/dev/disk/by-partlabel/boot"
    )]
    boot_dev: PathBuf,
    #[arg(
        long,
        global = true,
        env = "RM1PE_RECOVERY_DEV",
        default_value = "/dev/disk/by-partlabel/recovery"
    )]
    recovery_dev: PathBuf,
    #[arg(
        long,
        global = true,
        env = "RM1PE_MISC_DEV",
        default_value = "/dev/disk/by-partlabel/misc"
    )]
    misc_dev: PathBuf,
    /// Directory containing the rootfs-a and rootfs-b mappings.
    #[arg(
        long,
        global = true,
        env = "RM1PE_SLOT_DIR",
        default_value = "/dev/mapper"
    )]
    slot_dir: PathBuf,
    #[arg(
        long,
        global = true,
        env = "RM1PE_BOOT_STATE_DIR",
        default_value = "/run/kvmkit-boot"
    )]
    boot_state_dir: PathBuf,
    #[arg(
        long,
        global = true,
        env = "RM1PE_PERSIST_STATE_FILE",
        default_value = "/persist/kvmkit/bootctl-state.json"
    )]
    persist_state_file: PathBuf,
    #[arg(long = "dry-run-reboot", global = true, env = "RM1PE_REBOOT_MODE", num_args = 0..=1,
        require_equals = true, default_missing_value = "dry-run", default_value = "real")]
    reboot: RebootExecutor,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
#[command(rename_all = "snake_case")]
enum Command {
    Capabilities,
    GetActive,
    GetDefault,
    Reconcile,
    PreInstall {
        group: Group,
    },
    PostInstall {
        group: Group,
    },
    SetTryNext {
        group: Group,
    },
    Commit {
        group: Group,
    },
    MarkGood {
        group: Group,
    },
    MarkBad {
        group: Group,
    },
    Reboot,
    /// Classify a verified primary or a running, unconfirmed managed trial.
    #[command(name = "trial-status")]
    TrialStatus,
    #[command(name = "check-safe-for-trial")]
    CheckSafeForTrial,
    #[command(name = "verify-trial-pair")]
    VerifyTrialPair {
        #[arg(long)]
        fit: PathBuf,
        #[arg(long)]
        rootfs: PathBuf,
    },
    #[command(name = "stage-trial")]
    StageTrial {
        #[arg(long)]
        slot: Group,
        #[arg(long)]
        fit: PathBuf,
        #[arg(long)]
        rootfs: PathBuf,
        #[arg(long = "rootfs-dev")]
        rootfs_dev: PathBuf,
    },
    Promote {
        #[arg(long = "expected-fit-sha256")]
        expected_fit_sha256: String,
        #[arg(long = "allow-initial-boot")]
        allow_initial_boot: bool,
    },
    #[command(name = "verify-fit")]
    VerifyFit {
        path: PathBuf,
    },
}

impl Controller {
    fn active(&self) -> Result<Group> {
        match fs::read(self.boot_state_dir.join("active-slot"))
            .context("reading active-slot")?
            .as_slice()
        {
            b"a" | b"A" | b"a\n" | b"A\n" => Ok(Group::A),
            b"b" | b"B" | b"b\n" | b"B\n" => Ok(Group::B),
            _ => bail!("invalid active-slot"),
        }
    }

    fn running_identity(&self) -> Result<RunningIdentity> {
        let digest = |name: &str| -> Result<String> {
            let value = fs::read_to_string(self.boot_state_dir.join(name))
                .with_context(|| format!("reading {name}"))?;
            let value = value.strip_suffix('\n').unwrap_or(&value);
            initramfs::validate_hash(value).with_context(|| format!("invalid {name}"))?;
            Ok(value.to_owned())
        };
        Ok(RunningIdentity {
            active: self.active()?,
            verity_roothash: digest("verity-roothash")?,
            boot_fingerprint: digest("boot-fingerprint")?,
        })
    }

    fn state(&self) -> Result<Option<State>> {
        let file = match File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.persist_state_file)
        {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        ensure!(file.metadata()?.is_file(), "expected regular state file");
        let mut data = Vec::new();
        file.take(4097).read_to_end(&mut data)?;
        ensure!(data.len() <= 4096, "oversized boot state");
        serde_json::from_slice(&data)
            .map(Some)
            .context("invalid boot state")
    }

    fn save(&self, default_group: Group, try_next: Option<Group>) -> Result<()> {
        let dir = self
            .persist_state_file
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(dir)?;
        let mut temp = NamedTempFile::new_in(dir)?;
        serde_json::to_writer(
            &mut temp,
            &State {
                default_group,
                try_next,
            },
        )?;
        temp.as_file().sync_all()?;
        temp.persist(&self.persist_state_file)?;
        File::open(dir)?.sync_all()?;
        Ok(())
    }

    fn run(&self) -> Result<()> {
        use Command::*;
        match self.command {
            Capabilities => println!(r#"{{"userspaceFailureRecovery":true}}"#),
            GetActive => println!("{}", json!({"group":self.active()?})),
            GetDefault => println!("{}", json!({"group":self.get_default()?})),
            VerifyFit { ref path } => println!("{}", serde_json::to_string(&fit::read(path)?)?),
            VerifyTrialPair {
                ref fit,
                ref rootfs,
            } => {
                let image = fit::read(fit)?;
                image.verify_rootfs(rootfs)?;
                println!("{}", serde_json::to_string(&image)?);
            }
            StageTrial {
                slot,
                ref fit,
                ref rootfs,
                ref rootfs_dev,
            } => {
                self.stage_trial(slot, fit, rootfs, rootfs_dev)?;
            }
            CheckSafeForTrial => self.check_safe_for_trial()?,
            TrialStatus => println!("{}", self.trial_status()?),
            Promote {
                ref expected_fit_sha256,
                allow_initial_boot,
            } => {
                let image = self.promote_explicit(expected_fit_sha256, allow_initial_boot)?;
                println!("{}", serde_json::to_string(&image)?);
            }
            Reconcile => self.reconcile()?,
            PreInstall { group } => {
                self.pre_install(group)?;
                println!("{{}}");
            }
            PostInstall { group } => {
                self.post_install(group)?;
                println!("{{}}");
            }
            SetTryNext { group } => {
                self.set_try_next(group)?;
                println!("{{}}");
            }
            Commit { group } => {
                self.commit(group)?;
                println!("{{}}");
            }
            MarkGood { .. } | MarkBad { .. } => println!("{{}}"),
            Reboot => {
                if self.reboot()? {
                    println!("{{}}");
                }
                // Empty stdout delegates a normal reboot to Rugix.
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum RebootExecutor {
    Real,
    #[value(alias = "1", alias = "true")]
    DryRun,
}

impl RebootExecutor {
    fn reboot_recovery(self) -> Result<()> {
        if matches!(self, Self::DryRun) {
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        {
            if Path::new("/run/systemd/system").exists()
                && std::process::Command::new("systemctl")
                    .args(["reboot", "recovery"])
                    .stdout(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|status| status.success())
            {
                return Ok(());
            }
            // SAFETY: RESTART2 takes a pointer to a live, NUL-terminated string.
            // Stock U-Boot consumes the Rockchip recovery reason once.
            unsafe {
                libc::sync();
                libc::syscall(
                    libc::SYS_reboot,
                    libc::LINUX_REBOOT_MAGIC1,
                    libc::LINUX_REBOOT_MAGIC2,
                    libc::LINUX_REBOOT_CMD_RESTART2,
                    c"recovery".as_ptr(),
                );
            }
            Err(std::io::Error::last_os_error()).context("reboot recovery")
        }
        #[cfg(not(target_os = "linux"))]
        bail!("recovery reboot requires Linux")
    }
}

fn main() -> Result<()> {
    Controller::parse().run()
}

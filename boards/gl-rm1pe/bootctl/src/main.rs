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

    fn running_hash(&self) -> Result<String> {
        let hash = fs::read_to_string(self.boot_state_dir.join("verity-roothash"))
            .context("reading verity-roothash")?;
        let hash = hash.strip_suffix('\n').unwrap_or(&hash);
        initramfs::validate_hash(hash)?;
        Ok(hash.to_owned())
    }

    fn state(&self) -> Result<State> {
        let file = match File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.persist_state_file)
        {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Ok(State {
                    default_group: self.active()?,
                    try_next: None,
                });
            }
            Err(e) => return Err(e.into()),
        };
        ensure!(file.metadata()?.is_file(), "expected regular state file");
        let mut data = Vec::new();
        file.take(4097).read_to_end(&mut data)?;
        ensure!(data.len() <= 4096, "oversized boot state");
        serde_json::from_slice(&data).context("invalid boot state")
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
            GetDefault => println!("{}", json!({"group":self.state()?.default_group})),
            VerifyFit { ref path } => println!("{}", serde_json::to_string(&fit::read(path)?)?),
            Reconcile => self.reconcile()?,
            PreInstall { group } => {
                let active = self.active()?;
                ensure!(group != active, "refusing install on active slot");
                self.pre_install(active)?;
                println!("{{}}");
            }
            PostInstall { group } => {
                ensure!(group != self.active()?, "refusing install on active slot");
                fit::read(&self.recovery_dev)?;
                println!("{{}}");
            }
            SetTryNext { group } => {
                let default = self.state()?.default_group;
                let trial = (group != default).then_some(group);
                if trial.is_some() {
                    fit::read(&self.recovery_dev)?;
                }
                self.save(default, trial)?;
                println!("{{}}");
            }
            Commit { group } => {
                ensure!(group == self.active()?, "cannot commit inactive slot");
                self.commit(group)?;
                println!("{{}}");
            }
            MarkGood { .. } | MarkBad { .. } => println!("{{}}"),
            Reboot => {
                let state = self.state()?;
                if state.try_next.is_some_and(|g| g != state.default_group) {
                    self.reboot.reboot_recovery()?;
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

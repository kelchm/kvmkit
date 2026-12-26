mod common;

use common::{A, B, Fixture, archive, fit};
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};
use tempfile::TempDir;

const BCB: usize = 16384;
const ARMED: &[u8] = b"boot-recovery\0";

fn misc(command: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0x5a; BCB + 512];
    bytes[BCB..BCB + 32].fill(0);
    bytes[BCB..BCB + command.len()].copy_from_slice(command);
    bytes
}

struct Board(TempDir);

impl Board {
    fn new() -> Self {
        let board = Self(tempfile::tempdir().unwrap());
        board.write("boot", fit(A));
        board.write("recovery", fit(B));
        board.write("misc", misc(b""));
        board.write("active-slot", "A\n");
        board.write("verity-roothash", format!("{A}\n"));
        board
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
    fn write(&self, name: &str, data: impl AsRef<[u8]>) {
        fs::write(self.path(name), data).unwrap();
    }
    fn read(&self, name: &str) -> Vec<u8> {
        fs::read(self.path(name)).unwrap()
    }
    fn state(&self) -> Value {
        serde_json::from_slice(&self.read("state")).unwrap()
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rm1pe-bootctl"));
        cmd.env_clear()
            .env("RM1PE_BOOT_DEV", self.path("boot"))
            .env("RM1PE_RECOVERY_DEV", self.path("recovery"))
            .env("RM1PE_MISC_DEV", self.path("misc"))
            .env("RM1PE_BOOT_STATE_DIR", self.0.path())
            .env("RM1PE_PERSIST_STATE_FILE", self.path("state"))
            .env("RM1PE_REBOOT_MODE", "dry-run")
            .current_dir(self.0.path());
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn fails(&self, args: &[&str], message: &str) {
        let out = self.run(args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && out.stdout.is_empty() && stderr.contains(message),
            "{args:?}: {out:?}"
        );
    }

    fn trial(&self) {
        self.write("state", r#"{"default_group":"a","try_next":"b"}"#);
        self.write("active-slot", "B\n");
        self.write("verity-roothash", B);
    }
}

#[test]
fn rugix_install_trial_commit_and_repeated_commit() {
    let b = Board::new();
    assert_eq!(
        b.ok(&["capabilities"]),
        "{\"userspaceFailureRecovery\":true}\n"
    );
    for command in ["get_active", "get_default"] {
        assert_eq!(b.ok(&[command]), "{\"group\":\"a\"}\n");
    }
    assert_eq!(b.ok(&["reboot"]), "");
    for command in [
        "pre_install",
        "post_install",
        "set_try_next",
        "mark_good",
        "mark_bad",
    ] {
        assert_eq!(b.ok(&[command, "b"]), "{}\n");
    }
    assert_eq!(b.state(), json!({"default_group":"a","try_next":"b"}));
    assert_eq!(b.ok(&["--dry-run-reboot", "reboot"]), "{}\n");
    assert_eq!(b.ok(&["reboot"]), "{}\n");
    assert_eq!(b.read("misc"), misc(b""));
    b.write("active-slot", "b");
    b.write("verity-roothash", B);
    assert_eq!(b.ok(&["get_active"]), "{\"group\":\"b\"}\n");
    assert_eq!(b.ok(&["get_default"]), "{\"group\":\"a\"}\n");
    assert_eq!(b.ok(&["commit", "b"]), "{}\n");
    assert_eq!(b.read("boot"), fit(B));
    assert_eq!(b.read("misc"), misc(b""));
    assert_eq!(b.state(), json!({"default_group":"b","try_next":null}));
    assert_eq!(b.ok(&["get_default"]), "{\"group\":\"b\"}\n");
    b.write("recovery", b"failed");
    assert_eq!(b.ok(&["commit", "b"]), "{}\n");
    assert_eq!(b.ok(&["reboot"]), "");
}

#[test]
fn cancel_and_pre_install_ignore_failed_prior_trial() {
    let b = Board::new();
    b.ok(&["set_try_next", "b"]);
    b.write("recovery", b"failed");
    b.fails(&["post_install", "b"], "invalid FIT");
    b.fails(&["set_try_next", "b"], "invalid FIT");
    assert_eq!(b.ok(&["set_try_next", "a"]), "{}\n");
    assert_eq!(b.ok(&["reboot"]), "");
    b.write("state", r#"{"default_group":"a","try_next":"b"}"#);
    assert_eq!(b.ok(&["pre_install", "b"]), "{}\n");
    assert_eq!(b.state(), json!({"default_group":"a","try_next":null}));
    assert_eq!(b.read("recovery"), b"failed");
}

#[test]
fn active_is_independent_of_persist_and_invalid_state_fails_closed() {
    let b = Board::new();
    b.write("state", b"invalid");
    assert_eq!(b.ok(&["get_active"]), "{\"group\":\"a\"}\n");
    b.fails(&["get_default"], "invalid boot state");
    b.fails(&["reboot"], "invalid boot state");
    b.write("active-slot", "a\nb");
    b.fails(&["get_active"], "invalid active-slot");
    fs::remove_file(b.path("active-slot")).unwrap();
    b.fails(&["get_active"], "reading active-slot");
    fs::create_dir(b.path("override")).unwrap();
    b.write("override/active-slot", "B");
    assert_eq!(
        b.ok(&["get_active", "--boot-state-dir", "override"]),
        "{\"group\":\"b\"}\n"
    );
}

#[test]
fn rejects_invalid_groups_and_live_installs_before_disk_changes() {
    let b = Board::new();
    b.write("misc", misc(ARMED));
    for command in [
        "pre_install",
        "post_install",
        "mark_good",
        "mark_bad",
        "set_try_next",
        "commit",
    ] {
        b.fails(&[command, "A"], "invalid value");
        b.fails(&[command, "c"], "invalid value");
    }
    b.fails(&["pre_install", "a"], "active slot");
    b.fails(&["post_install", "a"], "active slot");
    b.fails(&["commit", "b"], "inactive slot");
    assert_eq!(b.read("misc"), misc(ARMED));
    assert_eq!(b.read("boot"), fit(A));
}

#[test]
fn armed_and_torn_boot_recover_at_startup_or_before_install() {
    for args in [&["reconcile"][..], &["pre_install", "a"][..]] {
        for partial in [false, true] {
            let b = Board::new();
            b.trial();
            b.write("misc", misc(ARMED));
            if partial {
                let mut boot = fit(B);
                let half = boot.len() / 2;
                boot[half..].fill(0xff);
                b.write("boot", boot);
            }
            for _ in 0..2 {
                b.ok(args);
                assert_eq!(b.read("misc"), misc(b""));
                assert_eq!(b.read("boot"), b.read("recovery"));
                assert_eq!(b.state(), json!({"default_group":"b","try_next":null}));
            }
        }
    }
}

#[test]
fn crash_after_clear_preserves_live_slot_and_next_install_repairs_metadata() {
    let b = Board::new();
    b.trial();
    b.write("boot", fit(B));
    b.ok(&["reconcile"]);
    assert_eq!(b.state(), json!({"default_group":"a","try_next":"b"}));
    assert_eq!(b.ok(&["get_active"]), "{\"group\":\"b\"}\n");
    b.fails(&["pre_install", "b"], "active slot");
    b.ok(&["pre_install", "a"]);
    assert_eq!(b.state(), json!({"default_group":"b","try_next":null}));
}

#[test]
fn unknown_command_is_never_cleared() {
    let b = Board::new();
    for command in [
        b"boot-other\0".as_slice(),
        b"boot-recoveryX",
        b"\0\0unknown",
    ] {
        b.write("misc", misc(command));
        b.fails(&["reconcile"], "unknown misc BCB");
        b.fails(&["pre_install", "b"], "unknown misc BCB");
        b.fails(&["commit", "a"], "unknown misc BCB");
        assert_eq!(b.read("misc"), misc(command));
        assert_eq!(b.read("boot"), fit(A));
    }
}

#[test]
fn mismatched_running_hash_never_changes_boot_or_bcb() {
    let b = Board::new();
    b.trial();
    b.write("recovery", fit(A));
    b.fails(&["commit", "b"], "recovery does not match");
    b.fails(&["pre_install", "a"], "boot does not match");
    assert_eq!(b.read("misc"), misc(b""));
    b.write("misc", misc(ARMED));
    b.fails(&["reconcile"], "recovery does not match");
    assert_eq!(b.read("misc"), misc(ARMED));
    assert_eq!(b.read("boot"), fit(A));
    assert_eq!(b.state(), json!({"default_group":"a","try_next":"b"}));
}

#[test]
fn promotion_copies_only_the_verified_extent() {
    let b = Board::new();
    b.trial();
    b.write("boot", [fit(A), vec![0xcc; 512]].concat());
    b.write("recovery", [fit(B), vec![0xdd; 512]].concat());
    b.ok(&["commit", "b"]);
    assert_eq!(b.read("boot"), [fit(B), vec![0xcc; 512]].concat());
    assert_eq!(b.read("misc"), misc(b""));
}

#[test]
fn diagnostic_accepts_absolute_and_relative_data_and_raw_or_zstd_newc() {
    let b = Board::new();
    for relative in [true, false] {
        let mut f = Fixture::new(A);
        f.relative = relative;
        if relative {
            f.ramdisk = archive("slot.env", &format!("ROOT_HASH={A}"));
        }
        let bytes = f.build();
        b.write("image", &bytes);
        let value: Value = serde_json::from_str(&b.ok(&["verify-fit", "image"])).unwrap();
        assert_eq!(
            value,
            json!({"header_size":2048,"total_bytes":bytes.len(),"images":["fdt","kernel","ramdisk","resource"],"verity_roothash":A,"dtb_matches_resource":true})
        );
    }
}

#[test]
fn invalid_header_offsets_or_payloads_are_rejected() {
    let b = Board::new();
    for (index, value, error) in [
        (0, 0, "magic"),
        (4, 4096, "under 4096"),
        (8, u32::MAX - 3, "reserve map"),
        (12, u32::MAX, "structure"),
        (0x800, 0, "sha256 mismatch"),
    ] {
        let mut bytes = fit(A);
        bytes[index..index + 4].copy_from_slice(&value.to_be_bytes());
        b.write("image", bytes);
        b.fails(&["verify-fit", "image"], error);
    }
    let mut bytes = fit(A);
    let pos = bytes[56..]
        .windows(4)
        .position(|w| w == 0x800u32.to_be_bytes())
        .unwrap()
        + 56;
    bytes[pos + 3] = 1;
    b.write("image", bytes);
    b.fails(&["verify-fit", "image"], "sector alignment");
    let mut f = Fixture::new(A);
    f.compression = b"gzip\0";
    b.write("image", f.build());
    b.fails(&["verify-fit", "image"], "compression");
    let mut f = Fixture::new(A);
    f.extra_bad_hash = true;
    b.write("image", f.build());
    b.fails(&["verify-fit", "image"], "sha256 mismatch");
}

#[test]
fn bad_resource_table_and_different_dtb_fail_even_with_valid_fit_hashes() {
    let b = Board::new();
    for (index, error) in [
        (0, "RSCE magic"),
        (12, "RSCE table"),
        (512, "RSCE entry"),
        (772, "content offset"),
        (1024, "differs"),
    ] {
        let mut f = Fixture::new(A);
        f.resource[index] ^= 0xff;
        b.write("image", f.build());
        b.fails(&["verify-fit", "image"], error);
    }
}

#[test]
fn absent_ambiguous_or_invalid_root_hash_is_rejected() {
    let b = Board::new();
    for (name, env, error) in [
        ("other", "", "missing slot.env"),
        ("slot.env", "", "missing ROOT_HASH"),
        ("slot.env", "ROOT_HASH=ab", "64 lowercase"),
        (
            "slot.env",
            &format!("ROOT_HASH={}", A.to_uppercase()),
            "64 lowercase",
        ),
        (
            "slot.env",
            &format!("ROOT_HASH={A}\nROOT_HASH={B}"),
            "duplicate ROOT_HASH",
        ),
    ] {
        let mut f = Fixture::new(A);
        f.ramdisk = archive(name, env);
        b.write("image", f.build());
        b.fails(&["verify-fit", "image"], error);
    }
}

#[test]
fn validates_the_resource_selected_by_the_default_configuration() {
    let b = Board::new();
    let mut f = Fixture::new(A);
    f.multi = Some(b"resource\0");
    b.write("image", f.build());
    b.ok(&["verify-fit", "image"]);
    let mut f = Fixture::new(A);
    f.multi = Some(b"kernel\0");
    b.write("image", f.build());
    b.fails(&["verify-fit", "image"], "short RSCE header");
}

#[test]
fn failed_primary_write_leaves_recovery_armed_until_reconciliation() {
    use std::os::unix::process::CommandExt;

    let b = Board::new();
    b.trial();
    let mut f = Fixture::new(B);
    f.resource.resize(64 * 1024, 0);
    let trial = f.build();
    b.write("recovery", &trial);
    // The child can write the command at 16 KiB but cannot finish boot.
    let limit = libc::rlimit {
        rlim_cur: 32768,
        rlim_max: 32768,
    };
    let mut cmd = b.command();
    // SAFETY: the post-fork child only sets its own resource limit.
    unsafe {
        cmd.pre_exec(move || {
            if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) == 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        });
    }
    let output = cmd.args(["commit", "b"]).output().unwrap();
    assert!(!output.status.success());
    assert_eq!(b.read("misc"), misc(ARMED));
    assert_ne!(b.read("boot"), trial);
    assert_eq!(b.state(), json!({"default_group":"a","try_next":"b"}));
    b.ok(&["reconcile"]);
    assert_eq!(b.read("boot"), trial);
    assert_eq!(b.read("misc"), misc(b""));
}

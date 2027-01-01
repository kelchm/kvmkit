mod common;

use common::{
    A, B, Fixture, OFFSET, TOTAL, archive, archive_with_init, fingerprint, fingerprint_with_init,
    fit, slot_env, trial_pair,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::FileExt,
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
        board.write(
            "boot-fingerprint",
            format!("{}\n", fingerprint(b"kernel", A)),
        );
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
            .env("RM1PE_SLOT_DIR", self.0.path())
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

    fn spare(&self) -> String {
        let (rootfs, hash) = trial_pair();
        self.write("rootfs-b", rootfs);
        self.write("recovery", fit(&hash));
        hash
    }

    fn approve(&self, bytes: &[u8]) {
        let digest = hex::encode(Sha256::digest(bytes));
        self.ok(&["promote", "--expected-fit-sha256", &digest]);
    }

    fn trial(&self) {
        self.write("state", r#"{"default_group":"a","try_next":"b"}"#);
        self.write("active-slot", "B\n");
        self.write("verity-roothash", B);
        self.write("boot-fingerprint", fingerprint(b"kernel", B));
    }
}

#[test]
fn rugix_install_trial_commit_and_repeated_commit() {
    let b = Board::new();
    let hash = b.spare();
    assert_eq!(b.ok(&["trial-status"]), "primary\n");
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
    assert_eq!(b.state(), json!({"default_group":"a","try_next":null}));
    assert_eq!(b.ok(&["reboot"]), "");
    assert_eq!(b.read("misc"), misc(b""));
    b.write("active-slot", "b");
    b.write("verity-roothash", &hash);
    b.write("boot-fingerprint", fingerprint(b"kernel", &hash));
    assert_eq!(b.ok(&["get_active"]), "{\"group\":\"b\"}\n");
    assert_eq!(b.ok(&["get_default"]), "{\"group\":\"a\"}\n");
    for _ in 0..2 {
        assert_eq!(b.ok(&["trial-status"]), "trial\n");
        b.fails(&["commit", "b"], "operator confirmation");
        b.fails(
            &["promote", "--expected-fit-sha256", A],
            "unexpected recovery FIT",
        );
        assert_eq!(b.read("boot"), fit(A));
        assert_eq!(b.read("misc"), misc(b""));
        assert_eq!(b.state(), json!({"default_group":"a","try_next":null}));
    }
    b.approve(&fit(&hash));
    assert_eq!(b.ok(&["trial-status"]), "primary\n");
    assert_eq!(b.ok(&["commit", "b"]), "{}\n");
    assert_eq!(b.read("boot"), fit(&hash));
    assert_eq!(b.read("misc"), misc(b""));
    assert_eq!(b.state(), json!({"default_group":"b","try_next":null}));
    assert_eq!(b.ok(&["get_default"]), "{\"group\":\"b\"}\n");
    b.write("recovery", b"failed");
    assert_eq!(b.ok(&["commit", "b"]), "{}\n");
    assert_eq!(b.ok(&["reboot"]), "");
}

#[test]
fn cancel_a_failed_trial_before_replacing_it() {
    let b = Board::new();
    b.spare();
    b.ok(&["set_try_next", "b"]);
    b.write("recovery", b"failed");
    b.fails(&["post_install", "b"], "invalid FIT");
    b.fails(&["set_try_next", "b"], "invalid FIT");
    assert_eq!(b.ok(&["set_try_next", "a"]), "{}\n");
    assert_eq!(b.ok(&["reboot"]), "");
    b.write("state", r#"{"default_group":"a","try_next":"b"}"#);
    b.fails(&["pre_install", "b"], "one-shot request pending");
    b.fails(&["reboot"], "invalid FIT");
    assert_eq!(b.state()["try_next"], "b");
    b.ok(&["reconcile"]);
    assert_eq!(b.ok(&["pre_install", "b"]), "{}\n");
    assert_eq!(b.state(), json!({"default_group":"a","try_next":null}));
    assert_eq!(b.read("recovery"), b"failed");
}

#[test]
fn active_is_independent_of_persist_and_invalid_state_fails_closed() {
    let b = Board::new();
    b.write("state", b"invalid");
    assert_eq!(b.ok(&["get_active"]), "{\"group\":\"a\"}\n");
    assert_eq!(b.ok(&["get_default"]), "{\"group\":\"a\"}\n");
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
    b.fails(&["post_install", "a"], "recovery armed");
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
fn startup_repairs_a_stale_default_after_bcb_clear() {
    let b = Board::new();
    b.trial();
    b.write("boot", fit(B));
    b.write("state", r#"{"default_group":"a","try_next":null}"#);
    b.ok(&["reconcile"]);
    assert_eq!(b.state(), json!({"default_group":"b","try_next":null}));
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
    b.fails(&["trial-status"], "recovery does not match");
    b.fails(&["commit", "b"], "operator confirmation");
    b.ok(&["reconcile"]);
    b.fails(&["pre_install", "a"], "boot does not match");
    assert_eq!(b.read("misc"), misc(b""));
    b.write("misc", misc(ARMED));
    b.fails(&["reconcile"], "recovery does not match");
    assert_eq!(b.read("misc"), misc(ARMED));
    assert_eq!(b.read("boot"), fit(A));
    assert_eq!(b.state(), json!({"default_group":"a","try_next":null}));
}

#[test]
fn promotion_copies_only_the_verified_extent() {
    let b = Board::new();
    b.trial();
    let mut boot = fit(A);
    let trial = fit(B);
    boot.resize(boot.len().max(trial.len()) + 512, 0xcc);
    b.write("boot", &boot);
    b.write("recovery", [fit(B), vec![0xdd; 512]].concat());
    b.approve(&trial);
    boot[..trial.len()].copy_from_slice(&trial);
    assert_eq!(b.read("boot"), boot);
    assert_eq!(b.read("misc"), misc(b""));
}

#[test]
fn confirmation_retry_only_repairs_bookkeeping() {
    use std::os::unix::fs::MetadataExt;
    let b = Board::new();
    b.trial();
    let expected = fit(B);
    b.approve(&expected);
    b.write("state", r#"{"default_group":"a","try_next":null}"#);
    let modified = |name| {
        let meta = fs::metadata(b.path(name)).unwrap();
        (meta.mtime(), meta.mtime_nsec())
    };
    for name in ["boot", "misc"] {
        fs::File::open(b.path(name))
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH)
            .unwrap();
    }
    b.approve(&expected);
    assert_eq!(modified("boot"), (0, 0));
    assert_eq!(modified("misc"), (0, 0));
    assert_eq!(b.state()["default_group"], "b");
}

#[test]
fn a_torn_or_wrong_pair_cannot_be_selected_or_booted() {
    let b = Board::new();
    let hash = b.spare();
    b.ok(&["set_try_next", "b"]);
    b.write("rootfs-b", b"torn");
    for op in ["post_install", "set_try_next"] {
        b.fails(&[op, "b"], "target rootfs");
    }
    b.fails(&["reboot"], "target rootfs");
    assert_eq!(b.state()["try_next"], "b");
    b.write("recovery", b"torn");
    b.fails(&["reboot"], "invalid FIT");
    b.write("misc", misc(ARMED));
    b.fails(&["reboot"], "recovery armed");
    b.fails(&["trial-status"], "recovery armed");
    b.fails(&["commit", "a"], "recovery armed");
    b.fails(
        &["promote", "--expected-fit-sha256", &hash],
        "recovery armed",
    );
    assert_eq!(b.read("boot"), fit(A));
    assert_eq!(b.read("misc"), misc(ARMED));
}

#[test]
fn a_health_failure_cannot_be_mistaken_for_a_managed_trial() {
    let b = Board::new();
    b.write("persist-degraded", "1");
    for args in [
        &["trial-status"][..],
        &["commit", "a"],
        &["pre_install", "b"],
        &["post_install", "b"],
        &["set_try_next", "b"],
        &["promote", "--expected-fit-sha256", B],
    ] {
        b.fails(args, "persistent storage is degraded");
    }
    fs::remove_file(b.path("persist-degraded")).unwrap();
    b.write("boot", b"invalid");
    b.fails(&["trial-status"], "initial trial boot");
    b.write("state", r#"{"default_group":"a","try_next":null}"#);
    b.fails(&["trial-status"], "invalid managed primary");
    assert_eq!(b.read("boot"), b"invalid");
    assert_eq!(b.read("misc"), misc(b""));
}

#[test]
fn diagnostic_accepts_absolute_and_relative_data_and_raw_or_zstd_newc() {
    let b = Board::new();
    for relative in [true, false] {
        let mut f = Fixture::new(A);
        f.relative = relative;
        if relative {
            f.ramdisk = archive("/.//./slot.env", &slot_env(b"kernel", A));
        }
        let bytes = f.build();
        b.write("image", &bytes);
        let value: Value = serde_json::from_str(&b.ok(&["verify-fit", "image"])).unwrap();
        assert_eq!(
            value,
            json!({"header_size":2048,"total_bytes":bytes.len(),"fit_sha256":hex::encode(Sha256::digest(&bytes)),"images":["fdt","kernel","ramdisk","resource"],"verity_roothash":A,"boot_fingerprint":fingerprint(b"kernel",A),"dtb_matches_resource":true})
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
        (736, "RSCE sha256 mismatch"),
        (768, "hash length"),
        (1024, "differs"),
    ] {
        let mut f = Fixture::new(A);
        f.resource[index] ^= 0xff;
        if index == 1024 {
            let digest = Sha256::digest(&f.resource[1024..]);
            f.resource[736..768].copy_from_slice(&digest);
        }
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

    let mut f = Fixture::new(B);
    f.resource.resize(64 * 1024, 0);
    let trial = f.build();
    let digest = hex::encode(Sha256::digest(&trial));
    for initial in [false, true] {
        let b = Board::new();
        b.trial();
        b.write("recovery", &trial);
        let mut cmd = b.command();
        if initial {
            fs::remove_file(b.path("state")).unwrap();
            b.write("boot", "stock");
            cmd.args([
                "promote",
                "--allow-initial-boot",
                "--expected-fit-sha256",
                &digest,
            ]);
        } else {
            cmd.args(["promote", "--expected-fit-sha256", &digest]);
        }
        // The child can write the command at 16 KiB but cannot finish boot.
        let limit = libc::rlimit {
            rlim_cur: 32768,
            rlim_max: 32768,
        };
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
        let output = cmd.output().unwrap();
        assert!(!output.status.success());
        assert_eq!(b.read("misc"), misc(ARMED));
        assert_ne!(b.read("boot"), trial);
        if initial {
            assert!(!b.path("state").exists());
        } else {
            assert_eq!(b.state(), json!({"default_group":"a","try_next":"b"}));
        }
        b.ok(&["reconcile"]);
        assert_eq!(b.read("boot"), trial);
        assert_eq!(b.read("misc"), misc(b""));
        assert_eq!(b.state(), json!({"default_group":"b","try_next":null}));
    }
}

#[test]
fn requires_explicit_fit_config_compression_and_fingerprint() {
    let b = Board::new();
    let mut f = Fixture::new(A);
    f.multi = None;
    b.write("image", f.build());
    b.fails(&["verify-fit", "image"], "missing /configurations");

    let mut f = Fixture::new(A);
    f.multi = Some(b"");
    b.write("image", f.build());
    b.fails(&["verify-fit", "image"], "missing FIT property multi");

    let mut f = Fixture::new(A);
    f.compression = b"";
    b.write("image", f.build());
    b.fails(&["verify-fit", "image"], "missing FIT property compression");

    let mut f = Fixture::new(A);
    f.kernel = b"other kernel";
    b.write("image", f.build());
    b.fails(&["verify-fit", "image"], "BOOT_FINGERPRINT mismatch");

    fs::File::options()
        .write(true)
        .open(b.path("boot"))
        .unwrap()
        .set_len(32 * 1024 * 1024 + 1)
        .unwrap();
    b.fails(&["verify-fit", "boot"], "exceeds 32 MiB");
}

#[test]
fn kernel_only_trial_never_promotes_after_fallback() {
    let b = Board::new();
    let hash = b.spare();
    b.write("boot", fit(&hash));
    b.write("verity-roothash", &hash);
    b.write("boot-fingerprint", fingerprint(b"kernel", &hash));
    let trial = Fixture::with_kernel(b"new kernel", &hash).build();
    b.write("recovery", &trial);
    b.ok(&["set_try_next", "b"]);
    b.ok(&["reboot"]);
    b.ok(&["commit", "a"]);
    assert_eq!(b.read("boot"), fit(&hash));

    // Even a stale default or an interrupted copy cannot authorize the wrong kernel.
    b.write("state", r#"{"default_group":"b","try_next":"a"}"#);
    assert_eq!(b.ok(&["get_default"]), "{\"group\":\"a\"}\n");
    b.write("misc", misc(ARMED));
    b.fails(&["reconcile"], "recovery does not match");
    b.fails(&["commit", "a"], "recovery armed");
    assert_eq!(b.read("misc"), misc(ARMED));
    assert_eq!(b.read("boot"), fit(&hash));

    b.write("misc", misc(b""));
    b.write("boot-fingerprint", fingerprint(b"new kernel", &hash));
    assert_eq!(b.ok(&["get_default"]), "{\"group\":\"b\"}\n");
    b.ok(&["reconcile"]);
    b.fails(&["pre_install", "b"], "boot does not match");
    b.fails(&["commit", "a"], "operator confirmation");
    b.approve(&trial);
    assert_eq!(b.read("boot"), b.read("recovery"));
}

#[test]
fn first_install_requires_explicit_promotion_of_the_running_trial() {
    let b = Board::new();
    b.write("boot", "stock");
    b.write("recovery", fit(A));
    let digest = hex::encode(Sha256::digest(fit(A)));
    assert_eq!(b.ok(&["get_default"]), "{\"group\":\"b\"}\n");
    b.ok(&["reconcile"]);
    b.fails(&["commit", "a"], "install-gl-rm1pe.sh --promote-boot");
    b.fails(
        &["promote", "--expected-fit-sha256", &digest],
        "initial trial boot",
    );
    let args = [
        "promote",
        "--allow-initial-boot",
        "--expected-fit-sha256",
        &digest,
    ];
    b.fails(&[args[0], args[1], args[2], B], "unexpected recovery FIT");
    b.write("boot-fingerprint", fingerprint(b"other", A));
    b.fails(&args, "recovery does not match");
    assert_eq!(b.read("boot"), b"stock");
    assert_eq!(b.read("misc"), misc(b""));
    assert!(!b.path("state").exists());
    b.write("boot-fingerprint", fingerprint(b"kernel", A));
    let result: Value = serde_json::from_str(&b.ok(&args)).unwrap();
    assert_eq!(result["verity_roothash"], A);
    assert_eq!(b.read("boot"), fit(A));
    assert_eq!(b.read("misc"), misc(b""));
    assert_eq!(b.state(), json!({"default_group":"a","try_next":null}));
}

#[test]
fn stale_default_after_clear_is_repaired_without_copying_recovery() {
    let b = Board::new();
    b.trial();
    b.write("boot", fit(B));
    b.write("recovery", "unusable");
    assert_eq!(b.ok(&["get_default"]), "{\"group\":\"b\"}\n");
    b.ok(&["commit", "b"]);
    assert_eq!(b.state(), json!({"default_group":"b","try_next":null}));
    assert_eq!(b.read("boot"), fit(B));
}

#[test]
fn trial_checks_and_default_honor_armed_bcb() {
    let b = Board::new();
    b.ok(&["check-safe-for-trial"]);
    b.write("misc", misc(ARMED));
    b.fails(&["check-safe-for-trial"], "rm1pe-bootctl reconcile");
    b.fails(&["set_try_next", "b"], "armed");
    assert_eq!(b.ok(&["get_default"]), "{\"group\":\"b\"}\n");
    assert!(!b.path("state").exists());
}

#[test]
fn stock_boot_stays_protected_after_a_temporary_request() {
    let b = Board::new();
    b.write("boot", "stock");
    b.write("recovery", fit(A));
    b.fails(&["set_try_next", "a"], "invalid managed primary");
    fs::remove_file(b.path("active-slot")).unwrap();
    b.write("state", r#"{"default_group":"b","try_next":"a"}"#);
    assert_eq!(b.ok(&["reboot"]), "{}\n");
    assert_eq!(b.state()["try_next"], Value::Null);
    b.write("active-slot", "A");
    b.fails(&["commit", "a"], "invalid managed primary");
    let digest = hex::encode(Sha256::digest(fit(A)));
    b.fails(
        &["promote", "--expected-fit-sha256", &digest],
        "invalid managed primary",
    );
    assert_eq!(b.read("boot"), b"stock");
    assert_eq!(b.read("misc"), misc(b""));
}

#[test]
fn init_bytes_are_bound_to_the_running_fingerprint() {
    let b = Board::new();
    let env = slot_env(b"kernel", A);
    let init = b"init"; // Remove just the final newline.
    let mut f = Fixture::new(A);
    f.ramdisk = archive_with_init("slot.env", &env, init);
    b.write("recovery", f.build());
    b.fails(&["verify-fit", "recovery"], "BOOT_FINGERPRINT mismatch");

    let fp = fingerprint_with_init(b"kernel", init, A);
    let mut f = Fixture::new(A);
    f.ramdisk = archive_with_init(
        "slot.env",
        &env.replace(&fingerprint(b"kernel", A), &fp),
        init,
    );
    b.write("recovery", f.build());
    let result: Value = serde_json::from_str(&b.ok(&["verify-fit", "recovery"])).unwrap();
    assert_eq!(result["boot_fingerprint"], fp);
    b.write("misc", misc(ARMED));
    b.fails(&["reconcile"], "recovery does not match");
    assert_eq!(b.read("boot"), fit(A));
}

#[test]
fn rejects_ambiguous_init_and_invalid_total_bytes() {
    let b = Board::new();
    let env = slot_env(b"kernel", A);
    let mut symlink = archive("slot.env", &env);
    symlink[14..22].copy_from_slice(b"0000a1ff");
    let mut missing = archive("slot.env", &env);
    missing[110..120].copy_from_slice(b"/.//./none");
    for (cpio, error) in [
        (archive("./init", &env), "duplicate init"),
        (symlink, "regular file /init"),
        (missing, "missing init"),
    ] {
        let mut f = Fixture::new(A);
        f.ramdisk = cpio;
        b.write("candidate", f.build());
        b.fails(&["verify-fit", "candidate"], error);
    }
    for total in [
        String::new(),
        format!("TOTAL_BYTES={}", OFFSET + 4096),
        format!("TOTAL_BYTES={}", TOTAL + 1),
        "TOTAL_BYTES=536875008".into(),
    ] {
        let mut f = Fixture::new(A);
        f.ramdisk = archive(
            "slot.env",
            &env.replace(&format!("TOTAL_BYTES={TOTAL}"), &total),
        );
        b.write("candidate", f.build());
        b.fails(&["verify-fit", "candidate"], "TOTAL_BYTES");
    }
}

const VERIFY: &[&str] = &[
    "verify-trial-pair",
    "--fit",
    "candidate",
    "--rootfs",
    "rootfs.img",
];
fn stage(slot: &str) -> [&str; 9] {
    [
        "stage-trial",
        "--slot",
        slot,
        "--fit",
        "candidate",
        "--rootfs",
        "rootfs.img",
        "--rootfs-dev",
        "rootfs",
    ]
}

#[test]
fn both_trial_commands_require_exact_extent_and_every_verity_block() {
    let b = Board::new();
    let (mut image, hash) = trial_pair();
    b.write("candidate", fit(&hash));
    b.write("rootfs.img", &image);
    b.write("rootfs", "unchanged");
    b.ok(VERIFY);
    let reject = |bytes: &[u8], reason: &str| {
        b.write("rootfs.img", bytes);
        b.fails(VERIFY, reason);
        b.fails(&stage("b"), reason);
        assert_eq!(b.read("rootfs"), b"unchanged");
        assert_eq!(b.read("recovery"), fit(B));
    };
    for len in [OFFSET + 8192, TOTAL - 4096, TOTAL - 1] {
        reject(&image[..len], "truncated");
    }
    image.push(0);
    reject(&image, "oversized");
    image.pop();
    for pos in [
        0,
        OFFSET - 1,
        OFFSET + 4096,
        OFFSET + 8192,
        TOTAL - 4096,
        TOTAL - 1,
    ] {
        image[pos] ^= 1;
        reject(&image, "does not match");
        image[pos] ^= 1;
    }
    b.write("candidate", fit(A));
    reject(&image, "ROOT_HASH");
    let mut f = Fixture::new(&hash);
    let env = slot_env(b"kernel", &hash).replace(&TOTAL.to_string(), &(TOTAL - 4096).to_string());
    f.ramdisk = archive("slot.env", &env);
    b.write("candidate", f.build());
    reject(&image[..TOTAL - 4096], "tree extent");
}

#[test]
fn verifies_verity_superblock_geometry_algorithm_and_salt() {
    let b = Board::new();
    let (mut image, hash) = trial_pair();
    b.write("candidate", fit(&hash));
    for pos in [0, 8, 12, 32, 64, 68, 72, 80, 88, 119] {
        image[OFFSET + pos] ^= 1;
        b.write("rootfs.img", &image);
        b.fails(VERIFY, if pos == 0 { "magic" } else { "superblock" });
        image[OFFSET + pos] ^= 1;
    }
}

const HALF: u64 = 512 * 1024 * 1024;

#[test]
fn staging_preserves_armed_active_committed_and_sole_fallback_slots() {
    let b = Board::new();
    let (image, hash) = trial_pair();
    b.write("candidate", fit(&hash));
    b.write("rootfs.img", &image);
    b.write("rootfs", &image);
    b.write("misc", misc(ARMED));
    b.fails(&stage("b"), "recovery armed");
    assert_eq!(b.read("misc"), misc(ARMED));
    b.write("misc", misc(b""));
    b.fails(&stage("a"), "active slot");
    let mut aliased = stage("b");
    aliased[8] = "boot";
    b.fails(&aliased, "distinct");
    assert_eq!(b.read("boot"), fit(A));
    b.trial();
    b.fails(&stage("a"), "one-shot request pending");
    b.write("state", r#"{"default_group":"a","try_next":null}"#);
    b.fails(&stage("a"), "committed slot");
    fs::remove_file(b.path("state")).unwrap();
    b.fails(&stage("a"), "boot does not match");
    b.write("boot", fit(&hash));
    b.write("verity-roothash", &hash);
    b.write("boot-fingerprint", fingerprint(b"kernel", &hash));
    b.fails(&stage("a"), "sole fallback");
    assert_eq!(b.read("rootfs"), image);
    assert_eq!(b.read("recovery"), fit(B));
    assert_eq!(b.read("boot"), fit(&hash));
    assert_eq!(b.read("misc"), misc(b""));

    // A second copy of the same root in B keeps boot usable.
    let disk = fs::File::options()
        .write(true)
        .open(b.path("rootfs"))
        .unwrap();
    disk.write_all_at(&image, HALF).unwrap();
    disk.write_all_at(&[1], HALF).unwrap();
    b.fails(&stage("a"), "invalid fallback rootfs");
    assert_eq!(b.read("recovery"), fit(B));
    disk.write_all_at(&image[..1], HALF).unwrap();
    b.ok(&stage("a"));
    assert_eq!(b.read("recovery"), fit(&hash));
}

#[test]
fn staging_fails_closed_when_managed_boot_is_corrupted() {
    let b = Board::new();
    let (image, hash) = trial_pair();
    b.write("state", r#"{"default_group":"a","try_next":null}"#);
    b.write("candidate", fit(&hash));
    b.write("rootfs.img", &image);
    b.write("rootfs", "active");
    b.write("persist-degraded", "1");
    b.fails(&stage("b"), "persistent storage is degraded");
    fs::remove_file(b.path("persist-degraded")).unwrap();
    b.write("boot", "corrupt");
    b.fails(&stage("b"), "managed boot partition");
    assert_eq!(b.read("rootfs"), b"active");
    assert_eq!(b.read("recovery"), fit(B));
    assert_eq!(b.read("misc"), misc(b""));

    // Loss of persistent state alone must not impersonate stock Linux.
    fs::remove_file(b.path("state")).unwrap();
    b.fails(&stage("b"), "managed boot partition");
    fs::remove_file(b.path("active-slot")).unwrap();
    b.ok(&stage("b"));
    assert_eq!(b.read("recovery"), fit(&hash));
}

#[test]
fn staging_writes_only_the_selected_half_and_verified_fit_extent() {
    let b = Board::new();
    let (image, hash) = trial_pair();
    let candidate = fit(&hash);
    let digest = hex::encode(Sha256::digest(&candidate));
    b.write("candidate", [&candidate[..], &[0xcc; 512]].concat());
    b.write("recovery", vec![0xdd; candidate.len() + 512]);
    b.write("rootfs.img", &image);
    b.write("rootfs", "active");
    let disk = fs::File::open(b.path("rootfs")).unwrap();
    let result: Value = serde_json::from_str(&b.ok(&stage("b"))).unwrap();
    assert_eq!(
        result,
        json!({"slot":"b","fit_sha256":digest,"verity_roothash":hash,"boot_fingerprint":fingerprint(b"kernel",&hash)})
    );
    let mut readback = vec![0; image.len()];
    disk.read_exact_at(&mut readback, HALF).unwrap();
    assert_eq!(readback, image);
    let mut active = [0; 6];
    disk.read_exact_at(&mut active, 0).unwrap();
    assert_eq!(&active, b"active");
    assert_eq!(b.read("recovery"), [candidate, vec![0xdd; 512]].concat());
    assert_eq!(b.read("boot"), fit(A));
    assert_eq!(b.read("misc"), misc(b""));
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "requires GNU coreutils and Bash 4+"
)]
fn installer_checks_targets_backups_and_running_trial() {
    let b = Board::new();
    let (rootfs, hash) = trial_pair();
    // A padded input FIT must promote by its verified extent, preserving the
    // partition tail rather than comparing the digest of the padded input.
    let mut image = fit(&hash);
    b.write("candidate", [&image[..], &[0xff; 512]].concat());
    image.extend([0; 512]);
    b.write("rootfs.img", &rootfs);
    b.write("rootfs", vec![0; rootfs.len()]);
    b.write("boot", vec![0; image.len()]);
    b.write("recovery", vec![0; image.len()]);
    b.write("misc", [0; 32768]);
    fs::create_dir(b.path("backup")).unwrap();
    let mut manifest = String::new();
    for name in [
        "uboot", "misc", "boot", "recovery", "factory", "rootfs", "gpt",
    ] {
        b.write(&format!("backup/{name}.img"), name);
        manifest.push_str(&format!(
            "{}  {name}.img\n",
            hex::encode(Sha256::digest(name))
        ));
    }
    b.write("manifest", &manifest);
    let run = |args: &[&str], error: Option<&str>| {
        let out = Command::new("bash")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .current_dir(b.0.path())
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../../scripts/install-gl-rm1pe.sh"
            ))
            .args([
                "--confirm-board",
                "gl-rm1pe",
                "--backup-dir",
                "backup",
                "--backup-manifest",
                "manifest",
                "--fit",
                "candidate",
                "--boot-dev",
                "boot",
                "--recovery-dev",
                "recovery",
                "--misc-dev",
                "misc",
                "--rootfs-dev",
                "rootfs",
                "--boot-state-dir",
                ".",
                "--state-file",
                "state",
                "--bootctl",
                env!("CARGO_BIN_EXE_rm1pe-bootctl"),
            ])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.success(), error.is_none(), "{out:?}");
        if let Some(message) = error {
            assert!(
                String::from_utf8_lossy(&out.stderr).contains(message),
                "{out:?}"
            );
        }
    };
    let trial = [
        "--trial-recovery-only",
        "--slot",
        "a",
        "--rootfs",
        "rootfs.img",
    ];
    run(&trial, Some("active slot"));
    b.write("active-slot", "B");
    let mut dry_run = trial.to_vec();
    dry_run.push("--dry-run");
    for (name, size, error) in [
        ("misc", 4194305, "invalid misc device size"),
        ("rootfs", 1073741825, "invalid rootfs device size"),
    ] {
        let disk = fs::File::options().write(true).open(b.path(name)).unwrap();
        let original = disk.metadata().unwrap().len();
        disk.set_len(size).unwrap();
        run(&dry_run, Some(error));
        disk.set_len(original).unwrap();
    }
    fs::hard_link(b.path("boot"), b.path("alias")).unwrap();
    run(
        &["--promote-boot", "--recovery-dev", "alias", "--dry-run"],
        Some("same device"),
    );
    std::os::unix::fs::symlink("../boot", b.path("backup/escape")).unwrap();
    b.write("manifest", format!("{manifest}{A}  escape\n"));
    run(&trial, Some("inside --backup-dir"));
    b.write("manifest", format!("{manifest}{A}  ../boot\n"));
    run(&trial, Some("unsafe backup path"));
    b.write(
        "manifest",
        manifest.lines().take(6).collect::<Vec<_>>().join("\n"),
    );
    run(&trial, Some("missing backup manifest entry for gpt"));
    b.write("manifest", manifest);
    b.write("backup/misc.img", "corrupt");
    run(&trial, Some("checksum verification failed"));
    b.write("backup/misc.img", "misc");
    let mut armed = vec![0; 32768];
    armed[BCB..BCB + ARMED.len()].copy_from_slice(ARMED);
    b.write("misc", armed);
    run(&trial, Some("reconcile"));
    run(&dry_run, Some("reconcile"));
    assert_eq!(b.read("rootfs"), vec![0; rootfs.len()]);
    assert_eq!(b.read("recovery"), vec![0; image.len()]);
    b.write("misc", [0; 32768]);
    run(&dry_run, None);
    assert_eq!(b.read("rootfs"), vec![0; rootfs.len()]);
    assert_eq!(b.read("recovery"), vec![0; image.len()]);
    fs::remove_file(b.path("active-slot")).unwrap();
    run(&trial, None);
    b.write("active-slot", "B");
    assert_eq!(b.read("rootfs"), rootfs);
    assert_eq!(b.read("recovery"), image);
    run(&["--promote-boot"], Some("recovery does not match"));
    assert_eq!(b.read("boot"), vec![0; image.len()]);
    b.write("active-slot", "a");
    b.write("verity-roothash", &hash);
    b.write("boot-fingerprint", fingerprint(b"kernel", &hash));
    run(&["--promote-boot"], None);
    assert_eq!(b.read("boot"), image);
    assert_eq!(b.read("misc"), vec![0; 32768]);
    assert_eq!(b.state(), json!({"default_group":"a","try_next":null}));
}

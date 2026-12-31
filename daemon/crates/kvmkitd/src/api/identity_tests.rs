use super::*;

#[test]
fn only_nixos_build_id_identifies_the_distribution_build() {
    assert_eq!(
        os_build_ids("VERSION_ID=27.05\nBUILD_ID=\"27.05.20261224.cdaea04\"\nID=nixos"),
        ("27.05.20261224.cdaea04", Some("27.05.20261224.cdaea04"))
    );
    assert_eq!(
        os_build_ids("ID=nixos\nVERSION_ID=\"27.05\""),
        ("27.05", None)
    );
    assert_eq!(os_build_ids("ID=other\nBUILD_ID=123"), ("123", None));
    assert_eq!(os_build_ids(""), (env!("CARGO_PKG_VERSION"), None));
}

#[test]
fn status_uses_the_configured_boot_markers_and_preserves_legacy_snapshots() {
    let dir = tempfile::tempdir().unwrap();
    let read = || read_os_status_blocking(dir.path(), true, None);
    let mock = read();
    assert_eq!(
        mock.kvmkit_version.as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(mock.image_id, None);
    assert_eq!(mock.dm_verity, "mock");

    let root = "a1".repeat(32);
    let image = "b2".repeat(32);
    let fingerprint = dir.path().join("boot-fingerprint");
    std::fs::write(&fingerprint, &image).unwrap();
    assert_eq!(read().image_id, None);
    std::fs::write(dir.path().join("verity-roothash"), &root).unwrap();
    std::fs::write(&fingerprint, format!("{image}\n")).unwrap();
    let mut wire = serde_json::to_value(read()).unwrap();
    assert_eq!(wire["image_id"], image);
    for field in ["kvmkit_version", "image_id", "nixos_build_id"] {
        wire.as_object_mut().unwrap().remove(field);
    }
    let old: OsStatus = serde_json::from_value(wire).unwrap();
    assert_eq!(old.kvmkit_version, None);
    assert_eq!(old.build_id, mock.build_id);

    for invalid in [
        root,
        "a".repeat(63),
        "z".repeat(64),
        format!("{image}\nextra"),
    ] {
        std::fs::write(&fingerprint, invalid).unwrap();
        assert_eq!(read().image_id, None);
    }
}

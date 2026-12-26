use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
};

use kvmkit_core::{
    auth_schema::{ApiTokenRecord, ZeroizingString},
    config::AuthConfig,
};
use serde::{Deserialize, Deserializer, Serialize};
use zeroize::Zeroizing;

use super::{AuthError, Credentials, Token, crypto};

fn invalid(reason: &str) -> AuthError {
    AuthError::ConfigInvalid(reason.into())
}

// AuthFile's serde defaults erase field presence. Preserve it until the two
// sources have been merged, including explicit null and empty token lists.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fields {
    #[serde(default = "version")]
    version: u32,
    #[serde(default, deserialize_with = "present")]
    password_hash: Option<Option<ZeroizingString>>,
    #[serde(default, deserialize_with = "present")]
    totp_secret_base32: Option<Option<ZeroizingString>>,
    #[serde(default, deserialize_with = "present")]
    tokens: Option<Vec<ApiTokenRecord>>,
}

fn version() -> u32 {
    1
}

fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[cfg(unix)]
fn credential_gid() -> io::Result<libc::gid_t> {
    let mut group = std::mem::MaybeUninit::<libc::group>::uninit();
    let mut found = std::ptr::null_mut();
    let mut buf = vec![0; 16384];
    // SAFETY: all pointers refer to live, writable storage for the duration of
    // the lookup. Only a successful, non-null result initializes group.
    unsafe {
        let rc = libc::getgrnam_r(
            c"kvmkit".as_ptr(),
            group.as_mut_ptr(),
            buf.as_mut_ptr(),
            buf.len(),
            &mut found,
        );
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc));
        }
        Ok(if found.is_null() {
            libc::getegid()
        } else {
            group.assume_init().gr_gid
        })
    }
}

#[cfg(unix)]
fn valid_owner(uid: u32, gid: u32, mode: u32, expected_gid: u32) -> bool {
    uid == 0 && gid == expected_gid && matches!(mode & 0o7777, 0o640 | 0o440)
}

fn open_regular(path: &Path, enforce: bool) -> io::Result<Option<File>> {
    let meta = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    if !meta.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.read(true).open(path)?;
    let opened = file.metadata()?;
    if !opened.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(unix)]
    if enforce {
        use std::os::unix::fs::MetadataExt;
        if !valid_owner(opened.uid(), opened.gid(), opened.mode(), credential_gid()?) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(Some(file))
}

fn read_fields(path: &Path, enforce: bool) -> Result<Option<Fields>, AuthError> {
    let err = |_| invalid("cannot read credential file or invalid permissions");
    let Some(mut file) = open_regular(path, enforce).map_err(err)? else {
        return Ok(None);
    };
    let mut bytes = Zeroizing::new(Vec::new());
    file.read_to_end(&mut bytes).map_err(err)?;
    // Serde also accepts positional arrays for structs. An empty array must
    // never mean "inherit every credential" in an authoritative file.
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return Err(invalid("expected credential object"));
    }
    let fields: Fields =
        serde_json::from_slice(&bytes).map_err(|_| invalid("invalid credential JSON"))?;
    if fields.version != 1 {
        return Err(invalid("unsupported credential version"));
    }
    Ok(Some(fields))
}

pub(super) fn load(
    cfg: &AuthConfig,
    mock_hash: Option<&ZeroizingString>,
    root_cancel: &tokio_util::sync::CancellationToken,
) -> Result<Credentials, AuthError> {
    let declarative = match &cfg.declarative_path {
        Some(path) => read_fields(path, cfg.enforce_file_permissions)?
            .ok_or_else(|| invalid("missing declarative credentials"))?,
        None => Fields::default(),
    };
    // The explicit development password stands in for mutable credentials.
    // A configured declarative file remains mandatory and authoritative.
    let mutable = if let Some(hash) = mock_hash {
        Fields {
            password_hash: Some(Some(hash.clone())),
            ..Default::default()
        }
    } else if cfg.declarative_only {
        Fields::default()
    } else {
        read_fields(&cfg.auth_file, cfg.enforce_file_permissions)?.unwrap_or_default()
    };

    let mut creds = Credentials::default();
    if let Some(hash) = declarative
        .password_hash
        .or(mutable.password_hash)
        .flatten()
    {
        creds.password = Some(
            crypto::Password::parse(hash.as_str())
                .ok_or_else(|| invalid("invalid password hash"))?,
        );
    }
    if let Some(seed) = declarative
        .totp_secret_base32
        .or(mutable.totp_secret_base32)
        .flatten()
    {
        creds.seed =
            Some(crypto::decode_seed(seed.as_str()).ok_or_else(|| invalid("invalid TOTP seed"))?);
    }
    for entry in declarative.tokens.or(mutable.tokens).unwrap_or_default() {
        let mut digest = [0; 32];
        if entry.id.len() != 16
            || !entry
                .id
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            || hex::decode_to_slice(&entry.secret_sha256_hex, &mut digest).is_err()
            || entry
                .secret_sha256_hex
                .bytes()
                .any(|b| b.is_ascii_uppercase())
        {
            return Err(invalid("invalid token record"));
        }
        let token = Token {
            digest,
            scope: entry.scope,
            expires: entry.expires_unix,
            cancel: root_cancel.child_token(),
        };
        if creds.tokens.insert(entry.id, token).is_some() {
            return Err(invalid("duplicate token ID"));
        }
    }
    Ok(creds)
}

#[derive(Serialize, Deserialize)]
struct ReplayState {
    last_accepted_step: u64,
}

pub(super) fn read_step(path: &Path) -> Result<Option<u64>, AuthError> {
    let Some(file) = open_regular(path, false).map_err(|_| invalid("cannot read TOTP state"))?
    else {
        return Ok(None);
    };
    let state: ReplayState =
        serde_json::from_reader(file).map_err(|_| invalid("invalid TOTP state"))?;
    Ok(Some(state.last_accepted_step))
}

pub(super) fn persist_step(path: &Path, step: u64) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut mkdir = fs::DirBuilder::new();
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        mkdir.mode(0o700);
        options.mode(0o600);
    }
    mkdir.recursive(true).create(dir)?;
    let tmp = dir.join(format!(".totp-{:016x}.tmp", rand::random::<u64>()));
    let mut file = options.write(true).create_new(true).open(&tmp)?;
    let result = (|| {
        serde_json::to_writer(
            &mut file,
            &ReplayState {
                last_accepted_step: step,
            },
        )?;
        file.flush()?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        File::open(dir)?.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[cfg(all(test, unix))]
#[test]
fn only_root_and_the_service_group_with_exact_modes_are_authorized() {
    for mode in 0..=0o7777 {
        assert_eq!(
            valid_owner(0, 42, 0o100000 | mode, 42),
            matches!(mode, 0o640 | 0o440)
        );
    }
    assert!(!valid_owner(1, 42, 0o640, 42));
    assert!(!valid_owner(0, 43, 0o440, 42));
}

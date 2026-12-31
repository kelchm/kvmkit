//! Flat, read-only image library. Uploads stage in the same directory as
//! their destination and only serialize with attachment during publication.
use std::{
    ffi::CString,
    fs::{self, File, OpenOptions},
    io,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::Arc,
};

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use kvmkit_core::{
    config::MediaConfig,
    protocol::{MediaImageInfo, MediaStatus},
    traits::HardwareError,
};
use tokio::{io::AsyncWriteExt, sync::Mutex};
use tokio_util::sync::CancellationToken;

use crate::hid::HidEngine;

type Result<T> = std::result::Result<T, HardwareError>;

pub struct MediaManager {
    cfg: MediaConfig,
    hid: Arc<HidEngine>,
    attached: Arc<Mutex<Option<String>>>,
    upload: Mutex<()>,
}

fn io_error(error: io::Error) -> HardwareError {
    HardwareError::Io(error.to_string())
}

fn valid_name(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    (1..=128).contains(&stem.len())
        && stem.as_bytes()[0].is_ascii_alphanumeric()
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && !name.contains("..")
        && (ext.eq_ignore_ascii_case("iso") || ext.eq_ignore_ascii_case("img"))
}

fn invalid_file() -> HardwareError {
    HardwareError::InvalidArgument("invalid media file".into())
}

fn regular(path: &Path) -> Result<Option<(File, fs::Metadata)>> {
    // Reject special files before opening them. A concurrent substitution
    // must not allow a symlink to be followed or a FIFO to block.
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => (),
        Ok(_) => return Err(invalid_file()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(e)),
    }
    // Hold the file open while comparing identities. exFAT assigns a new
    // inode number when it reloads an evicted directory entry.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(io_error)?;
    let opened = file.metadata().map_err(io_error)?;
    let current = path.symlink_metadata().map_err(io_error)?;
    if !opened.is_file() || (opened.dev(), opened.ino()) != (current.dev(), current.ino()) {
        return Err(invalid_file());
    }
    Ok(Some((file, opened)))
}

fn free_bytes(directory: &Path) -> Result<u64> {
    let path = CString::new(directory.as_os_str().as_bytes()).map_err(|_| invalid_file())?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: path lives through the call and stat points to writable storage.
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(io_error(io::Error::last_os_error()));
    }
    // SAFETY: successful statvfs initialized the structure.
    let stat = unsafe { stat.assume_init() };
    Ok((u128::from(stat.f_bavail) * u128::from(stat.f_frsize)).min(u128::from(u64::MAX)) as u64)
}

struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        // Synchronous cleanup also runs when a streaming request is dropped.
        let _ = fs::remove_file(&self.0);
    }
}

fn check_detached(attached: &Option<String>, name: &str) -> Result<()> {
    if attached
        .as_deref()
        .is_some_and(|active| active.eq_ignore_ascii_case(name))
    {
        return Err(HardwareError::Conflict("image is attached".into()));
    }
    Ok(())
}

impl MediaManager {
    pub fn new(cfg: MediaConfig, hid: Arc<HidEngine>) -> Self {
        let manager = Self {
            cfg,
            hid,
            attached: Arc::default(),
            upload: Mutex::new(()),
        };
        // Only sweep at startup, before this manager can own a live upload.
        if let Ok(dir) = manager.directory()
            && let Ok(entries) = fs::read_dir(dir)
        {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name.as_bytes().starts_with(b".upload-")
                    && name.as_bytes().ends_with(b".tmp")
                    && entry.file_type().is_ok_and(|kind| kind.is_file())
                {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        manager
    }

    fn directory(&self) -> Result<&Path> {
        if !self.cfg.enabled {
            return Err(HardwareError::Unsupported("virtual media disabled".into()));
        }
        let dir = &self.cfg.directory;
        if !dir.symlink_metadata().map_err(io_error)?.is_dir() {
            return Err(invalid_file());
        }
        Ok(dir)
    }

    fn path(&self, name: &str) -> Result<PathBuf> {
        if !valid_name(name) {
            return Err(invalid_file());
        }
        Ok(self.directory()?.join(name))
    }

    pub async fn upload_bytes<S, E>(&self, name: &str, stream: S) -> Result<MediaImageInfo>
    where
        S: Stream<Item = std::result::Result<Bytes, E>> + Unpin,
        E: std::fmt::Display,
    {
        self.upload_bytes_with_cancel(name, stream, CancellationToken::new())
            .await
    }

    pub async fn upload_bytes_with_cancel<S, E>(
        &self,
        name: &str,
        stream: S,
        cancel: CancellationToken,
    ) -> Result<MediaImageInfo>
    where
        S: Stream<Item = std::result::Result<Bytes, E>> + Unpin,
        E: std::fmt::Display,
    {
        // Dropping the transfer also drops its staging guard and upload lock,
        // including during a disk write or while waiting for publication.
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(HardwareError::Conflict("principal revoked".into())),
            result = self.transfer(name, stream, &cancel) => result,
        }
    }

    async fn transfer<S, E>(
        &self,
        name: &str,
        mut stream: S,
        cancel: &CancellationToken,
    ) -> Result<MediaImageInfo>
    where
        S: Stream<Item = std::result::Result<Bytes, E>> + Unpin,
        E: std::fmt::Display,
    {
        let _transfer = self
            .upload
            .try_lock()
            .map_err(|_| HardwareError::Conflict("upload in progress".into()))?;
        let target = self.path(name)?;
        let initial = {
            let attached = self.attached.lock().await;
            check_detached(&attached, name)?;
            regular(&target)?
        };
        let dir = &self.cfg.directory;
        let no_space = || HardwareError::Io("insufficient media space".into());
        let budget = free_bytes(dir)?
            .checked_sub(self.cfg.min_free_bytes)
            .ok_or_else(no_space)?;
        let tmp = dir.join(format!(".upload-{:032x}.tmp", rand::random::<u128>()));
        // Establish the guard immediately after exclusive creation, with no await
        // between them. A failed create never grants permission to unlink.
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)
            .map_err(io_error)?;
        let staging = Staging(tmp);
        let mut file = tokio::fs::File::from_std(file);
        let mut written = 0u64;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| HardwareError::Io("upload stream interrupted".into()))?;
            let size = chunk.len() as u64;
            let too_large = || HardwareError::InvalidArgument("image exceeds upload limit".into());
            written = written.checked_add(size).ok_or_else(too_large)?;
            if written > self.cfg.max_upload_bytes {
                return Err(too_large());
            }
            // The initial budget accounts for the entire stream. Current
            // availability already excludes blocks allocated to earlier chunks.
            if written > budget
                || free_bytes(dir)?
                    .checked_sub(size)
                    .is_none_or(|left| left < self.cfg.min_free_bytes)
            {
                return Err(no_space());
            }
            file.write_all(&chunk).await.map_err(io_error)?;
        }
        if written == 0 {
            return Err(HardwareError::InvalidArgument("empty media image".into()));
        }
        file.flush().await.map_err(io_error)?;
        file.sync_all().await.map_err(io_error)?;
        let original = file.metadata().await.map_err(io_error)?;
        let attached = self.attached.lock().await;
        check_detached(&attached, name)?;
        self.directory()?;
        let identity = |(_, meta): &(File, fs::Metadata)| (meta.dev(), meta.ino());
        if regular(&target)?.as_ref().map(identity) != initial.as_ref().map(identity) {
            return Err(HardwareError::Conflict(
                "image was deleted or replaced during upload".into(),
            ));
        }
        let (_, staged) = regular(&staging.0)?.ok_or_else(invalid_file)?;
        if (staged.dev(), staged.ino()) != (original.dev(), original.ino()) {
            return Err(invalid_file());
        }
        if free_bytes(dir)? < self.cfg.min_free_bytes {
            return Err(no_space());
        }
        if cancel.is_cancelled() {
            return Err(HardwareError::Conflict("principal revoked".into()));
        }
        fs::rename(&staging.0, &target).map_err(io_error)?;
        // Let exFAT reclaim the replaced image before syncing the directory.
        drop(initial);
        File::open(dir)
            .and_then(|file| file.sync_all())
            .map_err(io_error)?;
        Ok(MediaImageInfo {
            name: name.to_owned(),
            size_bytes: written,
            attached: false,
            read_only: true,
        })
    }

    pub async fn list_status(&self) -> MediaStatus {
        let attached_image = self.attached.lock().await.clone();
        let mut images = Vec::new();
        let mut free = 0;
        if let Ok(dir) = self.directory() {
            free = free_bytes(dir).unwrap_or(0);
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let Ok(name) = entry.file_name().into_string() else {
                        continue;
                    };
                    if valid_name(&name)
                        && let Ok(Some((_file, meta))) = regular(&entry.path())
                    {
                        // exFAT accepts a different spelling of the same name.
                        // Do not conflate distinct case-sensitive files on ext4.
                        let attached = attached_image.as_ref().is_some_and(|active| {
                            active == &name
                                || (active.eq_ignore_ascii_case(&name)
                                    && dir.join(active).symlink_metadata().is_ok_and(|other| {
                                        (other.dev(), other.ino()) == (meta.dev(), meta.ino())
                                    }))
                        });
                        images.push(MediaImageInfo {
                            attached,
                            name,
                            size_bytes: meta.len(),
                            read_only: true,
                        });
                    }
                }
            }
        }
        images.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        MediaStatus {
            enabled: self.cfg.enabled,
            attached_image,
            read_only: true,
            usb_class: self.hid.usb_class(),
            free_bytes: free,
            min_free_bytes: self.cfg.min_free_bytes,
            upload_in_progress: self.upload.try_lock().is_err(),
            images,
        }
    }

    pub async fn attach(&self, name: &str) -> Result<MediaStatus> {
        let mut attached = self.attached.clone().lock_owned().await;
        if attached.is_some() {
            return Err(HardwareError::Conflict(
                "detach current image before attaching another".into(),
            ));
        }
        let path = self.path(name)?;
        regular(&path)?.ok_or_else(invalid_file)?;
        let hid = self.hid.clone();
        let name = name.to_owned();
        // Keep the lock and commit the result even if the HTTP client leaves
        // during unbind, before the image could otherwise be overwritten.
        tokio::spawn(async move {
            let (result, storage_detached) = hid.attach_media_image_checked(&path).await;
            if result.is_ok() || !storage_detached {
                *attached = Some(name);
            }
            result
        })
        .await
        .map_err(|_| HardwareError::Io("attach interrupted".into()))??;
        Ok(self.list_status().await)
    }

    pub async fn detach(&self) -> Result<MediaStatus> {
        if !self.cfg.enabled {
            return Err(HardwareError::Unsupported("virtual media disabled".into()));
        }
        let mut attached = self.attached.clone().lock_owned().await;
        let hid = self.hid.clone();
        tokio::spawn(async move {
            let (result, storage_detached) = hid.detach_media_image_checked().await;
            if result.is_ok() || storage_detached {
                *attached = None;
            }
            result
        })
        .await
        .map_err(|_| HardwareError::Io("detach interrupted".into()))??;
        Ok(self.list_status().await)
    }

    /// Re-enumerate the USB gadget while keeping media attachment state synchronized.
    ///
    /// Clears the tracked attachment only when `HidEngine` confirms storage rollback
    /// occurred; a post-rebind HID neutral-write failure leaves the attached image tracked.
    pub async fn reconnect_usb(&self) -> Result<()> {
        let mut attached = self.attached.clone().lock_owned().await;
        let hid = self.hid.clone();
        tokio::spawn(async move {
            let (result, storage_detached) = hid.reconnect_usb_checked().await;
            if storage_detached {
                *attached = None;
            }
            result
        })
        .await
        .map_err(|_| HardwareError::Io("USB reconnect interrupted".into()))?
    }

    pub async fn delete(&self, name: &str) -> Result<MediaStatus> {
        let path = self.path(name)?;
        {
            let attached = self.attached.lock().await;
            check_detached(&attached, name)?;
            regular(&path)?.ok_or_else(invalid_file)?;
            fs::remove_file(path).map_err(io_error)?;
        }
        Ok(self.list_status().await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hid::mock::{MockGadgetManager, MockHidSink};
    use futures_util::stream;
    use kvmkit_core::traits::SystemClock;
    use std::os::unix::fs::symlink;

    fn setup() -> (tempfile::TempDir, MediaManager, Arc<MockGadgetManager>) {
        let temp = tempfile::tempdir().unwrap();
        let cfg = MediaConfig {
            directory: temp.path().into(),
            min_free_bytes: 0,
            max_upload_bytes: 8,
            enabled: true,
        };
        let gadget = Arc::new(MockGadgetManager::new());
        let hid = Arc::new(HidEngine::new(
            Arc::new(MockHidSink::new()),
            gadget.clone(),
            Arc::new(SystemClock),
        ));
        (temp, MediaManager::new(cfg, hid), gadget)
    }

    fn body() -> impl Stream<Item = std::result::Result<Bytes, &'static str>> + Unpin {
        stream::iter([
            Ok(Bytes::from_static(b"abc")),
            Ok(Bytes::from_static(b"12345")),
        ])
    }

    #[test]
    fn flat_ascii_names_only() {
        for name in [
            "A.iso",
            "0.ISO",
            "Test-1.0_ARM.ImG",
            &format!("{}.iso", "a".repeat(128)),
        ] {
            assert!(valid_name(name), "{name}");
        }
        for name in [
            "",
            "x",
            ".iso",
            ".hidden.img",
            "x..iso",
            "x..x.iso",
            "../abc.iso",
            "a/b.img",
            "a\\b.iso",
            "a.img\n",
            "a.iso.gz",
            "é.img",
            "a.img\0.iso",
            "_a.iso",
            "-a.iso",
            "x .iso",
            "https://example.com/i.img",
            &format!("{}.img", "a".repeat(129)),
        ] {
            assert!(!valid_name(name), "{name}");
        }
    }

    #[tokio::test]
    async fn readonly_upload_attach_detach_delete() {
        let (temp, media, gadget) = setup();
        let image = media.upload_bytes("sample.ISO", body()).await.unwrap();
        assert_eq!(image.size_bytes, 8);
        assert!(image.read_only && !image.attached);
        assert_eq!(
            fs::read(temp.path().join(&image.name)).unwrap(),
            b"abc12345"
        );
        let status = media.attach(&image.name).await.unwrap();
        assert!(status.images[0].attached && status.read_only && status.images[0].read_only);
        assert_eq!(gadget.attached_path(), Some(temp.path().join(&image.name)));
        assert!(matches!(
            media.delete(&image.name).await,
            Err(HardwareError::Conflict(_))
        ));
        assert!(matches!(
            media.upload_bytes(&image.name, body()).await,
            Err(HardwareError::Conflict(_))
        ));
        assert_eq!(media.detach().await.unwrap().attached_image, None);
        assert_eq!(gadget.attached_path(), None);
        assert!(media.delete(&image.name).await.unwrap().images.is_empty());
    }

    #[tokio::test]
    async fn attachment_status_respects_filesystem_case_handling() {
        let (temp, media, _) = setup();
        fs::write(temp.path().join("one.iso"), b"first").unwrap();
        let other = temp.path().join("ONE.ISO");
        if !other.exists() {
            fs::write(&other, b"second").unwrap();
        }
        let status = media.attach("ONE.ISO").await.unwrap();
        assert_eq!(status.images.iter().filter(|i| i.attached).count(), 1);
        if status.images.len() == 2 {
            assert!(
                status
                    .images
                    .iter()
                    .any(|i| i.name == "ONE.ISO" && i.attached)
            );
        }
        assert!(matches!(
            media.delete("one.iso").await,
            Err(HardwareError::Conflict(_))
        ));
    }

    #[tokio::test]
    async fn swap_requires_detach_and_failed_attach_leaves_no_image() {
        let (temp, media, gadget) = setup();
        media.upload_bytes("one.iso", body()).await.unwrap();
        media.upload_bytes("two.iso", body()).await.unwrap();
        media.attach("one.iso").await.unwrap();
        gadget.set_fail_on_attach(true);
        for name in ["one.iso", "two.iso"] {
            assert!(matches!(media.attach(name).await,
                Err(HardwareError::Conflict(message)) if message == "detach current image before attaching another"));
            assert_eq!(
                media.list_status().await.attached_image.as_deref(),
                Some("one.iso")
            );
            assert_eq!(gadget.attached_path(), Some(temp.path().join("one.iso")));
        }
        media.detach().await.unwrap();
        assert!(matches!(
            media.attach("two.iso").await,
            Err(HardwareError::Io(_))
        ));
        assert_eq!(media.list_status().await.attached_image, None);
        assert_eq!(gadget.attached_path(), None);
    }

    #[tokio::test]
    async fn revoked_or_empty_upload_drops_staging_and_preserves_destination() {
        let (temp, media, _) = setup();
        let path = temp.path().join("one.img");
        fs::write(&path, b"old").unwrap();
        let cancel = CancellationToken::new();
        let stream = stream::pending::<std::result::Result<Bytes, &str>>();
        let mut upload =
            std::pin::pin!(media.upload_bytes_with_cancel("one.img", stream, cancel.clone()));
        assert!(futures_util::poll!(upload.as_mut()).is_pending());
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 2);
        cancel.cancel();
        assert!(matches!(
            futures_util::poll!(upload.as_mut()),
            std::task::Poll::Ready(Err(HardwareError::Conflict(_)))
        ));
        assert!(!media.list_status().await.upload_in_progress);
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
        for chunks in [vec![], vec![Ok::<_, &str>(Bytes::new())]] {
            assert!(matches!(
                media.upload_bytes("one.img", stream::iter(chunks)).await,
                Err(HardwareError::InvalidArgument(_))
            ));
            assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
            assert_eq!(fs::read(&path).unwrap(), b"old");
        }
        media.upload_bytes("one.img", body()).await.unwrap();
    }

    #[tokio::test]
    async fn streamed_limits_abort_and_errors_preserve_existing_file() {
        let (temp, mut media, _) = setup();
        let path = temp.path().join("sample.img");
        fs::write(&path, b"old").unwrap();
        media.cfg.max_upload_bytes = 7;
        assert!(media.upload_bytes("sample.img", body()).await.is_err());
        let broken = stream::iter([Ok(Bytes::from_static(b"abc")), Err("failed")]);
        assert!(media.upload_bytes("sample.img", broken).await.is_err());
        media.cfg.min_free_bytes = u64::MAX;
        assert!(media.upload_bytes("sample.img", body()).await.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
        assert!(!media.list_status().await.upload_in_progress);
    }

    #[tokio::test]
    async fn dropped_upload_cleans_staging_and_unlocks() {
        let (temp, media, _) = setup();
        {
            let stream = stream::pending::<std::result::Result<Bytes, &str>>();
            let mut upload = std::pin::pin!(media.upload_bytes("one.img", stream));
            assert!(futures_util::poll!(upload.as_mut()).is_pending());
            let status = media.list_status().await;
            assert!(status.upload_in_progress);
            assert!(status.images.is_empty());
            assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
            assert!(matches!(
                media.upload_bytes("two.iso", body()).await,
                Err(HardwareError::Conflict(_))
            ));
        }
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
        media.upload_bytes("one.img", body()).await.unwrap();
    }

    #[test]
    fn startup_only_sweeps_regular_staging_files_in_enabled_directory() {
        let (temp, media, _) = setup();
        let dir = temp.path();
        let orphan = dir.join(".upload-abcd.tmp");
        let image = dir.join("one.iso");
        let link = dir.join(".upload-link.tmp");
        let folder = dir.join(".upload-dir.tmp");
        fs::write(&orphan, b"partial").unwrap();
        fs::write(&image, b"image").unwrap();
        symlink(&image, &link).unwrap();
        fs::create_dir(&folder).unwrap();
        let mut disabled = media.cfg.clone();
        disabled.enabled = false;
        MediaManager::new(disabled, media.hid.clone());
        assert!(orphan.exists());
        MediaManager::new(media.cfg, media.hid);
        assert!(!orphan.exists());
        assert!(link.is_symlink() && folder.is_dir());
        assert_eq!(fs::read(image).unwrap(), b"image");
    }

    #[tokio::test]
    async fn replacement_pins_the_destination_until_publication() {
        let (temp, media, _) = setup();
        let path = temp.path().canonicalize().unwrap().join("one.img");
        fs::write(&path, b"old").unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let stream = stream::poll_fn(|cx| rx.poll_recv(cx));
        let mut upload = std::pin::pin!(media.upload_bytes("one.img", stream));
        assert!(futures_util::poll!(upload.as_mut()).is_pending());
        // On Linux an open descriptor keeps the exFAT inode resident even
        // if the upload displaces the target from the filesystem caches.
        #[cfg(target_os = "linux")]
        assert!(
            fs::read_dir("/proc/self/fd")
                .unwrap()
                .flatten()
                .filter_map(|entry| fs::read_link(entry.path()).ok())
                .any(|target| target == path)
        );
        assert_eq!(fs::read(&path).unwrap(), b"old");
        tx.send(Ok::<_, &str>(Bytes::from_static(b"new")))
            .await
            .unwrap();
        drop(tx);
        upload.await.unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
    }

    #[tokio::test]
    async fn deletion_or_replacement_during_upload_prevents_publication() {
        for replace in [false, true] {
            let (temp, media, _) = setup();
            let path = temp.path().join("one.img");
            fs::write(&path, b"old").unwrap();
            let (tx, mut rx) = tokio::sync::mpsc::channel(1);
            let stream = stream::poll_fn(|cx| rx.poll_recv(cx));
            let mut upload = std::pin::pin!(media.upload_bytes("one.img", stream));
            assert!(futures_util::poll!(upload.as_mut()).is_pending());
            if replace {
                let other = temp.path().join("other.img");
                fs::write(&other, b"replacement").unwrap();
                fs::rename(other, &path).unwrap();
            } else {
                media.delete("one.img").await.unwrap();
            }
            tx.send(Ok::<_, &str>(Bytes::from_static(b"new")))
                .await
                .unwrap();
            drop(tx);
            assert!(matches!(upload.await, Err(HardwareError::Conflict(msg))
                if msg == "image was deleted or replaced during upload"));
            assert_eq!(
                fs::read_dir(temp.path()).unwrap().count(),
                usize::from(replace)
            );
            if replace {
                assert_eq!(fs::read(path).unwrap(), b"replacement");
            } else {
                assert!(!path.exists());
            }
        }
    }

    #[tokio::test]
    async fn attachment_during_upload_blocks_publication() {
        let (temp, media, _) = setup();
        let path = temp.path().join("one.img");
        fs::write(&path, b"old").unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let stream = stream::poll_fn(|cx| rx.poll_recv(cx));
        let mut upload = std::pin::pin!(media.upload_bytes("one.img", stream));
        assert!(futures_util::poll!(upload.as_mut()).is_pending());
        media.attach("one.img").await.unwrap();
        tx.send(Ok::<_, &str>(Bytes::from_static(b"new")))
            .await
            .unwrap();
        drop(tx);
        assert!(matches!(upload.await, Err(HardwareError::Conflict(_))));
        assert_eq!(fs::read(path).unwrap(), b"old");
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn symlinks_and_directories_are_never_images() {
        let (temp, mut media, gadget) = setup();
        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("outside.img");
        fs::write(&outside_file, b"untouched").unwrap();
        symlink(&outside_file, temp.path().join("link.img")).unwrap();
        symlink("missing", temp.path().join("broken.img")).unwrap();
        fs::create_dir(temp.path().join("dir.iso")).unwrap();
        for name in ["link.img", "broken.img", "dir.iso"] {
            assert!(media.attach(name).await.is_err());
            assert!(media.upload_bytes(name, body()).await.is_err());
            assert!(media.delete(name).await.is_err());
            assert!(temp.path().join(name).symlink_metadata().is_ok());
        }
        assert!(media.list_status().await.images.is_empty());
        media.cfg.directory = temp.path().join("redirect");
        symlink(outside.path(), &media.cfg.directory).unwrap();
        assert!(media.upload_bytes("outside.img", body()).await.is_err());
        assert!(media.attach("outside.img").await.is_err());
        assert!(media.delete("outside.img").await.is_err());
        assert_eq!(fs::read(outside_file).unwrap(), b"untouched");
        assert!(gadget.attached_path().is_none());
    }

    #[tokio::test]
    async fn failed_attach_and_disabled_media() {
        let (_temp, mut media, gadget) = setup();
        media.upload_bytes("sample.iso", body()).await.unwrap();
        gadget.set_fail_on_attach(true);
        assert!(media.attach("sample.iso").await.is_err());
        assert_eq!(media.list_status().await.attached_image, None);
        media.cfg.enabled = false;
        assert!(!media.list_status().await.enabled);
        assert!(media.list_status().await.images.is_empty());
        assert!(media.attach("sample.iso").await.is_err());
        assert!(media.delete("sample.iso").await.is_err());
        assert!(media.upload_bytes("sample.iso", body()).await.is_err());
    }

    #[tokio::test]
    async fn failed_reconnect_rollback_clears_attached_media_state() {
        let (_temp, media, gadget) = setup();
        media.upload_bytes("one.iso", body()).await.unwrap();
        media.upload_bytes("two.iso", body()).await.unwrap();
        media.attach("one.iso").await.unwrap();
        assert_eq!(
            media.list_status().await.attached_image.as_deref(),
            Some("one.iso")
        );

        // Successful reconnect preserves attached media.
        media.reconnect_usb().await.unwrap();
        assert_eq!(
            media.list_status().await.attached_image.as_deref(),
            Some("one.iso")
        );

        // Failed reconnect rolls back storage; MediaManager must clear tracked state
        // so subsequent attach/delete are not permanently blocked.
        gadget.set_fail_on_reconnect(true);
        assert!(media.reconnect_usb().await.is_err());
        assert_eq!(media.list_status().await.attached_image, None);
        assert!(gadget.attached_path().is_none());

        gadget.set_fail_on_reconnect(false);
        let st = media.attach("two.iso").await.unwrap();
        assert_eq!(st.attached_image.as_deref(), Some("two.iso"));
        media.delete("one.iso").await.unwrap();
    }

    #[tokio::test]
    async fn stalled_hid_neutral_during_reconnect_preserves_attached_media() {
        let temp = tempfile::tempdir().unwrap();
        let cfg = MediaConfig {
            directory: temp.path().into(),
            min_free_bytes: 0,
            max_upload_bytes: 8,
            enabled: true,
        };
        let sink = Arc::new(MockHidSink::new());
        let gadget = Arc::new(MockGadgetManager::new());
        let hid = Arc::new(HidEngine::new(
            sink.clone(),
            gadget.clone(),
            Arc::new(SystemClock),
        ));
        let media = MediaManager::new(cfg, hid);

        media.upload_bytes("one.iso", body()).await.unwrap();
        media.attach("one.iso").await.unwrap();

        // Simulate host not polling HID after successful USB re-enumeration.
        sink.set_stalled(true);
        let err = media.reconnect_usb().await.unwrap_err();
        assert!(matches!(err, HardwareError::HidTimeout));
        // Storage is still attached in the gadget; MediaManager must preserve tracking
        // and continue blocking deletion or replacement of the mounted image.
        assert_eq!(
            media.list_status().await.attached_image.as_deref(),
            Some("one.iso")
        );
        assert_eq!(gadget.attached_path(), Some(temp.path().join("one.iso")));
        assert!(matches!(
            media.delete("one.iso").await,
            Err(HardwareError::Conflict(_))
        ));
    }
}

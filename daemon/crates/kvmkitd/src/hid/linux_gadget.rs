//! The root service owns descriptors, HID functions and the locked read-only
//! LUN. Only UDC, the storage link and the backing file are delegated.
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{OpenOptionsExt, symlink},
    },
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use kvmkit_core::{
    config::HardwareConfig,
    traits::{GadgetManager, HardwareError},
};

use super::Result;

#[derive(Clone)]
pub struct LinuxGadgetManager {
    root: PathBuf,
    has_usb_reconnect: bool,
    udc: Arc<Mutex<Option<String>>>,
}

enum Change {
    Attach(PathBuf),
    Detach,
    Reconnect,
}

fn set(path: &Path, value: &str) -> io::Result<()> {
    OpenOptions::new()
        .write(true)
        .truncate(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?
        .write_all(value.as_bytes())
}

impl LinuxGadgetManager {
    pub fn new(cfg: &HardwareConfig) -> Self {
        // Check delegation once, before any transition can temporarily unbind UDC.
        // Open without creating, truncating or writing the attribute.
        let configured = cfg.udc_name.as_deref().unwrap_or_default().trim();
        let has_usb_reconnect = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(cfg.gadget_root.join("UDC"))
            .and_then(io::read_to_string)
            .is_ok_and(|current| !current.trim().is_empty() || !configured.is_empty());
        Self {
            has_usb_reconnect,
            root: cfg.gadget_root.clone(),
            udc: Arc::new(Mutex::new(cfg.udc_name.clone())),
        }
    }

    fn apply(&self, change: Change) -> io::Result<()> {
        let udc = self.root.join("UDC");
        let function = self.root.join("functions/mass_storage.0");
        let backing = function.join("lun.0/file");
        let link = self.root.join("configs/c.1/mass_storage.0");
        let mut saved = self.udc.lock().unwrap();
        let current = fs::read_to_string(&udc)?;
        if !current.trim().is_empty() {
            *saved = Some(current.trim().into());
        }
        let name = saved
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| io::Error::other("no USB controller configured"))?;

        // Pin the inode for the kernel's second open from configfs. Never let
        // a rename or symlink swap redirect it after regular-file validation.
        let image = if let Change::Attach(path) = &change {
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path)?;
            if !file.metadata()?.is_file() {
                return Err(io::Error::other("invalid media file"));
            }
            Some(file)
        } else {
            None
        };

        let pure_hid = || {
            let unlink = match fs::remove_file(&link) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            };
            // Clear the backing even if unlink failed.
            unlink.and(set(&backing, "\n"))
        };

        if !current.trim().is_empty() {
            set(&udc, "\n")?;
        }
        let result = (|| {
            if !matches!(change, Change::Reconnect) {
                pure_hid()?;
            }
            if let Some(file) = image {
                set(&backing, &format!("/proc/self/fd/{}\n", file.as_raw_fd()))?;
                symlink(&function, &link)?;
            }
            set(&udc, name)
        })();
        if let Err(error) = result {
            // Never rebind storage on rollback. Only ENOENT proves the
            // link is absent, including when its target is dangling.
            let cleanup = pure_hid();
            let rebind = match fs::symlink_metadata(&link) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => set(&udc, name),
                _ => Err(io::Error::other("cannot confirm storage unlink")),
            };
            cleanup
                .and(rebind)
                .map_err(|_| io::Error::other("USB gadget rollback failed"))?;
            return Err(error);
        }
        Ok(())
    }

    async fn change(&self, action: Change) -> Result<()> {
        let manager = self.clone();
        tokio::task::spawn_blocking(move || manager.apply(action))
            .await
            .map_err(|_| HardwareError::Io("USB worker interrupted".into()))?
            .map_err(|e| HardwareError::Io(e.to_string()))
    }
}

#[async_trait]
impl GadgetManager for LinuxGadgetManager {
    async fn attach_readonly_image(&self, path: &Path) -> Result<()> {
        self.change(Change::Attach(path.into())).await
    }
    async fn detach_image(&self) -> Result<()> {
        self.change(Change::Detach).await
    }
    fn has_usb_reconnect(&self) -> bool {
        self.has_usb_reconnect
    }
    async fn soft_reconnect(&self) -> Result<()> {
        self.change(Change::Reconnect).await
    }
    fn usb_class(&self) -> String {
        "00/00/00".into()
    }
    fn storage_attached(&self) -> bool {
        // Fail closed: only ENOENT proves configs/c.1/mass_storage.0 is absent.
        !matches!(
            fs::symlink_metadata(self.root.join("configs/c.1/mass_storage.0")),
            Err(e) if e.kind() == io::ErrorKind::NotFound
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_needs_delegated_udc_and_a_controller_name() {
        let temp = tempfile::tempdir().unwrap();
        let udc = temp.path().join("UDC");
        let mut cfg = HardwareConfig {
            gadget_root: temp.path().into(),
            udc_name: Some("controller".into()),
            ..Default::default()
        };
        assert!(!LinuxGadgetManager::new(&cfg).has_usb_reconnect());
        assert!(!udc.exists());
        fs::write(&udc, "\n").unwrap();
        assert!(LinuxGadgetManager::new(&cfg).has_usb_reconnect());
        assert_eq!(fs::read_to_string(&udc).unwrap(), "\n");
        cfg.udc_name = None;
        assert!(!LinuxGadgetManager::new(&cfg).has_usb_reconnect());
        fs::write(&udc, "controller\n").unwrap();
        assert!(LinuxGadgetManager::new(&cfg).has_usb_reconnect());
        assert_eq!(fs::read_to_string(&udc).unwrap(), "controller\n");
    }

    #[test]
    fn rollback_clears_backing_but_never_rebinds_with_storage_link_present() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let backing = root.join("functions/mass_storage.0/lun.0/file");
        let link = root.join("configs/c.1/mass_storage.0");
        let udc = root.join("UDC");
        fs::create_dir_all(backing.parent().unwrap()).unwrap();
        fs::write(&backing, "old").unwrap();
        fs::write(&udc, "controller").unwrap();
        // A directory makes unlink fail even as root.
        fs::create_dir_all(&link).unwrap();
        let manager = LinuxGadgetManager::new(&HardwareConfig {
            gadget_root: root.into(),
            ..Default::default()
        });
        assert!(manager.apply(Change::Detach).is_err());
        assert_eq!(fs::read_to_string(&backing).unwrap(), "\n");
        assert_eq!(fs::read_to_string(&udc).unwrap(), "\n");
        fs::remove_dir(&link).unwrap();
        symlink("missing", &link).unwrap();
        fs::remove_file(&backing).unwrap();
        assert!(manager.apply(Change::Detach).is_err());
        assert!(link.symlink_metadata().is_err());
        assert_eq!(fs::read_to_string(&udc).unwrap(), "controller");
    }

    #[tokio::test]
    async fn delegated_nodes_only_and_pinned_backing_file() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let lun = root.join("functions/mass_storage.0/lun.0");
        let link = root.join("configs/c.1/mass_storage.0");
        fs::create_dir_all(&lun).unwrap();
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        fs::write(root.join("UDC"), "controller\n").unwrap();
        fs::write(lun.join("ro"), "1").unwrap();
        fs::write(lun.join("file"), "").unwrap();
        let manager = LinuxGadgetManager::new(&HardwareConfig {
            gadget_root: root.into(),
            ..Default::default()
        });
        let path = root.join("test.iso");
        fs::write(&path, "data").unwrap();
        let bad = root.join("link.iso");
        symlink(&path, &bad).unwrap();
        assert!(manager.attach_readonly_image(&bad).await.is_err());
        assert!(!link.is_symlink());
        manager.attach_readonly_image(&path).await.unwrap();
        assert!(manager.storage_attached());
        assert_eq!(
            fs::read_link(&link).unwrap(),
            root.join("functions/mass_storage.0")
        );
        assert!(
            fs::read_to_string(lun.join("file"))
                .unwrap()
                .starts_with("/proc/self/fd/")
        );
        manager.soft_reconnect().await.unwrap();
        assert!(link.is_symlink());
        assert!(manager.storage_attached());
        // Pre-rollback failure (unreadable UDC) leaves storage linked and storage_attached() true.
        fs::remove_file(root.join("UDC")).unwrap();
        assert!(manager.soft_reconnect().await.is_err());
        assert!(manager.storage_attached());
        fs::write(root.join("UDC"), "controller\n").unwrap();
        manager.detach_image().await.unwrap();
        assert!(!link.is_symlink());
        assert!(!manager.storage_attached());
        assert_eq!(fs::read_to_string(lun.join("file")).unwrap(), "\n");
        assert_eq!(fs::read_to_string(lun.join("ro")).unwrap(), "1");
        assert_eq!(fs::read_to_string(root.join("UDC")).unwrap(), "controller");
        // An unavailable link directory fails after setting the backing file.
        fs::remove_dir(link.parent().unwrap()).unwrap();
        assert!(manager.attach_readonly_image(&path).await.is_err());
        assert_eq!(fs::read_to_string(lun.join("file")).unwrap(), "\n");
        assert_eq!(fs::read_to_string(root.join("UDC")).unwrap(), "controller");
    }
}

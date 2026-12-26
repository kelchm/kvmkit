use std::net::SocketAddr;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Top-level runtime configuration for `kvmkitd`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DaemonConfig {
    /// Human-readable appliance name shown in the console header.
    pub appliance_name: String,
    /// Board identifier (for example `gl-rm1pe` or `mock`).
    pub board_id: String,
    /// Primary HTTPS (or loopback-only HTTP in `--insecure-http` mode) bind address.
    pub listen_addr: SocketAddr,
    /// Allow plain HTTP without TLS; strictly restricted to loopback bind addresses.
    pub insecure_http: bool,
    /// Optional separate bind address for unauthenticated read-only Prometheus `/metrics`.
    pub metrics_listen_addr: Option<SocketAddr>,
    /// Single UDP port used by `str0m` ICE-lite WebRTC (0 picks an ephemeral port in tests).
    pub webrtc_udp_port: u16,
    /// Run with mock capture, HID, gadget, and switch backends for development/CI.
    pub mock_mode: bool,
    /// Authentication and credential paths.
    pub auth: AuthConfig,
    /// TLS certificate and key settings.
    pub tls: TlsConfig,
    /// Downstream KVM switch configuration.
    pub switch: SwitchConfig,
    /// Read-only virtual media configuration.
    pub media: MediaConfig,
    /// Local control Unix socket path (used with systemd socket activation or mock dev).
    pub ipc_socket_path: Option<PathBuf>,
    /// Optional explicit directory containing read-only OS slot markers (`/run/kvmkit-boot`).
    pub boot_state_dir: PathBuf,
    /// Directory for daemon-owned mutable runtime state (`/persist/kvmkit/state`).
    pub state_dir: PathBuf,
    /// Linux hardware device paths.
    pub hardware: HardwareConfig,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            appliance_name: "kvmkit".to_string(),
            board_id: "generic".to_string(),
            listen_addr: "0.0.0.0:443".parse().expect("valid default socket addr"),
            insecure_http: false,
            metrics_listen_addr: Some(
                "127.0.0.1:9100"
                    .parse()
                    .expect("valid default metrics addr"),
            ),
            webrtc_udp_port: 3443,
            mock_mode: false,
            auth: AuthConfig::default(),
            tls: TlsConfig::default(),
            switch: SwitchConfig::default(),
            media: MediaConfig::default(),
            ipc_socket_path: Some(PathBuf::from("/run/kvmkit/control.sock")),
            boot_state_dir: PathBuf::from("/run/kvmkit-boot"),
            state_dir: PathBuf::from("/persist/kvmkit/state"),
            hardware: HardwareConfig::default(),
        }
    }
}

impl DaemonConfig {
    /// Relocate default state paths while preserving per-service overrides.
    pub fn resolve_state_paths(&mut self) {
        let defaults = Self::default();
        if self.state_dir == defaults.state_dir {
            return;
        }
        if self.auth.totp_state_file == defaults.auth.totp_state_file {
            self.auth.totp_state_file = self.state_dir.join("totp-state.json");
        }
        if self.tls.fallback_dir == defaults.tls.fallback_dir {
            self.tls.fallback_dir = self.state_dir.join("tls");
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthConfig {
    /// Mutable root-owned credential file (`/persist/kvmkit/auth.json`, mode 0640 root:kvmkit).
    pub auth_file: PathBuf,
    /// Optional declarative credential file (`/etc/kvmkit/auth-declarative.json`, mandatory if set).
    pub declarative_path: Option<PathBuf>,
    /// Ignore mutable `auth_file` when true.
    pub declarative_only: bool,
    /// Daemon-writable durable TOTP replay state file (`/persist/kvmkit/state/totp-state.json`).
    pub totp_state_file: PathBuf,
    /// Idle session timeout in seconds (default 8h).
    pub session_idle_secs: u64,
    /// Absolute session lifetime in seconds (default 24h).
    pub session_max_age_secs: u64,
    /// Maximum concurrent browser sessions (default 16, oldest evicted).
    pub max_sessions: usize,
    /// Require strict Linux UID/GID/mode checks on auth files (disabled only in mock/test mode).
    pub enforce_file_permissions: bool,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            auth_file: PathBuf::from("/persist/kvmkit/auth.json"),
            declarative_path: None,
            declarative_only: false,
            totp_state_file: PathBuf::from("/persist/kvmkit/state/totp-state.json"),
            session_idle_secs: 8 * 3600,
            session_max_age_secs: 24 * 3600,
            max_sessions: 16,
            enforce_file_permissions: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TlsConfig {
    /// Optional PEM certificate chain path.
    pub cert_path: Option<PathBuf>,
    /// Optional PEM private key path (strictly 0600 owned by daemon UID).
    pub key_path: Option<PathBuf>,
    /// Fallback self-signed certificate storage directory.
    pub fallback_dir: PathBuf,
    /// Enforce strict 0600 owner-only key permissions.
    pub enforce_key_permissions: bool,
}

impl Default for TlsConfig {
    fn default() -> Self {
        Self {
            cert_path: None,
            key_path: None,
            fallback_dir: PathBuf::from("/persist/kvmkit/state/tls"),
            enforce_key_permissions: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SwitchConfig {
    pub kind: SwitchKind,
    /// Configured downstream switch ports (1-indexed port numbers).
    pub ports: Vec<SwitchPortConfig>,
    /// Hotkey prefix keys sent before the port digit (for example `["ControlLeft", "ControlLeft"]`).
    pub hotkey_prefix: Vec<String>,
    /// Key press hold duration in milliseconds.
    pub key_hold_ms: u64,
    /// Inter-key delay in milliseconds.
    pub inter_key_ms: u64,
    /// Video transition observation window in milliseconds.
    pub observe_timeout_ms: u64,
}

impl Default for SwitchConfig {
    fn default() -> Self {
        Self {
            kind: SwitchKind::None,
            ports: Vec::new(),
            hotkey_prefix: vec!["ControlLeft".to_string(), "ControlLeft".to_string()],
            key_hold_ms: 75,
            inter_key_ms: 250,
            observe_timeout_ms: 3500,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SwitchKind {
    None,
    HidHotkey,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SwitchPortConfig {
    pub port: u8,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaConfig {
    pub enabled: bool,
    pub directory: PathBuf,
    /// Minimum free bytes that must remain on the media filesystem after any upload (default 1 GiB).
    pub min_free_bytes: u64,
    /// Maximum single uploaded image size in bytes (default 16 GiB).
    pub max_upload_bytes: u64,
}

impl Default for MediaConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            directory: PathBuf::from("/var/lib/kvmkit/media"),
            min_free_bytes: 1024 * 1024 * 1024,
            max_upload_bytes: 16 * 1024 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HardwareConfig {
    pub video_device: PathBuf,
    pub subdev_device: Option<PathBuf>,
    pub audio_device: Option<String>,
    pub hid_keyboard: PathBuf,
    pub hid_abs_mouse: PathBuf,
    pub hid_rel_mouse: PathBuf,
    pub gadget_root: PathBuf,
    pub udc_name: Option<String>,
}

impl Default for HardwareConfig {
    fn default() -> Self {
        Self {
            video_device: PathBuf::from("/dev/video0"),
            subdev_device: Some(PathBuf::from("/dev/v4l-subdev0")),
            audio_device: Some("hw:0,0".to_string()),
            hid_keyboard: PathBuf::from("/dev/hidg0"),
            hid_abs_mouse: PathBuf::from("/dev/hidg1"),
            hid_rel_mouse: PathBuf::from("/dev/hidg2"),
            gadget_root: PathBuf::from("/sys/kernel/config/usb_gadget/kvmkit"),
            udc_name: None,
        }
    }
}

/// Default invented multi-port configuration used in `--mock` mode.
pub fn mock_switch_config() -> SwitchConfig {
    SwitchConfig {
        kind: SwitchKind::HidHotkey,
        ports: vec![
            SwitchPortConfig {
                port: 1,
                name: "node-alpha-01".to_string(),
            },
            SwitchPortConfig {
                port: 2,
                name: "node-alpha-02".to_string(),
            },
            SwitchPortConfig {
                port: 3,
                name: "node-beta-01".to_string(),
            },
            SwitchPortConfig {
                port: 4,
                name: "edge-router-01".to_string(),
            },
            SwitchPortConfig {
                port: 5,
                name: "storage-east-01".to_string(),
            },
            SwitchPortConfig {
                port: 6,
                name: "storage-east-02".to_string(),
            },
            SwitchPortConfig {
                port: 7,
                name: "workstation-lab-01".to_string(),
            },
            SwitchPortConfig {
                port: 8,
                name: "build-runner-01".to_string(),
            },
        ],
        hotkey_prefix: vec!["ControlLeft".to_string(), "ControlLeft".to_string()],
        key_hold_ms: 40,
        inter_key_ms: 80,
        observe_timeout_ms: 2000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_directory_relocates_only_default_paths() {
        let mut cfg = DaemonConfig::default();
        cfg.resolve_state_paths();
        assert_eq!(cfg.tls.fallback_dir, TlsConfig::default().fallback_dir);
        cfg.state_dir = "custom".into();
        let mut overrides = cfg.clone();
        cfg.resolve_state_paths();
        assert_eq!(
            cfg.auth.totp_state_file,
            PathBuf::from("custom/totp-state.json")
        );
        assert_eq!(cfg.tls.fallback_dir, PathBuf::from("custom/tls"));

        overrides.auth.totp_state_file = "auth/replay.json".into();
        overrides.tls.fallback_dir = "certs".into();
        overrides.resolve_state_paths();
        assert_eq!(
            overrides.auth.totp_state_file,
            PathBuf::from("auth/replay.json")
        );
        assert_eq!(overrides.tls.fallback_dir, PathBuf::from("certs"));
    }
}

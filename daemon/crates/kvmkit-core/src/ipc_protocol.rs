//! Line-delimited JSON RPC protocol between `kvmkitctl` and `kvmkitd` over
//! `/run/kvmkit/control.sock` (peer-authenticated via `SO_PEERCRED uid == 0` on Linux).

use serde::{Deserialize, Serialize};

use crate::protocol::{MediaStatus, SwitchState, SystemStatus};

/// Hard upper bound for a single newline-delimited JSON `IpcRequest` (64 KiB).
pub const MAX_IPC_REQUEST_BYTES: usize = 64 * 1024;

/// Request sent from `kvmkitctl` to `kvmkitd` as a single JSON line (max 64 KiB).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum IpcRequest {
    Status,
    Switch {
        port: u8,
    },
    TypeText {
        text: String,
        delay_ms: u64,
    },
    HoldKey {
        key: String,
        duration_secs: u64,
    },
    CancelJob,
    ReleaseAll,
    SnapshotPng,
    MediaList,
    MediaAttach {
        name: String,
    },
    MediaDetach,
    UsbReconnect,
    /// Reload credentials from disk and revoke affected sessions/tokens.
    AuthReload {
        #[serde(default)]
        revoke_all_sessions: bool,
        #[serde(default)]
        revoke_token_id: Option<String>,
    },
    /// Revoke all active browser sessions immediately.
    AuthRevokeSessions,
}

/// Response returned by `kvmkitd` to `kvmkitctl` as a single JSON line.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum IpcResponse {
    Ok {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<IpcPayload>,
    },
    Error {
        code: String,
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IpcPayload {
    SystemStatus(Box<SystemStatus>),
    SwitchState(SwitchState),
    MediaStatus(MediaStatus),
    SnapshotBase64 { png_base64: String },
}

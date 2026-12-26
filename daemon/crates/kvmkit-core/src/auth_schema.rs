//! Shared credential file schema (`auth.json` / `auth-declarative.json`) and
//! RFC 6238 TOTP helper primitives used by both `kvmkitd` and `kvmkitctl`.

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::protocol::AuthScope;

/// Prefix for all `kvmkit` scoped Bearer API tokens (`kvmk_<16hex>_<43b64url>`).
pub const API_TOKEN_PREFIX: &str = "kvmk_";

/// Shared Argon2id KDF parameters used by both `kvmkitd` and `kvmkitctl`.
pub const ARGON2_MEMORY_KIB: u32 = 65_536;
pub const ARGON2_TIME_COST: u32 = 3;
pub const ARGON2_PARALLELISM: u32 = 1;
pub const ARGON2_OUTPUT_LEN: usize = 32;

/// On-disk credential file format owned `root:kvmkit` (`0640`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AuthFile {
    /// Schema version (currently `1`).
    #[serde(default = "default_version")]
    pub version: u32,
    /// Optional Argon2id PHC password hash string (`$argon2id$v=19$m=65536,t=3,p=1$...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_hash: Option<String>,
    /// Optional base32-encoded TOTP secret (RFC 6238, 20 bytes / 160 bits recommended).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub totp_secret_base32: Option<ZeroizingString>,
    /// Scoped Bearer API tokens stored as SHA-256 hex digests of the secret portion.
    #[serde(default)]
    pub tokens: Vec<ApiTokenRecord>,
}

fn default_version() -> u32 {
    1
}

/// Wrapper that zeroizes sensitive secret strings on drop.
#[derive(Clone, Default, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
#[serde(transparent)]
pub struct ZeroizingString(pub String);

impl std::fmt::Debug for ZeroizingString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("\"[REDACTED]\"")
    }
}

impl ZeroizingString {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Stored metadata and digest for one scoped API token.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiTokenRecord {
    /// 16-char lowercase hex token identifier (`kvmk_<id>_<secret>`).
    pub id: String,
    /// Human label (operator description, never exported to `/metrics`).
    pub label: String,
    /// Authorization scope (`readonly`, `console`, `admin`).
    pub scope: AuthScope,
    /// Lowercase hex SHA-256 of the raw base64url secret segment.
    pub secret_sha256_hex: String,
    /// Creation timestamp (Unix seconds).
    pub created_unix: i64,
    /// Optional expiration timestamp (Unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_unix: Option<i64>,
}

/// Parse a raw Bearer token string (`kvmk_<16-hex-id>_<43-char-b64url-secret>`) into `(id, secret)`.
pub fn parse_api_token(raw: &str) -> Option<(&str, &str)> {
    let rest = raw.strip_prefix(API_TOKEN_PREFIX)?;
    let (id, secret) = rest.split_once('_')?;
    if id.len() != 16 || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    if secret.len() != 43
        || !secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    Some((id, secret))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_api_token_and_rejects_malformed() {
        let secret = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdef0123456789-";
        assert_eq!(secret.len(), 43);
        let full = format!("kvmk_0123456789abcdef_{secret}");
        assert_eq!(parse_api_token(&full), Some(("0123456789abcdef", secret)));
        assert_eq!(parse_api_token("kvmk_short_abc"), None);
        assert_eq!(parse_api_token("bad_0123456789abcdef_secret"), None);
    }

    #[test]
    fn redacts_zeroizing_string_in_debug() {
        let s = ZeroizingString("super-secret-seed".to_string());
        assert_eq!(format!("{s:?}"), "\"[REDACTED]\"");
    }
}

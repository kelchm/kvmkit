use argon2::{
    Algorithm, Argon2, Params, PasswordHasher, Version, password_hash::phc::PasswordHash,
};
use hmac::{Hmac, KeyInit, Mac};
use rand::{TryRng, rngs::SysRng};
use sha1::Sha1;
use subtle::ConstantTimeEq;
use zeroize::{ZeroizeOnDrop, Zeroizing};

use super::AuthError;
use kvmkit_core::auth_schema::{
    ARGON2_MEMORY_KIB, ARGON2_OUTPUT_LEN, ARGON2_PARALLELISM, ARGON2_TIME_COST,
};

fn kdf() -> Argon2<'static> {
    Argon2::new(
        Algorithm::Argon2id,
        Version::V0x13,
        Params::new(
            ARGON2_MEMORY_KIB,
            ARGON2_TIME_COST,
            ARGON2_PARALLELISM,
            Some(ARGON2_OUTPUT_LEN),
        )
        .expect("fixed Argon2 parameters"),
    )
}

pub(super) fn random_bytes<const N: usize>() -> Result<Zeroizing<[u8; N]>, AuthError> {
    let mut bytes = Zeroizing::new([0; N]);
    SysRng
        .try_fill_bytes(&mut *bytes)
        .map_err(|_| AuthError::Internal("OS randomness unavailable".into()))?;
    Ok(bytes)
}

pub fn hash_password(password: &str) -> Result<String, AuthError> {
    if password.is_empty() {
        return Err(AuthError::ConfigInvalid("empty password".into()));
    }
    let salt = random_bytes::<16>()?;
    kdf()
        .hash_password_with_salt(password.as_bytes(), &*salt)
        .map(|phc| phc.to_string())
        .map_err(|_| AuthError::Internal("password hashing failed".into()))
}

#[derive(Clone, PartialEq, Eq, ZeroizeOnDrop)]
pub(super) struct Password {
    salt: [u8; 16],
    digest: [u8; 32],
}

impl Password {
    // Never take the verification cost or output size from a file.
    pub fn parse(encoded: &str) -> Option<Self> {
        let phc = PasswordHash::new(encoded).ok()?;
        if phc.algorithm.as_str() != "argon2id"
            || phc.version != Some(19)
            || phc.params.iter().count() != 3
            || phc.params.get_decimal("m") != Some(65536)
            || phc.params.get_decimal("t") != Some(3)
            || phc.params.get_decimal("p") != Some(1)
        {
            return None;
        }
        Some(Self {
            salt: phc.salt?.as_ref().try_into().ok()?,
            digest: phc.hash?.as_bytes().try_into().ok()?,
        })
    }

    pub fn verify(&self, password: &str) -> Result<bool, AuthError> {
        if password.is_empty() {
            return Ok(false);
        }
        let mut candidate = Zeroizing::new([0; 32]);
        kdf()
            .hash_password_into(password.as_bytes(), &self.salt, &mut *candidate)
            .map_err(|_| AuthError::Internal("password verification failed".into()))?;
        Ok(bool::from(self.digest.ct_eq(&*candidate)))
    }
}

// RFC 4648, with optional padding. Reject nonzero trailing bits and incomplete quanta.
pub(super) fn decode_seed(encoded: &str) -> Option<Zeroizing<Vec<u8>>> {
    let data = encoded.trim_end_matches('=');
    let padding = encoded.len() - data.len();
    if data.is_empty()
        || !matches!(data.len() % 8, 0 | 2 | 4 | 5 | 7)
        || (padding != 0 && padding != 8 - data.len() % 8)
        || padding >= 8
    {
        return None;
    }
    let mut result = Zeroizing::new(Vec::with_capacity(data.len() * 5 / 8));
    let mut buffer = 0u16;
    let mut bits = 0;
    for byte in data.bytes().map(|b| b.to_ascii_uppercase()) {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'2'..=b'7' => byte - b'2' + 26,
            _ => return None,
        };
        buffer = (buffer << 5) | u16::from(value);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            result.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    (buffer == 0).then_some(result)
}

pub fn verify_totp_code(secret_b32: &str, code: &str, unix_secs: i64) -> Option<u64> {
    verify_step(&decode_seed(secret_b32)?, code, unix_secs)
}

pub(super) fn verify_step(seed: &[u8], code: &str, unix_secs: i64) -> Option<u64> {
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let current = u64::try_from(unix_secs).ok()? / 30;
    let mut matched = None;
    for step in current.saturating_sub(1)..=current + 1 {
        let mut mac = Hmac::<Sha1>::new_from_slice(seed).ok()?;
        mac.update(&step.to_be_bytes());
        let digest = mac.finalize().into_bytes();
        let offset = (digest[19] & 15) as usize;
        let value = u32::from_be_bytes(digest[offset..offset + 4].try_into().ok()?) & 0x7fff_ffff;
        let expected = Zeroizing::new(format!("{:06}", value % 1_000_000));
        if bool::from(expected.as_bytes().ct_eq(code.as_bytes())) {
            matched = Some(step);
        }
    }
    matched
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_password_is_rejected_even_with_a_matching_digest() {
        let salt = [1; 16];
        let mut digest = [0; 32];
        kdf().hash_password_into(b"", &salt, &mut digest).unwrap();
        assert!(!Password { salt, digest }.verify("").unwrap());
    }

    // Produced by argon2 0.5.3. Either OS slot may read a hash the other one wrote.
    #[test]
    fn argon2_0_5_hash_verifies_and_reencodes_identically() {
        const STORED: &str = "$argon2id$v=19$m=65536,t=3,p=1$ABEiM0RVZneImaq7zN3u/w$xjp+gPKaJR/w8QZ8UdCP8SWUGZxdK9SlHZU0jzogWIM";
        let password = "correct horse battery staple";
        let stored = Password::parse(STORED).unwrap();
        assert!(stored.verify(password).unwrap());
        assert!(!stored.verify("wrong password").unwrap());
        let encoded = kdf()
            .hash_password_with_salt(password.as_bytes(), &stored.salt)
            .unwrap();
        assert_eq!(encoded.to_string(), STORED);
    }
}

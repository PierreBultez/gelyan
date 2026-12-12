//! Capability links for privacy requests.
//!
//! A token is `base64url(purpose || id || HMAC-SHA256(key, purpose || id))`. Nothing secret is
//! stored in the database: the row only records issue, expiry and consumption. The token
//! travels in the URL **fragment** of the storefront page, so it never reaches server logs,
//! the SSR renderer, caches or a `Referer` header, and is posted back only on an explicit
//! confirmation.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use uuid::Uuid;

type HmacSha256 = Hmac<Sha256>;

const TOKEN_LEN: usize = 1 + 16 + 32;

/// What a capability token grants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityPurpose {
    /// Confirm control of the reply address of a privacy request (one challenge).
    Verify,
    /// Download one privacy export.
    Download,
}

impl CapabilityPurpose {
    const fn tag(self) -> u8 {
        match self {
            Self::Verify => 1,
            Self::Download => 2,
        }
    }
}

/// Server key deriving every privacy capability token (derived from `GELYAN_MASTER_KEY`).
#[derive(Clone)]
pub struct CapabilityKey([u8; 32]);

impl std::fmt::Debug for CapabilityKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CapabilityKey([REDACTED])")
    }
}

impl CapabilityKey {
    #[must_use]
    pub const fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    fn mac(&self, purpose: CapabilityPurpose, id: Uuid) -> [u8; 32] {
        let mut mac = <HmacSha256 as KeyInit>::new_from_slice(&self.0)
            .unwrap_or_else(|_| unreachable!("HMAC accepts keys of any length"));
        mac.update(&[purpose.tag()]);
        mac.update(id.as_bytes());
        let mut out = [0_u8; 32];
        out.copy_from_slice(&mac.finalize().into_bytes());
        out
    }

    /// Issue the token for one challenge or export id.
    #[must_use]
    pub fn issue(&self, purpose: CapabilityPurpose, id: Uuid) -> String {
        let mut raw = Vec::with_capacity(TOKEN_LEN);
        raw.push(purpose.tag());
        raw.extend_from_slice(id.as_bytes());
        raw.extend_from_slice(&self.mac(purpose, id));
        URL_SAFE_NO_PAD.encode(raw)
    }

    /// Return the id a well-formed, authentic token grants for `purpose`.
    #[must_use]
    pub fn open(&self, purpose: CapabilityPurpose, token: &str) -> Option<Uuid> {
        if token.len() > 128 {
            return None;
        }
        let raw = URL_SAFE_NO_PAD.decode(token.trim()).ok()?;
        if raw.len() != TOKEN_LEN || raw[0] != purpose.tag() {
            return None;
        }
        let id = Uuid::from_slice(&raw[1..17]).ok()?;
        bool::from(self.mac(purpose, id).ct_eq(&raw[17..])).then_some(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_bound_to_key_purpose_and_id() {
        let key = CapabilityKey::new([7; 32]);
        let id = Uuid::now_v7();
        let token = key.issue(CapabilityPurpose::Verify, id);
        assert_eq!(key.open(CapabilityPurpose::Verify, &token), Some(id));
        assert_eq!(key.open(CapabilityPurpose::Download, &token), None);
        assert_eq!(
            CapabilityKey::new([8; 32]).open(CapabilityPurpose::Verify, &token),
            None
        );
        let mut tampered = URL_SAFE_NO_PAD.decode(&token).unwrap();
        tampered[5] ^= 1;
        assert_eq!(
            key.open(CapabilityPurpose::Verify, &URL_SAFE_NO_PAD.encode(tampered)),
            None
        );
        assert_eq!(key.open(CapabilityPurpose::Verify, "not a token"), None);
        assert!(!format!("{key:?}").contains('7'));
    }
}

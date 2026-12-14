//! Account and tracking credentials.
//!
//! A token is `base64url(purpose || row id || HMAC-SHA256(key, purpose || row id))`: 256 bits
//! that nobody can predict without the server key, derived from `GELYAN_MASTER_KEY`. Only the
//! SHA-256 of the token is stored (`customer_tokens.token_hash`, `order_tracking_tokens.token_hash`),
//! so a database copy reveals no usable link. The mail worker recomputes the token from the row
//! id when it renders the message: the plain token is never written to a job, an outbox payload
//! or a log. Links carry it in the URL fragment.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use uuid::Uuid;

type HmacSha256 = Hmac<Sha256>;

const TOKEN_LEN: usize = 1 + 16 + 32;
/// Longest token string accepted from a client.
pub const MAX_TOKEN_CHARS: usize = 128;

/// What a credential grants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenPurpose {
    EmailVerification,
    PasswordReset,
    EmailChange,
    OrderTracking,
}

impl TokenPurpose {
    const fn tag(self) -> u8 {
        match self {
            Self::EmailVerification => 0x41,
            Self::PasswordReset => 0x42,
            Self::EmailChange => 0x43,
            Self::OrderTracking => 0x44,
        }
    }

    /// `customer_tokens.purpose` value (`None` for tracking links, which have their own table).
    #[must_use]
    pub const fn db_purpose(self) -> Option<&'static str> {
        match self {
            Self::EmailVerification => Some("email_verification"),
            Self::PasswordReset => Some("password_reset"),
            Self::EmailChange => Some("email_change"),
            Self::OrderTracking => None,
        }
    }
}

/// A plain credential, only ever handed to a mail renderer or returned to its holder.
#[derive(Clone, PartialEq, Eq)]
pub struct PlainToken(String);

impl PlainToken {
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// SHA-256 digest stored in the database.
    #[must_use]
    pub fn digest(&self) -> Vec<u8> {
        digest(&self.0)
    }
}

impl std::fmt::Debug for PlainToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PlainToken([REDACTED])")
    }
}

/// SHA-256 of a token string as received.
#[must_use]
pub fn digest(token: &str) -> Vec<u8> {
    Sha256::digest(token.trim().as_bytes()).to_vec()
}

/// Server key that signs account and tracking credentials.
#[derive(Clone)]
pub struct AccountTokenKey([u8; 32]);

impl std::fmt::Debug for AccountTokenKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AccountTokenKey([REDACTED])")
    }
}

impl AccountTokenKey {
    #[must_use]
    pub const fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    fn mac(&self, purpose: TokenPurpose, id: Uuid) -> [u8; 32] {
        let mut mac = <HmacSha256 as KeyInit>::new_from_slice(&self.0)
            .unwrap_or_else(|_| unreachable!("HMAC accepts keys of any length"));
        mac.update(&[purpose.tag()]);
        mac.update(id.as_bytes());
        let mut out = [0_u8; 32];
        out.copy_from_slice(&mac.finalize().into_bytes());
        out
    }

    /// The credential of one row.
    #[must_use]
    pub fn issue(&self, purpose: TokenPurpose, id: Uuid) -> PlainToken {
        let mut raw = Vec::with_capacity(TOKEN_LEN);
        raw.push(purpose.tag());
        raw.extend_from_slice(id.as_bytes());
        raw.extend_from_slice(&self.mac(purpose, id));
        PlainToken(URL_SAFE_NO_PAD.encode(raw))
    }

    /// The row id an authentic token of `purpose` designates.
    #[must_use]
    pub fn open(&self, purpose: TokenPurpose, token: &str) -> Option<Uuid> {
        let token = token.trim();
        if token.is_empty() || token.len() > MAX_TOKEN_CHARS {
            return None;
        }
        let raw = URL_SAFE_NO_PAD.decode(token).ok()?;
        if raw.len() != TOKEN_LEN || raw[0] != purpose.tag() {
            return None;
        }
        let id = Uuid::from_slice(&raw[1..17]).ok()?;
        bool::from(self.mac(purpose, id).ct_eq(&raw[17..])).then_some(id)
    }
}

/// Keyed hash of a lower-cased address: the key of `customer_login_throttles` and of the
/// silent per-address request limits. It holds no plain address.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ThrottleSubject([u8; 32]);

impl ThrottleSubject {
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl std::fmt::Debug for ThrottleSubject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ThrottleSubject([REDACTED])")
    }
}

/// Server key of [`ThrottleSubject`].
#[derive(Clone)]
pub struct ThrottleKey([u8; 32]);

impl std::fmt::Debug for ThrottleKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ThrottleKey([REDACTED])")
    }
}

impl ThrottleKey {
    #[must_use]
    pub const fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Subject of one address in one channel, for one limit (`scope`, e.g. `login`).
    #[must_use]
    pub fn subject(&self, scope: &str, channel_id: Uuid, email: &str) -> ThrottleSubject {
        let mut mac = <HmacSha256 as KeyInit>::new_from_slice(&self.0)
            .unwrap_or_else(|_| unreachable!("HMAC accepts keys of any length"));
        mac.update(scope.as_bytes());
        mac.update(&[0]);
        mac.update(channel_id.as_bytes());
        mac.update(email.trim().to_ascii_lowercase().as_bytes());
        let mut out = [0_u8; 32];
        out.copy_from_slice(&mac.finalize().into_bytes());
        ThrottleSubject(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_bound_to_key_purpose_and_row() {
        let key = AccountTokenKey::new([3; 32]);
        let id = Uuid::now_v7();
        let token = key.issue(TokenPurpose::PasswordReset, id);
        assert_eq!(token.expose().len(), 66);
        assert_eq!(
            key.open(TokenPurpose::PasswordReset, token.expose()),
            Some(id)
        );
        assert_eq!(
            key.open(TokenPurpose::EmailVerification, token.expose()),
            None
        );
        assert_eq!(
            AccountTokenKey::new([4; 32]).open(TokenPurpose::PasswordReset, token.expose()),
            None
        );
        assert_eq!(token.digest().len(), 32);
        assert!(!format!("{token:?}").contains(token.expose()));
        assert!(!format!("{key:?}").contains('3'));
    }

    #[test]
    fn throttle_subject_ignores_ascii_case_and_spaces() {
        let key = ThrottleKey::new([9; 32]);
        let channel = Uuid::now_v7();
        let a = key.subject("login", channel, "  Lea@Example.Invalid ");
        let b = key.subject("login", channel, "lea@example.invalid");
        assert_eq!(a, b);
        assert_ne!(a, key.subject("reset", channel, "lea@example.invalid"));
        assert_ne!(
            a,
            key.subject("login", Uuid::now_v7(), "lea@example.invalid")
        );
    }
}

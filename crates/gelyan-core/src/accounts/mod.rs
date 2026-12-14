//! P1.4a customer accounts and guest order tracking.
//!
//! Spec: `docs/specs/customer-accounts-and-order-tracking.md`. Every expiry is computed from the
//! service [`Clock`], so tests drive time deterministically; nothing here touches HTTP.
//!
//! Secrets never leave this module in logs: addresses, passwords, tokens and cookies are not
//! traced. Audit events name identifiers only.

pub mod addresses;
pub mod admin;
pub mod area;
pub mod cart_merge;
pub mod lifecycle;
pub mod mail;
pub mod password_policy;
pub mod sessions;
pub mod throttle;
pub mod tokens;
pub mod tracking;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use gelyan_types::GelyanError;
use sqlx::PgPool;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

pub use password_policy::PolicyViolation;
pub use tokens::{AccountTokenKey, PlainToken, ThrottleKey, ThrottleSubject, TokenPurpose};

/// Email verification link lifetime (CNIL §35: at most 24 hours).
pub const EMAIL_VERIFICATION_TTL: Duration = Duration::hours(24);
/// Password reset link lifetime.
pub const PASSWORD_RESET_TTL: Duration = Duration::hours(1);
/// Email change link lifetime.
pub const EMAIL_CHANGE_TTL: Duration = Duration::hours(24);
/// Password reset embargo after an email change (CNIL §55).
pub const EMAIL_CHANGE_RESET_EMBARGO: Duration = Duration::hours(72);
/// Unverified accounts older than this are deleted by housekeeping.
pub const UNVERIFIED_ACCOUNT_TTL: Duration = Duration::days(7);
/// Customer session idle expiry.
pub const SESSION_IDLE_TTL: Duration = Duration::hours(12);
/// Customer session absolute expiry.
pub const SESSION_ABSOLUTE_TTL: Duration = Duration::days(7);
/// Guest tracking links stay valid this long after the order settles.
pub const TRACKING_LINK_TTL_AFTER_SETTLEMENT: Duration = Duration::days(180);
/// Address book size limit.
pub const MAX_ADDRESSES: i64 = 20;

/// Typed account errors; the API maps each one to its RFC 9457 code (spec §9).
#[derive(Debug)]
pub enum AccountError {
    /// `401 invalid_credentials`: unknown email, wrong password or deactivated account.
    InvalidCredentials,
    /// `403 email_not_verified`: correct password on an unverified account.
    EmailNotVerified,
    /// `429 too_many_attempts` with `Retry-After`.
    TooManyAttempts { retry_after_secs: u64 },
    /// `422 password_policy_violation` with the failing rules.
    PasswordPolicy(Vec<PolicyViolation>),
    /// `400 token_invalid`: unknown, used, revoked or expired credential.
    TokenInvalid,
    /// `409 email_change_conflict`.
    EmailChangeConflict,
    /// `422 address_limit_reached`.
    AddressLimitReached,
    /// `404 tracking_link_invalid`.
    TrackingLinkInvalid,
    /// `401` without a valid customer session.
    SessionRequired,
    /// `404 not_found` (never `403`, so nothing about other customers leaks).
    NotFound,
    /// `409 pdf_not_ready`.
    PdfNotReady,
    /// `422` field validation.
    Validation {
        code: &'static str,
        fields: BTreeMap<String, Vec<String>>,
    },
    /// Anything else (database, storage).
    Internal(GelyanError),
}

impl From<GelyanError> for AccountError {
    fn from(err: GelyanError) -> Self {
        Self::Internal(err)
    }
}

impl From<sqlx::Error> for AccountError {
    fn from(err: sqlx::Error) -> Self {
        tracing::error!(error = %err, "account database error");
        Self::Internal(GelyanError::Internal {
            message: "account database error".to_owned(),
        })
    }
}

impl AccountError {
    /// Plain [`GelyanError`] for callers outside the account API (e.g. `PlaceOrder`).
    #[must_use]
    pub fn into_gelyan(self) -> GelyanError {
        match self {
            Self::Internal(err) => err,
            other => GelyanError::Internal {
                message: format!("account operation failed: {other:?}"),
            },
        }
    }

    /// One-field validation error.
    #[must_use]
    pub fn field(code: &'static str, field: &str, message: &str) -> Self {
        let mut fields = BTreeMap::new();
        fields.insert(field.to_owned(), vec![message.to_owned()]);
        Self::Validation { code, fields }
    }
}

/// Wall clock of the account service; tests use a fixed, advanceable clock.
#[derive(Clone, Default)]
pub struct Clock(Option<Arc<Mutex<OffsetDateTime>>>);

impl std::fmt::Debug for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "Clock(fixed)"
        } else {
            "Clock(system)"
        })
    }
}

impl Clock {
    #[must_use]
    pub fn system() -> Self {
        Self(None)
    }

    #[must_use]
    pub fn fixed(at: OffsetDateTime) -> Self {
        Self(Some(Arc::new(Mutex::new(at))))
    }

    #[must_use]
    pub fn now(&self) -> OffsetDateTime {
        self.0
            .as_ref()
            .and_then(|m| m.lock().ok().map(|t| *t))
            .unwrap_or_else(OffsetDateTime::now_utc)
    }

    /// Move a fixed clock forward (no effect on the system clock).
    pub fn advance(&self, by: Duration) {
        if let Some(m) = &self.0
            && let Ok(mut t) = m.lock()
        {
            *t += by;
        }
    }
}

/// Keys derived from `GELYAN_MASTER_KEY` for account credentials and throttle subjects.
#[derive(Clone, Debug)]
pub struct AccountKeys {
    pub tokens: AccountTokenKey,
    pub throttle: ThrottleKey,
}

/// Account service: database pool, derived keys and clock.
#[derive(Clone, Debug)]
pub struct AccountsService {
    pub(crate) pool: PgPool,
    pub(crate) keys: AccountKeys,
    pub(crate) clock: Clock,
}

impl AccountsService {
    #[must_use]
    pub fn new(pool: PgPool, keys: AccountKeys) -> Self {
        Self {
            pool,
            keys,
            clock: Clock::system(),
        }
    }

    #[must_use]
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    #[must_use]
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    #[must_use]
    pub fn keys(&self) -> &AccountKeys {
        &self.keys
    }

    #[must_use]
    pub fn now(&self) -> OffsetDateTime {
        self.clock.now()
    }
}

/// Storefront scope of an account action (store, channel, legal entity, link origin).
#[derive(Debug, Clone)]
pub struct StoreScope {
    pub store_id: Uuid,
    pub channel_id: Uuid,
    pub legal_entity_id: Uuid,
    pub origin: String,
}

/// Resolve the active store (by code, or the default store) with its legal entity.
pub async fn resolve_store_scope(
    pool: &PgPool,
    store_code: Option<&str>,
) -> Result<StoreScope, AccountError> {
    let code = store_code.map(str::trim).filter(|s| !s.is_empty());
    let row: Option<(Uuid, Uuid, Uuid, String)> = sqlx::query_as(
        "SELECT s.id, s.channel_id, c.legal_entity_id, s.base_url
           FROM stores s JOIN channels c ON c.id = s.channel_id
          WHERE s.is_active AND c.is_active AND ($1::text IS NULL OR s.code = $1)
          ORDER BY s.is_default DESC, s.created_at, s.id LIMIT 1",
    )
    .bind(code)
    .fetch_optional(pool)
    .await?;
    let (store_id, channel_id, legal_entity_id, origin) = row.ok_or(AccountError::NotFound)?;
    Ok(StoreScope {
        store_id,
        channel_id,
        legal_entity_id,
        origin,
    })
}

/// Normalised account address: trimmed, ASCII only (internationalised domains in punycode),
/// so letter case folds identically in Rust and PostgreSQL and no Unicode look-alike opens a
/// second throttle counter.
pub fn normalize_account_email(raw: &str) -> Result<String, AccountError> {
    let email = raw.trim();
    if email.len() > 254 || !crate::mail::settings::is_valid_email(email) {
        return Err(AccountError::field(
            "validation_failed",
            "email",
            "must be a valid email address",
        ));
    }
    Ok(email.to_owned())
}

/// SIREN: 9 digits with a valid Luhn key (spec §3).
#[must_use]
pub fn is_valid_siren(raw: &str) -> bool {
    let digits: Vec<u32> = raw.chars().filter_map(|c| c.to_digit(10)).collect();
    if raw.chars().count() != 9 || digits.len() != 9 {
        return false;
    }
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(i, d)| {
            if i % 2 == 1 {
                let x = d * 2;
                if x > 9 { x - 9 } else { x }
            } else {
                *d
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

/// Intra-community VAT number: format only (two letters then 2 to 13 alphanumerics).
#[must_use]
pub fn normalize_vat_number(raw: &str) -> Option<String> {
    let v: String = raw
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let b = v.as_bytes();
    let ok = (4..=15).contains(&b.len())
        && b[0].is_ascii_uppercase()
        && b[1].is_ascii_uppercase()
        && b[2..].iter().all(u8::is_ascii_alphanumeric);
    ok.then_some(v)
}

pub(crate) fn opt_trim(v: Option<&str>, max: usize) -> Option<String> {
    v.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(max).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn siren_luhn_and_vat_format() {
        assert!(is_valid_siren("732829320"));
        assert!(!is_valid_siren("732829321"));
        assert!(!is_valid_siren("73282932"));
        assert!(!is_valid_siren("73282932a"));
        assert_eq!(
            normalize_vat_number("fr 40 303 265 045").as_deref(),
            Some("FR40303265045")
        );
        assert!(normalize_vat_number("40303265045").is_none());
    }

    #[test]
    fn account_emails_are_ascii() {
        assert!(normalize_account_email(" Lea@Example.Invalid ").is_ok());
        assert!(normalize_account_email("léa@example.invalid").is_err());
        assert!(normalize_account_email("lea@").is_err());
    }

    #[test]
    fn fixed_clock_advances() {
        let t0 = time::macros::datetime!(2026-12-01 10:00 UTC);
        let clock = Clock::fixed(t0);
        clock.advance(Duration::hours(2));
        assert_eq!(clock.now(), t0 + Duration::hours(2));
    }
}

/// Rows removed by one pass of the account housekeeping.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AccountPurge {
    pub purged_unverified_customers: u64,
    pub purged_customer_tokens: u64,
    pub purged_login_throttles: u64,
}

/// Account housekeeping as of `now` (spec §3, §8): unverified accounts older than
/// [`UNVERIFIED_ACCOUNT_TTL`] without orders, credentials expired or used for a day, and
/// throttle rows idle for 24 hours. The worker passes the wall clock; tests pass a fixed one.
pub async fn purge_account_data(
    pool: &sqlx::PgPool,
    now: time::OffsetDateTime,
) -> Result<AccountPurge, sqlx::Error> {
    let purged_unverified_customers = sqlx::query(
        "DELETE FROM customers c
          WHERE c.email_verified_at IS NULL AND c.anonymized_at IS NULL
            AND c.created_at < $1
            AND NOT EXISTS (SELECT 1 FROM orders o WHERE o.customer_id = c.id)",
    )
    .bind(now - UNVERIFIED_ACCOUNT_TTL)
    .execute(pool)
    .await?
    .rows_affected();
    let purged_customer_tokens = sqlx::query(
        "DELETE FROM customer_tokens WHERE expires_at < $1 OR consumed_at < $1 - interval '1 day'",
    )
    .bind(now)
    .execute(pool)
    .await?
    .rows_affected();
    let purged_login_throttles = sqlx::query(
        "DELETE FROM customer_login_throttles
          WHERE updated_at < $1 - interval '24 hours'
            AND (blocked_until IS NULL OR blocked_until <= $1)",
    )
    .bind(now)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(AccountPurge {
        purged_unverified_customers,
        purged_customer_tokens,
        purged_login_throttles,
    })
}

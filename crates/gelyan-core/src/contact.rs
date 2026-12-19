//! Contact form messages: validation, storage, merchant email intent, Admin listing, retention
//! and erasure (`docs/specs/legal-cms-sitemap-and-contact.md §4`).

use std::collections::BTreeMap;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use gelyan_types::GelyanError;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use subtle::ConstantTimeEq;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::accounts::admin::can_manage_customers;
use crate::mail::outbox::{
    EmailIntent, EmailTemplateId, RecipientRole, enqueue_email_tx, stable_message_id,
};

/// The four subjects offered by the contact form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContactSubject {
    Order,
    Product,
    ReturnWithdrawal,
    Other,
}

impl ContactSubject {
    pub const ALL: [Self; 4] = [
        Self::Order,
        Self::Product,
        Self::ReturnWithdrawal,
        Self::Other,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Order => "order",
            Self::Product => "product",
            Self::ReturnWithdrawal => "return_withdrawal",
            Self::Other => "other",
        }
    }

    #[must_use]
    pub const fn label_fr(self) -> &'static str {
        match self {
            Self::Order => "Une commande",
            Self::Product => "Un produit",
            Self::ReturnWithdrawal => "Un retour ou une rétractation",
            Self::Other => "Autre",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.as_str() == raw.trim())
    }
}

/// Minimum time between the signed form token and the submission.
pub const CONTACT_MIN_FILL_SECONDS: i64 = 3;
/// Signed form tokens expire after this many seconds (stale forms still get a 202 only when
/// still within this window; a token older than this is refused with 422).
pub const CONTACT_TOKEN_MAX_AGE_SECONDS: i64 = 24 * 3600;
/// Contact rate limits per rolling hour.
pub const CONTACT_MAX_PER_IP_PER_HOUR: u32 = 5;
pub const CONTACT_MAX_PER_EMAIL_PER_HOUR: u32 = 3;
/// Signed duration token HMAC key (derived from `GELYAN_MASTER_KEY`).
#[derive(Clone)]
pub struct ContactTokenKey([u8; 32]);

impl std::fmt::Debug for ContactTokenKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ContactTokenKey([REDACTED])")
    }
}

type HmacSha256 = Hmac<Sha256>;

impl ContactTokenKey {
    #[must_use]
    pub const fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    fn mac(&self, payload: &[u8]) -> [u8; 32] {
        let mut mac = <HmacSha256 as KeyInit>::new_from_slice(&self.0)
            .unwrap_or_else(|_| unreachable!("HMAC accepts keys of any length"));
        mac.update(payload);
        let mut out = [0_u8; 32];
        out.copy_from_slice(&mac.finalize().into_bytes());
        out
    }

    /// Issue a token bound to the store and to `issued_at` (Unix milliseconds).
    #[must_use]
    pub fn issue(&self, store_id: Uuid, issued_at: OffsetDateTime) -> String {
        let mut payload = Vec::with_capacity(1 + 8 + 16 + 16);
        payload.push(2);
        payload.extend_from_slice(&issued_at_millis(issued_at).to_be_bytes());
        payload.extend_from_slice(store_id.as_bytes());
        let mut nonce = [0_u8; 16];
        rand::RngCore::fill_bytes(&mut rand::rng(), &mut nonce);
        payload.extend_from_slice(&nonce);
        let mut raw = payload.clone();
        raw.extend_from_slice(&self.mac(&payload));
        URL_SAFE_NO_PAD.encode(raw)
    }

    /// Milliseconds elapsed since a valid token was issued for this store, or `None` when the
    /// token is malformed, tampered, bound to another store, or older than the maximum age.
    #[must_use]
    pub fn age_millis(&self, token: &str, store_id: Uuid, now: OffsetDateTime) -> Option<i64> {
        if token.len() > 256 {
            return None;
        }
        let raw = URL_SAFE_NO_PAD.decode(token.trim()).ok()?;
        if raw.len() != 1 + 8 + 16 + 16 + 32 || raw[0] != 2 {
            return None;
        }
        let payload = &raw[..1 + 8 + 16 + 16];
        let tag = &raw[1 + 8 + 16 + 16..];
        if !bool::from(self.mac(payload).ct_eq(tag)) {
            return None;
        }
        let issued = i64::from_be_bytes(raw[1..9].try_into().ok()?);
        let registered = Uuid::from_slice(&raw[9..25]).ok()?;
        if registered != store_id {
            return None;
        }
        let age = issued_at_millis(now).saturating_sub(issued);
        (0..=CONTACT_TOKEN_MAX_AGE_SECONDS.saturating_mul(1000))
            .contains(&age)
            .then_some(age)
    }

    /// Seconds elapsed, rounded down from the millisecond-precision token age.
    #[must_use]
    pub fn age_seconds(&self, token: &str, store_id: Uuid, now: OffsetDateTime) -> Option<i64> {
        self.age_millis(token, store_id, now)
            .map(|millis| millis / 1000)
    }
}

fn issued_at_millis(at: OffsetDateTime) -> i64 {
    at.unix_timestamp()
        .saturating_mul(1000)
        .saturating_add(i64::from(at.millisecond()))
}

/// Submitted contact form data (validated before any storage).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactMessageInput {
    pub name: String,
    pub email: String,
    pub subject: ContactSubject,
    pub order_reference: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedContactMessage {
    pub name: String,
    pub email: String,
    pub subject: ContactSubject,
    pub order_reference: Option<String>,
    pub message: String,
}

fn invalid(field: &str, message: &str) -> GelyanError {
    let mut fields = BTreeMap::new();
    fields.insert(field.to_owned(), vec![message.to_owned()]);
    GelyanError::Validation {
        code: "invalid_contact_message".to_owned(),
        message: "contact message is invalid".to_owned(),
        fields,
    }
}

/// Validate one submission (before rate limiting so malformed input cannot fill counters).
pub fn validate_contact_message(
    input: &ContactMessageInput,
) -> Result<ValidatedContactMessage, GelyanError> {
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
        return Err(invalid(
            "name",
            "le nom est obligatoire (100 caractères maximum)",
        ));
    }
    let email = input.email.trim();
    if !crate::mail::settings::is_valid_email(email) || email.len() > 254 {
        return Err(invalid("email", "l’adresse e-mail est invalide"));
    }
    let message = input.message.trim();
    if message.is_empty() || message.chars().count() > 5000 {
        return Err(invalid(
            "message",
            "le message est obligatoire (5 000 caractères maximum)",
        ));
    }
    if message.chars().any(|c| c == '\0') {
        return Err(invalid(
            "message",
            "le message contient des caractères interdits",
        ));
    }
    let order_reference = input
        .order_reference
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    if order_reference
        .as_deref()
        .is_some_and(|v| v.chars().count() > 120 || v.chars().any(char::is_control))
    {
        return Err(invalid(
            "order_reference",
            "la référence de commande est limitée à 120 caractères",
        ));
    }
    Ok(ValidatedContactMessage {
        name: name.to_owned(),
        email: email.to_owned(),
        subject: input.subject,
        order_reference,
        message: message.to_owned(),
    })
}

/// Random nonce hashed with a derived key: one-way counter key, never the raw address or IP.
#[must_use]
pub fn hashed_counter_key(secret: &[u8; 32], value: &str) -> [u8; 32] {
    let mut mac = <HmacSha256 as KeyInit>::new_from_slice(secret)
        .unwrap_or_else(|_| unreachable!("HMAC accepts keys of any length"));
    mac.update(value.trim().to_ascii_lowercase().as_bytes());
    let mut out = [0_u8; 32];
    out.copy_from_slice(&mac.finalize().into_bytes());
    out
}

/// Stored message returned to the Admin; `email` is masked when `email_masked` is true.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactMessageView {
    pub id: Uuid,
    pub store_id: Uuid,
    pub name: String,
    pub email: String,
    pub email_masked: bool,
    pub subject: String,
    pub subject_label: String,
    pub order_reference: Option<String>,
    pub order_id: Option<Uuid>,
    pub message: String,
    pub created_at: OffsetDateTime,
    pub handled_at: Option<OffsetDateTime>,
    pub handled_by_admin_id: Option<Uuid>,
    pub handled_by_name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ContactMessagePage {
    pub messages: Vec<ContactMessageView>,
    pub total: i64,
    pub page: i64,
    pub page_size: i64,
    pub can_see_addresses: bool,
}

/// Mask an email address for roles without the customer-data permission.
#[must_use]
pub fn mask_contact_email(email: &str) -> String {
    crate::privacy::handling::mask_email(email)
}

fn view_from_row(
    row: &sqlx::postgres::PgRow,
    can_see_addresses: bool,
) -> Result<ContactMessageView, GelyanError> {
    let email: String = row.try_get("email").map_err(db_err)?;
    let subject: String = row.try_get("subject").map_err(db_err)?;
    let subject_label = ContactSubject::parse(&subject)
        .map(ContactSubject::label_fr)
        .unwrap_or("Autre")
        .to_owned();
    let first_name: Option<String> = row.try_get("first_name").map_err(db_err)?;
    let last_name: Option<String> = row.try_get("last_name").map_err(db_err)?;
    let admin_email: Option<String> = row.try_get("admin_email").map_err(db_err)?;
    let handled_by_name = match (first_name, last_name, admin_email) {
        (Some(first), Some(last), _) => Some(format!("{first} {last}")),
        (_, _, Some(email)) => Some(email),
        _ => None,
    };
    Ok(ContactMessageView {
        id: row.try_get("id").map_err(db_err)?,
        store_id: row.try_get("store_id").map_err(db_err)?,
        name: row.try_get("name").map_err(db_err)?,
        email: if can_see_addresses {
            email
        } else {
            mask_contact_email(&email)
        },
        email_masked: !can_see_addresses,
        subject,
        subject_label,
        order_reference: row.try_get("order_reference").map_err(db_err)?,
        order_id: row.try_get("order_id").map_err(db_err)?,
        message: row.try_get("message").map_err(db_err)?,
        created_at: row.try_get("created_at").map_err(db_err)?,
        handled_at: row.try_get("handled_at").map_err(db_err)?,
        handled_by_admin_id: row.try_get("handled_by_admin_id").map_err(db_err)?,
        handled_by_name,
    })
}

const VIEW_SELECT: &str = r#"
SELECT m.id, m.store_id, m.name, m.email, m.subject, m.order_reference, m.message,
       m.created_at, m.handled_at, m.handled_by_admin_id,
       a.first_name, a.last_name, a.email AS admin_email,
       o.id AS order_id
FROM contact_messages m
LEFT JOIN admin_users a ON a.id = m.handled_by_admin_id
LEFT JOIN LATERAL (
    SELECT id FROM orders
    WHERE order_number = m.order_reference
      AND store_id = m.store_id
      AND lower(customer_email) = lower(m.email)
    ORDER BY created_at DESC LIMIT 1
) o ON TRUE
"#;

/// One page of messages of a store. Roles without the customer-data permission only see masked
/// addresses and cannot search by address.
pub async fn list_contact_messages(
    pool: &PgPool,
    store_id: Uuid,
    role_code: &str,
    page: i64,
    handled: Option<bool>,
    q: Option<&str>,
) -> Result<ContactMessagePage, GelyanError> {
    let page = page.clamp(1, 100_000);
    let page_size = 50_i64;
    let full = can_manage_customers(role_code);
    let q = q
        .map(str::trim)
        .filter(|v| !v.is_empty() && v.chars().count() <= 100)
        .map(str::to_owned);
    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM contact_messages m
         WHERE m.store_id = $1
           AND ($2::boolean IS NULL OR (m.handled_at IS NOT NULL) = $2)
           AND ($3::text IS NULL
             OR lower(m.name) LIKE '%' || lower($3) || '%'
             OR ($4 AND (lower(m.email) LIKE '%' || lower($3) || '%'
                     OR COALESCE(lower(m.order_reference), '') LIKE '%' || lower($3) || '%')))",
    )
    .bind(store_id)
    .bind(handled)
    .bind(&q)
    .bind(full)
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "{VIEW_SELECT}
         WHERE m.store_id = $1
           AND ($2::boolean IS NULL OR (m.handled_at IS NOT NULL) = $2)
           AND ($3::text IS NULL
             OR lower(m.name) LIKE '%' || lower($3) || '%'
             OR ($4 AND (lower(m.email) LIKE '%' || lower($3) || '%'
                     OR COALESCE(lower(m.order_reference), '') LIKE '%' || lower($3) || '%')))
         ORDER BY m.created_at DESC, m.id DESC
         LIMIT $5 OFFSET $6"
    )))
    .bind(store_id)
    .bind(handled)
    .bind(&q)
    .bind(full)
    .bind(page_size)
    .bind((page - 1) * page_size)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let messages = rows
        .iter()
        .map(|r| view_from_row(r, full))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ContactMessagePage {
        messages,
        total,
        page,
        page_size,
        can_see_addresses: full,
    })
}

/// Mark a message handled (or undo it). Logged by the caller with the actor.
pub async fn mark_contact_message_handled(
    pool: &PgPool,
    store_id: Uuid,
    id: Uuid,
    handled: bool,
    actor: Uuid,
    role_code: &str,
) -> Result<ContactMessageView, GelyanError> {
    let updated = sqlx::query(
        "UPDATE contact_messages
         SET handled_at = CASE WHEN $3 THEN COALESCE(handled_at, now()) ELSE NULL END,
             handled_by_admin_id = CASE WHEN $3 THEN COALESCE(handled_by_admin_id, $4) ELSE NULL END
         WHERE id = $1 AND store_id = $2",
    )
    .bind(id)
    .bind(store_id)
    .bind(handled)
    .bind(actor)
    .execute(pool)
    .await
    .map_err(db_err)?
    .rows_affected();
    if updated != 1 {
        return Err(GelyanError::NotFound {
            resource: format!("contact message '{id}'"),
        });
    }
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "{VIEW_SELECT} WHERE m.id = $1"
    )))
    .bind(id)
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    view_from_row(&row, can_manage_customers(role_code))
}

/// Message creation: store the row and enqueue the merchant email intent in ONE transaction.
/// A missing merchant contact address is refused before anything is stored.
pub async fn create_contact_message(
    pool: &PgPool,
    store_id: Uuid,
    input: &ValidatedContactMessage,
    now: OffsetDateTime,
) -> Result<Uuid, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let scope = sqlx::query(
        "SELECT s.channel_id, s.base_url, c.legal_entity_id, le.contact_email
         FROM stores s
         JOIN channels c ON c.id = s.channel_id
         JOIN legal_entities le ON le.id = c.legal_entity_id
         WHERE s.id = $1",
    )
    .bind(store_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("store '{store_id}'"),
    })?;
    let channel_id: Uuid = scope.try_get("channel_id").map_err(db_err)?;
    let base_url: String = scope.try_get("base_url").map_err(db_err)?;
    let legal_entity_id: Uuid = scope.try_get("legal_entity_id").map_err(db_err)?;
    let merchant_email: String = scope.try_get("contact_email").map_err(db_err)?;
    if !crate::mail::settings::is_valid_email(&merchant_email) {
        return Err(GelyanError::Conflict {
            code: "merchant_contact_email_unavailable".to_owned(),
            message: "le commerçant n’a pas configuré d’adresse de contact valide".to_owned(),
        });
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO contact_messages (store_id, name, email, subject, order_reference, message, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         RETURNING id",
    )
    .bind(store_id)
    .bind(&input.name)
    .bind(&input.email)
    .bind(input.subject.as_str())
    .bind(&input.order_reference)
    .bind(&input.message)
    .bind(now)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    let intent = EmailIntent {
        template: EmailTemplateId::ContactMessage,
        recipient_role: RecipientRole::MerchantContact,
        recipient_email: merchant_email,
        legal_entity_id,
        channel_id,
        store_id,
        payload: serde_json::json!({ "contact_message_id": id }),
        event_id: id,
        message_id: stable_message_id("contact-message", id, &base_url),
    };
    enqueue_email_tx(&mut tx, &intent).await?;
    tx.commit().await.map_err(db_err)?;
    Ok(id)
}

/// Retention: delete messages 12 months after handling (default) or 18 months after receipt
/// when never handled, using each store's settings. The cutoffs are computed inside the SQL
/// helper from the server clock and the scoped settings, so no caller-supplied date can erase
/// recent messages.
pub async fn purge_contact_messages(pool: &PgPool) -> Result<u64, GelyanError> {
    let stores: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM stores")
        .fetch_all(pool)
        .await
        .map_err(db_err)?;
    let mut total = 0_u64;
    for store_id in stores {
        let deleted: i64 = sqlx::query_scalar("SELECT contact_purge_messages($1)")
            .bind(store_id)
            .fetch_one(pool)
            .await
            .map_err(db_err)?;
        total += deleted.max(0) as u64;
    }
    Ok(total)
}

/// One-way hash of an address for the P1.3c export document (used only for verification logs).
#[must_use]
pub fn fingerprint(value: &str) -> String {
    let digest = Sha256::digest(value.trim().to_ascii_lowercase().as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "contact messages database error");
    GelyanError::Internal {
        message: "contact messages database error".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::Duration;

    #[test]
    fn subjects_match_the_four_offered_choices() {
        for subject in ContactSubject::ALL {
            assert_eq!(ContactSubject::parse(subject.as_str()), Some(subject));
            assert!(!subject.label_fr().is_empty());
        }
        assert_eq!(ContactSubject::parse("unknown"), None);
    }

    #[test]
    fn contact_validation_bounds_and_plain_text() {
        let base = ContactMessageInput {
            name: "Léa".to_owned(),
            email: "lea@example.invalid".to_owned(),
            subject: ContactSubject::Product,
            order_reference: None,
            message: "Bonjour".to_owned(),
        };
        assert!(validate_contact_message(&base).is_ok());
        let mut long_name = base.clone();
        long_name.name = "a".repeat(101);
        assert!(validate_contact_message(&long_name).is_err());
        let mut bad_email = base.clone();
        bad_email.email = "not-an-email".to_owned();
        assert!(validate_contact_message(&bad_email).is_err());
        let mut too_long = base.clone();
        too_long.message = "a".repeat(5001);
        assert!(validate_contact_message(&too_long).is_err());
        let mut injected = base;
        injected.email = "lea@example.invalid\r\nBcc: x@example.invalid".to_owned();
        assert!(validate_contact_message(&injected).is_err());
    }

    #[test]
    fn signed_duration_token_is_bound_to_store_and_age() {
        let key = ContactTokenKey::new([9; 32]);
        let store = Uuid::now_v7();
        let issued = OffsetDateTime::UNIX_EPOCH;
        let token = key.issue(store, issued);
        assert_eq!(
            key.age_seconds(&token, store, issued + Duration::seconds(2)),
            Some(2)
        );
        assert_eq!(key.age_seconds(&token, Uuid::now_v7(), issued), None);
        assert_eq!(key.age_seconds("not-a-token", store, issued), None);
        let mut tampered = URL_SAFE_NO_PAD.decode(&token).unwrap();
        tampered[2] ^= 1;
        assert_eq!(
            key.age_seconds(&URL_SAFE_NO_PAD.encode(tampered), store, issued),
            None
        );
        assert_eq!(
            key.age_seconds(
                &token,
                store,
                issued + Duration::seconds(CONTACT_TOKEN_MAX_AGE_SECONDS + 1)
            ),
            None
        );
    }

    #[test]
    fn minimum_fill_delay_has_millisecond_precision() {
        let key = ContactTokenKey::new([4; 32]);
        let store = Uuid::now_v7();
        let issued = OffsetDateTime::UNIX_EPOCH + Duration::milliseconds(10_950);
        let token = key.issue(store, issued);
        assert_eq!(
            key.age_millis(&token, store, issued + Duration::milliseconds(2_060)),
            Some(2_060),
            "a submission after 2.060s is still too fast"
        );
        assert_eq!(
            key.age_millis(&token, store, issued + Duration::milliseconds(2_999)),
            Some(2_999)
        );
        assert_eq!(
            key.age_millis(&token, store, issued + Duration::milliseconds(3_000)),
            Some(3_000),
            "exactly three seconds is accepted"
        );
    }

    #[test]
    fn masking_keeps_the_domain_and_hides_the_local_part() {
        assert_eq!(
            mask_contact_email("lea.martin@example.fr"),
            "l•••@example.fr"
        );
    }
}

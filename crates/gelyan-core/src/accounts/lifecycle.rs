//! Registration, verification, sign-in, reset, profile, password and e-mail changes (spec §2–§3).
//!
//! Public answers never depend on whether an address has an account: registration, reset and
//! verification-resend requests always succeed with the same empty outcome, and every sign-in
//! computes exactly one Argon2 verification (a fixed dummy hash for unknown addresses).

use std::net::IpAddr;

use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use super::mail::enqueue_account_mail_tx;
use super::password_policy::{self, PolicyViolation};
use super::sessions::{ClientInfo, SessionToken, open_session_tx, revoke_all};
use super::throttle;
use super::{
    AccountError, AccountsService, EMAIL_CHANGE_RESET_EMBARGO, EMAIL_CHANGE_TTL,
    EMAIL_VERIFICATION_TTL, PASSWORD_RESET_TTL, StoreScope, TokenPurpose, is_valid_siren,
    normalize_account_email, normalize_vat_number, opt_trim,
};
use crate::auth::{
    DUMMY_ARGON2ID_HASH, hash_password_off_runtime, needs_rehash, verify_password_off_runtime,
};
use crate::cart::hash_opaque_token;
use crate::mail::account::AccountMailIds;
use crate::mail::outbox::EmailTemplateId;

/// Silent quota of reset (and verification-resend) requests per address.
pub const RESET_PER_ADDRESS_PER_HOUR: i32 = 3;
/// Silent quota of reset requests per client IP.
pub const RESET_PER_IP_PER_HOUR: i32 = 20;
/// Silent quota of "account exists" notices per address (registration replays).
pub const ACCOUNT_EXISTS_PER_ADDRESS_PER_HOUR: i32 = 3;
const HOUR: Duration = Duration::hours(1);
const NAME_MAX: usize = 100;

/// Registration input (spec §3: no gender, birth date or title).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RegistrationInput {
    pub email: String,
    pub password: String,
    pub first_name: String,
    pub last_name: String,
    pub company_name: Option<String>,
    pub siren: Option<String>,
    pub vat_number: Option<String>,
    /// Order confirmation page offer: the order to attach once the address is verified,
    /// proved by the checkout token the confirmation page holds.
    pub order_id: Option<Uuid>,
    pub order_token: Option<String>,
}

/// What a password-reset request did. The public endpoint hides it; the Admin shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetOutcome {
    /// A link was queued to the registered address.
    Queued,
    /// Within 72 hours of an email change: nothing is sent until `until` (spec §3).
    Embargoed { until: OffsetDateTime },
    /// Unknown or deactivated account: nothing is sent.
    Skipped,
}

/// Editable profile.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProfilePatch {
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    /// `Some("")` clears the field.
    pub phone: Option<String>,
    pub company_name: Option<String>,
    pub siren: Option<String>,
    pub vat_number: Option<String>,
}

/// Profile as shown to its holder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CustomerProfile {
    pub id: Uuid,
    pub email: String,
    pub first_name: String,
    pub last_name: String,
    pub phone: Option<String>,
    pub company_name: Option<String>,
    pub siren: Option<String>,
    pub vat_number: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// An e-mail change is waiting for confirmation (the new address is not repeated).
    pub email_change_pending: bool,
}

/// A successful sign-in (or verification, or reset): a fresh session.
#[derive(Debug, Clone)]
pub struct SignedIn {
    pub token: SessionToken,
    pub session_id: Uuid,
    pub customer_id: Uuid,
}

struct AccountRow {
    id: Uuid,
    email: String,
    password_hash: String,
    is_active: bool,
    email_verified_at: Option<OffsetDateTime>,
    email_changed_at: Option<OffsetDateTime>,
}

async fn find_account<'e>(
    db: impl sqlx::PgExecutor<'e>,
    channel_id: Uuid,
    email: &str,
) -> Result<Option<AccountRow>, AccountError> {
    #[allow(clippy::type_complexity)]
    let row: Option<(
        Uuid,
        String,
        String,
        bool,
        Option<OffsetDateTime>,
        Option<OffsetDateTime>,
    )> = sqlx::query_as(
        "SELECT id, email, password_hash, is_active, email_verified_at, email_changed_at
               FROM customers
              WHERE channel_id = $1 AND LOWER(email) = LOWER($2) AND anonymized_at IS NULL",
    )
    .bind(channel_id)
    .bind(email.trim())
    .fetch_optional(db)
    .await?;
    Ok(row.map(
        |(id, email, password_hash, is_active, email_verified_at, email_changed_at)| AccountRow {
            id,
            email,
            password_hash,
            is_active,
            email_verified_at,
            email_changed_at,
        },
    ))
}

fn policy(password: &str, email: &str) -> Result<(), AccountError> {
    let violations = password_policy::evaluate(password, Some(email));
    if violations.is_empty() {
        Ok(())
    } else {
        Err(AccountError::PasswordPolicy(violations))
    }
}

fn names(first: &str, last: &str) -> Result<(String, String), AccountError> {
    let first = first.trim();
    let last = last.trim();
    let mut fields = std::collections::BTreeMap::new();
    for (key, value) in [("first_name", first), ("last_name", last)] {
        if value.is_empty() {
            fields.insert(key.to_owned(), vec!["must not be empty".to_owned()]);
        } else if value.chars().count() > NAME_MAX || value.chars().any(char::is_control) {
            fields.insert(key.to_owned(), vec!["is too long or invalid".to_owned()]);
        }
    }
    if fields.is_empty() {
        Ok((first.to_owned(), last.to_owned()))
    } else {
        Err(AccountError::Validation {
            code: "validation_failed",
            fields,
        })
    }
}

fn business_ids(
    siren: Option<&str>,
    vat: Option<&str>,
) -> Result<(Option<String>, Option<String>), AccountError> {
    let siren = opt_trim(siren, 32).map(|s| s.replace(' ', ""));
    if let Some(s) = &siren
        && !is_valid_siren(s)
    {
        return Err(AccountError::field(
            "validation_failed",
            "siren",
            "must be 9 digits with a valid check digit",
        ));
    }
    let vat = match opt_trim(vat, 32) {
        Some(v) => Some(normalize_vat_number(&v).ok_or_else(|| {
            AccountError::field(
                "validation_failed",
                "vat_number",
                "must be a 2-letter country code followed by 2 to 13 letters or digits",
            )
        })?),
        None => None,
    };
    Ok((siren, vat))
}

/// Lock the account row before reading or replacing its credentials. Every writer of
/// `customer_tokens` takes this lock first (issue, consume, revoke), so two concurrent requests
/// for one account are serialised in the same order and never race on the one-open-link index.
pub(crate) async fn lock_account_tx(
    tx: &mut Transaction<'_, Postgres>,
    customer_id: Uuid,
) -> Result<(), AccountError> {
    sqlx::query("SELECT id FROM customers WHERE id = $1 FOR UPDATE")
        .bind(customer_id)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(())
}

/// Replace the open credential of `purpose` with a new one (spec §8: issuing deletes the
/// previous one in the same transaction). Returns its id.
pub(crate) async fn issue_customer_token_tx(
    svc: &AccountsService,
    tx: &mut Transaction<'_, Postgres>,
    customer_id: Uuid,
    purpose: TokenPurpose,
    target_email: Option<&str>,
    now: OffsetDateTime,
) -> Result<Uuid, AccountError> {
    let Some(db_purpose) = purpose.db_purpose() else {
        return Err(AccountError::TokenInvalid);
    };
    lock_account_tx(tx, customer_id).await?;
    let ttl = match purpose {
        TokenPurpose::EmailVerification => EMAIL_VERIFICATION_TTL,
        TokenPurpose::PasswordReset => PASSWORD_RESET_TTL,
        _ => EMAIL_CHANGE_TTL,
    };
    sqlx::query(
        "DELETE FROM customer_tokens WHERE customer_id = $1 AND purpose = $2 AND consumed_at IS NULL",
    )
    .bind(customer_id)
    .bind(db_purpose)
    .execute(&mut **tx)
    .await?;
    let id = Uuid::now_v7();
    let token = svc.keys.tokens.issue(purpose, id);
    sqlx::query(
        "INSERT INTO customer_tokens (id, customer_id, purpose, token_hash, target_email,
                                      expires_at, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(id)
    .bind(customer_id)
    .bind(db_purpose)
    .bind(token.digest())
    .bind(target_email)
    .bind(now + ttl)
    .bind(now)
    .execute(&mut **tx)
    .await?;
    Ok(id)
}

/// Lock and consume an open credential. `None` for every failure reason (spec §9: one code).
/// The account row is locked first, like every other credential writer.
async fn consume_token_tx(
    svc: &AccountsService,
    tx: &mut Transaction<'_, Postgres>,
    purpose: TokenPurpose,
    raw: &str,
    now: OffsetDateTime,
) -> Result<Option<(Uuid, Option<String>)>, AccountError> {
    let Some(id) = svc.keys.tokens.open(purpose, raw) else {
        return Ok(None);
    };
    let owner: Option<Uuid> =
        sqlx::query_scalar("SELECT customer_id FROM customer_tokens WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?;
    let Some(owner) = owner else {
        return Ok(None);
    };
    lock_account_tx(tx, owner).await?;
    let row: Option<(Uuid, Option<String>)> = sqlx::query_as(
        "UPDATE customer_tokens t SET consumed_at = $4
           FROM customers c
          WHERE t.id = $1 AND t.token_hash = $2 AND t.purpose = $3
            AND t.consumed_at IS NULL AND t.expires_at > $4
            AND c.id = t.customer_id AND c.anonymized_at IS NULL
          RETURNING t.customer_id, t.target_email",
    )
    .bind(id)
    .bind(super::tokens::digest(raw))
    .bind(purpose.db_purpose())
    .bind(now)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row)
}

/// Attach the guest order proven at registration (confirmation-page offer) once the mailbox is
/// proven, and forget the pending link. The order must still be a guest order of that very
/// address and outside the restricted archive.
async fn attach_pending_order_tx(
    tx: &mut Transaction<'_, Postgres>,
    customer_id: Uuid,
) -> Result<(), AccountError> {
    sqlx::query(
        "UPDATE orders o SET customer_id = c.id, is_guest_order = FALSE, updated_at = now()
           FROM customers c
          WHERE c.id = $1 AND o.id = c.pending_order_id
            AND o.customer_id IS NULL AND LOWER(o.customer_email) = LOWER(c.email)
            AND o.channel_id = c.channel_id
            AND o.restricted_at IS NULL AND o.anonymized_at IS NULL",
    )
    .bind(customer_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query("UPDATE customers SET pending_order_id = NULL WHERE id = $1")
        .bind(customer_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn mark_login_tx(
    tx: &mut Transaction<'_, Postgres>,
    customer_id: Uuid,
    now: OffsetDateTime,
) -> Result<(), AccountError> {
    sqlx::query("UPDATE customers SET last_login_at = $2 WHERE id = $1")
        .bind(customer_id)
        .bind(now)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

impl AccountsService {
    fn login_subject(&self, channel_id: Uuid, email: &str) -> super::ThrottleSubject {
        self.keys.throttle.subject("login", channel_id, email)
    }

    fn ip_subject(
        &self,
        scope: &str,
        channel_id: Uuid,
        ip: Option<IpAddr>,
    ) -> Option<super::ThrottleSubject> {
        ip.map(|ip| {
            self.keys
                .throttle
                .subject(scope, channel_id, &ip.to_canonical().to_string())
        })
    }

    /// `POST /customer/registrations`. Always `Ok(())` once the input is well formed, whether
    /// or not the address already has an account.
    pub async fn register(
        &self,
        scope: &StoreScope,
        input: &RegistrationInput,
    ) -> Result<(), AccountError> {
        let email = normalize_account_email(&input.email)?;
        let (first_name, last_name) = names(&input.first_name, &input.last_name)?;
        let (siren, vat) = business_ids(input.siren.as_deref(), input.vat_number.as_deref())?;
        policy(&input.password, &email)?;
        let company = opt_trim(input.company_name.as_deref(), 200);
        // One Argon2 computation on every path (levels the response time).
        let hash = hash_password_off_runtime(&input.password).await?;
        let now = self.now();

        let mut tx = self.pool.begin().await?;
        // Serialise registrations of one address so two concurrent requests cannot both pass
        // the existence check (the unique index would turn the loser into an error).
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 41))")
            .bind(format!(
                "{}:{}",
                scope.channel_id,
                email.to_ascii_lowercase()
            ))
            .execute(&mut *tx)
            .await?;
        if let Some(existing) = find_account(&mut *tx, scope.channel_id, &email).await? {
            let subject =
                self.keys
                    .throttle
                    .subject("account_exists", scope.channel_id, &existing.email);
            tx.commit().await?;
            if existing.is_active
                && throttle::consume_quota(
                    &self.pool,
                    &subject,
                    ACCOUNT_EXISTS_PER_ADDRESS_PER_HOUR,
                    HOUR,
                    now,
                )
                .await?
            {
                let mut tx = self.pool.begin().await?;
                enqueue_account_mail_tx(
                    &mut tx,
                    EmailTemplateId::AccountExists,
                    scope,
                    &existing.email,
                    AccountMailIds {
                        customer_id: existing.id,
                        customer_token_id: None,
                    },
                    Uuid::now_v7(),
                )
                .await?;
                tx.commit().await?;
            }
            return Ok(());
        }

        let order_id = self.provable_order(&mut tx, scope, input, &email).await?;
        let customer_id: Uuid = sqlx::query_scalar(
            "INSERT INTO customers (channel_id, group_id, email, password_hash, first_name, last_name,
                                    company_name, siren, vat_number, pending_order_id,
                                    created_at, updated_at)
             VALUES ($1, (SELECT id FROM customer_groups WHERE code = 'general'), $2, $3, $4, $5,
                     $6, $7, $8, $9, $10, $10)
             RETURNING id",
        )
        .bind(scope.channel_id)
        .bind(&email)
        .bind(&hash)
        .bind(&first_name)
        .bind(&last_name)
        .bind(&company)
        .bind(&siren)
        .bind(&vat)
        .bind(order_id)
        .bind(now)
        .fetch_one(&mut *tx)
        .await?;
        let token_id = issue_customer_token_tx(
            self,
            &mut tx,
            customer_id,
            TokenPurpose::EmailVerification,
            None,
            now,
        )
        .await?;
        enqueue_account_mail_tx(
            &mut tx,
            EmailTemplateId::EmailVerification,
            scope,
            &email,
            AccountMailIds {
                customer_id,
                customer_token_id: Some(token_id),
            },
            token_id,
        )
        .await?;
        tx.commit().await?;
        tracing::info!(target: "gelyan::audit", %customer_id, "customer account registered");
        Ok(())
    }

    /// The guest order of the confirmation page, if the request proves it and the address is
    /// the order's own contact address.
    async fn provable_order(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        scope: &StoreScope,
        input: &RegistrationInput,
        email: &str,
    ) -> Result<Option<Uuid>, AccountError> {
        let (Some(order_id), Some(token)) = (input.order_id, input.order_token.as_deref()) else {
            return Ok(None);
        };
        if token.trim().is_empty() || token.len() > 128 {
            return Ok(None);
        }
        let found: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM orders
              WHERE id = $1 AND channel_id = $2 AND tracking_token_hash = $3
                AND customer_id IS NULL AND LOWER(customer_email) = LOWER($4)
                AND restricted_at IS NULL AND anonymized_at IS NULL",
        )
        .bind(order_id)
        .bind(scope.channel_id)
        .bind(hash_opaque_token(token.trim()))
        .bind(email)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(found)
    }

    /// `POST /customer/email-verifications`: check the account password, consume the link, mark
    /// the address verified, attach the confirmation-page order if any, and open a session.
    ///
    /// The password is required so that following a link received for an account someone else
    /// registered with this address never signs its holder into that account (pre-registration
    /// takeover); such a holder uses « mot de passe oublié », which replaces the password.
    pub async fn verify_email(
        &self,
        scope: &StoreScope,
        raw_token: &str,
        password: &str,
        client: &ClientInfo,
    ) -> Result<SignedIn, AccountError> {
        let now = self.now();
        self.check_link_password(
            scope,
            TokenPurpose::EmailVerification,
            raw_token,
            password,
            now,
        )
        .await?;
        let mut tx = self.pool.begin().await?;
        let Some((customer_id, _)) = consume_token_tx(
            self,
            &mut tx,
            TokenPurpose::EmailVerification,
            raw_token,
            now,
        )
        .await?
        else {
            return Err(AccountError::TokenInvalid);
        };
        let email: Option<String> = sqlx::query_scalar(
            "UPDATE customers SET email_verified_at = COALESCE(email_verified_at, $2), updated_at = $2
              WHERE id = $1 AND is_active AND anonymized_at IS NULL
              RETURNING email",
        )
        .bind(customer_id)
        .bind(now)
        .fetch_optional(&mut *tx)
        .await?;
        if email.is_none() {
            return Err(AccountError::TokenInvalid);
        }
        attach_pending_order_tx(&mut tx, customer_id).await?;
        mark_login_tx(&mut tx, customer_id, now).await?;
        let (token, session_id) = open_session_tx(&mut tx, customer_id, client, now).await?;
        tx.commit().await?;
        tracing::info!(target: "gelyan::audit", %customer_id, "customer email verified");
        Ok(SignedIn {
            token,
            session_id,
            customer_id,
        })
    }

    /// Before a link that opens a session is consumed: the link must be live for this channel and
    /// the account password must match, under the login throttle. A wrong password leaves the
    /// link usable.
    async fn check_link_password(
        &self,
        scope: &StoreScope,
        purpose: TokenPurpose,
        raw_token: &str,
        password: &str,
        now: OffsetDateTime,
    ) -> Result<(), AccountError> {
        let db_purpose = purpose.db_purpose().ok_or(AccountError::TokenInvalid)?;
        let id = self
            .keys
            .tokens
            .open(purpose, raw_token)
            .ok_or(AccountError::TokenInvalid)?;
        let pending: Option<(String, String)> = sqlx::query_as(
            "SELECT c.email, c.password_hash FROM customer_tokens t JOIN customers c ON c.id = t.customer_id
              WHERE t.id = $1 AND t.token_hash = $2 AND t.purpose = $5
                AND t.consumed_at IS NULL AND t.expires_at > $3
                AND c.is_active AND c.anonymized_at IS NULL AND c.channel_id = $4",
        )
        .bind(id)
        .bind(super::tokens::digest(raw_token))
        .bind(now)
        .bind(scope.channel_id)
        .bind(db_purpose)
        .fetch_optional(&self.pool)
        .await?;
        let (email, hash) = pending.ok_or(AccountError::TokenInvalid)?;
        let subject = self.login_subject(scope.channel_id, &email);
        if let Some(retry_after_secs) = throttle::reserve(&self.pool, &subject, now).await? {
            return Err(AccountError::TooManyAttempts { retry_after_secs });
        }
        if password.chars().count() > password_policy::MAX_PASSWORD_CHARS
            || !verify_password_off_runtime(password, &hash).await?
        {
            return Err(AccountError::InvalidCredentials);
        }
        throttle::clear(&self.pool, &subject).await?;
        Ok(())
    }

    /// `POST /customer/email-verifications/resend`: generic, silent quota.
    pub async fn resend_verification(
        &self,
        scope: &StoreScope,
        raw_email: &str,
        ip: Option<IpAddr>,
    ) -> Result<(), AccountError> {
        let Ok(email) = normalize_account_email(raw_email) else {
            return Ok(());
        };
        if !self.reset_quota(scope, &email, ip).await? {
            return Ok(());
        }
        let now = self.now();
        let mut tx = self.pool.begin().await?;
        if let Some(account) = find_account(&mut *tx, scope.channel_id, &email).await?
            && account.is_active
            && account.email_verified_at.is_none()
        {
            self.send_verification_tx(&mut tx, scope, &account, now)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn send_verification_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        scope: &StoreScope,
        account: &AccountRow,
        now: OffsetDateTime,
    ) -> Result<(), AccountError> {
        // The confirmation-page order stays on the account (`pending_order_id`), whatever
        // happened to earlier links.
        let token_id = issue_customer_token_tx(
            self,
            tx,
            account.id,
            TokenPurpose::EmailVerification,
            None,
            now,
        )
        .await?;
        enqueue_account_mail_tx(
            tx,
            EmailTemplateId::EmailVerification,
            scope,
            &account.email,
            AccountMailIds {
                customer_id: account.id,
                customer_token_id: Some(token_id),
            },
            token_id,
        )
        .await
    }

    /// `POST /customer/sessions`: sign in.
    pub async fn login(
        &self,
        scope: &StoreScope,
        raw_email: &str,
        password: &str,
        client: &ClientInfo,
    ) -> Result<SignedIn, AccountError> {
        let now = self.now();
        let email = match normalize_account_email(raw_email) {
            Ok(email) if password.chars().count() <= password_policy::MAX_PASSWORD_CHARS => email,
            _ => {
                let _ = verify_password_off_runtime(password, DUMMY_ARGON2ID_HASH).await?;
                return Err(AccountError::InvalidCredentials);
            }
        };
        let subject = self.login_subject(scope.channel_id, &email);
        // Counted before the hash is checked: parallel guesses cannot slip past the delay.
        if let Some(retry_after_secs) = throttle::reserve(&self.pool, &subject, now).await? {
            return Err(AccountError::TooManyAttempts { retry_after_secs });
        }
        let account = find_account(&self.pool, scope.channel_id, &email).await?;
        let hash = account
            .as_ref()
            .map_or(DUMMY_ARGON2ID_HASH, |a| a.password_hash.as_str());
        let valid = verify_password_off_runtime(password, hash).await?;
        let Some(account) = account.filter(|a| valid && a.is_active) else {
            return Err(AccountError::InvalidCredentials);
        };
        throttle::clear(&self.pool, &subject).await?;
        if account.email_verified_at.is_none() {
            return Err(AccountError::EmailNotVerified);
        }
        let rehash = if needs_rehash(&account.password_hash) {
            Some(hash_password_off_runtime(password).await?)
        } else {
            None
        };
        let mut tx = self.pool.begin().await?;
        if let Some(new_hash) = rehash {
            sqlx::query(
                "UPDATE customers SET password_hash = $2 WHERE id = $1 AND password_hash = $3",
            )
            .bind(account.id)
            .bind(new_hash)
            .bind(&account.password_hash)
            .execute(&mut *tx)
            .await?;
        }
        mark_login_tx(&mut tx, account.id, now).await?;
        let (token, session_id) = open_session_tx(&mut tx, account.id, client, now).await?;
        tx.commit().await?;
        tracing::info!(target: "gelyan::audit", customer_id = %account.id, "customer login");
        Ok(SignedIn {
            token,
            session_id,
            customer_id: account.id,
        })
    }

    async fn reset_quota(
        &self,
        scope: &StoreScope,
        email: &str,
        ip: Option<IpAddr>,
    ) -> Result<bool, AccountError> {
        let now = self.now();
        let address = self.keys.throttle.subject("reset", scope.channel_id, email);
        if let Some(ip_subject) = self.ip_subject("reset-ip", scope.channel_id, ip)
            && !throttle::consume_quota(&self.pool, &ip_subject, RESET_PER_IP_PER_HOUR, HOUR, now)
                .await?
        {
            return Ok(false);
        }
        throttle::consume_quota(&self.pool, &address, RESET_PER_ADDRESS_PER_HOUR, HOUR, now).await
    }

    /// `POST /customer/password-resets`: generic outcome whatever the address.
    pub async fn request_password_reset(
        &self,
        scope: &StoreScope,
        raw_email: &str,
        ip: Option<IpAddr>,
    ) -> Result<(), AccountError> {
        let Ok(email) = normalize_account_email(raw_email) else {
            return Ok(());
        };
        if !self.reset_quota(scope, &email, ip).await? {
            return Ok(());
        }
        let now = self.now();
        // The public answer never tells whether a link left (no enumeration, spec §3).
        self.send_reset(scope, &email, now).await.map(|_| ())
    }

    /// Admin « renvoyer la confirmation »: a fresh verification link to an unverified account.
    pub(crate) async fn send_verification_to(
        &self,
        scope: &StoreScope,
        email: &str,
        now: OffsetDateTime,
    ) -> Result<(), AccountError> {
        let mut tx = self.pool.begin().await?;
        if let Some(account) = find_account(&mut *tx, scope.channel_id, email).await?
            && account.is_active
            && account.email_verified_at.is_none()
        {
            self.send_verification_tx(&mut tx, scope, &account, now)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Send the right link to an address, if it has an active account (also used by the Admin).
    pub(crate) async fn send_reset(
        &self,
        scope: &StoreScope,
        email: &str,
        now: OffsetDateTime,
    ) -> Result<ResetOutcome, AccountError> {
        let mut tx = self.pool.begin().await?;
        let Some(account) = find_account(&mut *tx, scope.channel_id, email).await? else {
            return Ok(ResetOutcome::Skipped);
        };
        if !account.is_active {
            return Ok(ResetOutcome::Skipped);
        }
        // An unverified account gets a real reset link too: using it proves the mailbox, sets a
        // password chosen by its holder and confirms the address (spec §11, pre-registration).
        if let Some(until) = account
            .email_changed_at
            .map(|changed| changed + EMAIL_CHANGE_RESET_EMBARGO)
            .filter(|until| account.email_verified_at.is_some() && now < *until)
        {
            tracing::info!(target: "gelyan::audit", customer_id = %account.id, "password reset embargoed after email change");
            return Ok(ResetOutcome::Embargoed { until });
        }
        let token_id = issue_customer_token_tx(
            self,
            &mut tx,
            account.id,
            TokenPurpose::PasswordReset,
            None,
            now,
        )
        .await?;
        enqueue_account_mail_tx(
            &mut tx,
            EmailTemplateId::PasswordReset,
            scope,
            &account.email,
            AccountMailIds {
                customer_id: account.id,
                customer_token_id: Some(token_id),
            },
            token_id,
        )
        .await?;
        tx.commit().await?;
        Ok(ResetOutcome::Queued)
    }

    /// `POST /customer/password-resets/confirm`.
    pub async fn confirm_password_reset(
        &self,
        scope: &StoreScope,
        raw_token: &str,
        new_password: &str,
        client: &ClientInfo,
    ) -> Result<SignedIn, AccountError> {
        // The link must be valid before the policy is evaluated (the policy needs the address).
        let id = self
            .keys
            .tokens
            .open(TokenPurpose::PasswordReset, raw_token)
            .ok_or(AccountError::TokenInvalid)?;
        let now = self.now();
        let email: Option<String> = sqlx::query_scalar(
            "SELECT c.email FROM customer_tokens t JOIN customers c ON c.id = t.customer_id
              WHERE t.id = $1 AND t.token_hash = $2 AND t.purpose = 'password_reset'
                AND t.consumed_at IS NULL AND t.expires_at > $3
                AND c.is_active AND c.anonymized_at IS NULL AND c.channel_id = $4",
        )
        .bind(id)
        .bind(super::tokens::digest(raw_token))
        .bind(now)
        .bind(scope.channel_id)
        .fetch_optional(&self.pool)
        .await?;
        let email = email.ok_or(AccountError::TokenInvalid)?;
        policy(new_password, &email)?;
        let hash = hash_password_off_runtime(new_password).await?;

        let mut tx = self.pool.begin().await?;
        let Some((customer_id, _)) =
            consume_token_tx(self, &mut tx, TokenPurpose::PasswordReset, raw_token, now).await?
        else {
            return Err(AccountError::TokenInvalid);
        };
        sqlx::query(
            "UPDATE customers SET password_hash = $2, password_changed_at = $3, updated_at = $3,
                    email_verified_at = COALESCE(email_verified_at, $3)
              WHERE id = $1",
        )
        .bind(customer_id)
        .bind(&hash)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        revoke_all(&mut *tx, customer_id, None, now).await?;
        // A reset proves the mailbox: the order of a pending confirmation-page offer is attached
        // as the verification link would have done (even if that link was already purged).
        attach_pending_order_tx(&mut tx, customer_id).await?;
        sqlx::query(
            "DELETE FROM customer_tokens WHERE customer_id = $1
                AND purpose IN ('password_reset', 'email_verification') AND consumed_at IS NULL",
        )
        .bind(customer_id)
        .execute(&mut *tx)
        .await?;
        self.notify_password_changed_tx(&mut tx, scope, customer_id, &email)
            .await?;
        mark_login_tx(&mut tx, customer_id, now).await?;
        let (token, session_id) = open_session_tx(&mut tx, customer_id, client, now).await?;
        tx.commit().await?;
        throttle::clear(&self.pool, &self.login_subject(scope.channel_id, &email)).await?;
        tracing::info!(target: "gelyan::audit", %customer_id, "customer password reset");
        Ok(SignedIn {
            token,
            session_id,
            customer_id,
        })
    }

    async fn notify_password_changed_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        scope: &StoreScope,
        customer_id: Uuid,
        email: &str,
    ) -> Result<(), AccountError> {
        enqueue_account_mail_tx(
            tx,
            EmailTemplateId::PasswordChanged,
            scope,
            email,
            AccountMailIds {
                customer_id,
                customer_token_id: None,
            },
            Uuid::now_v7(),
        )
        .await
    }

    /// Check the current password of a signed-in customer, under the login throttle.
    async fn check_current_password(
        &self,
        channel_id: Uuid,
        customer_id: Uuid,
        password: &str,
    ) -> Result<(String, String), AccountError> {
        let now = self.now();
        let row: Option<(String, String)> = sqlx::query_as(
            "SELECT email, password_hash FROM customers
              WHERE id = $1 AND channel_id = $2 AND is_active AND anonymized_at IS NULL",
        )
        .bind(customer_id)
        .bind(channel_id)
        .fetch_optional(&self.pool)
        .await?;
        let (email, hash) = row.ok_or(AccountError::SessionRequired)?;
        let subject = self.login_subject(channel_id, &email);
        if let Some(retry_after_secs) = throttle::reserve(&self.pool, &subject, now).await? {
            return Err(AccountError::TooManyAttempts { retry_after_secs });
        }
        if password.chars().count() > password_policy::MAX_PASSWORD_CHARS
            || !verify_password_off_runtime(password, &hash).await?
        {
            return Err(AccountError::InvalidCredentials);
        }
        throttle::clear(&self.pool, &subject).await?;
        Ok((email, hash))
    }

    /// `POST /customer/password`: requires the current password; revokes the other sessions and
    /// rotates the current one.
    pub async fn change_password(
        &self,
        scope: &StoreScope,
        session: &super::sessions::CustomerSession,
        current_password: &str,
        new_password: &str,
    ) -> Result<SessionToken, AccountError> {
        let (email, _) = self
            .check_current_password(session.channel_id, session.customer_id, current_password)
            .await?;
        policy(new_password, &email)?;
        let hash = hash_password_off_runtime(new_password).await?;
        let now = self.now();
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "UPDATE customers SET password_hash = $2, password_changed_at = $3, updated_at = $3
              WHERE id = $1",
        )
        .bind(session.customer_id)
        .bind(&hash)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        revoke_all(&mut *tx, session.customer_id, Some(session.session_id), now).await?;
        sqlx::query(
            "DELETE FROM customer_tokens WHERE customer_id = $1 AND purpose = 'password_reset'
                AND consumed_at IS NULL",
        )
        .bind(session.customer_id)
        .execute(&mut *tx)
        .await?;
        self.notify_password_changed_tx(&mut tx, scope, session.customer_id, &email)
            .await?;
        let token = Self::rotate_session_tx(&mut tx, session.session_id).await?;
        tx.commit().await?;
        tracing::info!(target: "gelyan::audit", customer_id = %session.customer_id, "customer password changed");
        Ok(token)
    }

    /// `POST /customer/email-change`: requires the current password; link to the new address,
    /// notice to the current one.
    pub async fn request_email_change(
        &self,
        scope: &StoreScope,
        session: &super::sessions::CustomerSession,
        current_password: &str,
        raw_new_email: &str,
    ) -> Result<(), AccountError> {
        let new_email = normalize_account_email(raw_new_email).map_err(|_| {
            AccountError::field(
                "validation_failed",
                "new_email",
                "must be a valid email address",
            )
        })?;
        let (email, _) = self
            .check_current_password(session.channel_id, session.customer_id, current_password)
            .await?;
        if new_email.eq_ignore_ascii_case(&email) {
            return Err(AccountError::field(
                "validation_failed",
                "new_email",
                "must differ from the current address",
            ));
        }
        let now = self.now();
        let mut tx = self.pool.begin().await?;
        let token_id = issue_customer_token_tx(
            self,
            &mut tx,
            session.customer_id,
            TokenPurpose::EmailChange,
            Some(&new_email),
            now,
        )
        .await?;
        let ids = AccountMailIds {
            customer_id: session.customer_id,
            customer_token_id: Some(token_id),
        };
        enqueue_account_mail_tx(
            &mut tx,
            EmailTemplateId::EmailChangeVerification,
            scope,
            &new_email,
            ids,
            token_id,
        )
        .await?;
        enqueue_account_mail_tx(
            &mut tx,
            EmailTemplateId::EmailChangeNotice,
            scope,
            &email,
            ids,
            token_id,
        )
        .await?;
        tx.commit().await?;
        tracing::info!(target: "gelyan::audit", customer_id = %session.customer_id, "customer email change requested");
        Ok(())
    }

    /// `POST /customer/email-change/confirm`: switch the address if it is still free in the
    /// channel; every session is revoked and a fresh one opened for this browser.
    ///
    /// The account password is required: a link sent to an address that someone else attached to
    /// their own account must never sign the mailbox holder into that account.
    pub async fn confirm_email_change(
        &self,
        scope: &StoreScope,
        raw_token: &str,
        password: &str,
        client: &ClientInfo,
    ) -> Result<SignedIn, AccountError> {
        let now = self.now();
        self.check_link_password(scope, TokenPurpose::EmailChange, raw_token, password, now)
            .await?;
        let mut tx = self.pool.begin().await?;
        let Some((customer_id, Some(new_email))) =
            consume_token_tx(self, &mut tx, TokenPurpose::EmailChange, raw_token, now).await?
        else {
            return Err(AccountError::TokenInvalid);
        };
        let channel_id: Uuid = sqlx::query_scalar("SELECT channel_id FROM customers WHERE id = $1")
            .bind(customer_id)
            .fetch_one(&mut *tx)
            .await?;
        if channel_id != scope.channel_id {
            // Not this storefront's account: leave the link unused.
            return Err(AccountError::TokenInvalid);
        }
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 41))")
            .bind(format!("{channel_id}:{}", new_email.to_ascii_lowercase()))
            .execute(&mut *tx)
            .await?;
        if find_account(&mut *tx, channel_id, &new_email)
            .await?
            .is_some()
        {
            // The link is spent either way; the holder can request a new change.
            tx.commit().await?;
            return Err(AccountError::EmailChangeConflict);
        }
        let updated = sqlx::query(
            "UPDATE customers SET email = $2, email_changed_at = $3, email_verified_at = $3,
                    updated_at = $3
              WHERE id = $1 AND is_active AND anonymized_at IS NULL",
        )
        .bind(customer_id)
        .bind(&new_email)
        .bind(now)
        .execute(&mut *tx)
        .await;
        match updated {
            Ok(done) if done.rows_affected() == 1 => {}
            Ok(_) => return Err(AccountError::TokenInvalid),
            Err(sqlx::Error::Database(db)) if db.is_unique_violation() => {
                return Err(AccountError::EmailChangeConflict);
            }
            Err(err) => return Err(err.into()),
        }
        sqlx::query(
            "DELETE FROM customer_tokens WHERE customer_id = $1 AND consumed_at IS NULL
                AND purpose IN ('password_reset', 'email_verification')",
        )
        .bind(customer_id)
        .execute(&mut *tx)
        .await?;
        revoke_all(&mut *tx, customer_id, None, now).await?;
        let (token, session_id) = open_session_tx(&mut tx, customer_id, client, now).await?;
        tx.commit().await?;
        tracing::info!(target: "gelyan::audit", %customer_id, "customer email changed");
        Ok(SignedIn {
            token,
            session_id,
            customer_id,
        })
    }

    /// `GET /customer/me`.
    pub async fn profile(&self, customer_id: Uuid) -> Result<CustomerProfile, AccountError> {
        let now = self.now();
        #[allow(clippy::type_complexity)]
        let row: Option<(
            Uuid,
            String,
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            OffsetDateTime,
            bool,
        )> = sqlx::query_as(
            "SELECT c.id, c.email, c.first_name, c.last_name, c.phone, c.company_name, c.siren,
                    c.vat_number, c.created_at,
                    EXISTS (SELECT 1 FROM customer_tokens t WHERE t.customer_id = c.id
                              AND t.purpose = 'email_change' AND t.consumed_at IS NULL
                              AND t.expires_at > $2)
               FROM customers c WHERE c.id = $1 AND c.anonymized_at IS NULL",
        )
        .bind(customer_id)
        .bind(now)
        .fetch_optional(&self.pool)
        .await?;
        let (
            id,
            email,
            first_name,
            last_name,
            phone,
            company_name,
            siren,
            vat_number,
            created_at,
            pending,
        ) = row.ok_or(AccountError::SessionRequired)?;
        Ok(CustomerProfile {
            id,
            email,
            first_name,
            last_name,
            phone,
            company_name,
            siren,
            vat_number,
            created_at,
            email_change_pending: pending,
        })
    }

    /// `PATCH /customer/me`. Order snapshots are never touched.
    pub async fn update_profile(
        &self,
        customer_id: Uuid,
        patch: &ProfilePatch,
    ) -> Result<CustomerProfile, AccountError> {
        let current = self.profile(customer_id).await?;
        let (first_name, last_name) = names(
            patch.first_name.as_deref().unwrap_or(&current.first_name),
            patch.last_name.as_deref().unwrap_or(&current.last_name),
        )?;
        let pick = |new: &Option<String>, old: &Option<String>, max: usize| match new {
            Some(v) => opt_trim(Some(v), max),
            None => old.clone(),
        };
        let phone = pick(&patch.phone, &current.phone, 40);
        if phone.as_deref().is_some_and(|p| {
            !p.chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '+' | ' ' | '.' | '-' | '(' | ')'))
        }) {
            return Err(AccountError::field(
                "validation_failed",
                "phone",
                "must contain digits, spaces and + . - ( ) only",
            ));
        }
        let company = pick(&patch.company_name, &current.company_name, 200);
        let (siren, vat) = business_ids(
            pick(&patch.siren, &current.siren, 32).as_deref(),
            pick(&patch.vat_number, &current.vat_number, 32).as_deref(),
        )?;
        sqlx::query(
            "UPDATE customers SET first_name = $2, last_name = $3, phone = $4, company_name = $5,
                    siren = $6, vat_number = $7, updated_at = $8
              WHERE id = $1 AND anonymized_at IS NULL",
        )
        .bind(customer_id)
        .bind(first_name)
        .bind(last_name)
        .bind(phone)
        .bind(company)
        .bind(siren)
        .bind(vat)
        .bind(self.now())
        .execute(&self.pool)
        .await?;
        self.profile(customer_id).await
    }
}

/// Violations of a candidate password, for the storefront checklist endpoint (the server
/// still decides at submission).
#[must_use]
pub fn check_password(password: &str, email: Option<&str>) -> Vec<PolicyViolation> {
    password_policy::evaluate(password, email)
}

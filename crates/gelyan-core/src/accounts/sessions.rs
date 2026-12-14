//! Customer sessions in the shared `sessions` table (`subject_type = 'customer'`).
//!
//! Only the SHA-256 of the opaque token is stored. Idle (12 h) and absolute (7 days) expiry are
//! both checked by the server on every request; the cookie itself has no `Max-Age`.

use sqlx::{PgExecutor, Postgres, Transaction};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use super::{AccountError, AccountsService, SESSION_ABSOLUTE_TTL, SESSION_IDLE_TTL};
use crate::cart::{generate_opaque_token, hash_opaque_token};

/// Last-seen stamps are refreshed at most this often (bounds writes on busy sessions).
const TOUCH_INTERVAL: Duration = Duration::minutes(1);

/// A plain session token, only ever placed in the `__Host-gelyan_customer` cookie.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionToken(String);

impl SessionToken {
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SessionToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionToken([REDACTED])")
    }
}

/// An authenticated customer, as resolved from a valid session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomerSession {
    pub session_id: Uuid,
    pub customer_id: Uuid,
    pub channel_id: Uuid,
    pub email: String,
    pub first_name: String,
    pub last_name: String,
}

/// Request metadata recorded with a new session.
#[derive(Debug, Clone, Default)]
pub struct ClientInfo {
    pub ip: Option<std::net::IpAddr>,
    pub user_agent: Option<String>,
}

impl ClientInfo {
    fn ua(&self) -> Option<String> {
        self.user_agent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(512).collect())
    }
}

/// Open a new session for `customer_id` inside the caller's transaction.
pub(crate) async fn open_session_tx(
    tx: &mut Transaction<'_, Postgres>,
    customer_id: Uuid,
    client: &ClientInfo,
    now: OffsetDateTime,
) -> Result<(SessionToken, Uuid), AccountError> {
    let (token, hash) = generate_opaque_token();
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO sessions (token_hash, subject_type, subject_id, ip_address, user_agent,
                               expires_at, created_at, last_seen_at)
         VALUES ($1, 'customer', $2, $3::text::inet, $4, $5, $6, $6)
         RETURNING id",
    )
    .bind(hash)
    .bind(customer_id)
    .bind(client.ip.map(|ip| ip.to_string()))
    .bind(client.ua())
    .bind(now + SESSION_ABSOLUTE_TTL)
    .bind(now)
    .fetch_one(&mut **tx)
    .await?;
    Ok((SessionToken(token), id))
}

/// Revoke every open session of a customer, except `keep` when given.
pub(crate) async fn revoke_all<'e>(
    db: impl PgExecutor<'e>,
    customer_id: Uuid,
    keep: Option<Uuid>,
    now: OffsetDateTime,
) -> Result<u64, AccountError> {
    let done = sqlx::query(
        "UPDATE sessions SET revoked_at = $3
          WHERE subject_type = 'customer' AND subject_id = $1 AND revoked_at IS NULL
            AND ($2::uuid IS NULL OR id <> $2)",
    )
    .bind(customer_id)
    .bind(keep)
    .bind(now)
    .execute(db)
    .await?;
    Ok(done.rows_affected())
}

impl AccountsService {
    /// Resolve a valid session from the raw cookie value, refreshing its idle clock.
    pub async fn verify_session(
        &self,
        raw_token: &str,
    ) -> Result<Option<CustomerSession>, AccountError> {
        let raw = raw_token.trim();
        if raw.is_empty() || raw.len() > 128 {
            return Ok(None);
        }
        let now = self.now();
        let row: Option<(Uuid, Uuid, Uuid, String, String, String, OffsetDateTime)> =
            sqlx::query_as(
                "SELECT s.id, c.id, c.channel_id, c.email, c.first_name, c.last_name,
                        COALESCE(s.last_seen_at, s.created_at)
                   FROM sessions s JOIN customers c ON c.id = s.subject_id
                  WHERE s.token_hash = $1 AND s.subject_type = 'customer'
                    AND s.revoked_at IS NULL AND s.expires_at > $2
                    AND COALESCE(s.last_seen_at, s.created_at) > $3
                    AND c.is_active AND c.anonymized_at IS NULL
                    AND c.email_verified_at IS NOT NULL",
            )
            .bind(hash_opaque_token(raw))
            .bind(now)
            .bind(now - SESSION_IDLE_TTL)
            .fetch_optional(&self.pool)
            .await?;
        let Some((session_id, customer_id, channel_id, email, first_name, last_name, seen)) = row
        else {
            return Ok(None);
        };
        if now - seen >= TOUCH_INTERVAL {
            sqlx::query(
                "UPDATE sessions SET last_seen_at = $2 WHERE id = $1 AND revoked_at IS NULL",
            )
            .bind(session_id)
            .bind(now)
            .execute(&self.pool)
            .await?;
        }
        Ok(Some(CustomerSession {
            session_id,
            customer_id,
            channel_id,
            email,
            first_name,
            last_name,
        }))
    }

    /// Revoke the session of this cookie (logout). Idempotent. The account's active cart loses
    /// its browser token: the next sign-in hands out a fresh one, and this browser starts
    /// without a cart.
    pub async fn logout(&self, raw_token: &str) -> Result<(), AccountError> {
        let raw = raw_token.trim();
        if raw.is_empty() || raw.len() > 128 {
            return Ok(());
        }
        let now = self.now();
        let mut tx = self.pool.begin().await?;
        let subject: Option<Uuid> = sqlx::query_scalar(
            "UPDATE sessions SET revoked_at = $2
              WHERE token_hash = $1 AND subject_type = 'customer' AND revoked_at IS NULL
              RETURNING subject_id",
        )
        .bind(hash_opaque_token(raw))
        .bind(now)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(customer_id) = subject {
            sqlx::query(
                "UPDATE carts SET guest_token_hash = NULL, updated_at = now()
                  WHERE customer_id = $1 AND status = 'active'",
            )
            .bind(customer_id)
            .execute(&mut *tx)
            .await?;
            tracing::info!(target: "gelyan::audit", %customer_id, "customer logout");
        }
        tx.commit().await?;
        Ok(())
    }

    /// Give the current session a new token (same expiry), e.g. after a password change.
    pub(crate) async fn rotate_session_tx(
        tx: &mut Transaction<'_, Postgres>,
        session_id: Uuid,
    ) -> Result<SessionToken, AccountError> {
        let (token, hash) = generate_opaque_token();
        sqlx::query("UPDATE sessions SET token_hash = $2 WHERE id = $1 AND revoked_at IS NULL")
            .bind(session_id)
            .bind(hash)
            .execute(&mut **tx)
            .await?;
        Ok(SessionToken(token))
    }
}

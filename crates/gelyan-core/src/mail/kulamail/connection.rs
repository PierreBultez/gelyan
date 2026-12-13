//! Merchant connections: one KulaMail space per legal entity.
//!
//! A key is usable by the worker only after a synthetic message was accepted with it. A new
//! key waits as a candidate, so a failed test leaves the active configuration untouched.
//! Keys are write-only: views tell whether one is stored, never its value.

use std::collections::BTreeMap;

use gelyan_ext::{EmailMessage, EmailReceiptOutcome};
use gelyan_types::{GelyanError, Scope};
use serde::Serialize;
use sqlx::{PgConnection, Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use super::client::{CallError, CallOutcome, Domain, Identity, Permission, PreparedSend};
use super::transport::ConnectionRoute;
use super::{KulamailService, Mode, conflict, db, invalid};
use crate::config::ConfigService;
use crate::mail::settings::{is_valid_email, parse_trusted_origin, resolve_mail_settings};

/// Path prefix of the callback route; the opaque token of the connection follows.
pub const CALLBACK_PATH: &str = "/api/webhooks/v1/kulamail";
/// Provider mailbox that simulates a delivery in a test space.
const SIMULATED_DOMAIN: &str = "test.kulamail.com";

#[derive(Debug, Clone, Copy)]
pub(crate) enum SecretField {
    /// Active and candidate sending keys share one purpose, so a tested candidate can be
    /// promoted without being decrypted.
    SendKey,
    FullKey,
    WebhookSecret,
}

fn aad(connection_id: Uuid, field: SecretField) -> Vec<u8> {
    let field = match field {
        SecretField::SendKey => "send_key",
        SecretField::FullKey => "full_key",
        SecretField::WebhookSecret => "webhook_secret",
    };
    format!("gelyan:kulamail:v1:{connection_id}:{field}").into_bytes()
}

pub(crate) fn open_secret(
    config: &ConfigService,
    connection_id: Uuid,
    field: SecretField,
    sealed: &[u8],
) -> Result<String, GelyanError> {
    let plain = config
        .master_key()
        .decrypt(sealed, &aad(connection_id, field))?;
    String::from_utf8(plain).map_err(|_| GelyanError::Internal {
        message: "a stored KulaMail credential is unreadable".to_owned(),
    })
}

fn seal(
    config: &ConfigService,
    connection_id: Uuid,
    field: SecretField,
    plain: &str,
) -> Result<Vec<u8>, GelyanError> {
    config
        .master_key()
        .encrypt(plain.as_bytes(), &aad(connection_id, field))
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct SenderState {
    pub store_id: Uuid,
    pub store_name: String,
    pub sender_email: Option<String>,
    /// The latest conclusive test of this address with the key in use was accepted.
    pub tested: bool,
    /// Same proof with the key that waits to replace it.
    pub tested_with_waiting_key: bool,
    /// This store currently sends through KulaMail.
    pub in_use: bool,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct SenderTest {
    pub sender_email: String,
    pub outcome: String,
    pub failure_code: Option<String>,
    pub started_at: OffsetDateTime,
    pub callback_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConnectionView {
    pub id: Uuid,
    pub legal_entity_id: Uuid,
    pub legal_entity_name: String,
    pub mode: Mode,
    pub status: String,
    pub space_id: String,
    pub space_name: String,
    pub callback_path: String,
    pub send_key_ready: bool,
    pub send_key_waiting_for_test: bool,
    pub full_key_stored: bool,
    pub webhook_secret_stored: bool,
    pub webhook_registered: bool,
    /// Public address given for the registered endpoint.
    pub callback_origin: Option<String>,
    pub last_callback_at: Option<OffsetDateTime>,
    pub activated_at: Option<OffsetDateTime>,
    pub retired_at: Option<OffsetDateTime>,
    pub last_test: Option<SenderTest>,
    pub senders: Vec<SenderState>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct EntityOption {
    pub id: Uuid,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConnectionsOverview {
    pub demo_mode: bool,
    pub legal_entities: Vec<EntityOption>,
    pub connections: Vec<ConnectionView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DomainState {
    pub domain: String,
    /// `verified`, `pending`, `failed`, or `missing` when the space does not know the domain.
    pub status: String,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    legal_entity_id: Uuid,
    legal_entity_name: String,
    mode: String,
    status: String,
    space_id: String,
    space_name: String,
    endpoint_token: Uuid,
    send_key: Option<Vec<u8>>,
    send_key_revision: i32,
    candidate_key: Option<Vec<u8>>,
    candidate_key_revision: Option<i32>,
    full_key: Option<Vec<u8>>,
    webhook_secret: Option<Vec<u8>>,
    provider_endpoint_id: Option<String>,
    callback_origin: Option<String>,
    last_callback_at: Option<OffsetDateTime>,
    activated_at: Option<OffsetDateTime>,
    retired_at: Option<OffsetDateTime>,
}

const SELECT: &str = "SELECT c.id, c.legal_entity_id, le.legal_name AS legal_entity_name, c.mode, c.status, \
     c.space_id, c.space_name, c.endpoint_token, c.send_key, c.send_key_revision, c.candidate_key, \
     c.candidate_key_revision, c.full_key, c.webhook_secret, c.provider_endpoint_id, \
     c.callback_origin, c.last_callback_at, c.activated_at, c.retired_at \
     FROM kulamail_connections c JOIN legal_entities le ON le.id = c.legal_entity_id";

impl Row {
    fn mode(&self) -> Mode {
        if self.mode == "test" {
            Mode::Test
        } else {
            Mode::Live
        }
    }
}

/// Serialize every change that decides which stores may send through KulaMail.
async fn lock_activation_tx(tx: &mut Transaction<'_, Postgres>) -> Result<(), GelyanError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('gelyan:kulamail-activation', 0))")
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    Ok(())
}

/// Stores that send through KulaMail, each with its effective sender.
pub(crate) type StoresInUse = Vec<(Uuid, Option<String>)>;

/// Read before a change of mail settings, under the lock that the surrounding transaction keeps.
pub(crate) async fn stores_in_use_tx(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<StoresInUse, GelyanError> {
    lock_activation_tx(tx).await?;
    sqlx::query_as("SELECT store_id, sender_email FROM kulamail_stores")
        .fetch_all(&mut **tx)
        .await
        .map_err(db)
}

/// Refuse the surrounding change when it makes a store send through KulaMail, or under another
/// sender, without an active connection and a tested sender. A store whose effective transport and
/// sender stay the same is not concerned, even after a later refused test. Called by
/// `ConfigService::update_values` on the uncommitted settings.
pub(crate) async fn require_ready_tx(
    tx: &mut Transaction<'_, Postgres>,
    before: &StoresInUse,
) -> Result<(), GelyanError> {
    let unproved: Vec<(Uuid, Option<String>, String)> = sqlx::query_as(
        "SELECT store_id, sender_email, store_name FROM kulamail_stores WHERE NOT ready
         ORDER BY store_name",
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(db)?;
    let missing: Vec<String> = unproved
        .into_iter()
        .filter(|(store, sender, _)| !before.iter().any(|(s, e)| s == store && e == sender))
        .map(|(_, _, name)| name)
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(GelyanError::Validation {
        code: "kulamail_not_ready".to_owned(),
        message: "activate a KulaMail connection and test this sender first; nothing was saved"
            .to_owned(),
        fields: [("core_mail.transport".to_owned(), missing)].into(),
    })
}

async fn require_entity_ready_tx(
    tx: &mut Transaction<'_, Postgres>,
    legal_entity_id: Uuid,
    code: &str,
    message: &str,
) -> Result<(), GelyanError> {
    let blocked: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM kulamail_stores WHERE legal_entity_id = $1 AND NOT ready)",
    )
    .bind(legal_entity_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db)?;
    if blocked {
        return Err(conflict(code, message));
    }
    Ok(())
}

/// Proof held by a store whose effective transport is KulaMail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreProof {
    /// No active connection ever sent for this sender with the key in use.
    Missing,
    /// Accepted once, then refused by the latest test: the store keeps running and is reported.
    Refused,
    Ready,
}

/// Can this store's effective configuration deliver through KulaMail? Read-only, no network.
pub async fn store_proof(pool: &sqlx::PgPool, store_id: Uuid) -> Result<StoreProof, GelyanError> {
    let proof: Option<(bool, bool)> =
        sqlx::query_as("SELECT ready, in_service FROM kulamail_stores WHERE store_id = $1")
            .bind(store_id)
            .fetch_optional(pool)
            .await
            .map_err(db)?;
    Ok(match proof {
        Some((true, _)) => StoreProof::Ready,
        Some((false, true)) => StoreProof::Refused,
        _ => StoreProof::Missing,
    })
}

pub(crate) async fn active_for_store(
    service: &KulamailService,
    store_id: Uuid,
) -> Result<Option<ConnectionRoute>, GelyanError> {
    let row: Option<(Uuid, String, String, Vec<u8>)> = sqlx::query_as(
        "SELECT k.id, k.space_id, k.mode, k.send_key FROM kulamail_connections k
         JOIN channels ch ON ch.legal_entity_id = k.legal_entity_id
         JOIN stores s ON s.channel_id = ch.id
         WHERE s.id = $1 AND k.status = 'active'",
    )
    .bind(store_id)
    .fetch_optional(&service.pool)
    .await
    .map_err(db)?;
    row.map(|(connection_id, space_id, mode, sealed)| {
        Ok(ConnectionRoute {
            connection_id,
            space_id,
            mode,
            send_key: open_secret(
                &service.config,
                connection_id,
                SecretField::SendKey,
                &sealed,
            )?,
        })
    })
    .transpose()
}

async fn audit(
    conn: &mut PgConnection,
    connection_id: Uuid,
    actor_id: Uuid,
    action: &str,
) -> Result<(), GelyanError> {
    sqlx::query(
        "INSERT INTO kulamail_connection_audit (connection_id, actor_id, action) VALUES ($1, $2, $3)",
    )
    .bind(connection_id)
    .bind(actor_id)
    .bind(action)
    .execute(conn)
    .await
    .map_err(db)?;
    tracing::info!(target: "gelyan::audit", %connection_id, %actor_id, action,
        "KulaMail connection changed");
    Ok(())
}

/// Provider failure during a merchant action, as a stable actionable code.
fn provider_error(err: CallError) -> GelyanError {
    match err.outcome {
        CallOutcome::Limited => GelyanError::TooManyRequests {
            code: err.code.to_owned(),
            message: "KulaMail asked to slow down".to_owned(),
            retry_after_secs: err.retry_after_seconds.map(u64::from),
        },
        CallOutcome::Refused => conflict(err.code, "KulaMail refused this operation"),
        CallOutcome::NotProcessed | CallOutcome::Unknown => conflict(
            "kulamail_unreachable",
            "KulaMail did not give a usable answer; nothing was changed",
        ),
    }
}

fn clean_key(raw: &str) -> Result<&str, GelyanError> {
    let key = raw.trim();
    if key.starts_with("ml_")
        && (10..=200).contains(&key.len())
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        Ok(key)
    } else {
        Err(invalid(
            "key",
            "invalid_kulamail_key",
            "this is not a KulaMail API key",
        ))
    }
}

impl KulamailService {
    /// Check which key this is before it is stored. The returned identity has a space.
    async fn identify(
        &self,
        key: &str,
        permission: Permission,
    ) -> Result<(Identity, super::client::SpaceInfo), GelyanError> {
        let identity = self.client.identity(key).await.map_err(provider_error)?;
        let Some(space) = identity.space.clone() else {
            return Err(conflict(
                "kulamail_account_key",
                "use a key created in one space, not an account key",
            ));
        };
        if identity.key.permission != permission {
            return Err(match permission {
                Permission::Sending => conflict(
                    "kulamail_send_key_too_broad",
                    "the worker only accepts a sending-access key",
                ),
                Permission::Full => conflict(
                    "kulamail_full_key_required",
                    "this operation needs a full-access key",
                ),
            });
        }
        if identity.key.test != space.test {
            return Err(conflict(
                "kulamail_mode_mismatch",
                "the key and the space are not in the same mode",
            ));
        }
        Ok((identity, space))
    }

    async fn load(&self, id: Uuid) -> Result<Row, GelyanError> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!("{SELECT} WHERE c.id = $1")))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)?
            .ok_or_else(|| GelyanError::NotFound {
                resource: format!("KulaMail connection {id}"),
            })
    }

    async fn load_open(&self, id: Uuid) -> Result<Row, GelyanError> {
        let row = self.load(id).await?;
        if row.status == "retired" {
            return Err(conflict(
                "connection_retired",
                "this connection was retired",
            ));
        }
        Ok(row)
    }

    fn full_key(&self, row: &Row) -> Result<String, GelyanError> {
        let sealed = row.full_key.as_deref().ok_or_else(|| {
            conflict(
                "full_access_required",
                "this operation needs the optional full-access key",
            )
        })?;
        open_secret(&self.config, row.id, SecretField::FullKey, sealed)
    }

    pub async fn overview(&self) -> Result<ConnectionsOverview, GelyanError> {
        let legal_entities = sqlx::query_as(
            "SELECT id, legal_name AS name FROM legal_entities ORDER BY legal_name, id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{SELECT} WHERE c.status <> 'retired'
                OR COALESCE(c.send_key, c.candidate_key, c.full_key, c.webhook_secret) IS NOT NULL
             ORDER BY le.legal_name, c.status, c.id"
        )))
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let mut connections = Vec::with_capacity(rows.len());
        for row in rows {
            connections.push(self.view(row).await?);
        }
        Ok(ConnectionsOverview {
            demo_mode: self.demo_mode,
            legal_entities,
            connections,
        })
    }

    pub async fn connection(&self, id: Uuid) -> Result<ConnectionView, GelyanError> {
        let row = self.load(id).await?;
        self.view(row).await
    }

    async fn view(&self, row: Row) -> Result<ConnectionView, GelyanError> {
        let last_test = sqlx::query_as(
            "SELECT sender_email, outcome, failure_code, started_at, callback_at
             FROM kulamail_sender_tests WHERE connection_id = $1 ORDER BY id DESC LIMIT 1",
        )
        .bind(row.id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        let stores: Vec<(Uuid, String, bool)> = sqlx::query_as(
            "SELECT s.id, s.name, EXISTS (SELECT 1 FROM kulamail_stores k WHERE k.store_id = s.id)
             FROM stores s JOIN channels ch ON ch.id = s.channel_id
             WHERE ch.legal_entity_id = $1 ORDER BY s.name, s.id",
        )
        .bind(row.legal_entity_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let mut senders = Vec::with_capacity(stores.len());
        for (store_id, store_name, in_use) in stores {
            let sender_email = self
                .sender_of(store_id, None)
                .await
                .ok()
                .map(|(_, email)| email);
            let (tested, tested_with_waiting_key) = match &sender_email {
                Some(email) => sqlx::query_as(
                    "SELECT kulamail_sender_proved($1, $2, $4),
                            COALESCE(kulamail_sender_proved($1, $3, $4), FALSE)",
                )
                .bind(row.id)
                .bind(row.send_key_revision)
                .bind(row.candidate_key_revision)
                .bind(email)
                .fetch_one(&self.pool)
                .await
                .map_err(db)?,
                None => (false, false),
            };
            senders.push(SenderState {
                store_id,
                store_name,
                sender_email,
                tested,
                tested_with_waiting_key,
                in_use,
            });
        }
        Ok(ConnectionView {
            mode: row.mode(),
            id: row.id,
            legal_entity_id: row.legal_entity_id,
            legal_entity_name: row.legal_entity_name,
            status: row.status,
            space_id: row.space_id,
            space_name: row.space_name,
            callback_path: format!("{CALLBACK_PATH}/{}", row.endpoint_token),
            send_key_ready: row.send_key.is_some(),
            send_key_waiting_for_test: row.candidate_key.is_some(),
            full_key_stored: row.full_key.is_some(),
            webhook_secret_stored: row.webhook_secret.is_some(),
            webhook_registered: row.provider_endpoint_id.is_some(),
            callback_origin: row.callback_origin,
            last_callback_at: row.last_callback_at,
            activated_at: row.activated_at,
            retired_at: row.retired_at,
            last_test,
            senders,
        })
    }

    /// Effective From header and normalized address of a store, with `proposed` in place of the
    /// saved address when given.
    async fn sender_of(
        &self,
        store_id: Uuid,
        proposed: Option<&str>,
    ) -> Result<(String, String), GelyanError> {
        let mut settings = resolve_mail_settings(
            &self.pool,
            self.config.as_ref(),
            Scope::Store(store_id),
            self.demo_mode,
        )
        .await?;
        if let Some(address) = proposed {
            settings.sender_email = address.to_owned();
        }
        Ok((
            settings.from_header(),
            settings.sender_email.trim().to_lowercase(),
        ))
    }

    /// Connect a space to a legal entity as a draft. Nothing is sent through it yet.
    pub async fn connect(
        &self,
        actor_id: Uuid,
        legal_entity_id: Uuid,
        mode: Mode,
        send_key: &str,
    ) -> Result<ConnectionView, GelyanError> {
        self.require_network()?;
        let key = clean_key(send_key)?;
        let (_, space) = self.identify(key, Permission::Sending).await?;
        if space.mode() != mode {
            return Err(conflict(
                "kulamail_mode_mismatch",
                "this key belongs to a space in the other mode",
            ));
        }
        let id = Uuid::now_v7();
        let sealed = seal(&self.config, id, SecretField::SendKey, key)?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let inserted = sqlx::query(
            "INSERT INTO kulamail_connections
                (id, legal_entity_id, mode, space_id, space_name, candidate_key, candidate_key_revision)
             SELECT $1, le.id, $3, $4, $5, $6, 1 FROM legal_entities le WHERE le.id = $2
             ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(legal_entity_id)
        .bind(mode.as_str())
        .bind(&space.id)
        .bind(space.name.chars().take(200).collect::<String>())
        .bind(sealed)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        if inserted.rows_affected() == 0 {
            return Err(conflict(
                "kulamail_space_already_connected",
                "this space is already connected, or the legal entity does not exist",
            ));
        }
        audit(&mut tx, id, actor_id, "created").await?;
        tx.commit().await.map_err(db)?;
        self.connection(id).await
    }

    /// Store a new sending key as a candidate. The current one keeps sending until the new one
    /// passes a test.
    pub async fn replace_send_key(
        &self,
        actor_id: Uuid,
        id: Uuid,
        send_key: &str,
    ) -> Result<ConnectionView, GelyanError> {
        self.require_network()?;
        let row = self.load_open(id).await?;
        let key = clean_key(send_key)?;
        let (_, space) = self.identify(key, Permission::Sending).await?;
        require_same_space(&row, &space)?;
        let sealed = seal(&self.config, id, SecretField::SendKey, key)?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let updated = sqlx::query(
            "UPDATE kulamail_connections SET candidate_key = $2,
                    candidate_key_revision = GREATEST(send_key_revision, COALESCE(candidate_key_revision, 0)) + 1
             WHERE id = $1 AND status <> 'retired'",
        )
        .bind(id)
        .bind(sealed)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        if updated.rows_affected() != 1 {
            return Err(changed());
        }
        audit(&mut tx, id, actor_id, "send_key_replaced").await?;
        tx.commit().await.map_err(db)?;
        self.connection(id).await
    }

    /// Store or remove the optional full-access key. The worker never sends with it.
    pub async fn set_full_key(
        &self,
        actor_id: Uuid,
        id: Uuid,
        key: Option<&str>,
    ) -> Result<ConnectionView, GelyanError> {
        let row = self.load_open(id).await?;
        let sealed = match key {
            Some(key) => {
                self.require_network()?;
                let key = clean_key(key)?;
                let (_, space) = self.identify(key, Permission::Full).await?;
                require_same_space(&row, &space)?;
                Some(seal(&self.config, id, SecretField::FullKey, key)?)
            }
            None => None,
        };
        let action = if sealed.is_some() {
            "full_key_replaced"
        } else {
            "full_key_removed"
        };
        let mut tx = self.pool.begin().await.map_err(db)?;
        let replaced = sealed.is_some();
        let updated = sqlx::query(
            "UPDATE kulamail_connections SET full_key = $2, checks_paused_until = NULL
             WHERE id = $1 AND status <> 'retired'",
        )
        .bind(id)
        .bind(sealed)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        if updated.rows_affected() != 1 {
            return Err(changed());
        }
        if replaced {
            super::reconcile::resume_checks_tx(&mut tx, id).await?;
        }
        audit(&mut tx, id, actor_id, action).await?;
        tx.commit().await.map_err(db)?;
        self.connection(id).await
    }

    /// Store the signing secret copied from KulaMail.
    pub async fn set_webhook_secret(
        &self,
        actor_id: Uuid,
        id: Uuid,
        secret: &str,
    ) -> Result<ConnectionView, GelyanError> {
        self.load_open(id).await?;
        let secret = secret.trim();
        if !secret.starts_with("whsec_")
            || !(16..=300).contains(&secret.len())
            || !secret.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(invalid(
                "secret",
                "invalid_webhook_secret",
                "this is not a KulaMail signing secret",
            ));
        }
        let sealed = seal(&self.config, id, SecretField::WebhookSecret, secret)?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        // A new secret has not verified any callback yet, and may belong to another endpoint.
        let updated = sqlx::query(
            "UPDATE kulamail_connections SET webhook_secret = $2, last_callback_at = NULL,
                    provider_endpoint_id = NULL
             WHERE id = $1 AND status <> 'retired'",
        )
        .bind(id)
        .bind(sealed)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        if updated.rows_affected() != 1 {
            return Err(changed());
        }
        audit(&mut tx, id, actor_id, "webhook_secret_replaced").await?;
        tx.commit().await.map_err(db)?;
        self.connection(id).await
    }

    /// Send one synthetic message from a store's sender, with the newest key. `sender` tests an
    /// address before it is saved, so a working sender is never replaced by an unproved one.
    /// `recipient` is required in live mode and never stored.
    pub async fn test(
        &self,
        actor_id: Uuid,
        id: Uuid,
        store_id: Uuid,
        sender: Option<&str>,
        recipient: Option<&str>,
    ) -> Result<ConnectionView, GelyanError> {
        self.require_network()?;
        let row = self.load_open(id).await?;
        let in_entity: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM stores s JOIN channels ch ON ch.id = s.channel_id
             WHERE s.id = $1 AND ch.legal_entity_id = $2)",
        )
        .bind(store_id)
        .bind(row.legal_entity_id)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        if !in_entity {
            return Err(invalid(
                "store_id",
                "store_outside_entity",
                "this store belongs to another legal entity",
            ));
        }
        let sender = sender.map(str::trim).filter(|s| !s.is_empty());
        if sender.is_some_and(|address| !is_valid_email(address)) {
            return Err(invalid(
                "sender_email",
                "invalid_sender_email",
                "enter a valid sender address",
            ));
        }
        let (from, sender_email) = self.sender_of(store_id, sender).await?;
        let to = match (
            row.mode(),
            recipient.map(str::trim).filter(|r| !r.is_empty()),
        ) {
            // A copy to an account member would really be delivered: test mode only uses the
            // provider's simulated mailbox.
            (Mode::Test, _) => format!("delivered+{}@{SIMULATED_DOMAIN}", Uuid::new_v4().simple()),
            (Mode::Live, Some(address)) if is_valid_email(address) => address.to_owned(),
            (Mode::Live, _) => {
                return Err(invalid(
                    "recipient",
                    "test_recipient_required",
                    "enter a mailbox you control",
                ));
            }
        };
        let (sealed, revision, candidate) = match (
            &row.candidate_key,
            row.candidate_key_revision,
            &row.send_key,
        ) {
            (Some(key), Some(revision), _) => (key, revision, true),
            (_, _, Some(key)) => (key, row.send_key_revision, false),
            _ => return Err(conflict("send_key_required", "store a sending key first")),
        };
        let key = open_secret(&self.config, id, SecretField::SendKey, sealed)?;
        // The space binding is checked again before any send.
        let (_, space) = self.identify(&key, Permission::Sending).await?;
        require_same_space(&row, &space)?;

        let (test_id, correlation_id): (Uuid, Uuid) = sqlx::query_as(
            "INSERT INTO kulamail_sender_tests (connection_id, key_revision, sender_email)
             VALUES ($1, $2, $3) RETURNING id, correlation_id",
        )
        .bind(id)
        .bind(revision)
        .bind(&sender_email)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        let message = EmailMessage {
            scope: Scope::Store(store_id),
            from,
            reply_to: None,
            to,
            subject: "Test d’envoi de votre boutique".to_owned(),
            text_body: "Ce message de test confirme que KulaMail accepte les envois de votre boutique. \
                        Il ne concerne aucune commande."
                .to_owned(),
            html_body: Some(
                "<p>Ce message de test confirme que KulaMail accepte les envois de votre boutique. \
                 Il ne concerne aucune commande.</p>"
                    .to_owned(),
            ),
            attachments: Vec::new(),
            message_id: String::new(),
        };
        let answer =
            match PreparedSend::new(&message, &format!("gelyan-test-{test_id}"), correlation_id) {
                Ok(request) => self.client.send(&key, &request).await,
                Err(code) => Err(CallError {
                    outcome: CallOutcome::Refused,
                    code,
                    status: None,
                    retry_after_seconds: None,
                }),
            };
        let (outcome, code, message_id) = match answer {
            Ok(accepted) => match accepted.outcome {
                EmailReceiptOutcome::Accepted | EmailReceiptOutcome::Delivered => {
                    ("accepted", None, Some(accepted.id))
                }
                EmailReceiptOutcome::Suppressed => {
                    ("refused", Some("kulamail_suppressed"), Some(accepted.id))
                }
                _ => ("refused", Some("kulamail_rejected"), Some(accepted.id)),
            },
            Err(err) if err.outcome == CallOutcome::Unknown => ("uncertain", Some(err.code), None),
            Err(err) => ("refused", Some(err.code), None),
        };
        let mut tx = self.pool.begin().await.map_err(db)?;
        lock_activation_tx(&mut tx).await?;
        sqlx::query(
            "UPDATE kulamail_sender_tests SET outcome = $2, failure_code = $3,
                    provider_message_id = $4, finished_at = now() WHERE id = $1",
        )
        .bind(test_id)
        .bind(outcome)
        .bind(code)
        .bind(message_id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        if outcome == "accepted" && candidate {
            // Promote only the key that was tested: a newer candidate keeps waiting. A key in use
            // is replaced once every sender that relies on it is proved with the new one.
            sqlx::query(
                "UPDATE kulamail_connections c
                 SET send_key = candidate_key, send_key_revision = candidate_key_revision,
                     candidate_key = NULL, candidate_key_revision = NULL
                 WHERE id = $1 AND candidate_key_revision = $2 AND status <> 'retired'
                   AND (status = 'draft' OR NOT EXISTS (
                        SELECT 1 FROM kulamail_stores s WHERE s.legal_entity_id = c.legal_entity_id
                          AND NOT COALESCE(kulamail_sender_proved(c.id, $2, s.sender_email), FALSE)))",
            )
            .bind(id)
            .bind(revision)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        }
        audit(&mut tx, id, actor_id, "tested").await?;
        tx.commit().await.map_err(db)?;
        self.connection(id).await
    }

    /// Make a tested connection the only one that sends for its legal entity.
    pub async fn activate(
        &self,
        actor_id: Uuid,
        id: Uuid,
        accept_test_mode: bool,
    ) -> Result<ConnectionView, GelyanError> {
        self.require_network()?;
        let row = self.load_open(id).await?;
        if row.status == "active" {
            return self.view(row).await;
        }
        if row.send_key.is_none() {
            return Err(conflict(
                "connection_not_tested",
                "send a successful test before activating this connection",
            ));
        }
        if row.mode() == Mode::Test && !accept_test_mode {
            return Err(conflict(
                "test_mode_not_confirmed",
                "a test space does not deliver customer messages; confirm that choice",
            ));
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        lock_activation_tx(&mut tx).await?;
        let replaced: Option<Uuid> = sqlx::query_scalar(
            "UPDATE kulamail_connections SET status = 'retired', retired_at = now()
             WHERE legal_entity_id = $1 AND status = 'active' RETURNING id",
        )
        .bind(row.legal_entity_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
        let updated = sqlx::query(
            "UPDATE kulamail_connections SET status = 'active', activated_at = now()
             WHERE id = $1 AND status = 'draft' AND send_key IS NOT NULL",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        if updated.rows_affected() == 0 {
            return Err(changed());
        }
        require_entity_ready_tx(
            &mut tx,
            row.legal_entity_id,
            "sender_not_tested",
            "test every sender already in use before activating this connection",
        )
        .await?;
        if let Some(previous) = replaced {
            audit(&mut tx, previous, actor_id, "retired").await?;
        }
        audit(&mut tx, id, actor_id, "activated").await?;
        tx.commit().await.map_err(db)?;
        self.connection(id).await
    }

    /// Retire a connection that no store uses. Its keys are erased after 30 days; until then
    /// its last messages can still be followed.
    pub async fn retire(&self, actor_id: Uuid, id: Uuid) -> Result<(), GelyanError> {
        let row = self.load_open(id).await?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        lock_activation_tx(&mut tx).await?;
        // Read under the lock: another administrator may just have activated this connection.
        let status: String =
            sqlx::query_scalar("SELECT status FROM kulamail_connections WHERE id = $1 FOR UPDATE")
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .map_err(db)?;
        if status == "retired" {
            return Err(changed());
        }
        sqlx::query(
            "UPDATE kulamail_connections SET status = 'retired', retired_at = now() WHERE id = $1",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        if status == "active" {
            require_entity_ready_tx(
                &mut tx,
                row.legal_entity_id,
                "connection_in_use",
                "choose another transport for the stores that use this connection first",
            )
            .await?;
        }
        audit(&mut tx, id, actor_id, "retired").await?;
        tx.commit().await.map_err(db)
    }

    /// Verification state of the domains used by this entity's senders.
    pub async fn domains(&self, id: Uuid) -> Result<Vec<DomainState>, GelyanError> {
        self.require_network()?;
        let row = self.load_open(id).await?;
        let key = self.full_key(&row)?;
        let wanted = self.sender_domains(row.legal_entity_id).await?;
        let known = self.client.domains(&key).await.map_err(provider_error)?;
        Ok(domain_states(&wanted, &known))
    }

    /// Ask the provider to check the DNS records of those domains again.
    pub async fn verify_domains(
        &self,
        actor_id: Uuid,
        id: Uuid,
    ) -> Result<Vec<DomainState>, GelyanError> {
        self.require_network()?;
        let row = self.load_open(id).await?;
        let key = self.full_key(&row)?;
        let wanted = self.sender_domains(row.legal_entity_id).await?;
        let mut known = self.client.domains(&key).await.map_err(provider_error)?;
        for domain in &mut known {
            if domain.status != "VERIFIED" && covers_any(&domain.domain, &wanted) {
                *domain = self
                    .client
                    .verify_domain(&key, &domain.id)
                    .await
                    .map_err(provider_error)?;
            }
        }
        let mut conn = self.pool.acquire().await.map_err(db)?;
        audit(&mut conn, id, actor_id, "domain_verified").await?;
        Ok(domain_states(&wanted, &known))
    }

    async fn sender_domains(&self, legal_entity_id: Uuid) -> Result<Vec<String>, GelyanError> {
        let stores: Vec<Uuid> = sqlx::query_scalar(
            "SELECT s.id FROM stores s JOIN channels ch ON ch.id = s.channel_id
             WHERE ch.legal_entity_id = $1",
        )
        .bind(legal_entity_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db)?;
        let mut domains = std::collections::BTreeSet::new();
        for store in stores {
            if let Ok((_, email)) = self.sender_of(store, None).await
                && let Some((_, domain)) = email.split_once('@')
            {
                domains.insert(domain.to_owned());
            }
        }
        Ok(domains.into_iter().collect())
    }

    /// Create the callback endpoint of this connection at the provider, or replace it. A secret is
    /// shown once and may have been renewed at the provider, so a repair always creates a new one.
    /// Only endpoints that carry this connection's own token are touched, and one registered under
    /// another public address only when `replace_address` is set: it may serve a live copy.
    pub async fn register_webhook(
        &self,
        actor_id: Uuid,
        id: Uuid,
        public_origin: &str,
        replace_address: bool,
    ) -> Result<ConnectionView, GelyanError> {
        self.require_network()?;
        let row = self.load_open(id).await?;
        let key = self.full_key(&row)?;
        let origin = parse_trusted_origin(public_origin)
            .ok()
            .filter(|origin| origin.starts_with("https://"))
            .ok_or_else(|| {
                invalid(
                    "public_origin",
                    "invalid_callback_origin",
                    "enter the public https:// address of this shop's API",
                )
            })?;
        let path = format!("{CALLBACK_PATH}/{}", row.endpoint_token);
        let url = format!("{origin}{path}");
        // The token is random: an endpoint that ends with it was made for this connection, even
        // under a former public address.
        let ours: Vec<_> = self
            .client
            .webhooks(&key)
            .await
            .map_err(provider_error)?
            .into_iter()
            .filter(|endpoint| endpoint.url.ends_with(&path))
            .collect();
        if !replace_address && ours.iter().any(|endpoint| endpoint.url != url) {
            return Err(conflict(
                "webhook_address_in_use",
                "this connection has a webhook under another public address; confirm its replacement",
            ));
        }
        // The new endpoint exists before any other is removed: a failure leaves the current state.
        let created = self
            .client
            .register_webhook(&key, &url)
            .await
            .map_err(provider_error)?;
        let endpoint_id = created.endpoint.id;
        let sealed = seal(
            &self.config,
            id,
            SecretField::WebhookSecret,
            &created.secret,
        )?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let updated = sqlx::query(
            "UPDATE kulamail_connections
             SET provider_endpoint_id = $2, callback_origin = $3,
                 last_callback_at = NULL, webhook_secret = $4
             WHERE id = $1 AND status <> 'retired'",
        )
        .bind(id)
        .bind(&endpoint_id)
        .bind(origin)
        .bind(sealed)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        if updated.rows_affected() != 1 {
            // Nothing here knows the new endpoint: do not leave it behind at the provider.
            if let Err(err) = self.client.delete_webhook(&key, &endpoint_id).await {
                tracing::warn!(connection_id = %id, code = err.code,
                    "an unused KulaMail webhook could not be removed");
            }
            return Err(changed());
        }
        audit(&mut tx, id, actor_id, "webhook_registered").await?;
        tx.commit().await.map_err(db)?;
        // The stored endpoint works from here. A leftover is refused by its signature and the
        // next repair removes it.
        for endpoint in ours.iter().filter(|endpoint| endpoint.id != endpoint_id) {
            if let Err(err) = self.client.delete_webhook(&key, &endpoint.id).await {
                tracing::warn!(connection_id = %id, code = err.code,
                    "a former KulaMail webhook could not be removed");
            }
        }
        self.connection(id).await
    }
}

/// The connection was retired or replaced while the provider was answering.
fn changed() -> GelyanError {
    conflict("connection_changed", "this connection changed; reload it")
}

fn require_same_space(row: &Row, space: &super::client::SpaceInfo) -> Result<(), GelyanError> {
    if space.id == row.space_id && space.mode() == row.mode() {
        Ok(())
    } else {
        Err(conflict(
            "kulamail_space_mismatch",
            "this key belongs to another space; create a new connection to change space",
        ))
    }
}

fn covers_any(domain: &str, wanted: &[String]) -> bool {
    wanted.iter().any(|w| w.eq_ignore_ascii_case(domain))
}

fn domain_states(wanted: &[String], known: &[Domain]) -> Vec<DomainState> {
    let known: BTreeMap<String, &Domain> =
        known.iter().map(|d| (d.domain.to_lowercase(), d)).collect();
    wanted
        .iter()
        .map(|domain| DomainState {
            domain: domain.clone(),
            status: match known.get(domain).map(|d| d.status.as_str()) {
                Some("VERIFIED") => "verified",
                Some("FAILED") => "failed",
                Some(_) => "pending",
                None => "missing",
            }
            .to_owned(),
        })
        .collect()
}

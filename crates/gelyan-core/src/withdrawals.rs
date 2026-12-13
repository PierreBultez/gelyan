//! Guest withdrawal intake and merchant review.

mod deadline;
pub mod review;

use std::{collections::BTreeMap, sync::LazyLock};

use gelyan_types::GelyanError;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgPool, Postgres, Transaction, types::Json};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::mail::{
    EmailIntent, EmailTemplateId, MailTemplateVariant, MailTemplates, enqueue_email_tx,
    outbox::{RecipientRole, stable_message_id},
    render::format_datetime_display,
    service::subject_of,
    settings::{is_valid_email, parse_trusted_origin},
};

static TEMPLATES: LazyLock<MailTemplates> = LazyLock::new(MailTemplates::new);

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RequestedItem {
    pub description: String,
    pub qty: u32,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Declaration {
    pub given_name: String,
    pub family_name: String,
    pub submitted_order_reference: String,
    pub receipt_email: String,
    pub requested_items: Option<Vec<RequestedItem>>,
    pub reason: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct Receipt {
    pub case_reference: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub confirmed_at: OffsetDateTime,
    pub confirmed_at_display: String,
    pub merchant_name: String,
    pub declaration: Declaration,
}

#[derive(sqlx::FromRow)]
struct StoredDeclaration {
    id: Uuid,
    confirmed_at: OffsetDateTime,
    given_name: String,
    family_name: String,
    submitted_order_reference: String,
    customer_email: String,
    requested_items: Option<Json<Vec<RequestedItem>>>,
    reason: Option<String>,
    durable_receipt_content: Json<FrozenReceipt>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct FrozenReceipt {
    pub confirmed_at_display: String,
    pub merchant_name: String,
    pub subject: String,
    pub text: String,
    pub html: String,
}

impl StoredDeclaration {
    fn receipt_text(&self) -> &str {
        &self.durable_receipt_content.0.text
    }
}

impl From<StoredDeclaration> for Receipt {
    fn from(row: StoredDeclaration) -> Self {
        Self {
            case_reference: row.id,
            confirmed_at: row.confirmed_at,
            confirmed_at_display: row.durable_receipt_content.0.confirmed_at_display,
            merchant_name: row.durable_receipt_content.0.merchant_name,
            declaration: Declaration {
                given_name: row.given_name,
                family_name: row.family_name,
                submitted_order_reference: row.submitted_order_reference,
                receipt_email: row.customer_email,
                requested_items: row.requested_items.map(|items| items.0),
                reason: row.reason,
            },
        }
    }
}

#[derive(sqlx::FromRow)]
pub(crate) struct Store {
    pub store_id: Uuid,
    pub channel_id: Uuid,
    pub legal_entity_id: Uuid,
    pub legal_name: String,
    pub contact_email: String,
    pub timezone: String,
    pub base_url: String,
}

pub(crate) fn db_error(_: sqlx::Error) -> GelyanError {
    // PostgreSQL diagnostics can contain the submitted statement or receipt address.
    GelyanError::Internal {
        message: "withdrawal database operation failed".to_owned(),
    }
}

pub fn invalid_field(field: &str) -> GelyanError {
    GelyanError::Validation {
        code: "invalid_withdrawal".to_owned(),
        message: "a withdrawal field is invalid".to_owned(),
        fields: BTreeMap::from([(field.to_owned(), vec!["invalid value".to_owned()])]),
    }
}

pub(crate) fn bounded(value: &str, max: usize, multiline: bool) -> bool {
    !value.trim().is_empty()
        && value.chars().count() <= max
        && value
            .chars()
            .all(|c| !c.is_control() || (multiline && matches!(c, '\t' | '\r' | '\n')))
}

impl Declaration {
    fn validate(&self) -> Result<(), GelyanError> {
        for (field, value, max, multiline) in [
            ("given_name", &self.given_name, 100, false),
            ("family_name", &self.family_name, 100, false),
            (
                "submitted_order_reference",
                &self.submitted_order_reference,
                2000,
                true,
            ),
        ] {
            if !bounded(value, max, multiline) {
                return Err(invalid_field(field));
            }
        }
        if self.receipt_email.len() > 254
            || self.receipt_email.trim() != self.receipt_email
            || !is_valid_email(&self.receipt_email)
            || self.receipt_email.parse::<lettre::Address>().is_err()
        {
            return Err(invalid_field("receipt_email"));
        }
        if self
            .reason
            .as_ref()
            .is_some_and(|s| !bounded(s, 2000, true))
        {
            return Err(invalid_field("reason"));
        }
        if self.requested_items.as_ref().is_some_and(|items| {
            items.is_empty()
                || items.len() > 20
                || items.iter().any(|item| {
                    !bounded(&item.description, 300, true) || !(1..=9999).contains(&item.qty)
                })
        }) {
            return Err(invalid_field("requested_items"));
        }
        Ok(())
    }
}

async fn load_declaration(
    tx: &mut Transaction<'_, Postgres>,
    store_id: Uuid,
    key: Uuid,
) -> Result<Option<Receipt>, GelyanError> {
    let row = sqlx::query_as::<_, StoredDeclaration>(
        "SELECT id, confirmed_at, given_name, family_name, submitted_order_reference, customer_email,
                requested_items, reason, durable_receipt_content
         FROM withdrawal_requests WHERE store_id = $1 AND submission_key = $2",
    )
    .bind(store_id)
        .bind(key)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(row.map(Receipt::from))
}

fn replay(receipt: Receipt, declaration: &Declaration) -> Result<Receipt, GelyanError> {
    if &receipt.declaration == declaration {
        return Ok(receipt);
    }
    Err(GelyanError::Conflict {
        code: "withdrawal_submission_changed".to_owned(),
        message: "the idempotency key already belongs to a different declaration".to_owned(),
    })
}

pub async fn filing_schema_ready(pool: &PgPool) -> Result<bool, GelyanError> {
    sqlx::query_scalar(
        "SELECT COALESCE(has_table_privilege(to_regclass('public.withdrawal_requests'), 'INSERT'), false)
            AND COALESCE(has_table_privilege(to_regclass('public.withdrawal_reviews'), 'INSERT'), false)
            AND COALESCE(has_table_privilege(to_regclass('public.email_outbox_recipients'), 'INSERT'), false)
            AND COALESCE(has_table_privilege(to_regclass('public.async_jobs'), 'INSERT'), false)
            AND to_regclass('public.withdrawal_receipt_intents') IS NOT NULL
            AND COALESCE(has_table_privilege(to_regclass('public.email_outbox'), 'INSERT'), false)",
    ).fetch_one(pool).await.map_err(db_error)
}

pub async fn default_store_id(pool: &PgPool) -> Result<Option<Uuid>, GelyanError> {
    sqlx::query_scalar(
        "SELECT s.id FROM stores s JOIN channels c ON c.id = s.channel_id
         WHERE s.is_active AND c.is_active ORDER BY s.is_default DESC, s.created_at, s.id LIMIT 1",
    )
    .fetch_optional(pool)
    .await
    .map_err(db_error)
}

pub(crate) async fn default_store<'e>(
    db: impl sqlx::PgExecutor<'e>,
) -> Result<Option<Store>, GelyanError> {
    sqlx::query_as::<_, Store>(
        "SELECT s.id AS store_id, c.id AS channel_id, le.id AS legal_entity_id,
                le.legal_name, le.contact_email, le.timezone, s.base_url
         FROM stores s JOIN channels c ON c.id = s.channel_id
         JOIN legal_entities le ON le.id = c.legal_entity_id
         WHERE s.is_active AND c.is_active ORDER BY s.is_default DESC, s.created_at, s.id LIMIT 1",
    )
    .fetch_optional(db)
    .await
    .map_err(db_error)
}

fn intake_unavailable() -> GelyanError {
    GelyanError::ServiceUnavailable {
        message: "withdrawal intake is unavailable".to_owned(),
    }
}

/// Return the checkout store only when its saved origin can be used in a receipt.
pub async fn default_filing_store_id(pool: &PgPool) -> Result<Option<Uuid>, GelyanError> {
    Ok(default_store(pool)
        .await?
        .filter(|store| parse_trusted_origin(&store.base_url).is_ok())
        .map(|store| store.store_id))
}

/// Uses the deployment's default active store, as does the first-party storefront.
/// Neither the posted statement, the Host header nor its query string determines scope.
pub async fn submit(
    pool: &PgPool,
    key: Uuid,
    declaration: Declaration,
) -> Result<Receipt, GelyanError> {
    if key.get_version_num() != 4 {
        return Err(invalid_field("Idempotency-Key"));
    }
    let mut tx = pool.begin().await.map_err(db_error)?;
    let store = default_store(&mut *tx)
        .await?
        .ok_or_else(intake_unavailable)?;

    if let Some(receipt) = load_declaration(&mut tx, store.store_id, key).await? {
        return replay(receipt, &declaration);
    }
    declaration.validate()?;

    let id = Uuid::new_v4();
    let confirmed_at: OffsetDateTime = sqlx::query_scalar("SELECT transaction_timestamp()")
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    let confirmed_at_display = format_datetime_display(confirmed_at, &store.timezone);
    let origin = parse_trusted_origin(&store.base_url).map_err(|_| intake_unavailable())?;
    let template = EmailTemplateId::WithdrawalAcknowledgment;
    let ctx = json!({
        "locale": "fr-FR",
        "shop": { "name": store.legal_name, "origin": origin, "contact_email": store.contact_email },
        "case": { "reference": id, "confirmed_at_display": confirmed_at_display },
        "declaration": declaration,
    });
    let render = |variant| {
        TEMPLATES
            .render(template, variant, &ctx)
            .map_err(|_| GelyanError::Internal {
                message: "withdrawal receipt rendering failed".to_owned(),
            })
    };
    let frozen = FrozenReceipt {
        confirmed_at_display,
        merchant_name: store.legal_name,
        subject: subject_of(template, &ctx),
        text: render(MailTemplateVariant::Text)?,
        html: render(MailTemplateVariant::Html)?,
    };

    let persisted = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO withdrawal_requests
         (id, store_id, submission_key, given_name, family_name, submitted_order_reference,
          customer_email, requested_items, reason, durable_receipt_content)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
         ON CONFLICT (store_id, submission_key) DO NOTHING RETURNING id",
    )
    .bind(id)
    .bind(store.store_id)
    .bind(key)
    .bind(&declaration.given_name)
    .bind(&declaration.family_name)
    .bind(&declaration.submitted_order_reference)
    .bind(&declaration.receipt_email)
    .bind(declaration.requested_items.as_ref().map(Json))
    .bind(&declaration.reason)
    .bind(Json(&frozen))
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if persisted.is_none() {
        let receipt = load_declaration(&mut tx, store.store_id, key)
            .await?
            .ok_or_else(|| GelyanError::Internal {
                message: "withdrawal replay record missing".to_owned(),
            })?;
        return replay(receipt, &declaration);
    }

    sqlx::query("INSERT INTO withdrawal_reviews (withdrawal_id, store_id) VALUES ($1, $2)")
        .bind(id)
        .bind(store.store_id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    enqueue_email_tx(
        &mut tx,
        &EmailIntent {
            template,
            recipient_role: RecipientRole::DeclaredGuest,
            recipient_email: declaration.receipt_email.clone(),
            legal_entity_id: store.legal_entity_id,
            channel_id: store.channel_id,
            store_id: store.store_id,
            payload: json!({ "withdrawal_id": id }),
            event_id: id,
            message_id: stable_message_id("withdrawal-acknowledgment", id, &origin),
        },
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(Receipt {
        case_reference: id,
        confirmed_at,
        confirmed_at_display: frozen.confirmed_at_display,
        merchant_name: frozen.merchant_name,
        declaration,
    })
}

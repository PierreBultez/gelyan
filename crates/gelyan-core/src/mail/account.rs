//! P1.4a account and guest-tracking messages.
//!
//! Like the P1.3c privacy messages, the links are minted at dispatch time from the row id and
//! the server key ([`AccountTokenKey`]): neither the outbox, the job nor a log holds a usable
//! credential. Each message is blocked as soon as its credential is consumed, replaced, expired
//! or revoked, the account erased, or the order archived.
//!
//! **Key rotation.** A link minted with another key than the one its row was issued with would
//! never open: the minted token's digest is compared with the stored hash and a mismatch blocks
//! the message (`key_rotated`) instead of delivering a dead link. Rotating `GELYAN_MASTER_KEY`
//! therefore invalidates every open account and tracking link; customers request new ones
//! (docs/consumer-operations.md, « Rotation de la clé maître »).

use gelyan_types::GelyanError;
use serde_json::{Value as JsonValue, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use super::outbox::{EmailOutboxRow, EmailTemplateId};
use super::render::{
    PrepareError, PreparedContext, common_ctx, db_err, format_datetime_display, gdb_err,
    pickup_point_mail_ctx,
};
use super::settings::{MailSettings, trusted_link};
use crate::accounts::{AccountTokenKey, TokenPurpose};

/// Storefront paths of the account links (the credential travels in the fragment).
pub const VERIFY_EMAIL_PATH: &str = "/compte/verification";
pub const RESET_PASSWORD_PATH: &str = "/compte/reinitialiser";
pub const FORGOT_PASSWORD_PATH: &str = "/compte/mot-de-passe-oublie";
pub const CONFIRM_EMAIL_CHANGE_PATH: &str = "/compte/confirmer-email";
pub const TRACKING_PATH: &str = "/suivi-commande";
pub const SIGN_IN_PATH: &str = "/compte/connexion";

struct Holder {
    email: String,
    first_name: String,
    last_name: String,
    timezone: String,
    email_changed_at: Option<OffsetDateTime>,
}

async fn load_holder<'e>(
    db: impl sqlx::PgExecutor<'e>,
    row: &EmailOutboxRow,
) -> Result<Option<Holder>, sqlx::Error> {
    let Some(r) = sqlx::query(
        "SELECT c.email, c.first_name, c.last_name, le.timezone, c.email_changed_at
           FROM customers c JOIN channels ch ON ch.id = c.channel_id
           JOIN legal_entities le ON le.id = ch.legal_entity_id
          WHERE c.id = $1 AND c.channel_id = $2 AND c.anonymized_at IS NULL",
    )
    .bind(row.payload_uuid("customer_id"))
    .bind(row.channel_id)
    .fetch_optional(db)
    .await?
    else {
        return Ok(None);
    };
    Ok(Some(Holder {
        email: r.try_get("email")?,
        first_name: r.try_get("first_name")?,
        last_name: r.try_get("last_name")?,
        timezone: r.try_get("timezone")?,
        email_changed_at: r.try_get("email_changed_at")?,
    }))
}

/// An open customer credential: `(expires_at, target_email, token_hash)`.
async fn open_token<'e>(
    db: impl sqlx::PgExecutor<'e>,
    row: &EmailOutboxRow,
    purpose: &str,
) -> Result<Option<(OffsetDateTime, Option<String>, Vec<u8>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT expires_at, target_email, token_hash FROM customer_tokens
          WHERE id = $1 AND customer_id = $2 AND purpose = $3
            AND consumed_at IS NULL AND expires_at > statement_timestamp()",
    )
    .bind(row.payload_uuid("customer_token_id"))
    .bind(row.payload_uuid("customer_id"))
    .bind(purpose)
    .fetch_optional(db)
    .await
}

struct TrackingSource {
    order_number: String,
    customer_email: String,
    first_name: String,
    token_hash: Vec<u8>,
    shipping_description: Option<String>,
    pickup_point_snapshot: Option<JsonValue>,
}

async fn load_tracking<'e>(
    db: impl sqlx::PgExecutor<'e>,
    row: &EmailOutboxRow,
) -> Result<Option<TrackingSource>, sqlx::Error> {
    let Some(r) = sqlx::query(
        "SELECT o.order_number, o.customer_email, o.customer_first_name, t.token_hash,
                o.shipping_description, o.pickup_point_snapshot
           FROM order_tracking_tokens t
           JOIN orders o ON o.id = t.order_id
          WHERE t.id = $1 AND t.order_id = $2 AND o.channel_id = $3
            AND t.revoked_at IS NULL
            AND (t.expires_at IS NULL OR t.expires_at > statement_timestamp())
            AND o.restricted_at IS NULL AND o.anonymized_at IS NULL",
    )
    .bind(row.payload_uuid("order_tracking_token_id"))
    .bind(row.payload_uuid("order_id"))
    .bind(row.channel_id)
    .fetch_optional(db)
    .await?
    else {
        return Ok(None);
    };
    Ok(Some(TrackingSource {
        order_number: r.try_get("order_number")?,
        customer_email: r.try_get("customer_email")?,
        first_name: r.try_get("customer_first_name")?,
        token_hash: r.try_get("token_hash")?,
        shipping_description: r.try_get("shipping_description")?,
        pickup_point_snapshot: r.try_get("pickup_point_snapshot")?,
    }))
}

fn same(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

const fn token_purpose(template: EmailTemplateId) -> Option<(TokenPurpose, &'static str)> {
    match template {
        EmailTemplateId::EmailVerification => {
            Some((TokenPurpose::EmailVerification, "email_verification"))
        }
        EmailTemplateId::PasswordReset => Some((TokenPurpose::PasswordReset, "password_reset")),
        EmailTemplateId::EmailChangeVerification => {
            Some((TokenPurpose::EmailChange, "email_change"))
        }
        _ => None,
    }
}

/// Build the context of an account or tracking message (the rendered link is never stored).
pub async fn prepare_account_context(
    pool: &PgPool,
    settings: &MailSettings,
    row: &EmailOutboxRow,
    recipient_copy: Option<&str>,
    key: &AccountTokenKey,
) -> Result<PreparedContext, PrepareError> {
    let template =
        EmailTemplateId::parse(&row.template_id).ok_or(PrepareError::Failed("unknown_template"))?;
    let copy = recipient_copy.ok_or(PrepareError::Blocked("recipient_erased"))?;
    let link = |path: String| {
        trusted_link(&settings.links_base_url, &path)
            .map_err(|_| PrepareError::Failed("link_invalid"))
    };
    let mut ctx = common_ctx(pool, settings, row).await?;

    if template == EmailTemplateId::GuestTrackingLink {
        if row.recipient_role != "order_contact" {
            return Err(PrepareError::Blocked("recipient_mismatch"));
        }
        let source = load_tracking(pool, row)
            .await
            .map_err(db_err)?
            .ok_or(PrepareError::Blocked("link_expired"))?;
        if !same(copy, &source.customer_email) {
            return Err(PrepareError::Blocked("recipient_mismatch"));
        }
        let token_id = row
            .payload_uuid("order_tracking_token_id")
            .ok_or(PrepareError::Blocked("invalid_payload"))?;
        let token = key.issue(TokenPurpose::OrderTracking, token_id);
        if token.digest() != source.token_hash {
            return Err(PrepareError::Blocked("key_rotated"));
        }
        let pickup_point = pickup_point_mail_ctx(
            source.pickup_point_snapshot.as_ref(),
            source.shipping_description.as_deref(),
        );
        ctx["order"] = json!({
            "number": source.order_number,
            "pickup_point": pickup_point,
        });
        ctx["buyer"] = json!({ "first_name": source.first_name });
        ctx["link"] = json!({ "url": link(format!("{TRACKING_PATH}#t={}", token.expose()))? });
        return Ok(PreparedContext {
            template,
            ctx,
            recipient: source.customer_email,
            terms: None,
            guarantee_pdf: None,
            invoice: None,
            reply_to: None,
        });
    }

    if row.recipient_role != "account_holder" {
        return Err(PrepareError::Blocked("recipient_mismatch"));
    }
    let holder = load_holder(pool, row)
        .await
        .map_err(db_err)?
        .ok_or(PrepareError::Blocked("source_missing"))?;
    ctx["account"] = json!({
        "display_name": format!("{} {}", holder.first_name.trim(), holder.last_name.trim()).trim().to_owned(),
    });
    let recipient = match template {
        EmailTemplateId::EmailVerification
        | EmailTemplateId::PasswordReset
        | EmailTemplateId::EmailChangeVerification => {
            let (purpose, db_purpose) =
                token_purpose(template).ok_or(PrepareError::Failed("unknown_template"))?;
            let (expires, target, stored_hash) = open_token(pool, row, db_purpose)
                .await
                .map_err(db_err)?
                .ok_or(PrepareError::Blocked("link_expired"))?;
            let recipient = if purpose == TokenPurpose::EmailChange {
                target.ok_or(PrepareError::Blocked("invalid_payload"))?
            } else {
                holder.email.clone()
            };
            if !same(copy, &recipient) {
                return Err(PrepareError::Blocked("recipient_mismatch"));
            }
            let token_id = row
                .payload_uuid("customer_token_id")
                .ok_or(PrepareError::Blocked("invalid_payload"))?;
            let token = key.issue(purpose, token_id);
            if token.digest() != stored_hash {
                return Err(PrepareError::Blocked("key_rotated"));
            }
            let path = match purpose {
                TokenPurpose::EmailVerification => VERIFY_EMAIL_PATH,
                TokenPurpose::PasswordReset => RESET_PASSWORD_PATH,
                _ => CONFIRM_EMAIL_CHANGE_PATH,
            };
            ctx["link"] = json!({
                "url": link(format!("{path}#t={}", token.expose()))?,
                "expires_at_display": format_datetime_display(expires, &holder.timezone),
            });
            if purpose == TokenPurpose::EmailChange {
                ctx["change"] = json!({ "new_email": recipient });
            }
            recipient
        }
        EmailTemplateId::AccountExists => {
            if !same(copy, &holder.email) {
                return Err(PrepareError::Blocked("recipient_mismatch"));
            }
            ctx["links"] = json!({
                "forgot_password": link(FORGOT_PASSWORD_PATH.to_owned())?,
                "sign_in": link(SIGN_IN_PATH.to_owned())?,
            });
            holder.email.clone()
        }
        EmailTemplateId::PasswordChanged => {
            if !same(copy, &holder.email) {
                return Err(PrepareError::Blocked("recipient_mismatch"));
            }
            let at = row.created_at;
            // Within 72 hours of an email change no reset link can be sent (spec §3): the
            // notice then points to the shop instead of a path that would have no effect.
            let reset_available = holder
                .email_changed_at
                .map(|changed| changed + crate::accounts::EMAIL_CHANGE_RESET_EMBARGO)
                .filter(|until| *until > at);
            ctx["change"] = json!({
                "at_display": format_datetime_display(at, &holder.timezone),
                "reset_embargoed": reset_available.is_some(),
                "reset_available_display": reset_available
                    .map(|until| format_datetime_display(until, &holder.timezone)),
            });
            ctx["links"] = json!({ "forgot_password": link(FORGOT_PASSWORD_PATH.to_owned())? });
            holder.email.clone()
        }
        EmailTemplateId::EmailChangeNotice => {
            // Goes to the address the account had when the change was requested, which the
            // private recipient copy recorded; the new address is never disclosed in full. The
            // credential row is short-lived (purged a day after use or expiry): when it is gone
            // the notice is still sent, without naming the new address, as long as the account
            // exists (an erased account blocks it above, `source_missing`).
            let target: Option<String> = sqlx::query_scalar(
                "SELECT target_email FROM customer_tokens WHERE id = $1 AND customer_id = $2",
            )
            .bind(row.payload_uuid("customer_token_id"))
            .bind(row.payload_uuid("customer_id"))
            .fetch_optional(pool)
            .await
            .map_err(db_err)?
            .flatten();
            ctx["change"] = json!({
                "new_email_masked": target.as_deref().map(crate::privacy::handling::mask_email),
                "requested_at_display": format_datetime_display(row.created_at, &holder.timezone),
            });
            copy.trim().to_owned()
        }
        _ => return Err(PrepareError::Failed("unknown_template")),
    };
    Ok(PreparedContext {
        template,
        ctx,
        recipient,
        terms: None,
        guarantee_pdf: None,
        invoice: None,
        reply_to: None,
    })
}

/// Re-check, in the handoff transaction, that an account or tracking message is still entitled.
pub async fn account_final_eligibility_tx(
    tx: &mut Transaction<'_, Postgres>,
    row: &EmailOutboxRow,
    recipient: &str,
) -> Result<Option<&'static str>, GelyanError> {
    let Some(template) = EmailTemplateId::parse(&row.template_id) else {
        return Ok(Some("unknown_template"));
    };
    let copy = super::outbox::recipient_of_tx(tx, row.id).await?;
    let Some(copy) = copy else {
        return Ok(Some("recipient_erased"));
    };
    if !same(&copy, recipient) {
        return Ok(Some("recipient_mismatch"));
    }
    if template == EmailTemplateId::GuestTrackingLink {
        let Some(source) = load_tracking(&mut **tx, row).await.map_err(gdb_err)? else {
            return Ok(Some("link_expired"));
        };
        return Ok((!same(&source.customer_email, recipient)).then_some("recipient_mismatch"));
    }
    let Some(holder) = load_holder(&mut **tx, row).await.map_err(gdb_err)? else {
        return Ok(Some("source_missing"));
    };
    if let Some((purpose, db_purpose)) = token_purpose(template) {
        let Some((_, target, _)) = open_token(&mut **tx, row, db_purpose)
            .await
            .map_err(gdb_err)?
        else {
            return Ok(Some("link_expired"));
        };
        let expected = if purpose == TokenPurpose::EmailChange {
            target.unwrap_or_default()
        } else {
            holder.email
        };
        return Ok((!same(&expected, recipient)).then_some("recipient_mismatch"));
    }
    match template {
        EmailTemplateId::AccountExists | EmailTemplateId::PasswordChanged => {
            Ok((!same(&holder.email, recipient)).then_some("recipient_mismatch"))
        }
        EmailTemplateId::EmailChangeNotice => Ok(None),
        _ => Ok(Some("unknown_template")),
    }
}

/// Synthetic contexts for the account contracts (render and capture tests; no real data).
#[must_use]
pub fn synthetic_account_context(
    template: EmailTemplateId,
    base: &JsonValue,
    origin: &str,
) -> JsonValue {
    let mut ctx = base.clone();
    let link = |path: &str| trusted_link(origin, path).unwrap_or_else(|_| origin.to_owned());
    let expires = "lundi 19 octobre 2026 à 18:26 (UTC+02:00)";
    ctx["account"] = json!({ "display_name": "Léa Martin" });
    match template {
        EmailTemplateId::GuestTrackingLink => {
            ctx["order"] = json!({ "number": "ORD-2026-000042" });
            ctx["buyer"] = json!({ "first_name": "Léa" });
            ctx["link"] = json!({ "url": link("/suivi-commande#t=jeton-synthetique") });
        }
        EmailTemplateId::PasswordReset => {
            ctx["link"] = json!({
                "url": link("/compte/reinitialiser#t=jeton-synthetique"),
                "expires_at_display": expires,
            });
        }
        EmailTemplateId::EmailVerification => {
            ctx["link"] = json!({
                "url": link("/compte/verification#t=jeton-synthetique"),
                "expires_at_display": expires,
            });
        }
        EmailTemplateId::EmailChangeVerification => {
            ctx["link"] = json!({
                "url": link("/compte/confirmer-email#t=jeton-synthetique"),
                "expires_at_display": expires,
            });
            ctx["change"] = json!({ "new_email": "lea.nouvelle@example.invalid" });
        }
        EmailTemplateId::AccountExists => {
            ctx["links"] = json!({
                "forgot_password": link(FORGOT_PASSWORD_PATH),
                "sign_in": link(SIGN_IN_PATH),
            });
        }
        EmailTemplateId::PasswordChanged => {
            ctx["change"] = json!({
                "at_display": expires,
                "reset_embargoed": false,
                "reset_available_display": null,
            });
            ctx["links"] = json!({ "forgot_password": link(FORGOT_PASSWORD_PATH) });
        }
        EmailTemplateId::EmailChangeNotice => {
            ctx["change"] = json!({
                "new_email_masked": "le***@example.invalid",
                "requested_at_display": expires,
            });
        }
        _ => {}
    }
    ctx
}

/// Ids of a message's credential, for the enqueue helpers.
#[derive(Debug, Clone, Copy)]
pub struct AccountMailIds {
    pub customer_id: Uuid,
    pub customer_token_id: Option<Uuid>,
}

impl AccountMailIds {
    #[must_use]
    pub fn payload(&self) -> JsonValue {
        match self.customer_token_id {
            Some(token) => json!({ "customer_id": self.customer_id, "customer_token_id": token }),
            None => json!({ "customer_id": self.customer_id }),
        }
    }
}

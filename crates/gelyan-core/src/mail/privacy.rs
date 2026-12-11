//! P1.3c privacy messages: verification link, export download link and frozen responses.
//!
//! The capability tokens are minted at dispatch time from the challenge/export identifier and
//! the server key: they are never stored, neither in the outbox nor in a frozen body. Each
//! message goes only to the reply address filed on the request, and is blocked as soon as
//! the challenge is consumed, superseded or expired, the export deleted or expired, or the
//! request disposed of.

use gelyan_types::GelyanError;
use serde_json::{Value as JsonValue, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use time::OffsetDateTime;

use super::outbox::{EmailOutboxRow, EmailTemplateId};
use super::render::{
    PrepareError, PreparedContext, common_ctx, db_err, format_datetime_display, gdb_err,
};
use super::settings::{MailSettings, trusted_link};
use crate::privacy::{CapabilityKey, CapabilityPurpose};

/// French label of a set of rights (never a raw code in a message).
#[must_use]
pub fn rights_label(rights: &[String]) -> String {
    let labels: Vec<&str> = rights
        .iter()
        .map(|r| match r.as_str() {
            "access" => "accès",
            "portability" => "portabilité",
            "erasure" => "effacement",
            _ => "autre",
        })
        .collect();
    labels.join(", ")
}

#[must_use]
pub fn export_scope_label(scope: &str) -> &'static str {
    match scope {
        "access" => "copie au titre du droit d'accès",
        "portability" => "données fournies, au titre de la portabilité",
        _ => "copie d'accès et données portables",
    }
}

struct RequestSource {
    reply_email: Option<String>,
    rights: Vec<String>,
    received_at: OffsetDateTime,
    timezone: String,
    disposed: bool,
}

async fn load_request<'e>(
    db: impl sqlx::PgExecutor<'e>,
    row: &EmailOutboxRow,
    lock: bool,
) -> Result<Option<RequestSource>, sqlx::Error> {
    const BASE: &str = "SELECT p.reply_email, p.rights, p.received_at, le.timezone, p.disposed_at IS NOT NULL AS disposed
         FROM privacy_requests p JOIN legal_entities le ON le.id = p.legal_entity_id
         WHERE p.id = $1 AND p.store_id = $2 AND p.channel_id = $3 AND p.legal_entity_id = $4";
    const LOCKED: &str = "SELECT p.reply_email, p.rights, p.received_at, le.timezone, p.disposed_at IS NOT NULL AS disposed
         FROM privacy_requests p JOIN legal_entities le ON le.id = p.legal_entity_id
         WHERE p.id = $1 AND p.store_id = $2 AND p.channel_id = $3 AND p.legal_entity_id = $4
         FOR SHARE OF p";
    let Some(r) = sqlx::query(if lock { LOCKED } else { BASE })
        .bind(row.payload_uuid("privacy_request_id"))
        .bind(row.store_id)
        .bind(row.channel_id)
        .bind(row.legal_entity_id)
        .fetch_optional(db)
        .await?
    else {
        return Ok(None);
    };
    Ok(Some(RequestSource {
        reply_email: r.try_get("reply_email")?,
        rights: r.try_get("rights")?,
        received_at: r.try_get("received_at")?,
        timezone: r.try_get("timezone")?,
        disposed: r.try_get("disposed")?,
    }))
}

fn same(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// Build the context of a privacy message (the worker never stores the rendered link).
pub async fn prepare_privacy_context(
    pool: &PgPool,
    settings: &MailSettings,
    row: &EmailOutboxRow,
    recipient_copy: Option<&str>,
    key: &CapabilityKey,
) -> Result<PreparedContext, PrepareError> {
    let template =
        EmailTemplateId::parse(&row.template_id).ok_or(PrepareError::Failed("unknown_template"))?;
    let request = load_request(pool, row, false)
        .await
        .map_err(db_err)?
        .ok_or(PrepareError::Blocked("source_missing"))?;
    if request.disposed {
        return Err(PrepareError::Blocked("entitlement_revoked"));
    }
    let recipient = request
        .reply_email
        .clone()
        .ok_or(PrepareError::Blocked("recipient_erased"))?;
    if row.recipient_role != "privacy_requester"
        || !recipient_copy.is_some_and(|copy| same(copy, &recipient))
    {
        return Err(PrepareError::Blocked("recipient_mismatch"));
    }
    let mut ctx = common_ctx(pool, settings, row).await?;
    let link = |path: String| {
        trusted_link(&settings.links_base_url, &path)
            .map_err(|_| PrepareError::Failed("link_invalid"))
    };
    match template {
        EmailTemplateId::PrivacyVerification => {
            let challenge_id = row
                .payload_uuid("challenge_id")
                .ok_or(PrepareError::Blocked("invalid_payload"))?;
            let expires: Option<OffsetDateTime> = sqlx::query_scalar(
                "SELECT expires_at FROM privacy_verification_challenges
                 WHERE id = $1 AND request_id = $2 AND consumed_at IS NULL
                   AND superseded_at IS NULL AND expires_at > statement_timestamp()",
            )
            .bind(challenge_id)
            .bind(row.payload_uuid("privacy_request_id"))
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
            let expires = expires.ok_or(PrepareError::Blocked("link_expired"))?;
            let token = key.issue(CapabilityPurpose::Verify, challenge_id);
            ctx["link"] = json!({
                "url": link(format!("/confidentialite/verification#{token}"))?,
                "expires_at_display": format_datetime_display(expires, &request.timezone),
            });
            ctx["request"] = json!({
                "rights_label": rights_label(&request.rights),
                "received_at_display": format_datetime_display(request.received_at, &request.timezone),
            });
        }
        EmailTemplateId::PrivacyExportReady => {
            let export_id = row
                .payload_uuid("export_id")
                .ok_or(PrepareError::Blocked("invalid_payload"))?;
            let export: Option<(OffsetDateTime, String, String)> = sqlx::query_as(
                "SELECT expires_at, scope, format_version FROM privacy_exports
                 WHERE id = $1 AND request_id = $2 AND deleted_at IS NULL
                   AND expires_at > statement_timestamp()",
            )
            .bind(export_id)
            .bind(row.payload_uuid("privacy_request_id"))
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
            let (expires, scope, version) = export.ok_or(PrepareError::Blocked("link_expired"))?;
            let token = key.issue(CapabilityPurpose::Download, export_id);
            ctx["link"] = json!({
                "url": link(format!("/confidentialite/telechargement#{token}"))?,
                "expires_at_display": format_datetime_display(expires, &request.timezone),
            });
            ctx["export"] = json!({
                "scope_label": export_scope_label(&scope),
                "format_version": version,
            });
        }
        EmailTemplateId::PrivacyResponse => {
            let frozen: Option<(Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
                "SELECT subject, text_body, html_body FROM privacy_messages
                 WHERE id = $1 AND request_id = $2 AND erased_at IS NULL AND kind <> 'export_ready'",
            )
            .bind(row.payload_uuid("privacy_message_id"))
            .bind(row.payload_uuid("privacy_request_id"))
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
            let Some((Some(subject), Some(text), Some(html))) = frozen else {
                return Err(PrepareError::Blocked("source_missing"));
            };
            ctx = json!({ "subject": subject, "text": text, "html": html });
        }
        _ => return Err(PrepareError::Failed("unknown_template")),
    }
    Ok(PreparedContext {
        template,
        ctx,
        recipient,
        terms: None,
        invoice: None,
    })
}

/// Re-check, in the handoff transaction, that a privacy message is still entitled.
pub async fn privacy_final_eligibility_tx(
    tx: &mut Transaction<'_, Postgres>,
    row: &EmailOutboxRow,
    recipient: &str,
) -> Result<Option<&'static str>, GelyanError> {
    let Some(request) = load_request(&mut **tx, row, true).await.map_err(gdb_err)? else {
        return Ok(Some("source_missing"));
    };
    if request.disposed {
        return Ok(Some("entitlement_revoked"));
    }
    let Some(reply) = request.reply_email else {
        return Ok(Some("recipient_erased"));
    };
    let copy = super::outbox::recipient_of_tx(tx, row.id).await?;
    match copy {
        None => return Ok(Some("recipient_erased")),
        Some(copy) if !same(&copy, &reply) || !same(&copy, recipient) => {
            return Ok(Some("recipient_mismatch"));
        }
        Some(_) => {}
    }
    let still_open: bool = match EmailTemplateId::parse(&row.template_id) {
        Some(EmailTemplateId::PrivacyVerification) => sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM privacy_verification_challenges
             WHERE id = $1 AND consumed_at IS NULL AND superseded_at IS NULL
               AND expires_at > statement_timestamp())",
        )
        .bind(row.payload_uuid("challenge_id"))
        .fetch_one(&mut **tx)
        .await
        .map_err(gdb_err)?,
        Some(EmailTemplateId::PrivacyExportReady) => sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM privacy_exports
             WHERE id = $1 AND deleted_at IS NULL AND expires_at > statement_timestamp())",
        )
        .bind(row.payload_uuid("export_id"))
        .fetch_one(&mut **tx)
        .await
        .map_err(gdb_err)?,
        Some(EmailTemplateId::PrivacyResponse) => sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM privacy_messages WHERE id = $1 AND erased_at IS NULL)",
        )
        .bind(row.payload_uuid("privacy_message_id"))
        .fetch_one(&mut **tx)
        .await
        .map_err(gdb_err)?,
        _ => false,
    };
    Ok((!still_open).then_some("link_expired"))
}

/// Synthetic contexts for the privacy contracts (render and capture tests; no real data).
#[must_use]
pub fn synthetic_privacy_context(
    template: EmailTemplateId,
    base: &JsonValue,
    origin: &str,
) -> JsonValue {
    let mut ctx = base.clone();
    let link = |path: &str| trusted_link(origin, path).unwrap_or_else(|_| origin.to_owned());
    match template {
        EmailTemplateId::PrivacyVerification => {
            ctx["link"] = json!({
                "url": link("/confidentialite/verification#jeton-synthetique"),
                "expires_at_display": "lundi 19 octobre 2026 à 17:56 (UTC+02:00)",
            });
            ctx["request"] = json!({
                "rights_label": "accès, effacement",
                "received_at_display": "lundi 19 octobre 2026 à 17:26 (UTC+02:00)",
            });
        }
        EmailTemplateId::PrivacyExportReady => {
            ctx["link"] = json!({
                "url": link("/confidentialite/telechargement#jeton-synthetique"),
                "expires_at_display": "mardi 20 octobre 2026 à 17:26 (UTC+02:00)",
            });
            ctx["export"] = json!({
                "scope_label": export_scope_label("access"),
                "format_version": crate::privacy::export::FORMAT_VERSION,
            });
        }
        EmailTemplateId::PrivacyResponse => {
            ctx["kind"] = json!("response");
            ctx["reference"] = json!("0193a1b2-0000-7000-8000-000000000001");
            ctx["outcome"] = json!("partially_fulfilled");
            ctx["reason"] = json!("Les factures doivent être conservées dix ans.");
            ctx["erasure_executed"] = json!(true);
            ctx["extended_due_display"] = JsonValue::Null;
            ctx["retained"] = json!([{
                "label": "Commande K-1048",
                "ground": "Pièce comptable",
                "until": "mercredi 31 décembre 2036 à 23:59 (UTC+01:00)",
                "access": "Archive restreinte",
            }]);
        }
        _ => {}
    }
    ctx
}

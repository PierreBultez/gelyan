//! Versioned UTF-8 JSON export of a verified data subject request (Arts. 15 and 20).
//!
//! - `access` returns every personal record linked to the request, archived (restricted)
//!   records included, with the Art. 15 context (purposes, legal bases, recipients, periods,
//!   rights, source). `portability` returns only the data the person provided, in a
//!   structured, machine-readable form. A combined request carries both sections.
//! - Other people's records are never included (identity review must be complete), nor
//!   passwords, tokens, internal security material or raw payment-provider metadata.
//! - The file lives in private storage (`privacy/exports/<uuid>.json`, never served by
//!   `/media`), is downloadable for 24 hours by the verified requester only, and is deleted
//!   at expiry whether or not it was downloaded ([`super::disposal`]).

use gelyan_ext::MediaStorage;
use gelyan_types::GelyanError;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Acquire, PgConnection, PgPool, Row, postgres::PgAdvisoryLock};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use super::handling::{Handler, audit_tx, lock_request};
use super::{
    CapabilityKey, CapabilityPurpose, db_error, enqueue_privacy_mail_tx, link_unavailable,
    scope_of_store,
};
use crate::mail::EmailTemplateId;

/// First path segment of every privacy object (never served by the public media route).
pub const PRIVACY_STORAGE_PREFIX: &str = "privacy";
/// Version of the documented export format (`docs/specs/privacy-export-format.md`).
pub const FORMAT_VERSION: &str = "2.6";

fn not_ready(message: &str) -> GelyanError {
    GelyanError::Conflict {
        code: "privacy_request_not_ready".to_owned(),
        message: message.to_owned(),
    }
}

async fn contact_retention_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    store_id: Uuid,
    channel_id: Uuid,
) -> Result<(i64, i64), GelyanError> {
    let rows = sqlx::query(
        "SELECT scope_type, path, value_json FROM config_values
         WHERE module_id = 'core_cms'
           AND path IN ('contact.retention_handled_days', 'contact.retention_unhandled_days')
           AND ((scope_type = 'store' AND scope_id = $2)
             OR (scope_type = 'channel' AND scope_id = $1)
             OR (scope_type = 'global' AND scope_id IS NULL))",
    )
    .bind(channel_id)
    .bind(store_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    let mut values: std::collections::HashMap<(String, String), serde_json::Value> =
        std::collections::HashMap::new();
    for row in rows {
        let scope: String = row.try_get("scope_type").map_err(db_error)?;
        let path: String = row.try_get("path").map_err(db_error)?;
        let value: Option<serde_json::Value> = row.try_get("value_json").map_err(db_error)?;
        if let Some(value) = value {
            values.insert((scope, path), value);
        }
    }
    let lookup = |path: &str| {
        values
            .get(&("store".to_owned(), path.to_owned()))
            .or_else(|| values.get(&("channel".to_owned(), path.to_owned())))
            .or_else(|| values.get(&("global".to_owned(), path.to_owned())))
    };
    let handled = lookup(crate::cms::CONFIG_CONTACT_RETENTION_HANDLED_DAYS)
        .and_then(serde_json::Value::as_i64)
        .filter(|n| (1..=3650).contains(n))
        .unwrap_or(crate::cms::DEFAULT_CONTACT_RETENTION_HANDLED_DAYS);
    let unhandled = lookup(crate::cms::CONFIG_CONTACT_RETENTION_UNHANDLED_DAYS)
        .and_then(serde_json::Value::as_i64)
        .filter(|n| (1..=3650).contains(n))
        .unwrap_or(crate::cms::DEFAULT_CONTACT_RETENTION_UNHANDLED_DAYS);
    Ok((handled, unhandled))
}

fn scope_of(rights: &[String]) -> Option<&'static str> {
    let access = rights.iter().any(|r| r == "access");
    let portability = rights.iter().any(|r| r == "portability");
    match (access, portability) {
        (true, true) => Some("access_and_portability"),
        (true, false) => Some("access"),
        (false, true) => Some("portability"),
        (false, false) => None,
    }
}

fn pick(value: &Value, keys: &[&str]) -> Value {
    let mut out = Map::new();
    for key in keys {
        if let Some(v) = value.get(*key) {
            out.insert((*key).to_owned(), v.clone());
        }
    }
    Value::Object(out)
}

fn map_array(value: &Value, f: impl Fn(&Value) -> Value) -> Value {
    Value::Array(
        value
            .as_array()
            .map(|a| a.iter().map(f).collect())
            .unwrap_or_default(),
    )
}

/// Art. 20: eligible data collected for account and order performance.
#[must_use]
pub fn portable_subset(data: &Value) -> Value {
    json!({
        "accounts": map_array(&data["accounts"], |a| {
            let mut out = pick(a, &["email", "first_name", "last_name", "phone", "company_name", "siren", "vat_number"]);
            out["addresses"] = a["addresses"].clone();
            out
        }),
        "orders": map_array(&data["orders"], |o| {
            let mut out = pick(o, &["order_number", "placed_at", "contact", "billing_address", "shipping_address", "pickup_point", "coupon_code"]);
            out["items"] = map_array(&o["items"], |i| pick(i, &["sku", "name", "qty_ordered", "selected_options"]));
            out
        }),
        // P1.4h: parcel numbers are personal data linked to the order (including voided labels
        // whose tracking row was removed). Only the carrier, number, status and date are portable.
        "shipment_labels": map_array(&data["shipment_labels"], |l| {
            pick(l, &["carrier", "parcel_number", "status", "created_at"])
        }),
    })
}

/// Put each line's announced cart reductions on the matching item of `access.orders`. Items keep
/// the order of `privacy_subject_data`; an order or line without any gets an empty array.
pub fn attach_cart_reductions(data: &mut Value, reductions: &Value) {
    let Some(orders) = data["orders"].as_array_mut() else {
        return;
    };
    for order in orders {
        let per_item = order["order_number"]
            .as_str()
            .and_then(|number| reductions.get(number))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if let Some(items) = order["items"].as_array_mut() {
            for (position, item) in items.iter_mut().enumerate() {
                item["cart_reductions"] =
                    per_item.get(position).cloned().unwrap_or_else(|| json!([]));
            }
        }
    }
}

/// Art. 15(1)(a)–(h) and 15(2) context, stated in plain French for the requester. `transfers` is
/// the statement published by the merchant: the choice of a provider proves no transfer by itself.
#[must_use]
pub fn article_15_context(controller_name: &str, transfers: Option<&str>) -> Value {
    article_15_context_with_retention(controller_name, transfers, None)
}

fn article_15_context_with_retention(
    controller_name: &str,
    transfers: Option<&str>,
    contact_retention: Option<(i64, i64)>,
) -> Value {
    let contact_retention_line = match contact_retention {
        Some((handled, unhandled)) => format!(
            "Messages de contact : {handled} jours après leur traitement, ou {unhandled} jours après leur réception lorsqu'ils ne sont pas traités."
        ),
        None => "Messages de contact : durée indiquée par le marchand dans sa politique de confidentialité.".to_owned(),
    };
    json!({
        "controller": controller_name,
        "purposes": [
            "Gérer votre compte client, vos adresses et vos paniers.",
            "Exécuter vos commandes : paiement, livraison, retours, rétractation et service client.",
            "Respecter nos obligations comptables et fiscales (factures, avoirs).",
            "Traiter vos demandes relatives à vos données personnelles."
        ],
        "legal_bases": [
            "Exécution du contrat (RGPD art. 6(1)(b)) pour le compte, les commandes et leur suivi.",
            "Obligation légale (RGPD art. 6(1)(c)) pour la comptabilité, la facturation et la preuve de la rétractation.",
            "Obligation légale (RGPD art. 6(1)(c) et art. 12) pour le traitement de vos demandes."
        ],
        "recipients": [
            "Le prestataire de paiement choisi lors de la commande (paiement par carte), pour le paiement et le remboursement.",
            "Le transporteur choisi lors de la commande, pour la livraison.",
            "Notre prestataire d'envoi de courriels transactionnels.",
            "L'administration fiscale et nos conseils comptables, sur demande légale."
        ],
        "retention": [
            "Compte, adresses et paniers : jusqu'à votre demande d'effacement ou la clôture du compte.",
            "Commandes, factures et avoirs : dix ans à compter de la fin de l'exercice comptable (Code de commerce L123-22), prolongés si la livraison est postérieure, en archive restreinte une fois l'usage courant terminé, puis anonymisés.",
            "Dossiers de rétractation et de demandes RGPD : durée de preuve fixée par le marchand, indiquée dans la réponse à votre demande.",
            "Étiquettes transporteur : le PDF est supprimé 90 jours après la livraison, le retour ou l'annulation de l'expédition, ou immédiatement en cas d'effacement ; le transporteur, le numéro de colis, le statut et la date restent attachés à la commande jusqu'à son anonymisation.",
            contact_retention_line
        ],
        "rights": [
            "Accès, rectification, effacement, limitation, portabilité et opposition (RGPD art. 15 à 21), auprès du contact indiqué ci-dessus.",
            "Réclamation auprès de la CNIL (www.cnil.fr) et recours juridictionnel."
        ],
        "source": "Les données proviennent de vous (compte, commande, formulaires) ou sont produites par la boutique lors de l'exécution de vos commandes (statuts, numéros, factures).",
        "automated_decisions": "Aucune décision fondée exclusivement sur un traitement automatisé, y compris le profilage, ne vous concerne.",
        "transfers": transfers.map(str::trim).filter(|text| !text.is_empty()).unwrap_or(
            "La boutique n'a pas publié d'information sur d'éventuels transferts hors de l'Union européenne. Demandez-lui s'il y en a, avec leurs garanties, au contact indiqué ci-dessus.")
    })
}

fn fmt(ts: OffsetDateTime) -> String {
    ts.format(&Rfc3339).unwrap_or_default()
}

/// Who answers the request, and the transfers that this merchant declares.
#[derive(Debug, Clone, Copy)]
pub struct Controller<'a> {
    pub identity: &'a Value,
    pub transfers: Option<&'a str>,
    pub contact_retention: Option<(i64, i64)>,
}

/// Build the export document (pure: covered by unit tests).
#[must_use]
pub fn build_document(
    scope: &str,
    request_id: Uuid,
    rights: &[String],
    received_at: OffsetDateTime,
    generated_at: OffsetDateTime,
    controller: &Controller<'_>,
    data: &Value,
) -> Value {
    let name = controller.identity["name"].as_str().unwrap_or("");
    let mut doc = json!({
        "format": "gelyan.privacy-export",
        "format_version": FORMAT_VERSION,
        "generated_at": fmt(generated_at),
        "scope": scope,
        "controller": controller.identity,
        "request": {
            "reference": request_id,
            "rights": rights,
            "received_at": fmt(received_at),
        },
        "notice": "Ce fichier contient vos données personnelles. Conservez-le en lieu sûr.",
    });
    if scope != "portability" {
        doc["context"] = article_15_context_with_retention(
            name,
            controller.transfers,
            controller.contact_retention,
        );
        doc["access"] = data.clone();
    }
    if scope != "access" {
        doc["portability"] = portable_subset(data);
    }
    doc
}

/// Prepare the export of a verified request (identity review complete) and send its
/// download link. Personal data is read in a short transaction, the file is stored outside
/// any transaction, then the export row and its message are recorded together.
pub async fn prepare_export(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    handler: Handler,
    id: Uuid,
    revision: i32,
) -> Result<Uuid, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    let locked = lock_request(&mut tx, handler, id, Some(revision)).await?;
    if locked.status != "verified" || locked.closed || !locked.reply_verified {
        return Err(not_ready("only a verified, open request can be exported"));
    }
    let scope =
        scope_of(&locked.rights).ok_or_else(|| not_ready("the request does not ask for a copy"))?;
    if locked.erasure_executed {
        return Err(not_ready(
            "the erasure already ran; the copy is prepared before it",
        ));
    }
    let live: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM privacy_exports WHERE request_id = $1
                        AND deleted_at IS NULL AND revoked_at IS NULL AND expires_at > statement_timestamp()
                        AND (ready_at IS NOT NULL OR created_at > statement_timestamp() - interval '5 minutes'))",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    if live {
        return Err(GelyanError::Conflict {
            code: "privacy_export_exists".to_owned(),
            message: "a copy is already available for download".to_owned(),
        });
    }
    let mut data: Value = sqlx::query_scalar("SELECT privacy_subject_data($1, $2)")
        .bind(id)
        .bind(handler.admin_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    data["messages"] = sqlx::query_scalar("SELECT privacy_subject_messages($1, $2)")
        .bind(id)
        .bind(handler.admin_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    data["account_activity"] =
        sqlx::query_scalar("SELECT privacy_subject_account_activity($1, $2)")
            .bind(id)
            .bind(handler.admin_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    data["receipt_handoffs"] = sqlx::query_scalar("SELECT privacy_subject_handoffs($1, $2)")
        .bind(id)
        .bind(handler.admin_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    data["contact_messages"] =
        sqlx::query_scalar("SELECT privacy_subject_contact_messages($1, $2)")
            .bind(id)
            .bind(handler.admin_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    data["shipment_labels"] = sqlx::query_scalar("SELECT privacy_subject_shipment_labels($1, $2)")
        .bind(id)
        .bind(handler.admin_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    // 2.6 (P1.4i): announced cart reductions shown on each line of an included order.
    let reductions: Value = sqlx::query_scalar("SELECT privacy_subject_cart_reductions($1, $2)")
        .bind(id)
        .bind(handler.admin_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    attach_cart_reductions(&mut data, &reductions);
    let (received_at, now, name, contact, legal_name, transfers, store_id, channel_id): (
        OffsetDateTime,
        OffsetDateTime,
        String,
        String,
        String,
        Option<String>,
        Uuid,
        Uuid,
    ) = sqlx::query_as(
        "SELECT p.received_at, statement_timestamp(), s.name, le.contact_email, le.legal_name,
                    le.privacy_transfers, p.store_id, s.channel_id
             FROM privacy_requests p JOIN stores s ON s.id = p.store_id
             JOIN legal_entities le ON le.id = p.legal_entity_id WHERE p.id = $1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    let contact_retention = contact_retention_tx(&mut tx, store_id, channel_id).await?;
    let controller = json!({ "name": name, "legal_name": legal_name, "contact_email": contact });
    let doc = build_document(
        scope,
        id,
        &locked.rights,
        received_at,
        now,
        &Controller {
            identity: &controller,
            transfers: transfers.as_deref(),
            contact_retention: Some(contact_retention),
        },
        &data,
    );
    let bytes = serde_json::to_vec_pretty(&doc).map_err(|_| GelyanError::Internal {
        message: "privacy export could not be serialised".to_owned(),
    })?;
    let sha256 = hex::encode(Sha256::digest(&bytes));
    let object = Uuid::now_v7();
    let key = format!("{PRIVACY_STORAGE_PREFIX}/exports/{object}.json");
    let size = i64::try_from(bytes.len()).unwrap_or(i64::MAX);
    sqlx::query(
        "INSERT INTO privacy_exports (id, request_id, scope, format_version, storage_key, sha256,
             byte_size, created_by, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, transaction_timestamp() + interval '24 hours')",
    )
    .bind(object)
    .bind(id)
    .bind(scope)
    .bind(FORMAT_VERSION)
    .bind(&key)
    .bind(&sha256)
    .bind(size)
    .bind(handler.admin_id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;

    let lock = export_storage_lock(object);
    let mut guard = lock
        .acquire(pool.acquire().await.map_err(db_error)?)
        .await
        .map_err(db_error)?;
    let recorded = async {
        let staging: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM privacy_exports WHERE id = $1 AND ready_at IS NULL
                 AND deleted_at IS NULL AND revoked_at IS NULL AND expires_at > clock_timestamp())",
        )
        .bind(object)
        .fetch_one(guard.as_mut())
        .await
        .map_err(db_error)?;
        if !staging {
            return Err(not_ready("the request changed while the copy was prepared"));
        }
        storage
            .put(&key, bytes, "application/json")
            .await
            .map_err(|_| GelyanError::ServiceUnavailable {
                message: "private export storage is unavailable".to_owned(),
            })?;
        record_export(guard.as_mut(), handler, id, revision, object).await
    }
    .await;
    if recorded.is_err() {
        // The durable staging row also lets the worker recover after a crash here.
        let _ = sqlx::query(
            "UPDATE privacy_exports SET revoked_at = clock_timestamp()
             WHERE id = $1 AND revoked_at IS NULL AND ready_at IS NULL",
        )
        .bind(object)
        .execute(guard.as_mut())
        .await;
    }
    guard.release_now().await.map_err(db_error)?;
    recorded
}

pub(crate) fn export_storage_lock(id: Uuid) -> PgAdvisoryLock {
    PgAdvisoryLock::new(format!("gelyan:privacy-export:{id}"))
}

async fn record_export(
    conn: &mut PgConnection,
    handler: Handler,
    id: Uuid,
    revision: i32,
    export_id: Uuid,
) -> Result<Uuid, GelyanError> {
    let mut tx = conn.begin().await.map_err(db_error)?;
    let locked = lock_request(&mut tx, handler, id, Some(revision)).await?;
    if locked.status != "verified"
        || locked.closed
        || locked.erasure_executed
        || !locked.reply_verified
    {
        return Err(not_ready("the request changed while the copy was prepared"));
    }
    let ready = sqlx::query(
        "UPDATE privacy_exports SET ready_at = clock_timestamp()
         WHERE id = $1 AND request_id = $2 AND ready_at IS NULL AND deleted_at IS NULL
           AND revoked_at IS NULL AND expires_at > clock_timestamp()",
    )
    .bind(export_id)
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?
    .rows_affected();
    if ready != 1 {
        return Err(not_ready("the copy is no longer available"));
    }
    let message_id: Uuid = sqlx::query_scalar(
        "INSERT INTO privacy_messages (request_id, kind, export_id) VALUES ($1, 'export_ready', $2)
         RETURNING id",
    )
    .bind(id)
    .bind(export_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    let mail_scope = scope_of_store(&mut *tx, locked.store_id).await?;
    let reply = locked.reply_email.ok_or_else(|| GelyanError::NotFound {
        resource: "privacy request".to_owned(),
    })?;
    enqueue_privacy_mail_tx(
        &mut tx,
        EmailTemplateId::PrivacyExportReady,
        &mail_scope,
        &reply,
        json!({ "privacy_request_id": id, "privacy_message_id": message_id, "export_id": export_id }),
        export_id,
    )
    .await?;
    sqlx::query("UPDATE privacy_requests SET revision = revision + 1 WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    audit_tx(
        &mut tx,
        Some(id),
        handler.admin_id,
        "export_prepared",
        Some(("export", export_id)),
        None,
    )
    .await?;
    tx.commit().await.map_err(db_error)?;
    Ok(export_id)
}

/// A downloadable export (served with `Cache-Control: no-store`).
#[derive(Debug)]
pub struct ExportFile {
    pub filename: String,
    pub bytes: Vec<u8>,
}

/// Serve an export to the holder of its capability link. Eligibility is checked again under
/// lock after the bytes were read and verified, so an expiry or deletion racing the download
/// wins.
pub async fn download_export(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    key: &CapabilityKey,
    token: &str,
) -> Result<ExportFile, GelyanError> {
    let export_id = key
        .open(CapabilityPurpose::Download, token)
        .ok_or_else(link_unavailable)?;
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT x.storage_key, x.sha256 FROM privacy_exports x
         JOIN privacy_requests p ON p.id = x.request_id
         WHERE x.id = $1 AND x.ready_at IS NOT NULL AND x.revoked_at IS NULL
           AND x.deleted_at IS NULL AND x.expires_at > clock_timestamp()
           AND p.disposed_at IS NULL",
    )
    .bind(export_id)
    .fetch_optional(pool)
    .await
    .map_err(db_error)?;
    let (storage_key, digest) = row.ok_or_else(link_unavailable)?;
    let bytes = storage
        .get(&storage_key)
        .await
        .map_err(|_| link_unavailable())?
        .ok_or_else(link_unavailable)?;
    if hex::encode(Sha256::digest(&bytes)) != digest {
        tracing::error!("privacy export integrity check failed");
        return Err(link_unavailable());
    }
    let mut tx = pool.begin().await.map_err(db_error)?;
    let request_id: Option<Uuid> = sqlx::query_scalar(
        "UPDATE privacy_exports SET download_count = download_count + 1,
                first_downloaded_at = COALESCE(first_downloaded_at, statement_timestamp())
         WHERE id = $1 AND ready_at IS NOT NULL AND revoked_at IS NULL
           AND deleted_at IS NULL AND expires_at > clock_timestamp()
         RETURNING request_id",
    )
    .bind(export_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let request_id = request_id.ok_or_else(link_unavailable)?;
    sqlx::query(
        "INSERT INTO privacy_audit_events (request_id, action, target_type, target_id)
         VALUES ($1, 'export_downloaded', 'export', $2)",
    )
    .bind(request_id)
    .bind(export_id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(ExportFile {
        filename: format!(
            "donnees-personnelles-{}.json",
            &request_id.simple().to_string()[..12]
        ),
        bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        json!({
            "accounts": [{ "email": "lea@example.invalid", "first_name": "Léa", "last_name": "Martin",
                           "phone": null, "company_name": null, "siren": null, "vat_number": null,
                           "created_at": "2026-01-01T00:00:00Z", "addresses": [] }],
            "orders": [{ "order_number": "K-1", "placed_at": "2026-01-02T00:00:00Z", "archived": true,
                         "retained_until": "2037-01-01T00:00:00Z", "contact": {}, "billing_address": {},
                         "shipping_address": null, "pickup_point": null, "grand_total": "10.00",
                         "items": [{ "sku": "A", "name": "Pull", "qty_ordered": "1", "unit_price_incl_tax": "10.00",
                                     "row_total_incl_tax": "10.00", "selected_options": {} }],
                         "payments": [], "shipments": [], "invoices": [], "credit_memos": [] }],
            "withdrawals": []
        })
    }

    #[test]
    fn access_and_portability_are_distinct_sections() {
        let now = OffsetDateTime::UNIX_EPOCH;
        let rights = vec!["access".to_owned()];
        let access = build_document(
            "access",
            Uuid::nil(),
            &rights,
            now,
            now,
            &Controller {
                identity: &json!({"name": "Kopang"}),
                transfers: Some("Support technique au Canada, décision d'adéquation."),
                contact_retention: None,
            },
            &sample(),
        );
        assert_eq!(
            access["context"]["transfers"],
            "Support technique au Canada, décision d'adéquation."
        );
        // Without a statement of the merchant, none is invented.
        let unstated = article_15_context("Kopang", Some("  "));
        assert!(
            unstated["transfers"]
                .as_str()
                .unwrap()
                .contains("pas publié")
        );
        assert!(access.get("portability").is_none());
        assert_eq!(access["access"]["orders"][0]["archived"], json!(true));

        let port = build_document(
            "portability",
            Uuid::nil(),
            &rights,
            now,
            now,
            &Controller {
                identity: &json!({"name": "Kopang"}),
                transfers: Some("Support technique au Canada, décision d'adéquation."),
                contact_retention: None,
            },
            &sample(),
        );
        assert!(port.get("access").is_none() && port.get("context").is_none());
        let order = &port["portability"]["orders"][0];
        assert!(
            order.get("grand_total").is_none(),
            "derived totals are not portable"
        );
        assert!(order.get("retained_until").is_none());
        assert!(order["items"][0].get("unit_price_incl_tax").is_none());
        assert_eq!(port["format_version"], json!(FORMAT_VERSION));
    }

    #[test]
    fn exports_never_carry_credentials() {
        let now = OffsetDateTime::UNIX_EPOCH;
        let doc = build_document(
            "access_and_portability",
            Uuid::nil(),
            &[],
            now,
            now,
            &Controller {
                identity: &json!({"name": "K"}),
                transfers: None,
                contact_retention: None,
            },
            &sample(),
        );
        let text = doc.to_string();
        for forbidden in ["password", "token", "secret", "provider_reference"] {
            assert!(!text.contains(forbidden), "{forbidden} leaked");
        }
    }

    #[test]
    fn access_context_states_the_contact_retention_duration() {
        let context = article_15_context_with_retention("Kopang", None, Some((30, 60)));
        let retention = context["retention"].to_string();
        assert!(retention.contains("30 jours"), "{retention}");
        assert!(retention.contains("60 jours"), "{retention}");
        assert!(retention.contains("Étiquettes transporteur"), "{retention}");
        assert!(retention.contains("90 jours"), "{retention}");
        assert!(retention.contains("effacement"), "{retention}");
    }

    #[test]
    fn cart_reductions_land_on_their_items_without_internal_ids() {
        let mut data = json!({"orders": [
            {"order_number": "CMD-1", "items": [{"sku": "A"}, {"sku": "B"}]},
            {"order_number": "CMD-2", "items": [{"sku": "C"}]}
        ]});
        let reductions = json!({"CMD-1": [[], [{
            "label": "NOEL20", "currency": "EUR", "reference_unit_price": "80.00",
            "discounted_quantity": "1.0000", "discount_amount": "16.00",
            "resulting_line_amount": "64.00"
        }]]});
        attach_cart_reductions(&mut data, &reductions);
        assert_eq!(data["orders"][0]["items"][0]["cart_reductions"], json!([]));
        assert_eq!(
            data["orders"][0]["items"][1]["cart_reductions"][0]["reference_unit_price"],
            "80.00"
        );
        assert_eq!(data["orders"][1]["items"][0]["cart_reductions"], json!([]));
        let text = data.to_string();
        assert!(
            !text.contains("launch_id") && !text.contains("item_id") && !text.contains("rule_id")
        );
    }
}

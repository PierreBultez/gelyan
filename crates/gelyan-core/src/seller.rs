//! Seller information (`legal_entities`, migration 26) shown by the generated legal blocks.
//!
//! P1.3d validated the seller at live start-up. P1.4g moves the same rules into one place: the
//! Admin save validates the syntax of every provided field, the dashboard lists the fields a
//! generated block still needs (outside demo mode), and the live guard refuses an incomplete
//! seller before checkout opens.

use std::collections::BTreeMap;

use gelyan_types::GelyanError;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// One field a generated legal block needs but that is missing or invalid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SellerGap {
    pub field: String,
    /// French label shown on the Admin dashboard.
    pub label: String,
}

impl SellerGap {
    fn new(field: &str, label: &str) -> Self {
        Self {
            field: field.to_owned(),
            label: label.to_owned(),
        }
    }
}

/// Editable seller information used by the generated blocks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SellerInfo {
    pub legal_entity_id: Uuid,
    pub legal_name: String,
    pub legal_form: Option<String>,
    pub share_capital_display: Option<String>,
    pub siren: Option<String>,
    pub siret: Option<String>,
    pub vat_number: Option<String>,
    pub registration: Option<String>,
    pub public_phone: Option<String>,
    pub publication_director: Option<String>,
    pub hosting_provider: Option<String>,
    pub hosting_address: Option<String>,
    pub hosting_phone: Option<String>,
    pub dpo_contact: Option<String>,
    pub privacy_recipients: Option<String>,
    pub privacy_transfers: Option<String>,
    pub contact_email: String,
    pub street_line1: Option<String>,
    pub street_line2: Option<String>,
    pub postcode: Option<String>,
    pub city: Option<String>,
    pub country_code: Option<String>,
    pub is_vat_exempt: bool,
    pub vat_exemption_mention: Option<String>,
}

/// Fields submitted by the Admin legal information screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSellerInfoInput {
    pub legal_name: String,
    pub legal_form: Option<String>,
    pub share_capital_display: Option<String>,
    pub siren: Option<String>,
    pub siret: Option<String>,
    pub vat_number: Option<String>,
    pub registration: Option<String>,
    pub public_phone: Option<String>,
    pub publication_director: Option<String>,
    pub hosting_provider: Option<String>,
    pub hosting_address: Option<String>,
    pub hosting_phone: Option<String>,
    pub dpo_contact: Option<String>,
    pub privacy_recipients: Option<String>,
    pub privacy_transfers: Option<String>,
    pub contact_email: String,
    pub street_line1: Option<String>,
    pub street_line2: Option<String>,
    pub postcode: Option<String>,
    pub city: Option<String>,
    pub country_code: Option<String>,
}

/// Result of one update: the stored row and the names of the fields that actually changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SellerInfoUpdate {
    pub info: SellerInfo,
    pub changed_fields: Vec<String>,
}

fn clean(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

fn clean_owned(value: &Option<String>) -> Option<String> {
    clean(value.as_deref())
}

fn is_siren(raw: &str) -> bool {
    raw.len() == 9 && raw.bytes().all(|b| b.is_ascii_digit())
}

fn is_siret(raw: &str, siren: Option<&str>) -> bool {
    raw.len() == 14
        && raw.bytes().all(|b| b.is_ascii_digit())
        && siren.is_none_or(|s| raw.starts_with(s))
}

fn is_placeholder_legal_name(name: &str) -> bool {
    matches!(
        name.trim().to_lowercase().as_str(),
        "" | "default legal entity" | "kopang — démonstration"
    )
}

fn invalid_email_domain(email: &str) -> bool {
    let lower = email.trim().to_ascii_lowercase();
    [
        ".invalid",
        ".example",
        ".test",
        ".localhost",
        ".local",
        "@example.org",
        "@example.com",
        "@example.net",
    ]
    .iter()
    .any(|suffix| lower.ends_with(suffix))
}

/// Whether an email may be the public seller contact of a live shop.
#[must_use]
pub fn is_live_seller_email(email: &str) -> bool {
    crate::mail::settings::is_valid_email(email) && !invalid_email_domain(email)
}

/// The complete P1.3d completeness rules, evaluated field by field so the dashboard can say
/// which fields are missing. `country_known` is checked by the caller's query.
fn gaps_from_info(info: &SellerInfo, country_known: bool) -> Vec<SellerGap> {
    let mut gaps = Vec::new();
    if is_placeholder_legal_name(&info.legal_name) {
        gaps.push(SellerGap::new("legal_name", "Raison sociale"));
    }
    let siren = info
        .siren
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if !siren.is_some_and(|s| is_siren(s) && s != "000000000") {
        gaps.push(SellerGap::new("siren", "SIREN"));
    }
    if let Some(siret) = info
        .siret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !is_siret(siret, siren)
    {
        gaps.push(SellerGap::new("siret", "SIRET"));
    }
    if !info.is_vat_exempt
        && info
            .vat_number
            .as_deref()
            .is_none_or(|v| v.trim().is_empty())
    {
        gaps.push(SellerGap::new(
            "vat_number",
            "Numéro de TVA intracommunautaire",
        ));
    }
    if info
        .legal_form
        .as_deref()
        .is_none_or(|v| v.trim().is_empty())
    {
        gaps.push(SellerGap::new("legal_form", "Forme juridique"));
    } else if !matches!(
        info.legal_form.as_deref().map(str::trim),
        Some("EI" | "Entrepreneur individuel")
    ) && info
        .share_capital_display
        .as_deref()
        .is_none_or(|v| v.trim().is_empty())
    {
        gaps.push(SellerGap::new("share_capital_display", "Capital social"));
    }
    if info
        .country_code
        .as_deref()
        .is_none_or(|v| v.trim().is_empty())
        || !country_known
    {
        gaps.push(SellerGap::new("country_code", "Pays du siège social"));
    }
    let required = [
        ("street_line1", "Adresse du siège", &info.street_line1),
        ("postcode", "Code postal", &info.postcode),
        ("city", "Ville", &info.city),
        ("registration", "Immatriculation", &info.registration),
        ("public_phone", "Téléphone public", &info.public_phone),
        (
            "publication_director",
            "Directeur de la publication",
            &info.publication_director,
        ),
        (
            "hosting_provider",
            "Nom de l’hébergeur",
            &info.hosting_provider,
        ),
        (
            "hosting_address",
            "Adresse de l’hébergeur",
            &info.hosting_address,
        ),
        (
            "hosting_phone",
            "Téléphone de l’hébergeur",
            &info.hosting_phone,
        ),
        (
            "privacy_recipients",
            "Destinataires des données",
            &info.privacy_recipients,
        ),
        (
            "privacy_transfers",
            "Transferts de données",
            &info.privacy_transfers,
        ),
    ];
    for (field, label, value) in required {
        if value.as_deref().is_none_or(|v| v.trim().is_empty()) {
            gaps.push(SellerGap::new(field, label));
        }
    }
    if !is_live_seller_email(&info.contact_email) {
        gaps.push(SellerGap::new("contact_email", "Adresse e-mail de contact"));
    }
    gaps
}

fn row_to_info(row: &sqlx::postgres::PgRow) -> Result<SellerInfo, GelyanError> {
    let get_text = |name: &str| -> Result<Option<String>, GelyanError> {
        let value: Option<String> = row.try_get(name).map_err(db_err)?;
        Ok(clean(value.as_deref()))
    };
    let address: serde_json::Value = row.try_get("legal_address").map_err(db_err)?;
    let address_text = |key: &str| -> Option<String> {
        address
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .filter(|v| !v.trim().is_empty())
    };
    Ok(SellerInfo {
        legal_entity_id: row.try_get("id").map_err(db_err)?,
        legal_name: row
            .try_get::<String, _>("legal_name")
            .map_err(db_err)?
            .trim()
            .to_owned(),
        legal_form: get_text("legal_form")?,
        share_capital_display: get_text("share_capital_display")?,
        siren: get_text("siren")?,
        siret: get_text("siret")?,
        vat_number: get_text("vat_number")?,
        registration: get_text("registration")?,
        public_phone: get_text("public_phone")?,
        publication_director: get_text("publication_director")?,
        hosting_provider: get_text("hosting_provider")?,
        hosting_address: get_text("hosting_address")?,
        hosting_phone: get_text("hosting_phone")?,
        dpo_contact: get_text("dpo_contact")?,
        privacy_recipients: get_text("privacy_recipients")?,
        privacy_transfers: get_text("privacy_transfers")?,
        contact_email: row
            .try_get::<String, _>("contact_email")
            .map_err(db_err)?
            .trim()
            .to_owned(),
        street_line1: address_text("street_line1"),
        street_line2: address_text("street_line2"),
        postcode: address_text("postcode"),
        city: address_text("city"),
        country_code: address_text("country_code"),
        is_vat_exempt: row.try_get("is_vat_exempt").map_err(db_err)?,
        vat_exemption_mention: get_text("vat_exemption_mention")?,
    })
}

const SELLER_COLUMNS: &str = "id, legal_name, legal_form, share_capital_display, siren, siret, \
    vat_number, registration, public_phone, publication_director, hosting_provider, \
    hosting_address, hosting_phone, dpo_contact, privacy_recipients, privacy_transfers, \
    contact_email, legal_address, is_vat_exempt, vat_exemption_mention";

/// Seller information of the legal entity that owns `store_id`.
pub async fn load_seller_info_for_store(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<SellerInfo, GelyanError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {SELLER_COLUMNS} FROM legal_entities
         WHERE id = (SELECT c.legal_entity_id FROM stores s JOIN channels c ON c.id = s.channel_id
                     WHERE s.id = $1)"
    )))
    .bind(store_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("legal entity of store '{store_id}'"),
    })?;
    row_to_info(&row)
}

/// Admin view of the seller information: the live draft when one exists, otherwise the public
/// legal entity row. Public pages always keep using [`load_seller_info`] so an incomplete live
/// draft is never exposed.
pub async fn load_admin_seller_info_for_store(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<SellerInfo, GelyanError> {
    let entity_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT c.legal_entity_id FROM stores s JOIN channels c ON c.id = s.channel_id
         WHERE s.id = $1",
    )
    .bind(store_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    let entity_id = entity_id.ok_or_else(|| GelyanError::NotFound {
        resource: format!("legal entity of store '{store_id}'"),
    })?;
    load_admin_seller_info(pool, entity_id).await
}

/// Admin view of one legal entity: draft if present, public row otherwise.
pub async fn load_admin_seller_info(
    pool: &PgPool,
    legal_entity_id: Uuid,
) -> Result<SellerInfo, GelyanError> {
    let public = load_seller_info(pool, legal_entity_id).await?;
    let draft: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT data FROM seller_info_drafts WHERE legal_entity_id = $1")
            .bind(legal_entity_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
    let Some(draft) = draft else {
        return Ok(public);
    };
    let mut info: SellerInfo =
        serde_json::from_value(draft).map_err(|err| GelyanError::Internal {
            message: format!("invalid seller draft: {err}"),
        })?;
    info.legal_entity_id = legal_entity_id;
    info.is_vat_exempt = public.is_vat_exempt;
    info.vat_exemption_mention = public.vat_exemption_mention;
    Ok(info)
}

/// Load one legal entity.
pub async fn load_seller_info(
    pool: &PgPool,
    legal_entity_id: Uuid,
) -> Result<SellerInfo, GelyanError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {SELLER_COLUMNS} FROM legal_entities WHERE id = $1"
    )))
    .bind(legal_entity_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("legal entity '{legal_entity_id}'"),
    })?;
    row_to_info(&row)
}

/// Fields a generated block still needs, empty when the seller is complete. Outside demo mode
/// the Admin dashboard lists these; the live start-up guard refuses an incomplete seller.
pub async fn seller_gaps(
    pool: &PgPool,
    legal_entity_id: Uuid,
) -> Result<Vec<SellerGap>, GelyanError> {
    let info = load_seller_info(pool, legal_entity_id).await?;
    let country_known = match info.country_code.as_deref() {
        Some(code) => sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM countries WHERE code = upper($1))",
        )
        .bind(code)
        .fetch_one(pool)
        .await
        .map_err(db_err)?,
        None => false,
    };
    Ok(gaps_from_info(&info, country_known))
}

/// Missing fields shown to the Admin. A live incomplete draft is reported here while the public
/// legal blocks continue to use the last complete seller row.
pub async fn seller_gaps_admin(
    pool: &PgPool,
    legal_entity_id: Uuid,
) -> Result<Vec<SellerGap>, GelyanError> {
    let info = load_admin_seller_info(pool, legal_entity_id).await?;
    let country_known = match info.country_code.as_deref() {
        Some(code) => sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM countries WHERE code = upper($1))",
        )
        .bind(code)
        .fetch_one(pool)
        .await
        .map_err(db_err)?,
        None => false,
    };
    Ok(gaps_from_info(&info, country_known))
}

/// Active legal entities holding at least one active store.
pub async fn active_legal_entity_ids(pool: &PgPool) -> Result<Vec<Uuid>, GelyanError> {
    let rows: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT c.legal_entity_id FROM channels c
         JOIN stores s ON s.channel_id = c.id
         WHERE c.is_active AND s.is_active
         ORDER BY c.legal_entity_id",
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    Ok(rows)
}

fn validation_error(field: &str, message: &str) -> GelyanError {
    let mut fields = BTreeMap::new();
    fields.insert(field.to_owned(), vec![message.to_owned()]);
    GelyanError::Validation {
        code: "invalid_seller_info".to_owned(),
        message: "seller information is invalid".to_owned(),
        fields,
    }
}

async fn validate_syntax(pool: &PgPool, input: &UpdateSellerInfoInput) -> Result<(), GelyanError> {
    let legal_name = input.legal_name.trim();
    if legal_name.is_empty() || legal_name.chars().count() > 200 {
        return Err(validation_error(
            "legal_name",
            "la raison sociale est obligatoire (200 caractères maximum)",
        ));
    }
    if !crate::mail::settings::is_valid_email(&input.contact_email) {
        return Err(validation_error(
            "contact_email",
            "l’adresse e-mail de contact est invalide",
        ));
    }
    if let Some(siren) = clean_owned(&input.siren)
        && !is_siren(&siren)
    {
        return Err(validation_error(
            "siren",
            "le SIREN comporte exactement 9 chiffres",
        ));
    }
    if let Some(siret) = clean_owned(&input.siret) {
        let siren = clean_owned(&input.siren);
        if !is_siret(&siret, siren.as_deref()) {
            return Err(validation_error(
                "siret",
                "le SIRET comporte 14 chiffres et commence par le SIREN",
            ));
        }
    }
    if let Some(code) = clean_owned(&input.country_code) {
        let known: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM countries WHERE code = upper($1))")
                .bind(&code)
                .fetch_one(pool)
                .await
                .map_err(db_err)?;
        if !known {
            return Err(validation_error(
                "country_code",
                "le pays du siège social est inconnu",
            ));
        }
    }
    for (field, value) in [
        ("legal_form", &input.legal_form),
        ("share_capital_display", &input.share_capital_display),
        ("registration", &input.registration),
        ("public_phone", &input.public_phone),
        ("publication_director", &input.publication_director),
        ("hosting_provider", &input.hosting_provider),
        ("hosting_address", &input.hosting_address),
        ("hosting_phone", &input.hosting_phone),
        ("dpo_contact", &input.dpo_contact),
        ("privacy_recipients", &input.privacy_recipients),
        ("privacy_transfers", &input.privacy_transfers),
        ("street_line1", &input.street_line1),
        ("street_line2", &input.street_line2),
        ("postcode", &input.postcode),
        ("city", &input.city),
        ("vat_number", &input.vat_number),
    ] {
        if value
            .as_deref()
            .is_some_and(|v| v.trim().chars().count() > 2000)
        {
            return Err(validation_error(
                field,
                "valeur trop longue (2000 caractères)",
            ));
        }
    }
    Ok(())
}

/// Update the seller fields, validate the provided values, and return the changed field names.
///
/// In live mode an incomplete form is stored as a draft and the public legal blocks keep the
/// last complete row. In pre-production and demo mode the incomplete form is applied directly so
/// the operator can exercise the C3 warning. Every write is serialised on the legal entity row
/// and the audit diff is computed against the draft/public state that was actually locked.
pub async fn update_seller_info(
    pool: &PgPool,
    legal_entity_id: Uuid,
    input: &UpdateSellerInfoInput,
    actor: Option<Uuid>,
    allow_incomplete: bool,
) -> Result<SellerInfoUpdate, GelyanError> {
    validate_syntax(pool, input).await?;
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_all_tx(&mut tx).await?;
    let public_row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {SELLER_COLUMNS} FROM legal_entities WHERE id = $1 FOR UPDATE"
    )))
    .bind(legal_entity_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("legal entity '{legal_entity_id}'"),
    })?;
    let public = row_to_info(&public_row)?;
    let draft: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT data FROM seller_info_drafts
         WHERE legal_entity_id = $1 FOR UPDATE",
    )
    .bind(legal_entity_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;
    let before = match draft {
        Some(draft) => {
            serde_json::from_value::<SellerInfo>(draft).map_err(|err| GelyanError::Internal {
                message: format!("invalid seller draft: {err}"),
            })?
        }
        None => public.clone(),
    };
    let after = SellerInfo {
        legal_entity_id,
        legal_name: input.legal_name.trim().to_owned(),
        legal_form: clean_owned(&input.legal_form),
        share_capital_display: clean_owned(&input.share_capital_display),
        siren: clean_owned(&input.siren),
        siret: clean_owned(&input.siret),
        vat_number: clean_owned(&input.vat_number),
        registration: clean_owned(&input.registration),
        public_phone: clean_owned(&input.public_phone),
        publication_director: clean_owned(&input.publication_director),
        hosting_provider: clean_owned(&input.hosting_provider),
        hosting_address: clean_owned(&input.hosting_address),
        hosting_phone: clean_owned(&input.hosting_phone),
        dpo_contact: clean_owned(&input.dpo_contact),
        privacy_recipients: clean_owned(&input.privacy_recipients),
        privacy_transfers: clean_owned(&input.privacy_transfers),
        contact_email: input.contact_email.trim().to_owned(),
        street_line1: clean_owned(&input.street_line1),
        street_line2: clean_owned(&input.street_line2),
        postcode: clean_owned(&input.postcode),
        city: clean_owned(&input.city),
        country_code: clean_owned(&input.country_code).map(|c| c.to_ascii_uppercase()),
        is_vat_exempt: public.is_vat_exempt,
        vat_exemption_mention: public.vat_exemption_mention.clone(),
    };
    let changed_fields = changed_fields(&before, &after);
    let country_known = match after.country_code.as_deref() {
        Some(code) => sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM countries WHERE code = upper($1))",
        )
        .bind(code)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?,
        None => false,
    };
    let apply_public = allow_incomplete || gaps_from_info(&after, country_known).is_empty();
    if apply_public {
        let address = serde_json::json!({
            "street_line1": after.street_line1,
            "street_line2": after.street_line2,
            "postcode": after.postcode,
            "city": after.city,
            "country_code": after.country_code,
        });
        sqlx::query(
        "UPDATE legal_entities SET legal_name = $2, legal_form = $3, share_capital_display = $4,
            siren = $5, siret = $6, vat_number = $7, registration = $8, public_phone = $9,
            publication_director = $10, hosting_provider = $11, hosting_address = $12,
            hosting_phone = $13, dpo_contact = $14, privacy_recipients = $15,
            privacy_transfers = $16, contact_email = $17,
            legal_address = (legal_address - 'street_line1' - 'street_line2' - 'postcode' - 'city' - 'country_code') || $18::jsonb,
            updated_at = now()
         WHERE id = $1",
    )
    .bind(legal_entity_id)
    .bind(&after.legal_name)
    .bind(&after.legal_form)
    .bind(&after.share_capital_display)
    .bind(&after.siren)
    .bind(&after.siret)
    .bind(&after.vat_number)
    .bind(&after.registration)
    .bind(&after.public_phone)
    .bind(&after.publication_director)
    .bind(&after.hosting_provider)
    .bind(&after.hosting_address)
    .bind(&after.hosting_phone)
    .bind(&after.dpo_contact)
    .bind(&after.privacy_recipients)
    .bind(&after.privacy_transfers)
    .bind(&after.contact_email)
    .bind(address)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
        sqlx::query("DELETE FROM seller_info_drafts WHERE legal_entity_id = $1")
            .bind(legal_entity_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
    } else {
        let data = serde_json::to_value(&after).map_err(|err| GelyanError::Internal {
            message: format!("seller draft serialisation failed: {err}"),
        })?;
        sqlx::query(
            "INSERT INTO seller_info_drafts (
                 legal_entity_id, data, updated_by_admin_id, updated_at
             ) VALUES ($1, $2, $3, now())
             ON CONFLICT (legal_entity_id) DO UPDATE
             SET data = EXCLUDED.data,
                 updated_by_admin_id = EXCLUDED.updated_by_admin_id,
                 updated_at = now()",
        )
        .bind(legal_entity_id)
        .bind(data)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }
    tx.commit().await.map_err(db_err)?;
    Ok(SellerInfoUpdate {
        info: after,
        changed_fields,
    })
}

fn changed_fields(before: &SellerInfo, after: &SellerInfo) -> Vec<String> {
    let mut changed = Vec::new();
    macro_rules! check {
        ($field:ident) => {
            if before.$field != after.$field {
                changed.push(stringify!($field).to_owned());
            }
        };
    }
    check!(legal_name);
    check!(legal_form);
    check!(share_capital_display);
    check!(siren);
    check!(siret);
    check!(vat_number);
    check!(registration);
    check!(public_phone);
    check!(publication_director);
    check!(hosting_provider);
    check!(hosting_address);
    check!(hosting_phone);
    check!(dpo_contact);
    check!(privacy_recipients);
    check!(privacy_transfers);
    check!(contact_email);
    check!(street_line1);
    check!(street_line2);
    check!(postcode);
    check!(city);
    check!(country_code);
    changed
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "seller database error");
    GelyanError::Internal {
        message: "seller database error".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complete_info() -> SellerInfo {
        SellerInfo {
            legal_entity_id: Uuid::nil(),
            legal_name: "Atelier Nord SAS".to_owned(),
            legal_form: Some("SAS".to_owned()),
            share_capital_display: Some("10 000 €".to_owned()),
            siren: Some("123456789".to_owned()),
            siret: Some("12345678900011".to_owned()),
            vat_number: Some("FR12123456789".to_owned()),
            registration: Some("RCS Paris 123 456 789".to_owned()),
            public_phone: Some("01 02 03 04 05".to_owned()),
            publication_director: Some("Léa Martin".to_owned()),
            hosting_provider: Some("Hébergeur".to_owned()),
            hosting_address: Some("1 rue Exemple, Paris".to_owned()),
            hosting_phone: Some("01 02 03 04 06".to_owned()),
            dpo_contact: None,
            privacy_recipients: Some("Prestataires de paiement et de livraison".to_owned()),
            privacy_transfers: Some("Aucun transfert hors EEE".to_owned()),
            contact_email: "contact@atelier-nord.fr".to_owned(),
            street_line1: Some("1 rue Exemple".to_owned()),
            street_line2: None,
            postcode: Some("75001".to_owned()),
            city: Some("Paris".to_owned()),
            country_code: Some("FR".to_owned()),
            is_vat_exempt: false,
            vat_exemption_mention: None,
        }
    }

    #[test]
    fn complete_seller_has_no_gaps() {
        assert!(gaps_from_info(&complete_info(), true).is_empty());
    }

    #[test]
    fn clearing_the_publication_director_reports_it() {
        let mut info = complete_info();
        info.publication_director = None;
        let gaps = gaps_from_info(&info, true);
        assert!(gaps.iter().any(|g| g.field == "publication_director"));
    }

    #[test]
    fn invalid_identifiers_are_reported() {
        let mut info = complete_info();
        info.siren = Some("000000000".to_owned());
        info.siret = Some("123".to_owned());
        info.contact_email = "contact@example.invalid".to_owned();
        let fields: Vec<String> = gaps_from_info(&info, true)
            .into_iter()
            .map(|g| g.field)
            .collect();
        assert!(fields.contains(&"siren".to_owned()));
        assert!(fields.contains(&"siret".to_owned()));
        assert!(fields.contains(&"contact_email".to_owned()));
    }
}

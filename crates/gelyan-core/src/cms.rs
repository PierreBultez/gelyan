//! Versioned CMS pages for the legal and help content.
//!
//! System pages keep the P1.3d generated blocks (rendered by the storefront) and add the
//! merchant's own text, versioned and published here. A published version is immutable in SQL
//! and the page's `current_version_id` always points to one of its published versions.
//! Routes live in `route_aliases` (`target_type = 'cms_page'`), so a slug change automatically
//! creates the 301 redirect through the shared alias manager.

use gelyan_types::GelyanError;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, Row, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::mail::contract::{ContractDocumentKind, register_contract_document_tx};
use crate::rich_text::{rich_text_to_plain, sanitize_rich_text};
use crate::routing::{
    is_valid_slug, move_canonical_route_alias_without_redirect_tx, sync_canonical_route_alias_tx,
};
use crate::terms::{
    MediatorBlock, append_mediator_block, ensure_terms_publication_tx,
    is_reserved_demo_terms_label, set_store_terms_current_tx,
};

/// The fixed system keys of the footer pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemPageKey {
    LegalNotice,
    TermsOfSale,
    PrivacyPolicy,
    Cookies,
    DeliveryReturns,
    LegalGuarantees,
    Contact,
}

impl SystemPageKey {
    pub const ALL: [Self; 7] = [
        Self::LegalNotice,
        Self::TermsOfSale,
        Self::PrivacyPolicy,
        Self::Cookies,
        Self::DeliveryReturns,
        Self::LegalGuarantees,
        Self::Contact,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LegalNotice => "legal_notice",
            Self::TermsOfSale => "terms_of_sale",
            Self::PrivacyPolicy => "privacy_policy",
            Self::Cookies => "cookies",
            Self::DeliveryReturns => "delivery_returns",
            Self::LegalGuarantees => "legal_guarantees",
            Self::Contact => "contact",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == raw)
    }

    /// Default footer slug seeded for new stores.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::LegalNotice => "legal/mentions-legales",
            Self::TermsOfSale => "legal/cgv",
            Self::PrivacyPolicy => "legal/donnees-personnelles",
            Self::Cookies => "legal/cookies",
            Self::DeliveryReturns => "aide/livraison-retours",
            Self::LegalGuarantees => "aide/garanties-legales",
            Self::Contact => "aide/contact",
        }
    }

    /// French title shown when no merchant version has been published yet.
    #[must_use]
    pub const fn default_title_fr(self) -> &'static str {
        match self {
            Self::LegalNotice => "Mentions légales",
            Self::TermsOfSale => "Conditions générales de vente",
            Self::PrivacyPolicy => "Données personnelles",
            Self::Cookies => "Cookies",
            Self::DeliveryReturns => "Livraison et retours",
            Self::LegalGuarantees => "Garantie légale de conformité",
            Self::Contact => "Nous contacter",
        }
    }
}

/// Publication status of a CMS page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CmsPageStatus {
    Draft,
    Published,
}

impl CmsPageStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Published => "published",
        }
    }
}

/// Validate a CMS slug: one or more URL slug segments separated by `/`. Reserved storefront
/// roots (`/p/`, `/c/`, cart, checkout, account…) are refused because they belong to other
/// routes; the database keeps the path unique across every alias of the store.
#[must_use]
pub fn is_valid_cms_slug(raw: &str) -> bool {
    let slug = raw.trim();
    if slug.is_empty()
        || slug.len() > 200
        || slug.starts_with('/')
        || slug.ends_with('/')
        || slug != raw
        || slug.contains("//")
    {
        return false;
    }
    let segments: Vec<&str> = slug.split('/').collect();
    if segments.is_empty() || segments.len() > 6 {
        return false;
    }
    if !segments.iter().all(|s| is_valid_slug(s)) {
        return false;
    }
    !matches!(
        segments[0],
        "p" | "c"
            | "cart"
            | "checkout"
            | "order-confirmation"
            | "compte"
            | "suivi-commande"
            | "confidentialite"
            | "recherche"
            | "retractation"
            | "api"
            | "media"
            | "sitemaps"
            | "admin"
            | "health"
            | "trackers"
    )
}

fn invalid(field: &str, message: &str) -> GelyanError {
    let mut fields = std::collections::BTreeMap::new();
    fields.insert(field.to_owned(), vec![message.to_owned()]);
    GelyanError::Validation {
        code: "invalid_cms_content".to_owned(),
        message: "CMS content is invalid".to_owned(),
        fields,
    }
}

fn validate_title(title: &str) -> Result<String, GelyanError> {
    let title = title.trim();
    if title.is_empty() || title.chars().count() > 200 {
        return Err(invalid(
            "title",
            "le titre est obligatoire (200 caractères maximum)",
        ));
    }
    Ok(title.to_owned())
}

fn validate_meta(
    meta_title: &Option<String>,
    meta_description: &Option<String>,
) -> Result<(Option<String>, Option<String>), GelyanError> {
    let meta_title = meta_title
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    if meta_title
        .as_deref()
        .is_some_and(|v| v.chars().count() > 200)
    {
        return Err(invalid(
            "meta_title",
            "le titre de référencement est limité à 200 caractères",
        ));
    }
    let meta_description = meta_description
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    if meta_description
        .as_deref()
        .is_some_and(|v| v.chars().count() > 500)
    {
        return Err(invalid(
            "meta_description",
            "la description de référencement est limitée à 500 caractères",
        ));
    }
    Ok((meta_title, meta_description))
}

/// New merchant rich-text version of a page (or the initial version of a free page).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CmsDraftInput {
    pub title: String,
    pub body_html: String,
    pub meta_title: Option<String>,
    pub meta_description: Option<String>,
}

/// One version of a CMS page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CmsPageVersionView {
    pub id: Uuid,
    pub page_id: Uuid,
    pub version_number: i32,
    pub title: String,
    pub body_html: Option<String>,
    pub body_text: Option<String>,
    pub meta_title: Option<String>,
    pub meta_description: Option<String>,
    pub created_by_admin_id: Option<Uuid>,
    pub created_by_name: Option<String>,
    pub created_at: OffsetDateTime,
    pub published_at: Option<OffsetDateTime>,
    pub contract_document_id: Option<Uuid>,
    pub is_current: bool,
}

/// A page row with its current/latest version metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CmsPageSummary {
    pub id: Uuid,
    pub store_id: Uuid,
    pub page_key: Option<String>,
    pub is_system: bool,
    pub is_terms_page: bool,
    pub status: String,
    pub current_version_id: Option<Uuid>,
    pub noindex: bool,
    pub slug: Option<String>,
    /// Title of the current published version, else of the latest draft, else the system label.
    pub display_title: String,
    /// Version number of the current published version, else of the latest draft.
    pub display_version_number: Option<i32>,
    /// Publication time of the current published version (the latest draft has none).
    pub current_published_at: Option<OffsetDateTime>,
    pub last_modified_at: OffsetDateTime,
    pub last_author_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CmsPageDetail {
    pub summary: CmsPageSummary,
    pub versions: Vec<CmsPageVersionView>,
}

/// Public render data of a resolved CMS page (never a draft).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CmsRenderPage {
    pub id: Uuid,
    pub page_key: Option<String>,
    pub title: String,
    pub body_html: Option<String>,
    pub body_text: Option<String>,
    pub meta_title: Option<String>,
    pub meta_description: Option<String>,
    pub noindex: bool,
    pub version_number: Option<i32>,
    pub published_at: Option<OffsetDateTime>,
}

/// Terms to publish from the Admin screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishTermsInput {
    pub store_id: Uuid,
    pub version: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedTerms {
    pub version: String,
    pub contract_document_id: Uuid,
    pub page_version_id: Uuid,
    pub version_number: i32,
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "cms database error");
    GelyanError::Internal {
        message: "cms database error".to_owned(),
    }
}

fn summarize_row(row: &sqlx::postgres::PgRow) -> Result<CmsPageSummary, GelyanError> {
    let page_key: Option<String> = row.try_get("page_key").map_err(db_err)?;
    let system = page_key.as_deref().and_then(SystemPageKey::parse);
    let current_version_id: Option<Uuid> = row.try_get("current_version_id").map_err(db_err)?;
    let display_title: Option<String> = row.try_get("display_title").map_err(db_err)?;
    let display_version_number: Option<i32> =
        row.try_get("display_version_number").map_err(db_err)?;
    let current_published_at: Option<OffsetDateTime> =
        row.try_get("current_published_at").map_err(db_err)?;
    Ok(CmsPageSummary {
        id: row.try_get("id").map_err(db_err)?,
        store_id: row.try_get("store_id").map_err(db_err)?,
        is_system: page_key.is_some(),
        is_terms_page: page_key.as_deref() == Some(SystemPageKey::TermsOfSale.as_str()),
        page_key,
        status: row.try_get("status").map_err(db_err)?,
        current_version_id,
        noindex: row.try_get("noindex").map_err(db_err)?,
        slug: row.try_get("slug").map_err(db_err)?,
        display_title: display_title
            .or_else(|| system.map(|k| k.default_title_fr().to_owned()))
            .unwrap_or_else(|| "Page sans titre".to_owned()),
        display_version_number,
        current_published_at,
        last_modified_at: row.try_get("last_modified_at").map_err(db_err)?,
        last_author_name: row.try_get("last_author_name").map_err(db_err)?,
    })
}

const SUMMARY_SELECT: &str = r#"
SELECT p.id, p.store_id, p.page_key, p.status, p.current_version_id, p.noindex,
       p.updated_at AS last_modified_at,
       COALESCE(ra.path, seed_path) AS slug,
       COALESCE(cur.title, latest.title) AS display_title,
       COALESCE(cur.version_number, latest.version_number) AS display_version_number,
       cur.published_at AS current_published_at,
       a.email AS last_author_name
FROM cms_pages p
LEFT JOIN cms_page_versions cur ON cur.id = p.current_version_id
LEFT JOIN LATERAL (
    SELECT id, version_number, title, created_by_admin_id, created_at
    FROM cms_page_versions
    WHERE page_id = p.id
    ORDER BY version_number DESC
    LIMIT 1
) latest ON TRUE
LEFT JOIN admin_users a ON a.id = COALESCE(cur.created_by_admin_id, latest.created_by_admin_id)
LEFT JOIN route_aliases ra
       ON ra.store_id = p.store_id AND ra.target_type = 'cms_page'
      AND ra.target_id = p.id AND ra.http_status = 200
LEFT JOIN LATERAL (
    SELECT CASE p.page_key
        WHEN 'legal_notice' THEN 'legal/mentions-legales'
        WHEN 'terms_of_sale' THEN 'legal/cgv'
        WHEN 'privacy_policy' THEN 'legal/donnees-personnelles'
        WHEN 'cookies' THEN 'legal/cookies'
        WHEN 'delivery_returns' THEN 'aide/livraison-retours'
        WHEN 'legal_guarantees' THEN 'aide/garanties-legales'
        WHEN 'contact' THEN 'aide/contact'
    END AS seed_path
) seed ON TRUE
"#;

/// All pages of one store, system pages first in their fixed key order.
pub async fn list_cms_pages(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<Vec<CmsPageSummary>, GelyanError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "{SUMMARY_SELECT} WHERE p.store_id = $1 ORDER BY p.created_at, p.id"
    )))
    .bind(store_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let mut pages = rows
        .iter()
        .map(summarize_row)
        .collect::<Result<Vec<_>, _>>()?;
    let key_rank = |key: Option<&str>| {
        SystemPageKey::ALL
            .iter()
            .position(|k| Some(k.as_str()) == key)
            .unwrap_or(usize::MAX)
    };
    pages.sort_by_key(|p| {
        (
            key_rank(p.page_key.as_deref()),
            p.display_title.clone(),
            p.id,
        )
    });
    Ok(pages)
}

async fn summary_by_id(pool: &PgPool, page_id: Uuid) -> Result<CmsPageSummary, GelyanError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "{SUMMARY_SELECT} WHERE p.id = $1"
    )))
    .bind(page_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("CMS page '{page_id}'"),
    })?;
    summarize_row(&row)
}

fn version_row(
    row: &sqlx::postgres::PgRow,
    current_version_id: Option<Uuid>,
) -> Result<CmsPageVersionView, GelyanError> {
    let id: Uuid = row.try_get("id").map_err(db_err)?;
    let first_name: Option<String> = row.try_get("first_name").map_err(db_err)?;
    let last_name: Option<String> = row.try_get("last_name").map_err(db_err)?;
    let email: Option<String> = row.try_get("email").map_err(db_err)?;
    let name = match (first_name, last_name, email) {
        (Some(first), Some(last), _) => Some(format!("{first} {last}")),
        (_, _, Some(email)) => Some(email),
        _ => None,
    };
    Ok(CmsPageVersionView {
        id,
        page_id: row.try_get("page_id").map_err(db_err)?,
        version_number: row.try_get("version_number").map_err(db_err)?,
        title: row.try_get("title").map_err(db_err)?,
        body_html: row.try_get("body_html").map_err(db_err)?,
        body_text: row.try_get("body_text").map_err(db_err)?,
        meta_title: row.try_get("meta_title").map_err(db_err)?,
        meta_description: row.try_get("meta_description").map_err(db_err)?,
        created_by_admin_id: row.try_get("created_by_admin_id").map_err(db_err)?,
        created_by_name: name,
        created_at: row.try_get("created_at").map_err(db_err)?,
        published_at: row.try_get("published_at").map_err(db_err)?,
        contract_document_id: row.try_get("contract_document_id").map_err(db_err)?,
        is_current: current_version_id == Some(id),
    })
}

const VERSION_SELECT: &str = r#"
SELECT v.id, v.page_id, v.version_number, v.title, v.body_html, v.body_text,
       v.meta_title, v.meta_description, v.created_by_admin_id, v.created_at,
       v.published_at, v.contract_document_id, a.first_name, a.last_name, a.email
FROM cms_page_versions v
LEFT JOIN admin_users a ON a.id = v.created_by_admin_id
"#;

/// Version history without the potentially large bodies. The detail loader fetches bodies only
/// for the current version and the latest draft, which are the two the editor actually shows.
const VERSION_LIST_SELECT: &str = r#"
SELECT v.id, v.page_id, v.version_number, v.title,
       NULL::text AS body_html, NULL::text AS body_text,
       v.meta_title, v.meta_description, v.created_by_admin_id, v.created_at,
       v.published_at, v.contract_document_id, a.first_name, a.last_name, a.email
FROM cms_page_versions v
LEFT JOIN admin_users a ON a.id = v.created_by_admin_id
"#;

async fn version_by_id(pool: &PgPool, version_id: Uuid) -> Result<CmsPageVersionView, GelyanError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "{VERSION_SELECT} WHERE v.id = $1"
    )))
    .bind(version_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("CMS version '{version_id}'"),
    })?;
    let page_id: Uuid = row.try_get("page_id").map_err(db_err)?;
    let current: Option<Uuid> =
        sqlx::query_scalar("SELECT current_version_id FROM cms_pages WHERE id = $1")
            .bind(page_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?
            .flatten();
    version_row(&row, current)
}

/// Full detail with the immutable version history.
pub async fn get_cms_page(pool: &PgPool, page_id: Uuid) -> Result<CmsPageDetail, GelyanError> {
    let summary = summary_by_id(pool, page_id).await?;
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "{VERSION_LIST_SELECT} WHERE v.page_id = $1 ORDER BY v.version_number DESC"
    )))
    .bind(page_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let mut versions = rows
        .iter()
        .map(|r| version_row(r, summary.current_version_id))
        .collect::<Result<Vec<_>, _>>()?;
    let mut bodies = Vec::new();
    if let Some(current) = summary.current_version_id {
        bodies.push(current);
    }
    if let Some(latest_draft) = versions.iter().find(|v| v.published_at.is_none())
        && !bodies.contains(&latest_draft.id)
    {
        bodies.push(latest_draft.id);
    }
    if !bodies.is_empty() {
        let rows = sqlx::query(
            "SELECT id, body_html, body_text FROM cms_page_versions WHERE id = ANY($1)",
        )
        .bind(&bodies)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;
        for row in rows {
            let id: Uuid = row.try_get("id").map_err(db_err)?;
            if let Some(version) = versions.iter_mut().find(|v| v.id == id) {
                version.body_html = row.try_get("body_html").map_err(db_err)?;
                version.body_text = row.try_get("body_text").map_err(db_err)?;
            }
        }
    }
    Ok(CmsPageDetail { summary, versions })
}

struct NewCmsVersion<'a> {
    title: &'a str,
    body_html: Option<String>,
    body_text: Option<String>,
    meta_title: Option<String>,
    meta_description: Option<String>,
    actor: Option<Uuid>,
    published_at: Option<OffsetDateTime>,
    contract_document_id: Option<Uuid>,
}

async fn insert_version_tx(
    tx: &mut Transaction<'_, Postgres>,
    page_id: Uuid,
    version: NewCmsVersion<'_>,
) -> Result<Uuid, GelyanError> {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO cms_page_versions (
             page_id, version_number, title, body_html, body_text, meta_title, meta_description,
             created_by_admin_id, published_at, contract_document_id
         ) VALUES ($1, 0, $2, $3, $4, $5, $6, $7, $8, $9)
         RETURNING id",
    )
    .bind(page_id)
    .bind(version.title)
    .bind(version.body_html)
    .bind(version.body_text)
    .bind(version.meta_title)
    .bind(version.meta_description)
    .bind(version.actor)
    .bind(version.published_at)
    .bind(version.contract_document_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(id)
}

fn sanitize_draft(
    input: &CmsDraftInput,
    require_visible_text: bool,
) -> Result<(String, String, Option<String>, Option<String>), GelyanError> {
    let title = validate_title(&input.title)?;
    let (meta_title, meta_description) = validate_meta(&input.meta_title, &input.meta_description)?;
    let sanitized = sanitize_rich_text(&input.body_html);
    let body_html = sanitized.html.trim().to_owned();
    if body_html.is_empty() || body_html.chars().count() > 500_000 {
        return Err(invalid(
            "body_html",
            "le contenu est obligatoire (500 000 caractères maximum après nettoyage)",
        ));
    }
    if require_visible_text && rich_text_to_plain(&body_html).is_empty() {
        return Err(invalid(
            "body_html",
            "le contenu doit comporter un texte visible après nettoyage",
        ));
    }
    Ok((title, body_html, meta_title, meta_description))
}

/// Create a free page and its first draft version.
pub async fn create_cms_page(
    pool: &PgPool,
    store_id: Uuid,
    slug: &str,
    input: &CmsDraftInput,
    actor: Uuid,
) -> Result<CmsPageDetail, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let (page_id, _) = create_cms_page_tx(&mut tx, store_id, slug, input, Some(actor)).await?;
    tx.commit().await.map_err(db_err)?;
    get_cms_page(pool, page_id).await
}

/// [`create_cms_page`] inside the caller's transaction: the page and its draft version.
/// Without an actor, the page was written by an installation command.
pub(crate) async fn create_cms_page_tx(
    tx: &mut Transaction<'_, Postgres>,
    store_id: Uuid,
    slug: &str,
    input: &CmsDraftInput,
    actor: Option<Uuid>,
) -> Result<(Uuid, Uuid), GelyanError> {
    if !is_valid_cms_slug(slug) {
        return Err(invalid(
            "slug",
            "l’adresse doit être composée de segments minuscules (a-z, 0-9, tirets) et ne pas réserver une route de la boutique",
        ));
    }
    let (title, body_html, meta_title, meta_description) = sanitize_draft(input, true)?;
    let slug = slug.trim().to_owned();
    let store_exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM stores WHERE id = $1)")
            .bind(store_id)
            .fetch_one(&mut **tx)
            .await
            .map_err(db_err)?;
    if !store_exists {
        return Err(GelyanError::NotFound {
            resource: format!("store '{store_id}'"),
        });
    }
    let page_id: Uuid = sqlx::query_scalar(
        "INSERT INTO cms_pages (store_id, page_key) VALUES ($1, NULL) RETURNING id",
    )
    .bind(store_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;
    // The new free page is a draft: its path is not public yet, so no redirect is produced.
    move_canonical_route_alias_without_redirect_tx(tx, store_id, "cms_page", page_id, &slug)
        .await?;
    let version_id = insert_version_tx(
        tx,
        page_id,
        NewCmsVersion {
            title: &title,
            body_html: Some(body_html),
            body_text: None,
            meta_title,
            meta_description,
            actor,
            published_at: None,
            contract_document_id: None,
        },
    )
    .await?;
    Ok((page_id, version_id))
}

/// Creating a new draft version never rewrites an earlier one.
pub async fn save_cms_draft(
    pool: &PgPool,
    page_id: Uuid,
    input: &CmsDraftInput,
    actor: Uuid,
) -> Result<CmsPageVersionView, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let version_id = save_cms_draft_tx(&mut tx, page_id, input, Some(actor)).await?;
    tx.commit().await.map_err(db_err)?;
    version_by_id(pool, version_id).await
}

/// [`save_cms_draft`] inside the caller's transaction.
pub(crate) async fn save_cms_draft_tx(
    tx: &mut Transaction<'_, Postgres>,
    page_id: Uuid,
    input: &CmsDraftInput,
    actor: Option<Uuid>,
) -> Result<Uuid, GelyanError> {
    let page_key: Option<String> =
        sqlx::query_scalar("SELECT page_key FROM cms_pages WHERE id = $1 FOR UPDATE")
            .bind(page_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_err)?
            .ok_or_else(|| GelyanError::NotFound {
                resource: format!("CMS page '{page_id}'"),
            })?;
    if page_key.as_deref() == Some(SystemPageKey::TermsOfSale.as_str()) {
        return Err(GelyanError::Conflict {
            code: "terms_publication_requires_terms_screen".to_owned(),
            message: "les conditions générales de vente se publient depuis l’écran CGV".to_owned(),
        });
    }
    if page_key.as_deref() == Some(SystemPageKey::LegalGuarantees.as_str()) {
        return Err(GelyanError::Conflict {
            code: "legal_guarantees_has_no_merchant_text".to_owned(),
            message: "la page de garantie légale affiche la notice officielle sans texte marchand"
                .to_owned(),
        });
    }
    let (title, body_html, meta_title, meta_description) =
        sanitize_draft(input, page_key.is_none())?;
    let version_id = insert_version_tx(
        tx,
        page_id,
        NewCmsVersion {
            title: &title,
            body_html: Some(body_html),
            body_text: None,
            meta_title,
            meta_description,
            actor,
            published_at: None,
            contract_document_id: None,
        },
    )
    .await?;
    sqlx::query("UPDATE cms_pages SET updated_at = now() WHERE id = $1")
        .bind(page_id)
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    Ok(version_id)
}

/// Publish a draft as the page's current version. A concurrent or stale publication (the
/// caller's expected current version differs) is refused with `409 cms_publish_conflict`.
pub async fn publish_cms_version(
    pool: &PgPool,
    page_id: Uuid,
    version_id: Uuid,
    expected_current_version_id: Option<Uuid>,
) -> Result<CmsPageDetail, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    publish_cms_version_tx(&mut tx, page_id, version_id, expected_current_version_id).await?;
    tx.commit().await.map_err(db_err)?;
    get_cms_page(pool, page_id).await
}

/// [`publish_cms_version`] inside the caller's transaction.
pub(crate) async fn publish_cms_version_tx(
    tx: &mut Transaction<'_, Postgres>,
    page_id: Uuid,
    version_id: Uuid,
    expected_current_version_id: Option<Uuid>,
) -> Result<(), GelyanError> {
    let page =
        sqlx::query("SELECT page_key, current_version_id FROM cms_pages WHERE id = $1 FOR UPDATE")
            .bind(page_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_err)?
            .ok_or_else(|| GelyanError::NotFound {
                resource: format!("CMS page '{page_id}'"),
            })?;
    let page_key: Option<String> = page.try_get("page_key").map_err(db_err)?;
    let current_version_id: Option<Uuid> = page.try_get("current_version_id").map_err(db_err)?;
    if page_key.as_deref() == Some(SystemPageKey::TermsOfSale.as_str()) {
        return Err(GelyanError::Conflict {
            code: "terms_publication_requires_terms_screen".to_owned(),
            message: "les conditions générales de vente se publient depuis l’écran CGV".to_owned(),
        });
    }
    if page_key.as_deref() == Some(SystemPageKey::LegalGuarantees.as_str()) {
        return Err(GelyanError::Conflict {
            code: "legal_guarantees_has_no_merchant_text".to_owned(),
            message: "la page de garantie légale affiche la notice officielle sans texte marchand"
                .to_owned(),
        });
    }
    if current_version_id != expected_current_version_id {
        return Err(GelyanError::Conflict {
            code: "cms_publish_conflict".to_owned(),
            message: "la page a été publiée ou modifiée par une autre session ; rechargez avant de publier".to_owned(),
        });
    }
    let version =
        sqlx::query("SELECT page_id, published_at FROM cms_page_versions WHERE id = $1 FOR UPDATE")
            .bind(version_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_err)?
            .ok_or_else(|| GelyanError::NotFound {
                resource: format!("CMS version '{version_id}'"),
            })?;
    let version_page_id: Uuid = version.try_get("page_id").map_err(db_err)?;
    if version_page_id != page_id {
        return Err(GelyanError::NotFound {
            resource: format!("CMS version '{version_id}'"),
        });
    }
    let published_at: Option<OffsetDateTime> = version.try_get("published_at").map_err(db_err)?;
    if published_at.is_some() {
        return Err(GelyanError::Conflict {
            code: "cms_version_already_published".to_owned(),
            message: "cette version est déjà publiée et ne peut plus être modifiée".to_owned(),
        });
    }
    let updated_version = sqlx::query(
        "UPDATE cms_page_versions SET published_at = now()
         WHERE id = $1 AND published_at IS NULL",
    )
    .bind(version_id)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?
    .rows_affected();
    if updated_version != 1 {
        return Err(GelyanError::Conflict {
            code: "cms_publish_conflict".to_owned(),
            message: "la version a changé pendant la publication".to_owned(),
        });
    }
    let updated_page = sqlx::query(
        "UPDATE cms_pages
         SET current_version_id = $2, status = 'published', updated_at = now()
         WHERE id = $1 AND current_version_id IS NOT DISTINCT FROM $3",
    )
    .bind(page_id)
    .bind(version_id)
    .bind(expected_current_version_id)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?
    .rows_affected();
    if updated_page != 1 {
        return Err(GelyanError::Conflict {
            code: "cms_publish_conflict".to_owned(),
            message: "la page a changé pendant la publication".to_owned(),
        });
    }
    Ok(())
}

/// Copy any version (draft or published) into a new draft.
pub async fn copy_cms_version_to_draft(
    pool: &PgPool,
    version_id: Uuid,
    actor: Uuid,
) -> Result<CmsPageVersionView, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    let source = sqlx::query(
        "SELECT v.page_id, v.title, v.body_html, v.body_text, v.meta_title, v.meta_description,
                p.page_key
         FROM cms_page_versions v JOIN cms_pages p ON p.id = v.page_id
         WHERE v.id = $1",
    )
    .bind(version_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("CMS version '{version_id}'"),
    })?;
    let page_id: Uuid = source.try_get("page_id").map_err(db_err)?;
    let page_key: Option<String> = source.try_get("page_key").map_err(db_err)?;
    if page_key.as_deref() == Some(SystemPageKey::TermsOfSale.as_str()) {
        return Err(GelyanError::Conflict {
            code: "terms_publication_requires_terms_screen".to_owned(),
            message: "les conditions générales de vente se publient depuis l’écran CGV".to_owned(),
        });
    }
    if page_key.as_deref() == Some(SystemPageKey::LegalGuarantees.as_str()) {
        return Err(GelyanError::Conflict {
            code: "legal_guarantees_has_no_merchant_text".to_owned(),
            message: "la page de garantie légale affiche la notice officielle sans texte marchand"
                .to_owned(),
        });
    }
    let title: String = source.try_get("title").map_err(db_err)?;
    let body_html: Option<String> = source.try_get("body_html").map_err(db_err)?;
    let body_text: Option<String> = source.try_get("body_text").map_err(db_err)?;
    let meta_title: Option<String> = source.try_get("meta_title").map_err(db_err)?;
    let meta_description: Option<String> = source.try_get("meta_description").map_err(db_err)?;
    let new_id = insert_version_tx(
        &mut tx,
        page_id,
        NewCmsVersion {
            title: &title,
            body_html,
            body_text,
            meta_title,
            meta_description,
            actor: Some(actor),
            published_at: None,
            contract_document_id: None,
        },
    )
    .await?;
    sqlx::query("UPDATE cms_pages SET updated_at = now() WHERE id = $1")
        .bind(page_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    version_by_id(pool, new_id).await
}

/// Change the slug (creating the 301 alias) and/or the noindex flag.
pub async fn update_cms_page_settings(
    pool: &PgPool,
    page_id: Uuid,
    slug: Option<&str>,
    noindex: Option<bool>,
) -> Result<CmsPageSummary, GelyanError> {
    let slug = slug.map(str::trim);
    if let Some(slug) = slug
        && !is_valid_cms_slug(slug)
    {
        return Err(invalid(
            "slug",
            "l’adresse doit être composée de segments minuscules (a-z, 0-9, tirets) et ne pas réserver une route de la boutique",
        ));
    }
    let mut tx = pool.begin().await.map_err(db_err)?;
    let row = sqlx::query(
        "SELECT store_id, page_key, status, current_version_id
         FROM cms_pages WHERE id = $1 FOR UPDATE",
    )
    .bind(page_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("CMS page '{page_id}'"),
    })?;
    let store_id: Uuid = row.try_get("store_id").map_err(db_err)?;
    let page_key: Option<String> = row.try_get("page_key").map_err(db_err)?;
    let status: String = row.try_get("status").map_err(db_err)?;
    let current_version_id: Option<Uuid> = row.try_get("current_version_id").map_err(db_err)?;
    let publicly_live =
        page_key.is_some() || (status == "published" && current_version_id.is_some());
    if let Some(slug) = slug {
        let current: Option<String> = sqlx::query_scalar(
            "SELECT path FROM route_aliases
             WHERE store_id = $1 AND target_type = 'cms_page' AND target_id = $2 AND http_status = 200",
        )
        .bind(store_id)
        .bind(page_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;
        if current.as_deref() != Some(slug) {
            if publicly_live {
                sync_canonical_route_alias_tx(&mut tx, store_id, "cms_page", page_id, slug).await?;
            } else {
                move_canonical_route_alias_without_redirect_tx(
                    &mut tx, store_id, "cms_page", page_id, slug,
                )
                .await?;
            }
        }
    }
    if let Some(noindex) = noindex {
        sqlx::query("UPDATE cms_pages SET noindex = $2, updated_at = now() WHERE id = $1")
            .bind(page_id)
            .bind(noindex)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
    } else {
        sqlx::query("UPDATE cms_pages SET updated_at = now() WHERE id = $1")
            .bind(page_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
    }
    tx.commit().await.map_err(db_err)?;
    summary_by_id(pool, page_id).await
}

/// Publish the merchant's plain-text terms from the Admin: freeze a new `contract_documents`
/// row (with the P1.3d mediation block appended) and publish the matching CMS version in the
/// same transaction. Deployment-managed terms are never overridden.
pub async fn publish_terms_from_admin(
    pool: &PgPool,
    input: &PublishTermsInput,
    actor: Uuid,
    mediator: &MediatorBlock,
    terms_managed_by_deployment: bool,
) -> Result<PublishedTerms, GelyanError> {
    if terms_managed_by_deployment {
        return Err(GelyanError::Conflict {
            code: "terms_managed_by_deployment".to_owned(),
            message:
                "les conditions générales de vente sont gérées par la configuration du serveur"
                    .to_owned(),
        });
    }
    let version = input.version.trim().to_owned();
    if version.is_empty() || version.chars().count() > 100 {
        return Err(invalid(
            "version",
            "le libellé de version est obligatoire (100 caractères maximum)",
        ));
    }
    if is_reserved_demo_terms_label(&version, false) {
        return Err(invalid(
            "version",
            "le libellé demo-v2.0-fr est réservé aux conditions de démonstration",
        ));
    }
    let text = input.text.trim().to_owned();
    if text.is_empty() {
        return Err(invalid("text", "le texte des conditions est obligatoire"));
    }
    let frozen = append_mediator_block(&text, &mediator.name, &mediator.contact, &mediator.website);
    if frozen.len() > 500_000 {
        return Err(invalid(
            "text",
            "le texte des conditions, bloc médiateur automatique compris, est limité à 500 000 octets UTF-8",
        ));
    }
    let mut tx = pool.begin().await.map_err(db_err)?;
    let page = sqlx::query(
        "SELECT id FROM cms_pages WHERE store_id = $1 AND page_key = 'terms_of_sale' FOR UPDATE",
    )
    .bind(input.store_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: "terms_of_sale CMS page".to_owned(),
    })?;
    let page_id: Uuid = page.try_get("id").map_err(db_err)?;
    let document =
        register_contract_document_tx(&mut tx, ContractDocumentKind::Terms, &version, &frozen)
            .await?;
    ensure_terms_publication_tx(&mut tx, document.id, &text, mediator, Some(actor)).await?;
    set_store_terms_current_tx(&mut tx, input.store_id, document.id).await?;
    let current = sqlx::query(
        "SELECT v.id, v.version_number, v.contract_document_id, v.body_text
         FROM cms_pages p
         LEFT JOIN cms_page_versions v ON v.id = p.current_version_id
         WHERE p.id = $1",
    )
    .bind(page_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    let current_id: Option<Uuid> = current.try_get("id").map_err(db_err)?;
    let current_version_number: Option<i32> = current.try_get("version_number").map_err(db_err)?;
    let current_contract: Option<Uuid> = current.try_get("contract_document_id").map_err(db_err)?;
    let current_text: Option<String> = current.try_get("body_text").map_err(db_err)?;
    if let (Some(page_version_id), Some(version_number)) = (current_id, current_version_number)
        && current_contract == Some(document.id)
        && current_text.as_deref() == Some(text.as_str())
    {
        tx.commit().await.map_err(db_err)?;
        return Ok(PublishedTerms {
            version,
            contract_document_id: document.id,
            page_version_id,
            version_number,
        });
    }
    let title = SystemPageKey::TermsOfSale.default_title_fr();
    let version_row = sqlx::query(
        "INSERT INTO cms_page_versions (
             page_id, version_number, title, body_html, body_text, meta_title, meta_description,
             created_by_admin_id, published_at, contract_document_id
         ) VALUES ($1, 0, $2, NULL, $3, NULL, NULL, $4, now(), $5)
         RETURNING id, version_number",
    )
    .bind(page_id)
    .bind(title)
    .bind(&text)
    .bind(actor)
    .bind(document.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    let page_version_id: Uuid = version_row.try_get("id").map_err(db_err)?;
    let version_number: i32 = version_row.try_get("version_number").map_err(db_err)?;
    sqlx::query(
        "UPDATE cms_pages
         SET current_version_id = $2, status = 'published', updated_at = now()
         WHERE id = $1",
    )
    .bind(page_id)
    .bind(page_version_id)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    Ok(PublishedTerms {
        version,
        contract_document_id: document.id,
        page_version_id,
        version_number,
    })
}

/// Synchronise the deployment-managed or demo terms of every store at start-up. The contract
/// document is already registered; this records its merchant source and mediator and makes it
/// the active per-store version so removing `GELYAN_TERMS_VERSION` hands the Admin the document
/// that was actually served. Running it again with the same document is idempotent.
pub async fn sync_deployment_terms(
    pool: &PgPool,
    contract_document_id: Uuid,
    source_text: &str,
    mediator: &MediatorBlock,
    actor: Option<Uuid>,
) -> Result<u64, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    ensure_terms_publication_tx(&mut tx, contract_document_id, source_text, mediator, actor)
        .await?;
    let rows = sqlx::query(
        "SELECT s.id AS store_id, p.id AS page_id, p.current_version_id,
                v.contract_document_id, v.body_text
         FROM stores s
         JOIN cms_pages p ON p.store_id = s.id AND p.page_key = 'terms_of_sale'
         LEFT JOIN cms_page_versions v ON v.id = p.current_version_id
         ORDER BY s.id",
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    let title = SystemPageKey::TermsOfSale.default_title_fr();
    let mut updated = 0_u64;
    for row in rows {
        let store_id: Uuid = row.try_get("store_id").map_err(db_err)?;
        let page_id: Uuid = row.try_get("page_id").map_err(db_err)?;
        let current_contract: Option<Uuid> = row.try_get("contract_document_id").map_err(db_err)?;
        let current_text: Option<String> = row.try_get("body_text").map_err(db_err)?;
        set_store_terms_current_tx(&mut tx, store_id, contract_document_id).await?;
        if current_contract == Some(contract_document_id)
            && current_text.as_deref() == Some(source_text)
        {
            continue;
        }
        let version_row = sqlx::query(
            "INSERT INTO cms_page_versions (
                 page_id, version_number, title, body_html, body_text, meta_title,
                 meta_description, created_by_admin_id, published_at, contract_document_id
             ) VALUES ($1, 0, $2, NULL, $3, NULL, NULL, $4, now(), $5)
             RETURNING id",
        )
        .bind(page_id)
        .bind(title)
        .bind(source_text)
        .bind(actor)
        .bind(contract_document_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
        let page_version_id: Uuid = version_row.try_get("id").map_err(db_err)?;
        sqlx::query(
            "UPDATE cms_pages
             SET current_version_id = $2, status = 'published', updated_at = now()
             WHERE id = $1",
        )
        .bind(page_id)
        .bind(page_version_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        updated += 1;
    }
    tx.commit().await.map_err(db_err)?;
    Ok(updated)
}

/// Resolve one CMS page for `/resolve` and the SSR storefront. Only a published current
/// version is ever returned; a system page without merchant text is still returned so the
/// storefront renders the P1.3d generated block alone. Free pages need a published version.
pub async fn resolve_cms_page(
    pool: &PgPool,
    store_id: Uuid,
    page_id: Uuid,
) -> Result<Option<CmsRenderPage>, GelyanError> {
    let page = sqlx::query(
        "SELECT id, page_key, status, current_version_id, noindex
         FROM cms_pages WHERE id = $1 AND store_id = $2",
    )
    .bind(page_id)
    .bind(store_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    let Some(page) = page else {
        return Ok(None);
    };
    let page_key: Option<String> = page.try_get("page_key").map_err(db_err)?;
    let status: String = page.try_get("status").map_err(db_err)?;
    let current_version_id: Option<Uuid> = page.try_get("current_version_id").map_err(db_err)?;
    let noindex: bool = page.try_get("noindex").map_err(db_err)?;
    let system = page_key.as_deref().and_then(SystemPageKey::parse);
    if system.is_none() && (status != "published" || current_version_id.is_none()) {
        return Ok(None);
    }
    let version = if let Some(version_id) = current_version_id {
        sqlx::query(
            "SELECT title, body_html, body_text, meta_title, meta_description, version_number,
                    published_at
             FROM cms_page_versions WHERE id = $1 AND page_id = $2",
        )
        .bind(version_id)
        .bind(page_id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?
    } else {
        None
    };
    let (title, body_html, body_text, meta_title, meta_description, version_number, published_at) =
        match version {
            Some(v) => (
                v.try_get::<String, _>("title").map_err(db_err)?,
                v.try_get::<Option<String>, _>("body_html")
                    .map_err(db_err)?,
                v.try_get::<Option<String>, _>("body_text")
                    .map_err(db_err)?,
                v.try_get::<Option<String>, _>("meta_title")
                    .map_err(db_err)?,
                v.try_get::<Option<String>, _>("meta_description")
                    .map_err(db_err)?,
                Some(v.try_get::<i32, _>("version_number").map_err(db_err)?),
                v.try_get::<Option<OffsetDateTime>, _>("published_at")
                    .map_err(db_err)?,
            ),
            None => (
                system
                    .map(|k| k.default_title_fr().to_owned())
                    .unwrap_or_default(),
                None,
                None,
                None,
                None,
                None,
                None,
            ),
        };
    Ok(Some(CmsRenderPage {
        id: page.try_get("id").map_err(db_err)?,
        page_key,
        title,
        body_html,
        body_text,
        meta_title,
        meta_description,
        noindex,
        version_number,
        published_at,
    }))
}

/// Module and paths of the per-store CMS settings (`config_values`).
pub const CMS_MODULE_ID: &str = "core_cms";
pub const CONFIG_CONTACT_RETENTION_HANDLED_DAYS: &str = "contact.retention_handled_days";
pub const CONFIG_CONTACT_RETENTION_UNHANDLED_DAYS: &str = "contact.retention_unhandled_days";
pub const CONFIG_ROBOTS_EXTRA_LINES: &str = "robots.extra_lines";
pub const DEFAULT_CONTACT_RETENTION_HANDLED_DAYS: i64 = 365;
pub const DEFAULT_CONTACT_RETENTION_UNHANDLED_DAYS: i64 = 548;

/// Effective per-scope CMS settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmsSettings {
    pub contact_retention_handled_days: i64,
    pub contact_retention_unhandled_days: i64,
    pub robots_extra_lines: Vec<String>,
}

impl Default for CmsSettings {
    fn default() -> Self {
        Self {
            contact_retention_handled_days: DEFAULT_CONTACT_RETENTION_HANDLED_DAYS,
            contact_retention_unhandled_days: DEFAULT_CONTACT_RETENTION_UNHANDLED_DAYS,
            robots_extra_lines: Vec::new(),
        }
    }
}

/// Declarative `core_cms` configuration section (Admin Settings, store scope).
#[must_use]
pub fn core_cms_config_section_with_metadata() -> gelyan_types::ConfigSectionSchemaWithMetadata {
    use gelyan_types::{
        ConfigFieldSchemaWithMetadata, ConfigFieldType, ConfigI18nText, ConfigSectionCategory,
        ConfigSectionSchemaWithMetadata, ScopeLevel,
    };
    let fr = |label: &str, desc: Option<&str>| {
        std::collections::BTreeMap::from([("fr-FR".to_owned(), ConfigI18nText::new(label, desc))])
    };
    let integer =
        |path: &str, label: &str, desc: &str, default: i64| ConfigFieldSchemaWithMetadata {
            path: path.to_owned(),
            label: label.to_owned(),
            description: Some(desc.to_owned()),
            field_type: ConfigFieldType::Integer,
            required: false,
            default_value: Some(serde_json::json!(default)),
            options: Vec::new(),
            min: Some(1),
            max: Some(3650),
            advanced: false,
            unit: Some("jours".to_owned()),
            i18n: fr(label, Some(desc)),
        };
    let robots_desc = "Une ligne Allow: ou Disallow: par ligne, par exemple Disallow: /promotions. Une règle Allow: ne peut viser un préfixe privé réservé ni contenir * ou $. Les enregistrements User-agent et Sitemap sont réservés au serveur.";
    ConfigSectionSchemaWithMetadata {
        module_id: CMS_MODULE_ID.to_owned(),
        section_id: "cms".to_owned(),
        label: "Legal pages, contact and robots.txt".to_owned(),
        description: Some(
            "Contact message retention and additional robots.txt rules for the store.".to_owned(),
        ),
        scope_level: ScopeLevel::Store,
        category: ConfigSectionCategory::Store,
        order: 60,
        i18n: fr(
            "Pages légales, contact et robots.txt",
            Some(
                "Durée de conservation des messages de contact et règles robots.txt supplémentaires du magasin.",
            ),
        ),
        fields: vec![
            integer(
                CONFIG_CONTACT_RETENTION_HANDLED_DAYS,
                "Retention after handling",
                "Months are not used: the value is a number of days after a message is marked handled.",
                DEFAULT_CONTACT_RETENTION_HANDLED_DAYS,
            ),
            integer(
                CONFIG_CONTACT_RETENTION_UNHANDLED_DAYS,
                "Retention without handling",
                "Number of days after receipt for a message that was never marked handled.",
                DEFAULT_CONTACT_RETENTION_UNHANDLED_DAYS,
            ),
            ConfigFieldSchemaWithMetadata {
                path: CONFIG_ROBOTS_EXTRA_LINES.to_owned(),
                label: "Additional robots.txt lines".to_owned(),
                description: Some(robots_desc.to_owned()),
                field_type: ConfigFieldType::Textarea,
                required: false,
                default_value: Some(serde_json::json!("")),
                options: Vec::new(),
                min: None,
                max: Some(4000),
                advanced: false,
                unit: None,
                i18n: fr(
                    "Lignes robots.txt supplémentaires",
                    Some(
                        "Une ligne Allow: ou Disallow: par ligne, par exemple Disallow: /promotions. Une règle Allow: ne peut viser un préfixe privé réservé ni contenir * ou $. Les enregistrements User-agent et Sitemap sont réservés au serveur.",
                    ),
                ),
            },
        ],
    }
}

/// Validate and normalize the merchant's extra robots.txt lines against the RFC 9309 record
/// grammar allowed in this field: one `Allow:` or `Disallow:` rule per non-empty line, with a
/// root-relative path and no control character.
pub fn validate_robots_extra_lines(raw: &str) -> Result<Vec<String>, GelyanError> {
    if raw.chars().count() > 4000 {
        return Err(invalid(
            CONFIG_ROBOTS_EXTRA_LINES,
            "les lignes robots.txt sont limitées à 4 000 caractères",
        ));
    }
    let mut lines = Vec::new();
    for (index, raw_line) in raw.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if lines.len() >= 50 {
            return Err(invalid(
                CONFIG_ROBOTS_EXTRA_LINES,
                "50 lignes robots.txt supplémentaires au maximum",
            ));
        }
        if line.chars().any(char::is_control) {
            return Err(invalid(
                CONFIG_ROBOTS_EXTRA_LINES,
                &format!("ligne {} : caractère de contrôle interdit", index + 1),
            ));
        }
        let Some((field, value)) = line.split_once(':') else {
            return Err(invalid(
                CONFIG_ROBOTS_EXTRA_LINES,
                &format!(
                    "ligne {} : attendu « Allow: /chemin » ou « Disallow: /chemin »",
                    index + 1
                ),
            ));
        };
        let field = field.trim();
        let value = value.trim();
        if !field.eq_ignore_ascii_case("allow") && !field.eq_ignore_ascii_case("disallow") {
            return Err(invalid(
                CONFIG_ROBOTS_EXTRA_LINES,
                &format!(
                    "ligne {} : seules les directives Allow et Disallow sont acceptées ici",
                    index + 1
                ),
            ));
        }
        if !value.starts_with('/') || value.chars().any(char::is_whitespace) || value.len() > 1024 {
            return Err(invalid(
                CONFIG_ROBOTS_EXTRA_LINES,
                &format!(
                    "ligne {} : le chemin doit commencer par « / » et ne contenir aucun espace",
                    index + 1
                ),
            ));
        }
        let allow = field.eq_ignore_ascii_case("allow");
        if allow
            && (value.contains('*')
                || value.contains('$')
                || crate::robots::DISALLOWED_PATHS
                    .iter()
                    .any(|reserved| value.starts_with(reserved)))
        {
            return Err(invalid(
                CONFIG_ROBOTS_EXTRA_LINES,
                &format!(
                    "ligne {} : une règle Allow ne peut pas viser un préfixe privé réservé ni contenir de motif * ou $",
                    index + 1
                ),
            ));
        }
        lines.push(format!(
            "{}: {}",
            if allow { "Allow" } else { "Disallow" },
            value
        ));
    }
    Ok(lines)
}

/// Validation hook for `ConfigService::update_values`.
pub fn validate_cms_config(
    merged: &std::collections::BTreeMap<String, serde_json::Value>,
) -> Result<(), GelyanError> {
    if let Some(value) = merged.get(CONFIG_ROBOTS_EXTRA_LINES) {
        let raw = value.as_str().unwrap_or("");
        validate_robots_extra_lines(raw)?;
    }
    Ok(())
}

/// Effective CMS settings of one store (store -> channel -> global -> defaults).
pub async fn load_cms_settings(
    pool: &PgPool,
    channel_id: Uuid,
    store_id: Uuid,
) -> Result<CmsSettings, GelyanError> {
    let rows = sqlx::query(
        "SELECT scope_type, path, value_json FROM config_values
         WHERE module_id = 'core_cms'
           AND path IN ('contact.retention_handled_days', 'contact.retention_unhandled_days', 'robots.extra_lines')
           AND ((scope_type = 'store' AND scope_id = $2)
             OR (scope_type = 'channel' AND scope_id = $1)
             OR (scope_type = 'global' AND scope_id IS NULL))",
    )
    .bind(channel_id)
    .bind(store_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let mut values: std::collections::HashMap<(String, String), serde_json::Value> =
        std::collections::HashMap::new();
    for row in rows {
        let scope: String = row.try_get("scope_type").map_err(db_err)?;
        let path: String = row.try_get("path").map_err(db_err)?;
        let value: Option<serde_json::Value> = row.try_get("value_json").map_err(db_err)?;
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
    let handled = lookup(CONFIG_CONTACT_RETENTION_HANDLED_DAYS)
        .and_then(serde_json::Value::as_i64)
        .filter(|n| (1..=3650).contains(n))
        .unwrap_or(DEFAULT_CONTACT_RETENTION_HANDLED_DAYS);
    let unhandled = lookup(CONFIG_CONTACT_RETENTION_UNHANDLED_DAYS)
        .and_then(serde_json::Value::as_i64)
        .filter(|n| (1..=3650).contains(n))
        .unwrap_or(DEFAULT_CONTACT_RETENTION_UNHANDLED_DAYS);
    let robots_extra_lines = lookup(CONFIG_ROBOTS_EXTRA_LINES)
        .and_then(serde_json::Value::as_str)
        .map(validate_robots_extra_lines)
        .transpose()?
        .unwrap_or_default();
    Ok(CmsSettings {
        contact_retention_handled_days: handled,
        contact_retention_unhandled_days: unhandled,
        robots_extra_lines,
    })
}

/// Effective CMS settings of a store identified by its id.
pub async fn load_cms_settings_for_store(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<CmsSettings, GelyanError> {
    let channel_id: Uuid = sqlx::query_scalar("SELECT channel_id FROM stores WHERE id = $1")
        .bind(store_id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?
        .ok_or_else(|| GelyanError::NotFound {
            resource: format!("store '{store_id}'"),
        })?;
    load_cms_settings(pool, channel_id, store_id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cms_slugs_refuse_reserved_storefront_roots() {
        assert!(is_valid_cms_slug("legal/mentions-legales"));
        assert!(is_valid_cms_slug("notre-histoire"));
        assert!(!is_valid_cms_slug("p/quelque-chose"));
        assert!(!is_valid_cms_slug("c/chaussures"));
        assert!(!is_valid_cms_slug("compte"));
        assert!(!is_valid_cms_slug("health"));
        assert!(!is_valid_cms_slug("trackers/report"));
        assert!(!is_valid_cms_slug("/leading-slash"));
        assert!(!is_valid_cms_slug("Upper"));
        assert!(!is_valid_cms_slug("a//b"));
    }

    #[test]
    fn system_keys_keep_their_footer_slugs() {
        for key in SystemPageKey::ALL {
            assert!(is_valid_cms_slug(key.slug()), "{key:?}");
            assert_eq!(SystemPageKey::parse(key.as_str()), Some(key));
        }
    }
}

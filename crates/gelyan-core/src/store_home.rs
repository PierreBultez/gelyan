//! Store content read by any theme: the main menu built from the categories, and the home page the
//! merchant edits in the Admin (`docs/specs/demo-storefront.md` §3.1 and §3.3).
//!
//! The home page is typed data. The theme owns the layout: only its key is stored here.

use std::collections::{BTreeMap, BTreeSet};

use gelyan_ext::MediaStorage;
use gelyan_types::GelyanError;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::catalog::{
    ActiveStoreRow, CardVisibility, SqlListingSort, StorefrontProductSummary,
    category_listing_ids_sql, load_storefront_cards, parse_currency, resolve_active_store,
};
use crate::media::{
    EncodedMediaSet, MediaCleanup, MediaEncodingOptions, REPLACED_IMAGE_CLEANUP_DELAY_MINUTES,
    StoredImageView, delete_blobs, media_storage_keys, process_uploaded_image_set_off_runtime,
    store_media_set,
};

/// Layout used until the merchant picks one.
pub const DEFAULT_HOME_LAYOUT: &str = "campaign";
/// Entries of the main menu shown by the departments section.
pub const HOME_DEPARTMENTS: usize = 4;
/// Address of the optional content page the theme links next to the sizes of a product.
pub const SIZE_GUIDE_PATH: &str = "/guide-des-tailles";
/// Title of the new products section until the merchant writes one.
pub const DEFAULT_NEW_PRODUCTS_TITLE: &str = "Nouveautés";
/// An uploaded image no saved home page uses is removed by a later save, after this delay.
const UNUSED_MEDIA_HOURS: i32 = 24;

const MAX_OVERLINE: usize = 80;
const MAX_TITLE: usize = 120;
const MAX_TEXT: usize = 600;
const MAX_ALT: usize = 250;
const MAX_LABEL: usize = 60;
const MAX_LINK_PATH: usize = 500;

// ============================================================================
// Main menu
// ============================================================================

/// One entry of the main menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MainMenuEntry {
    pub label: String,
    /// Canonical category path (without the `/c/` page prefix).
    pub path: String,
    pub children: Vec<MainMenuEntry>,
}

struct MenuCategory {
    id: Uuid,
    entry: MainMenuEntry,
    image: Option<StoredImageView>,
}

/// Main menu of a store: active categories with `include_in_menu`, on two levels, by position.
/// The first level is the store's root category children (the top-level categories without a root).
/// An inactive or hidden parent hides its children.
pub async fn load_main_menu(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<Vec<MainMenuEntry>, GelyanError> {
    Ok(load_menu_categories(pool, store_id)
        .await?
        .into_iter()
        .map(|category| category.entry)
        .collect())
}

async fn load_menu_categories(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<Vec<MenuCategory>, GelyanError> {
    let rows = sqlx::query!(
        r#"
        WITH shown AS (
            SELECT c.id, c.parent_id, c.position, ct.name, ra.path
            FROM categories c
            JOIN category_translations ct ON ct.category_id = c.id AND ct.store_id = $1
            JOIN route_aliases ra
              ON ra.store_id = $1 AND ra.target_type = 'category' AND ra.target_id = c.id
             AND ra.http_status = 200
            WHERE c.is_active AND c.include_in_menu AND btrim(ct.name) <> ''
        ),
        top AS (
            SELECT shown.id
            FROM shown
            JOIN stores s ON s.id = $1
            LEFT JOIN categories root ON root.id = s.root_category_id
            WHERE shown.parent_id IS NOT DISTINCT FROM s.root_category_id
              AND (root.id IS NULL OR root.is_active)
        )
        SELECT shown.id, shown.parent_id, shown.name, shown.path,
               shown.id IN (SELECT id FROM top) AS "is_top!",
               cm.storage_key AS "image_key?", cm.width AS "image_width?",
               cm.height AS "image_height?", cm.variants AS "image_variants?"
        FROM shown
        LEFT JOIN category_media cm ON cm.category_id = shown.id
        WHERE shown.id IN (SELECT id FROM top) OR shown.parent_id IN (SELECT id FROM top)
        ORDER BY shown.position, shown.name, shown.id
        "#,
        store_id,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut top = Vec::new();
    let mut children: BTreeMap<Uuid, Vec<MainMenuEntry>> = BTreeMap::new();
    for row in rows {
        let entry = MainMenuEntry {
            label: row.name,
            path: row.path,
            children: Vec::new(),
        };
        if row.is_top {
            let image = match (
                row.image_key,
                row.image_width,
                row.image_height,
                row.image_variants,
            ) {
                (Some(key), Some(width), Some(height), Some(variants)) => {
                    Some(StoredImageView::new(&key, width, height, &variants))
                }
                _ => None,
            };
            top.push(MenuCategory {
                id: row.id,
                entry,
                image,
            });
        } else if let Some(parent_id) = row.parent_id {
            children.entry(parent_id).or_default().push(entry);
        }
    }
    for category in &mut top {
        category.entry.children = children.remove(&category.id).unwrap_or_default();
    }
    Ok(top)
}

// ============================================================================
// Home sections (stored shape)
// ============================================================================

/// An internal link: a label and a page of this store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HomeLink {
    pub label: String,
    /// `/c/…`, `/p/…` or the path of a content page.
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HomeCampaign {
    pub enabled: bool,
    /// Wide image (3:2).
    pub wide_media_id: Option<Uuid>,
    /// Optional mobile image (4:5). Without it, the wide image is cropped.
    pub mobile_media_id: Option<Uuid>,
    pub alt: String,
    pub overline: String,
    pub title: String,
    pub text: String,
    /// One or two links.
    pub links: Vec<HomeLink>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HomeDepartments {
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HomeNewProducts {
    pub enabled: bool,
    pub title: String,
    /// 4 or 8.
    pub count: u32,
}

impl Default for HomeNewProducts {
    fn default() -> Self {
        Self {
            enabled: false,
            title: DEFAULT_NEW_PRODUCTS_TITLE.to_owned(),
            count: 4,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HomeEditorial {
    pub enabled: bool,
    /// Band image (21:9).
    pub media_id: Option<Uuid>,
    pub alt: String,
    pub title: String,
    pub text: String,
    pub link: Option<HomeLink>,
}

/// Image shown when a page of the shop is shared (40:21). Not a section: it never appears on the page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HomeSharing {
    pub media_id: Option<Uuid>,
}

/// The four sections of the home page, in no particular order (the theme's layout orders them), and
/// the sharing image.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HomeSections {
    pub campaign: HomeCampaign,
    pub departments: HomeDepartments,
    pub new_products: HomeNewProducts,
    pub editorial: HomeEditorial,
    pub sharing: HomeSharing,
}

impl HomeSections {
    /// What a store shows before its first save: departments and new products.
    #[must_use]
    pub fn initial() -> Self {
        Self {
            departments: HomeDepartments { enabled: true },
            new_products: HomeNewProducts {
                enabled: true,
                ..HomeNewProducts::default()
            },
            ..Self::default()
        }
    }

    fn media_ids(&self) -> BTreeSet<Uuid> {
        [
            self.campaign.wide_media_id,
            self.campaign.mobile_media_id,
            self.editorial.media_id,
            self.sharing.media_id,
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// Every link with the name of its form field.
    fn links(&self) -> Vec<(String, &HomeLink)> {
        self.campaign
            .links
            .iter()
            .enumerate()
            .map(|(index, link)| (format!("campaign.links.{index}.path"), link))
            .chain(
                self.editorial
                    .link
                    .iter()
                    .map(|link| ("editorial.link.path".to_owned(), link)),
            )
            .collect()
    }

    fn trim(&mut self) {
        let HomeSections {
            campaign,
            new_products,
            editorial,
            ..
        } = self;
        for text in [
            &mut campaign.alt,
            &mut campaign.overline,
            &mut campaign.title,
            &mut campaign.text,
            &mut new_products.title,
            &mut editorial.alt,
            &mut editorial.title,
            &mut editorial.text,
        ] {
            *text = text.trim().to_owned();
        }
        for link in campaign.links.iter_mut().chain(editorial.link.iter_mut()) {
            link.label = link.label.trim().to_owned();
            link.path = link.path.trim().to_owned();
        }
    }

    fn validate(&self) -> Result<(), GelyanError> {
        let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut reject = |field: &str, message: String| {
            fields.entry(field.to_owned()).or_default().push(message);
        };
        for (field, value, max) in [
            ("campaign.alt", &self.campaign.alt, MAX_ALT),
            ("campaign.overline", &self.campaign.overline, MAX_OVERLINE),
            ("campaign.title", &self.campaign.title, MAX_TITLE),
            ("campaign.text", &self.campaign.text, MAX_TEXT),
            ("new_products.title", &self.new_products.title, MAX_TITLE),
            ("editorial.alt", &self.editorial.alt, MAX_ALT),
            ("editorial.title", &self.editorial.title, MAX_TITLE),
            ("editorial.text", &self.editorial.text, MAX_TEXT),
        ] {
            if value.chars().count() > max {
                reject(field, format!("must be at most {max} characters"));
            }
        }
        if self.campaign.enabled && self.campaign.title.is_empty() {
            reject("campaign.title", "is required".to_owned());
        }
        if self.campaign.links.len() > 2 {
            reject("campaign.links", "must contain at most 2 links".to_owned());
        }
        if self.new_products.enabled && self.new_products.title.is_empty() {
            reject("new_products.title", "is required".to_owned());
        }
        if !matches!(self.new_products.count, 4 | 8) {
            reject("new_products.count", "must be 4 or 8".to_owned());
        }
        for (field, link) in self.links() {
            let label = field.replace(".path", ".label");
            if link.label.is_empty() {
                reject(&label, "is required".to_owned());
            } else if link.label.chars().count() > MAX_LABEL {
                reject(&label, format!("must be at most {MAX_LABEL} characters"));
            }
        }
        if fields.is_empty() {
            Ok(())
        } else {
            Err(GelyanError::Validation {
                code: "validation_failed".to_owned(),
                message: "invalid home page content".to_owned(),
                fields,
            })
        }
    }
}

/// Alias path and expected kind of an internal link, or `None` for anything else: another site,
/// a script, a protocol-relative URL, a query string.
fn parse_internal_link(path: &str) -> Option<(&'static str, &str)> {
    let rest = path.strip_prefix('/')?;
    let well_formed = path.len() <= MAX_LINK_PATH
        && !rest.is_empty()
        && rest.split('/').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        });
    if !well_formed {
        return None;
    }
    if let Some(alias) = rest.strip_prefix("c/") {
        Some(("category", alias))
    } else if let Some(alias) = rest.strip_prefix("p/") {
        Some(("product", alias))
    } else {
        Some(("cms_page", rest))
    }
}

/// Public page behind an internal link, as its current canonical path. A renamed page is followed
/// through its redirect. `None` when nothing public answers there.
async fn resolve_internal_link(
    pool: &PgPool,
    store: &ActiveStoreRow,
    path: &str,
) -> Result<Option<String>, GelyanError> {
    let Some((kind, alias)) = parse_internal_link(path) else {
        return Ok(None);
    };
    let Some(row) = sqlx::query!(
        r#"
        SELECT target.target_id AS "target_id!", target.path
        FROM route_aliases asked
        JOIN route_aliases target
          ON target.store_id = asked.store_id
         AND target.path = CASE WHEN asked.http_status = 200 THEN asked.path
                                ELSE asked.redirect_to END
        WHERE asked.store_id = $1 AND asked.path = $2
          AND target.http_status = 200 AND target.target_type = $3
          AND target.target_id IS NOT NULL
        "#,
        store.store_id,
        alias,
        kind,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    else {
        return Ok(None);
    };
    let is_public = match kind {
        "category" => sqlx::query_scalar!(
            r#"
            SELECT EXISTS (
                SELECT 1 FROM categories c
                JOIN category_translations ct ON ct.category_id = c.id AND ct.store_id = $2
                WHERE c.id = $1 AND c.is_active
            ) AS "exists!"
            "#,
            row.target_id,
            store.store_id,
        )
        .fetch_one(pool)
        .await
        .map_err(db_err)?,
        "product" => !load_cards(pool, store, &[row.target_id], CardVisibility::Linked)
            .await?
            .is_empty(),
        _ => crate::cms::resolve_cms_page(pool, store.store_id, row.target_id)
            .await?
            .is_some(),
    };
    Ok(is_public.then(|| match kind {
        "category" => format!("/c/{}", row.path),
        "product" => format!("/p/{}", row.path),
        _ => format!("/{}", row.path),
    }))
}

async fn load_cards(
    pool: &PgPool,
    store: &ActiveStoreRow,
    ids: &[Uuid],
    visibility: CardVisibility,
) -> Result<Vec<StorefrontProductSummary>, GelyanError> {
    load_storefront_cards(
        pool,
        store,
        parse_currency(&store.currency_code)?,
        u32::try_from(store.currency_minor_units).unwrap_or(2),
        ids,
        visibility,
        None,
        false,
    )
    .await
}

/// Newest products of the store by first publication date, with the rules of a category listing.
async fn load_new_products(
    pool: &PgPool,
    store: &ActiveStoreRow,
    count: u32,
) -> Result<Vec<StorefrontProductSummary>, GelyanError> {
    let settings =
        crate::listing::load_store_listing_settings(pool, store.channel_id, store.store_id).await?;
    let (ids, _) = category_listing_ids_sql(
        pool,
        store,
        None,
        SqlListingSort::FirstPublished,
        !settings.show_out_of_stock_products,
        i64::from(count),
        0,
    )
    .await?;
    load_cards(pool, store, &ids, CardVisibility::Catalog).await
}

// ============================================================================
// Public read
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontHomeCampaign {
    pub wide_image: Option<StoredImageView>,
    pub mobile_image: Option<StoredImageView>,
    pub alt: String,
    pub overline: Option<String>,
    pub title: String,
    pub text: Option<String>,
    pub links: Vec<HomeLink>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontHomeDepartment {
    pub label: String,
    /// Canonical category path (without the `/c/` page prefix).
    pub path: String,
    pub image: Option<StoredImageView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontHomeNewProducts {
    pub title: String,
    pub products: Vec<StorefrontProductSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontHomeEditorial {
    pub image: Option<StoredImageView>,
    pub alt: String,
    pub title: Option<String>,
    pub text: Option<String>,
    pub link: Option<HomeLink>,
}

/// Home page as a theme reads it. A section that is off or has nothing to show is absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorefrontHome {
    pub store_name: String,
    /// Layout key as saved. A theme that does not know it uses its own default.
    pub layout_key: String,
    pub campaign: Option<StorefrontHomeCampaign>,
    pub departments: Option<Vec<StorefrontHomeDepartment>>,
    pub new_products: Option<StorefrontHomeNewProducts>,
    pub editorial: Option<StorefrontHomeEditorial>,
    /// Every section was off or empty: `new_products` is filled anyway, to show under the store
    /// name so the page is never blank.
    pub is_fallback: bool,
}

struct SavedHome {
    revision: i64,
    layout_key: String,
    sections: HomeSections,
    updated_at: Option<OffsetDateTime>,
}

async fn load_saved_home(pool: &PgPool, store_id: Uuid) -> Result<SavedHome, GelyanError> {
    let row = sqlx::query!(
        "SELECT revision, layout_key, sections, updated_at FROM store_home_content WHERE store_id = $1",
        store_id,
    )
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;
    Ok(match row {
        Some(row) => SavedHome {
            revision: row.revision,
            layout_key: row.layout_key,
            sections: parse_sections(row.sections)?,
            updated_at: Some(row.updated_at),
        },
        None => SavedHome {
            revision: 0,
            layout_key: DEFAULT_HOME_LAYOUT.to_owned(),
            sections: HomeSections::initial(),
            updated_at: None,
        },
    })
}

fn parse_sections(raw: serde_json::Value) -> Result<HomeSections, GelyanError> {
    serde_json::from_value(raw).map_err(|err| GelyanError::Internal {
        message: format!("invalid saved home sections: {err}"),
    })
}

/// Public home page of a store (`GET /api/store/v1/home`).
pub async fn get_storefront_home(
    pool: &PgPool,
    store_code: Option<&str>,
) -> Result<StorefrontHome, GelyanError> {
    let store = resolve_active_store(pool, store_code).await?;
    let saved = load_saved_home(pool, store.store_id).await?;
    let sections = saved.sections;
    let images = load_home_media(pool, store.store_id, &sections.media_ids()).await?;
    let image = |id: Option<Uuid>| {
        id.and_then(|id| images.iter().find(|media| media.id == id))
            .map(|media| media.image.clone())
    };

    let campaign = if sections.campaign.enabled {
        let section = sections.campaign;
        Some(StorefrontHomeCampaign {
            wide_image: image(section.wide_media_id),
            mobile_image: image(section.mobile_media_id),
            alt: section.alt,
            overline: non_empty(section.overline),
            title: section.title,
            text: non_empty(section.text),
            links: public_links(pool, &store, section.links).await?,
        })
    } else {
        None
    };
    let departments = if sections.departments.enabled {
        Some(load_departments(pool, store.store_id).await?).filter(|items| !items.is_empty())
    } else {
        None
    };
    let new_products = if sections.new_products.enabled {
        let products = load_new_products(pool, &store, sections.new_products.count).await?;
        (!products.is_empty()).then(|| StorefrontHomeNewProducts {
            title: sections.new_products.title.clone(),
            products,
        })
    } else {
        None
    };
    let editorial = if sections.editorial.enabled {
        let section = sections.editorial;
        let link = public_links(pool, &store, section.link.into_iter().collect())
            .await?
            .pop();
        let band = StorefrontHomeEditorial {
            image: image(section.media_id),
            alt: section.alt,
            title: non_empty(section.title),
            text: non_empty(section.text),
            link,
        };
        (band.image.is_some() || band.title.is_some() || band.text.is_some()).then_some(band)
    } else {
        None
    };

    let is_fallback = campaign.is_none()
        && departments.is_none()
        && new_products.is_none()
        && editorial.is_none();
    let new_products = if is_fallback {
        Some(StorefrontHomeNewProducts {
            title: non_empty(sections.new_products.title)
                .unwrap_or_else(|| DEFAULT_NEW_PRODUCTS_TITLE.to_owned()),
            products: load_new_products(pool, &store, sections.new_products.count).await?,
        })
    } else {
        new_products
    };
    Ok(StorefrontHome {
        store_name: store.store_name,
        layout_key: saved.layout_key,
        campaign,
        departments,
        new_products,
        editorial,
        is_fallback,
    })
}

/// Store-wide content every page of a theme may need, next to the home page itself.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreShowcase {
    /// `None` until the merchant uploads one: a theme must not use an image of its own instead.
    pub sharing_image: Option<StoredImageView>,
    /// Canonical path of the published page behind [`SIZE_GUIDE_PATH`] (a renamed page is followed).
    pub size_guide_path: Option<String>,
}

/// Sharing image and size guide of a store (`GET /api/store/v1/bootstrap`). Every page waits for
/// this answer: it reads two rows, and content it cannot read is logged and left out.
pub async fn load_store_showcase(pool: &PgPool, store_id: Uuid) -> StoreShowcase {
    fn optional<T>(store_id: Uuid, what: &str, read: Result<Option<T>, sqlx::Error>) -> Option<T> {
        read.unwrap_or_else(|err| {
            tracing::error!(%store_id, error = %err, "{what} unavailable: left out of the store settings");
            None
        })
    }
    // Only the identifier is read, never the other sections: one of them may have been written by a
    // newer version.
    let image = sqlx::query!(
        r#"
        SELECT m.storage_key, m.width, m.height, m.variants
        FROM store_home_content home
        JOIN store_media m ON m.store_id = home.store_id
             AND m.id::text = home.sections #>> '{sharing,media_id}'
        WHERE home.store_id = $1
        "#,
        store_id,
    )
    .fetch_optional(pool)
    .await;
    // Same rule as a link of the home page: the alias, followed once, then a published page.
    let guide = sqlx::query_scalar!(
        r#"
        SELECT '/' || target.path AS "path!"
        FROM route_aliases asked
        JOIN route_aliases target
          ON target.store_id = asked.store_id
         AND target.path = CASE WHEN asked.http_status = 200 THEN asked.path
                                ELSE asked.redirect_to END
        JOIN cms_pages page ON page.id = target.target_id AND page.store_id = target.store_id
        WHERE asked.store_id = $1 AND asked.path = $2
          AND target.http_status = 200 AND target.target_type = 'cms_page'
          AND page.status = 'published' AND page.current_version_id IS NOT NULL
        "#,
        store_id,
        SIZE_GUIDE_PATH.trim_start_matches('/'),
    )
    .fetch_optional(pool)
    .await;
    StoreShowcase {
        sharing_image: optional(store_id, "sharing image", image).map(|row| {
            StoredImageView::new(&row.storage_key, row.width, row.height, &row.variants)
        }),
        size_guide_path: optional(store_id, "size guide", guide),
    }
}

fn non_empty(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

/// Links whose page is still public, on their current canonical path.
async fn public_links(
    pool: &PgPool,
    store: &ActiveStoreRow,
    links: Vec<HomeLink>,
) -> Result<Vec<HomeLink>, GelyanError> {
    let mut public = Vec::with_capacity(links.len());
    for link in links {
        if let Some(path) = resolve_internal_link(pool, store, &link.path).await? {
            public.push(HomeLink {
                label: link.label,
                path,
            });
        }
    }
    Ok(public)
}

async fn load_departments(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<Vec<StorefrontHomeDepartment>, GelyanError> {
    Ok(load_menu_categories(pool, store_id)
        .await?
        .into_iter()
        .take(HOME_DEPARTMENTS)
        .map(|category| StorefrontHomeDepartment {
            label: category.entry.label,
            path: category.entry.path,
            image: category.image,
        })
        .collect())
}

// ============================================================================
// Admin
// ============================================================================

/// An image uploaded for the home page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreMediaView {
    pub id: Uuid,
    pub image: StoredImageView,
}

/// Home page as edited in the Admin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminHomeContent {
    pub store_id: Uuid,
    /// `0` before the first save.
    pub revision: i64,
    pub layout_key: String,
    pub sections: HomeSections,
    /// Images used by the sections.
    pub media: Vec<StoreMediaView>,
    /// Saved link paths that no longer lead to a public page: the storefront hides them.
    pub broken_link_paths: Vec<String>,
    /// Automatic content of the two sections without images of their own, for the preview.
    pub preview_departments: Vec<StorefrontHomeDepartment>,
    pub preview_products: Vec<StorefrontProductSummary>,
    pub updated_at: Option<OffsetDateTime>,
}

/// Input of a home page save.
#[derive(Debug, Clone)]
pub struct SaveHomeContentInput {
    /// Revision the merchant started from (`0` for the first save).
    pub expected_revision: i64,
    pub layout_key: String,
    pub sections: HomeSections,
    /// The caller said nothing about the sharing image: the saved one stays, and the one in
    /// `sections` is ignored. A client older than this section must not erase it.
    pub keep_sharing: bool,
}

/// Active store edited by an Admin screen, with the row the storefront readers use.
async fn resolve_store_by_id(pool: &PgPool, store_id: Uuid) -> Result<ActiveStoreRow, GelyanError> {
    let code = sqlx::query_scalar!("SELECT code FROM stores WHERE id = $1", store_id)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?
        .ok_or_else(|| GelyanError::NotFound {
            resource: format!("store {store_id}"),
        })?;
    resolve_active_store(pool, Some(&code)).await
}

/// Home page content of a store for its Admin editor.
pub async fn get_admin_home_content(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<AdminHomeContent, GelyanError> {
    let store = resolve_store_by_id(pool, store_id).await?;
    let saved = load_saved_home(pool, store_id).await?;
    let mut broken: BTreeSet<String> = BTreeSet::new();
    for (_, link) in saved.sections.links() {
        if resolve_internal_link(pool, &store, &link.path)
            .await?
            .is_none()
        {
            broken.insert(link.path.clone());
        }
    }
    Ok(AdminHomeContent {
        store_id,
        revision: saved.revision,
        layout_key: saved.layout_key,
        media: load_home_media(pool, store_id, &saved.sections.media_ids()).await?,
        broken_link_paths: broken.into_iter().collect(),
        preview_departments: load_departments(pool, store_id).await?,
        preview_products: load_new_products(pool, &store, 8).await?,
        updated_at: saved.updated_at,
        sections: saved.sections,
    })
}

/// Save the home page. A save that started from an older revision is refused with
/// `409 home_content_conflict` and changes nothing.
pub async fn save_home_content(
    pool: &PgPool,
    store_id: Uuid,
    input: SaveHomeContentInput,
) -> Result<AdminHomeContent, GelyanError> {
    let store = resolve_store_by_id(pool, store_id).await?;
    let layout_key = input.layout_key.trim().to_owned();
    if !is_layout_key(&layout_key) {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid home page layout".to_owned(),
            fields: BTreeMap::from([(
                "layout_key".to_owned(),
                vec!["must be a lowercase key (letters, digits, - and _)".to_owned()],
            )]),
        });
    }
    let mut sections = input.sections;
    sections.trim();
    sections.validate()?;

    // A link the merchant already saved may have lost its page since: it is kept (and shown as
    // broken) so that an unrelated edit still saves. A new link must lead to a public page.
    let previous = load_saved_home(pool, store_id).await?;
    if previous.revision != input.expected_revision {
        return Err(home_conflict(previous.revision));
    }
    if input.keep_sharing {
        sections.sharing = previous.sections.sharing.clone();
    }
    let known_paths: BTreeSet<&str> = previous
        .sections
        .links()
        .into_iter()
        .map(|(_, link)| link.path.as_str())
        .collect();
    let mut invalid: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (field, link) in sections.links() {
        if !known_paths.contains(link.path.as_str())
            && resolve_internal_link(pool, &store, &link.path)
                .await?
                .is_none()
        {
            invalid.insert(
                field,
                vec!["must be a published page of this store (/c/…, /p/… or a page)".to_owned()],
            );
        }
    }
    if !invalid.is_empty() {
        return Err(GelyanError::Validation {
            code: "invalid_internal_link".to_owned(),
            message: "a home page link must lead to a published page of this store".to_owned(),
            fields: invalid,
        });
    }

    let media_ids: Vec<Uuid> = sections.media_ids().into_iter().collect();
    let sections_json = serde_json::to_value(&sections).map_err(|err| GelyanError::Internal {
        message: format!("failed to serialize home sections: {err}"),
    })?;

    let mut tx = pool.begin().await.map_err(db_err)?;
    // The home row is locked before any image: two saves queue here, and the second one reads a
    // newer revision instead of waiting for the images of the first (deadlock).
    let saved = if input.expected_revision == 0 {
        sqlx::query!(
            r#"
            INSERT INTO store_home_content (store_id, revision, layout_key, sections)
            VALUES ($1, 1, $2, $3)
            ON CONFLICT (store_id) DO NOTHING
            "#,
            store_id,
            layout_key,
            sections_json,
        )
        .execute(&mut *tx)
        .await
    } else {
        sqlx::query!(
            r#"
            UPDATE store_home_content
            SET revision = revision + 1, layout_key = $3, sections = $4, updated_at = now()
            WHERE store_id = $1 AND revision = $2
            "#,
            store_id,
            input.expected_revision,
            layout_key,
            sections_json,
        )
        .execute(&mut *tx)
        .await
    }
    .map_err(db_err)?
    .rows_affected();
    if saved == 0 {
        tx.rollback().await.map_err(db_err)?;
        return Err(home_conflict(
            load_saved_home(pool, store_id).await?.revision,
        ));
    }

    // Held until the commit: a concurrent delete of one of these images waits, then sees the save.
    let owned = sqlx::query_scalar!(
        "SELECT id FROM store_media WHERE store_id = $1 AND id = ANY($2) ORDER BY id FOR SHARE",
        store_id,
        &media_ids,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    if owned.len() != media_ids.len() {
        return Err(GelyanError::Validation {
            code: "unknown_home_media".to_owned(),
            message: "a home page image no longer exists: upload it again".to_owned(),
            fields: BTreeMap::new(),
        });
    }

    // Images this save replaced, and old uploads nobody saved.
    let replaced: Vec<Uuid> = previous.sections.media_ids().into_iter().collect();
    let removed = sqlx::query!(
        r#"
        DELETE FROM store_media
        WHERE store_id = $1 AND NOT (id = ANY($2))
          AND (id = ANY($3) OR created_at < now() - $4::int * INTERVAL '1 hour')
        RETURNING storage_key, variants
        "#,
        store_id,
        &media_ids,
        &replaced,
        UNUSED_MEDIA_HOURS,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    for old in removed {
        MediaCleanup {
            keys: media_storage_keys(&old.storage_key, &old.variants),
            primary: old.storage_key,
        }
        .enqueue(&mut *tx, REPLACED_IMAGE_CLEANUP_DELAY_MINUTES)
        .await?;
    }
    tx.commit().await.map_err(db_err)?;
    get_admin_home_content(pool, store_id).await
}

/// Store an image for the home page. It is shown once a saved section uses it.
pub async fn upload_home_media(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    store_id: Uuid,
    raw_bytes: Vec<u8>,
) -> Result<StoreMediaView, GelyanError> {
    resolve_store_by_id(pool, store_id).await?;
    let encoded =
        process_uploaded_image_set_off_runtime(raw_bytes, MediaEncodingOptions::home()).await?;
    store_home_media(pool, storage, store_id, encoded).await
}

/// Second half of [`upload_home_media`], for an image that is already encoded.
pub(crate) async fn store_home_media(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    store_id: Uuid,
    encoded: EncodedMediaSet,
) -> Result<StoreMediaView, GelyanError> {
    let id = Uuid::now_v7();
    let storage_key = format!("stores/{store_id}/{id}.{}", encoded.main.extension);
    let stored = store_media_set(storage, &storage_key, encoded).await?;
    if let Err(err) = sqlx::query!(
        r#"
        INSERT INTO store_media (id, store_id, storage_key, mime_type, width, height, variants)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        "#,
        id,
        store_id,
        storage_key,
        stored.mime_type,
        stored.width,
        stored.height,
        stored.variants_json,
    )
    .execute(pool)
    .await
    {
        delete_blobs(storage, &stored.written_keys).await;
        return Err(db_err(err));
    }
    Ok(StoreMediaView {
        id,
        image: StoredImageView::new(
            &storage_key,
            stored.width,
            stored.height,
            &stored.variants_json,
        ),
    })
}

async fn load_home_media(
    pool: &PgPool,
    store_id: Uuid,
    ids: &BTreeSet<Uuid>,
) -> Result<Vec<StoreMediaView>, GelyanError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = ids.iter().copied().collect();
    Ok(sqlx::query!(
        r#"
        SELECT id, storage_key, width, height, variants
        FROM store_media WHERE store_id = $1 AND id = ANY($2) ORDER BY id
        "#,
        store_id,
        &ids,
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?
    .into_iter()
    .map(|row| StoreMediaView {
        id: row.id,
        image: StoredImageView::new(&row.storage_key, row.width, row.height, &row.variants),
    })
    .collect())
}

/// Same rule as the `store_home_content.layout_key` constraint.
fn is_layout_key(key: &str) -> bool {
    key.len() <= 64
        && key.starts_with(|c: char| c.is_ascii_lowercase())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

fn home_conflict(current_revision: i64) -> GelyanError {
    GelyanError::ConflictDetail {
        code: "home_content_conflict".to_owned(),
        message: "the home page was saved by someone else: reload it before saving".to_owned(),
        extensions: BTreeMap::from([(
            "current_revision".to_owned(),
            serde_json::json!(current_revision),
        )]),
    }
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "store home database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn d2_only_internal_paths_are_links() {
        assert_eq!(
            parse_internal_link("/c/homme/chemises"),
            Some(("category", "homme/chemises"))
        );
        assert_eq!(parse_internal_link("/p/gilet"), Some(("product", "gilet")));
        assert_eq!(
            parse_internal_link("/notre-histoire"),
            Some(("cms_page", "notre-histoire"))
        );
        for refused in [
            "",
            "/",
            "//evil.example",
            "/\\evil.example",
            "https://evil.example/c/homme",
            "javascript:alert(1)",
            "/c/homme?next=//evil.example",
            "/c/../admin",
            "/c/ homme",
            "c/homme",
            "mailto:a@b.fr",
        ] {
            assert_eq!(parse_internal_link(refused), None, "{refused}");
        }
    }

    #[test]
    fn layout_keys_are_free_but_well_formed() {
        for key in ["campaign", "catalogue", "story", "my_theme-2"] {
            assert!(is_layout_key(key), "{key}");
        }
        for key in ["", "2x", "Campaign", "a b", "é"] {
            assert!(!is_layout_key(key), "{key}");
        }
    }
}

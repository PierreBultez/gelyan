//! Sitemap generation following the sitemaps.org protocol (`docs/specs/legal-cms-sitemap-and-contact.md §3`).
//!
//! Only indexable public URLs are listed. Files are written to public media storage under
//! `sitemaps/<store code>/`: run-specific child files first, then the `sitemap.xml` index, so a
//! failed generation leaves the previous index and its children in place. `sitemap_runs` records
//! every attempt.

use std::collections::BTreeSet;
use std::net::IpAddr;
use std::time::Duration as StdDuration;

use gelyan_ext::MediaStorage;
use gelyan_types::GelyanError;
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};
use time::{OffsetDateTime, UtcOffset};
use uuid::Uuid;

/// Maximum URLs per sitemap file: 45,000 keeps a margin under the protocol's 50,000.
pub const MAX_URLS_PER_FILE: usize = 45_000;
/// Maximum uncompressed size of one sitemap file (50 MiB).
pub const MAX_SITEMAP_BYTES: usize = 50 * 1024 * 1024;
/// Minimum delay between two sitemap builds for one store.
pub const SITEMAP_MIN_INTERVAL: StdDuration = StdDuration::from_secs(15 * 60);
/// Daily sitemap refresh interval.
pub const SITEMAP_DAILY_INTERVAL: StdDuration = StdDuration::from_secs(24 * 3600);
/// Old child files stay available while an index cached by a browser or proxy may still point
/// to them. This is longer than the public sitemap cache lifetime.
pub const SITEMAP_GARBAGE_GRACE: StdDuration = StdDuration::from_secs(3600);
/// Queue job type of a storefront sitemap build.
pub const JOB_TYPE_CMS_SITEMAP_BUILD: &str = "cms.sitemap_build";
pub const SITEMAP_STORAGE_PREFIX: &str = "sitemaps";

/// One URL of a sitemap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SitemapUrl {
    pub loc: String,
    pub lastmod: OffsetDateTime,
    pub image: Option<String>,
}

/// One generated XML file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SitemapFile {
    pub name: String,
    pub bytes: Vec<u8>,
}

/// Result of one successful sitemap generation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SitemapRunResult {
    pub run_id: Uuid,
    pub url_count: i64,
    pub file_count: i64,
    pub file_names: Vec<String>,
}

/// XML text/attribute escaping.
#[must_use]
pub fn xml_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

fn w3c(ts: OffsetDateTime) -> String {
    ts.to_offset(UtcOffset::UTC)
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_owned())
}

fn render_url(url: &SitemapUrl) -> String {
    let mut out = String::new();
    out.push_str("<url><loc>");
    out.push_str(&xml_escape(&url.loc));
    out.push_str("</loc><lastmod>");
    out.push_str(&w3c(url.lastmod));
    out.push_str("</lastmod>");
    if let Some(image) = &url.image {
        out.push_str("<image:image><image:loc>");
        out.push_str(&xml_escape(image));
        out.push_str("</image:loc></image:image>");
    }
    out.push_str("</url>\n");
    out
}

/// Build the child sitemap files and the index for one store.
///
/// `run_id` names the child files so that a failed generation never overwrites the children the
/// current index points to. Empty input still produces a valid index with one empty urlset
/// (the home page is always collected by [`collect_store_urls`]).
#[must_use]
pub fn build_sitemap_files(
    base_url: &str,
    urls: &[SitemapUrl],
    run_id: Uuid,
    generated_at: OffsetDateTime,
) -> Vec<SitemapFile> {
    let origin = base_url.trim_end_matches('/').to_owned();
    let mut children: Vec<(String, String)> = Vec::new();
    let mut current = String::new();
    let mut current_count = 0_usize;
    let mut child_index = 1_usize;
    let run_prefix = run_id.simple().to_string();
    let mut flush = |current: &mut String, current_count: &mut usize, child_index: &mut usize| {
        if current.is_empty() && *current_count == 0 {
            return;
        }
        let mut xml = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\" xmlns:image=\"http://www.google.com/schemas/sitemap-image/1.1\">\n",
        );
        xml.push_str(current);
        xml.push_str("</urlset>\n");
        let name = format!("sitemap-{run_prefix}-{}.xml", *child_index);
        children.push((name, xml));
        current.clear();
        *current_count = 0;
        *child_index += 1;
    };

    for url in urls {
        let entry = render_url(url);
        if !current.is_empty()
            && (current_count >= MAX_URLS_PER_FILE
                || current.len().saturating_add(entry.len())
                    > MAX_SITEMAP_BYTES.saturating_sub(256))
        {
            flush(&mut current, &mut current_count, &mut child_index);
        }
        current.push_str(&entry);
        current_count += 1;
    }
    flush(&mut current, &mut current_count, &mut child_index);
    if children.is_empty() {
        let xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\" xmlns:image=\"http://www.google.com/schemas/sitemap-image/1.1\">\n</urlset>\n".to_owned();
        children.push((format!("sitemap-{run_prefix}-1.xml"), xml));
    }
    let mut files: Vec<SitemapFile> = Vec::new();
    let mut index = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
    );
    for (name, xml) in children {
        index.push_str("<sitemap><loc>");
        index.push_str(&xml_escape(&format!("{origin}/{name}")));
        index.push_str("</loc><lastmod>");
        // The index date is the time this file generation was produced, not the newest URL
        // inside it: a new file name is itself a new sitemap resource, and removing an URL must
        // not make an incremental reader think it went back in time.
        index.push_str(&w3c(generated_at));
        index.push_str("</lastmod></sitemap>\n");
        files.push(SitemapFile {
            name,
            bytes: xml.into_bytes(),
        });
    }
    index.push_str("</sitemapindex>\n");
    files.push(SitemapFile {
        name: "sitemap.xml".to_owned(),
        bytes: index.into_bytes(),
    });
    files
}

/// Store title/base URL target used by the storefront server for a request host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorefrontHostStore {
    pub store_id: Uuid,
    pub store_code: String,
    pub base_url: String,
    pub is_active: bool,
}

fn normalize_host(raw: &str) -> String {
    let raw = raw
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(raw);
    if let Ok(ip) = raw.parse::<IpAddr>() {
        return ip.to_string();
    }
    raw.trim_end_matches('.').to_ascii_lowercase()
}

fn parse_request_authority(raw: &str) -> Option<(String, Option<u16>)> {
    let raw = raw.trim().trim_end_matches('.');
    if raw.is_empty() {
        return None;
    }
    if let Some(rest) = raw.strip_prefix('[') {
        let (host, tail) = rest.split_once(']')?;
        let port = if tail.is_empty() {
            None
        } else {
            let port = tail.strip_prefix(':')?;
            Some(port.parse::<u16>().ok().filter(|p| *p > 0)?)
        };
        return Some((normalize_host(host), port));
    }
    if raw.matches(':').count() > 1 {
        return None;
    }
    let (host, port) = match raw.rsplit_once(':') {
        Some((host, port)) => {
            if host.is_empty() || port.is_empty() {
                return None;
            }
            (host, Some(port.parse::<u16>().ok().filter(|p| *p > 0)?))
        }
        None => (raw, None),
    };
    if host.is_empty() || host.contains('[') || host.contains(']') {
        return None;
    }
    Some((normalize_host(host), port))
}

fn host_matches(base_url: &str, request_host: &str) -> bool {
    let Ok(url) = url::Url::parse(base_url) else {
        return false;
    };
    let Some(base_host) = url.host_str() else {
        return false;
    };
    let Some((request_host, request_port)) = parse_request_authority(request_host) else {
        return false;
    };
    if normalize_host(base_host) != request_host {
        return false;
    }
    let Some(base_port) = url.port_or_known_default() else {
        return false;
    };
    let scheme_default = match url.scheme() {
        "http" => 80,
        "https" => 443,
        _ => return false,
    };
    request_port.unwrap_or(scheme_default) == base_port
}

/// Resolve the active store matching a public host. Unknown hosts return `None` and never
/// reveal another store.
pub async fn store_for_host(
    pool: &PgPool,
    host: &str,
) -> Result<Option<StorefrontHostStore>, GelyanError> {
    if host.trim().is_empty() || host.chars().any(char::is_control) {
        return Ok(None);
    }
    let rows = sqlx::query(
        "SELECT s.id, s.code, s.base_url, s.is_active
         FROM stores s JOIN channels c ON c.id = s.channel_id
         WHERE s.is_active AND c.is_active
         ORDER BY s.is_default DESC, s.code ASC",
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    for row in rows {
        let base_url: String = row.try_get("base_url").map_err(db_err)?;
        if host_matches(&base_url, host) {
            return Ok(Some(StorefrontHostStore {
                store_id: row.try_get("id").map_err(db_err)?,
                store_code: row.try_get("code").map_err(db_err)?,
                base_url,
                is_active: true,
            }));
        }
    }
    Ok(None)
}

/// Collect every indexable URL of one store.
pub async fn collect_store_urls(
    pool: &PgPool,
    store_id: Uuid,
) -> Result<(String, Vec<SitemapUrl>), GelyanError> {
    let store = sqlx::query(
        "SELECT s.base_url, s.updated_at, s.root_category_id, s.channel_id,
                le.updated_at AS legal_updated_at
         FROM stores s
         JOIN channels c ON c.id = s.channel_id
         JOIN legal_entities le ON le.id = c.legal_entity_id
         WHERE s.id = $1",
    )
    .bind(store_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("store '{store_id}'"),
    })?;
    let base_url: String = store.try_get("base_url").map_err(db_err)?;
    let origin = base_url.trim_end_matches('/').to_owned();
    let store_updated_at: OffsetDateTime = store.try_get("updated_at").map_err(db_err)?;
    let channel_id: Uuid = store.try_get("channel_id").map_err(db_err)?;
    let legal_updated_at: Option<OffsetDateTime> =
        store.try_get("legal_updated_at").map_err(db_err)?;
    let root_category_id: Option<Uuid> = store.try_get("root_category_id").map_err(db_err)?;
    let home_lastmod = latest(store_updated_at, legal_updated_at);
    let core_cms_updated_at: Option<OffsetDateTime> = sqlx::query_scalar(
        "SELECT max(updated_at) FROM config_values
         WHERE module_id = 'core_cms'
           AND ((scope_type = 'global')
             OR (scope_type = 'channel' AND scope_id = $2)
             OR (scope_type = 'store' AND scope_id = $1))",
    )
    .bind(store_id)
    .bind(channel_id)
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    let shipping_updated_at: Option<OffsetDateTime> = sqlx::query_scalar(
        "SELECT max(updated_at) FROM config_values
         WHERE module_id LIKE 'shipping%'
           AND ((scope_type = 'global')
             OR (scope_type = 'channel' AND scope_id = $2)
             OR (scope_type = 'store' AND scope_id = $1))",
    )
    .bind(store_id)
    .bind(channel_id)
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    let terms_updated_at: Option<OffsetDateTime> =
        sqlx::query_scalar("SELECT updated_at FROM store_terms_current WHERE store_id = $1")
            .bind(store_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
    let root_path: Option<String> = if let Some(root_id) = root_category_id {
        sqlx::query_scalar("SELECT path::text FROM categories WHERE id = $1")
            .bind(root_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?
    } else {
        None
    };
    let mut urls = Vec::new();
    urls.push(SitemapUrl {
        loc: format!("{origin}/"),
        lastmod: home_lastmod,
        image: None,
    });
    let categories = sqlx::query(
        "SELECT ra.path, c.updated_at
         FROM route_aliases ra
         JOIN categories c ON c.id = ra.target_id
         WHERE ra.store_id = $1 AND ra.target_type = 'category' AND ra.http_status = 200
           AND c.is_active
           AND EXISTS (SELECT 1 FROM category_translations ct
                       WHERE ct.category_id = c.id AND ct.store_id = ra.store_id)
           AND ($2::text IS NULL OR c.path <@ $2::ltree)
         ORDER BY ra.path",
    )
    .bind(store_id)
    .bind(&root_path)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    for row in categories {
        let path: String = row.try_get("path").map_err(db_err)?;
        urls.push(SitemapUrl {
            loc: format!("{origin}/c/{path}"),
            lastmod: row.try_get("updated_at").map_err(db_err)?,
            image: None,
        });
    }
    let products = sqlx::query(
        "SELECT ra.path,
                GREATEST(
                    p.updated_at,
                    COALESCE(price.lastmod, p.updated_at),
                    COALESCE(promo.lastmod, p.updated_at),
                    COALESCE((SELECT max(ii.updated_at) FROM inventory_items ii
                              WHERE ii.product_id = p.id), p.updated_at),
                    COALESCE(img.created_at, p.updated_at)
                ) AS lastmod,
                img.storage_key
         FROM route_aliases ra
         JOIN products p ON p.id = ra.target_id
         JOIN stores s ON s.id = ra.store_id
         JOIN channels c ON c.id = s.channel_id
         JOIN product_translations pt ON pt.product_id = p.id AND pt.store_id = ra.store_id
         JOIN product_channels pc ON pc.product_id = p.id AND pc.channel_id = s.channel_id AND pc.is_enabled
         LEFT JOIN LATERAL (
             SELECT max(x.boundary) AS lastmod
             FROM (
                 SELECT pp.updated_at AS boundary
                 FROM product_prices pp
                 WHERE pp.product_id = p.id AND pp.channel_id = s.channel_id
                   AND pp.customer_group_id IS NULL
                   AND pp.currency_code = c.base_currency
                   AND pp.min_qty = 1
                   AND pp.valid_period @> now()
                 UNION ALL
                 SELECT lower(pp.valid_period)
                 FROM product_prices pp
                 WHERE pp.product_id = p.id AND pp.channel_id = s.channel_id
                   AND pp.customer_group_id IS NULL
                   AND pp.currency_code = c.base_currency
                   AND pp.min_qty = 1
                   AND lower(pp.valid_period) <= now()
                 UNION ALL
                 SELECT upper(pp.valid_period)
                 FROM product_prices pp
                 WHERE pp.product_id = p.id AND pp.channel_id = s.channel_id
                   AND pp.customer_group_id IS NULL
                   AND pp.currency_code = c.base_currency
                   AND pp.min_qty = 1
                   AND NOT upper_inf(pp.valid_period)
                   AND upper(pp.valid_period) <= now()
             ) x
         ) price ON TRUE
         LEFT JOIN LATERAL (
             SELECT max(x.boundary) AS lastmod
             FROM (
                 SELECT pr.created_at AS boundary
                 FROM product_promotions pr
                 WHERE pr.product_id = p.id AND pr.channel_id = s.channel_id
                   AND pr.customer_group_id IS NULL
                   AND pr.currency_code = c.base_currency
                   AND pr.valid_period @> now()
                 UNION ALL
                 SELECT lower(pr.valid_period)
                 FROM product_promotions pr
                 WHERE pr.product_id = p.id AND pr.channel_id = s.channel_id
                   AND pr.customer_group_id IS NULL
                   AND pr.currency_code = c.base_currency
                   AND lower(pr.valid_period) <= now()
                 UNION ALL
                 SELECT upper(pr.valid_period)
                 FROM product_promotions pr
                 WHERE pr.product_id = p.id AND pr.channel_id = s.channel_id
                   AND pr.customer_group_id IS NULL
                   AND pr.currency_code = c.base_currency
                   AND NOT upper_inf(pr.valid_period)
                   AND upper(pr.valid_period) <= now()
             ) x
         ) promo ON TRUE
         LEFT JOIN LATERAL (
             SELECT 1 AS present
             FROM product_prices pp
             WHERE pp.product_id = p.id AND pp.channel_id = s.channel_id
               AND pp.customer_group_id IS NULL
               AND pp.currency_code = c.base_currency
               AND pp.min_qty = 1
               AND pp.valid_period @> now()
             LIMIT 1
         ) public_price ON TRUE
         LEFT JOIN LATERAL (
             SELECT storage_key, created_at FROM product_media
             WHERE product_id = p.id
             ORDER BY (role = 'main') DESC, position ASC, created_at ASC
             LIMIT 1
         ) img ON TRUE
         WHERE ra.store_id = $1 AND ra.target_type = 'product' AND ra.http_status = 200
           AND p.status = 'active'
           AND p.visibility IN ('catalog_search', 'catalog', 'search')
           AND (p.product_type = 'configurable' OR public_price.present = 1)
         ORDER BY ra.path",
    )
    .bind(store_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    for row in products {
        let path: String = row.try_get("path").map_err(db_err)?;
        let image: Option<String> = row.try_get("storage_key").map_err(db_err)?;
        urls.push(SitemapUrl {
            loc: format!("{origin}/p/{path}"),
            lastmod: row.try_get("lastmod").map_err(db_err)?,
            image: image.map(|key| format!("{origin}/media/{}", key.trim_start_matches('/'))),
        });
    }
    // CMS pages: published free pages and live system pages, never noindex.
    let pages = sqlx::query(
        "SELECT ra.path, p.page_key,
                GREATEST(COALESCE(v.published_at, p.updated_at), p.updated_at) AS lastmod
         FROM cms_pages p
         JOIN route_aliases ra
           ON ra.store_id = p.store_id AND ra.target_type = 'cms_page'
          AND ra.target_id = p.id AND ra.http_status = 200
         LEFT JOIN cms_page_versions v ON v.id = p.current_version_id
         WHERE p.store_id = $1 AND p.noindex = FALSE
           AND (p.status = 'published' OR p.page_key IS NOT NULL)
         ORDER BY ra.path",
    )
    .bind(store_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    for row in pages {
        let path: String = row.try_get("path").map_err(db_err)?;
        let page_key: Option<String> = row.try_get("page_key").map_err(db_err)?;
        let extra = match page_key.as_deref() {
            Some("terms_of_sale") => max_time(&[Some(store_updated_at), terms_updated_at]),
            Some("privacy_policy") => max_time(&[
                Some(store_updated_at),
                legal_updated_at,
                core_cms_updated_at,
                shipping_updated_at,
            ]),
            Some("delivery_returns") => max_time(&[
                Some(store_updated_at),
                core_cms_updated_at,
                shipping_updated_at,
            ]),
            Some("contact") => max_time(&[
                Some(store_updated_at),
                legal_updated_at,
                core_cms_updated_at,
            ]),
            Some("legal_notice") => max_time(&[Some(store_updated_at), legal_updated_at]),
            Some("cookies") => max_time(&[Some(store_updated_at), core_cms_updated_at]),
            Some("legal_guarantees") => Some(store_updated_at),
            _ => None,
        };
        urls.push(SitemapUrl {
            loc: format!("{origin}/{}", path.trim_start_matches('/')),
            lastmod: latest(row.try_get("lastmod").map_err(db_err)?, extra),
            image: None,
        });
    }
    Ok((origin, urls))
}

fn latest(base: OffsetDateTime, candidate: Option<OffsetDateTime>) -> OffsetDateTime {
    candidate.filter(|value| *value > base).unwrap_or(base)
}

fn max_time(values: &[Option<OffsetDateTime>]) -> Option<OffsetDateTime> {
    values
        .iter()
        .flatten()
        .copied()
        .reduce(|current, value| current.max(value))
}

fn child_names_from_index(xml: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<loc>") {
        let after = &rest[start + 5..];
        let Some(end) = after.find("</loc>") else {
            break;
        };
        let loc = &after[..end];
        if let Some((_, name)) = loc.rsplit_once('/')
            && is_valid_sitemap_file_name(name)
        {
            names.insert(name.to_owned());
        }
        rest = &after[end + 6..];
    }
    names
}

/// Closed list of generated child sitemap file names (`sitemap-<run uuid>-<n>.xml`).
#[must_use]
pub fn is_valid_sitemap_file_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("sitemap-") else {
        return false;
    };
    let Some((run, n)) = rest.split_once('-') else {
        return false;
    };
    let Some(n) = n.strip_suffix(".xml") else {
        return false;
    };
    run.len() == 32
        && run.bytes().all(|b| b.is_ascii_hexdigit())
        && !n.is_empty()
        && n.len() <= 6
        && !n.starts_with('0')
        && n.bytes().all(|b| b.is_ascii_digit())
}

fn garbage_delete_after(now: OffsetDateTime) -> OffsetDateTime {
    now + time::Duration::seconds(i64::try_from(SITEMAP_GARBAGE_GRACE.as_secs()).unwrap_or(3600))
}

async fn track_sitemap_garbage(
    pool: &PgPool,
    store_id: Uuid,
    names: &BTreeSet<String>,
    delete_after: OffsetDateTime,
) -> Result<(), GelyanError> {
    for name in names {
        if !is_valid_sitemap_file_name(name) {
            continue;
        }
        sqlx::query(
            "INSERT INTO sitemap_garbage (store_id, file_name, delete_after)
             VALUES ($1, $2, $3)
             ON CONFLICT (store_id, file_name) DO UPDATE
             SET delete_after = GREATEST(sitemap_garbage.delete_after, EXCLUDED.delete_after)",
        )
        .bind(store_id)
        .bind(name)
        .bind(delete_after)
        .execute(pool)
        .await
        .map_err(db_err)?;
    }
    Ok(())
}

async fn remove_sitemap_garbage(
    pool: &PgPool,
    store_id: Uuid,
    names: &BTreeSet<String>,
) -> Result<(), GelyanError> {
    for name in names {
        sqlx::query("DELETE FROM sitemap_garbage WHERE store_id = $1 AND file_name = $2")
            .bind(store_id)
            .bind(name)
            .execute(pool)
            .await
            .map_err(db_err)?;
    }
    Ok(())
}

/// Remove old children only after their grace period. A cached index that still points to them
/// therefore keeps working. Names referenced by the current (`protected`) index are dropped
/// from the garbage table; they are live files, not garbage.
async fn cleanup_sitemap_garbage(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    store_id: Uuid,
    prefix: &str,
    protected: &BTreeSet<String>,
    now: OffsetDateTime,
) -> Result<(), GelyanError> {
    let rows: Vec<(String, OffsetDateTime)> =
        sqlx::query_as("SELECT file_name, delete_after FROM sitemap_garbage WHERE store_id = $1")
            .bind(store_id)
            .fetch_all(pool)
            .await
            .map_err(db_err)?;
    for (name, delete_after) in rows {
        if protected.contains(&name) {
            sqlx::query("DELETE FROM sitemap_garbage WHERE store_id = $1 AND file_name = $2")
                .bind(store_id)
                .bind(&name)
                .execute(pool)
                .await
                .map_err(db_err)?;
            continue;
        }
        if delete_after > now || !is_valid_sitemap_file_name(&name) {
            continue;
        }
        match storage.delete(&format!("{prefix}{name}")).await {
            Ok(()) => {
                sqlx::query("DELETE FROM sitemap_garbage WHERE store_id = $1 AND file_name = $2")
                    .bind(store_id)
                    .bind(&name)
                    .execute(pool)
                    .await
                    .map_err(db_err)?;
            }
            Err(err) => {
                tracing::warn!(%err, store_id = %store_id, file = %name, "could not delete stale sitemap child");
            }
        }
    }
    Ok(())
}

/// A known build failure can remove the children it wrote before the index was replaced. If the
/// index was already replaced, the file is still current and only its garbage marker is removed.
async fn cleanup_failed_sitemap_run(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    store_id: Uuid,
    prefix: &str,
    run_id: Uuid,
) -> Result<(), GelyanError> {
    let pattern = format!("sitemap-{}-%.xml", run_id.simple());
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT file_name FROM sitemap_garbage
         WHERE store_id = $1 AND file_name LIKE $2",
    )
    .bind(store_id)
    .bind(pattern)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    if names.is_empty() {
        return Ok(());
    }
    let current = storage
        .get(&format!("{prefix}sitemap.xml"))
        .await?
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .map(|xml| child_names_from_index(&xml))
        .unwrap_or_default();
    for name in names {
        if !current.contains(&name) {
            match storage.delete(&format!("{prefix}{name}")).await {
                Ok(()) => {}
                Err(err) => {
                    tracing::warn!(%err, store_id = %store_id, file = %name, "could not delete failed sitemap child");
                    continue;
                }
            }
        }
        sqlx::query("DELETE FROM sitemap_garbage WHERE store_id = $1 AND file_name = $2")
            .bind(store_id)
            .bind(&name)
            .execute(pool)
            .await
            .map_err(db_err)?;
    }
    Ok(())
}

/// Build and store the sitemap of one store. On failure the previous index and child files stay
/// in place; the failed attempt is recorded in `sitemap_runs`.
pub async fn build_and_store_sitemap(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    store_id: Uuid,
    now: OffsetDateTime,
) -> Result<SitemapRunResult, GelyanError> {
    let run_id: Uuid = sqlx::query_scalar(
        "INSERT INTO sitemap_runs (store_id, started_at, status) VALUES ($1, $2, 'running') RETURNING id",
    )
    .bind(store_id)
    .bind(now)
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    let outcome = async {
        let store_code: String = sqlx::query_scalar("SELECT code FROM stores WHERE id = $1")
            .bind(store_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?
            .ok_or_else(|| GelyanError::NotFound {
                resource: format!("store '{store_id}'"),
            })?;
        if !crate::media::validate_storage_key(&format!("sitemaps/{store_code}/sitemap.xml"))
            .is_ok()
            || store_code.contains('/')
            || store_code.contains("..")
        {
            return Err(GelyanError::Internal {
                message: "store code cannot form a sitemap storage key".to_owned(),
            });
        }
        let (base_url, urls) = collect_store_urls(pool, store_id).await?;
        let files = build_sitemap_files(&base_url, &urls, run_id, now);
        let prefix = format!("sitemaps/{store_code}/");
        // Load the current index before replacing it. Its children are the only ones that may
        // still be referenced by a cached index.
        let old_children = storage
            .get(&format!("{prefix}sitemap.xml"))
            .await?
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map(|xml| child_names_from_index(&xml))
            .unwrap_or_default();
        let new_names: BTreeSet<String> = files
            .iter()
            .filter(|file| file.name != "sitemap.xml")
            .map(|file| file.name.clone())
            .collect();
        let old_to_delete: BTreeSet<String> =
            old_children.difference(&new_names).cloned().collect();
        let delete_after = garbage_delete_after(now);
        cleanup_sitemap_garbage(pool, storage, store_id, &prefix, &old_children, now).await?;
        // Track the children before writing them (a crash leaves a cleanup marker) and the old
        // children before swapping the index (a cached index may still serve them).
        track_sitemap_garbage(pool, store_id, &new_names, delete_after).await?;
        track_sitemap_garbage(pool, store_id, &old_to_delete, delete_after).await?;
        for file in &files {
            if !is_valid_sitemap_file_name(&file.name) && file.name != "sitemap.xml" {
                return Err(GelyanError::Internal {
                    message: "generated sitemap file name rejected".to_owned(),
                });
            }
            if file.bytes.len() > MAX_SITEMAP_BYTES {
                return Err(GelyanError::Internal {
                    message: format!("sitemap file '{}' exceeds 50 MB", file.name),
                });
            }
            let key = format!("{prefix}{}", file.name);
            // The index is written last so a failure before it leaves the old index (and the
            // children it references) untouched.
            if file.name != "sitemap.xml" {
                storage
                    .put(&key, file.bytes.clone(), "application/xml")
                    .await?;
            }
        }
        if let Some(index) = files.iter().find(|f| f.name == "sitemap.xml") {
            storage
                .put(
                    &format!("{prefix}sitemap.xml"),
                    index.bytes.clone(),
                    "application/xml",
                )
                .await?;
        }
        // The new index now references these children: they are live, not garbage.
        remove_sitemap_garbage(pool, store_id, &new_names).await?;
        let url_count = i64::try_from(urls.len()).unwrap_or(i64::MAX);
        let file_count = i64::try_from(files.len()).unwrap_or(i64::MAX);
        sqlx::query(
            "UPDATE sitemap_runs
             SET finished_at = now(), url_count = $2, file_count = $3, status = 'succeeded'
             WHERE id = $1",
        )
        .bind(run_id)
        .bind(url_count)
        .bind(file_count)
        .execute(pool)
        .await
        .map_err(db_err)?;
        Ok::<_, GelyanError>(SitemapRunResult {
            run_id,
            url_count,
            file_count,
            file_names: files.into_iter().map(|f| f.name).collect(),
        })
    }
    .await;
    if outcome.is_err() {
        if let Ok(Some(store_code)) =
            sqlx::query_scalar::<_, String>("SELECT code FROM stores WHERE id = $1")
                .bind(store_id)
                .fetch_optional(pool)
                .await
            && crate::media::validate_storage_key(&format!("sitemaps/{store_code}/sitemap.xml"))
                .is_ok()
            && !store_code.contains('/')
            && !store_code.contains("..")
        {
            let prefix = format!("sitemaps/{store_code}/");
            if let Err(err) =
                cleanup_failed_sitemap_run(pool, storage, store_id, &prefix, run_id).await
            {
                tracing::warn!(%err, store_id = %store_id, "failed to clean a failed sitemap run");
            }
        }
        let _ = sqlx::query(
            "UPDATE sitemap_runs SET finished_at = now(), status = 'failed' WHERE id = $1",
        )
        .bind(run_id)
        .execute(pool)
        .await;
    }
    outcome
}

/// Enqueue a sitemap build for one store, deduplicated: at most one build every 15 minutes
/// and one pending job per store.
pub async fn enqueue_sitemap_build(
    pool: &PgPool,
    store_id: Uuid,
    now: OffsetDateTime,
) -> Result<bool, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('gelyan:sitemap:' || $1::text, 0))")
        .bind(store_id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    let interval_seconds = i64::try_from(SITEMAP_MIN_INTERVAL.as_secs()).unwrap_or(900);
    let interval = time::Duration::seconds(interval_seconds);
    let recent_start: Option<OffsetDateTime> = sqlx::query_scalar(
        "SELECT max(started_at) FROM sitemap_runs
         WHERE store_id = $1 AND started_at > $2",
    )
    .bind(store_id)
    .bind(now - interval)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    let pending: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM async_jobs
            WHERE job_type = $1 AND status = 'pending'
              AND payload ->> 'store_id' = $2
         )",
    )
    .bind(JOB_TYPE_CMS_SITEMAP_BUILD)
    .bind(store_id.to_string())
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if pending {
        tx.commit().await.map_err(db_err)?;
        return Ok(false);
    }
    let run_at = recent_start
        .map(|started| (started + interval).max(now))
        .unwrap_or(now);
    sqlx::query(
        "INSERT INTO async_jobs (queue, job_type, payload, max_attempts, run_at)
         VALUES ('default', $1, jsonb_build_object('store_id', $2::text), 3, $3)",
    )
    .bind(JOB_TYPE_CMS_SITEMAP_BUILD)
    .bind(store_id.to_string())
    .bind(run_at)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    Ok(true)
}

/// Daily scheduler: enqueue a build for every active store whose last successful/running build
/// is older than 24 hours (or absent).
pub async fn schedule_daily_sitemaps(
    pool: &PgPool,
    now: OffsetDateTime,
) -> Result<u64, GelyanError> {
    let stores: Vec<Uuid> = sqlx::query_scalar(
        "SELECT s.id FROM stores s JOIN channels c ON c.id = s.channel_id
         WHERE s.is_active AND c.is_active",
    )
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let mut queued = 0_u64;
    let daily_cutoff = now
        - time::Duration::seconds(
            i64::try_from(SITEMAP_DAILY_INTERVAL.as_secs()).unwrap_or(86_400),
        );
    for store_id in stores {
        let fresh: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                SELECT 1 FROM sitemap_runs
                WHERE store_id = $1 AND status IN ('succeeded', 'running')
                  AND started_at > $2
             )",
        )
        .bind(store_id)
        .bind(daily_cutoff)
        .fetch_one(pool)
        .await
        .map_err(db_err)?;
        if !fresh && enqueue_sitemap_build(pool, store_id, now).await? {
            queued += 1;
        }
    }
    Ok(queued)
}

/// Worker job handler for `cms.sitemap_build`.
pub struct SitemapJobHandler {
    pub pool: PgPool,
    pub storage: std::sync::Arc<dyn MediaStorage>,
    /// Demo mode keeps synthetic terms and serves no sitemap; queued jobs become no-ops.
    pub enabled: bool,
}

#[async_trait::async_trait]
impl crate::worker::AsyncJobHandler for SitemapJobHandler {
    async fn handle(&self, job: &crate::worker::ClaimedAsyncJob) -> Result<(), GelyanError> {
        if !self.enabled {
            return Ok(());
        }
        if job.job_type != JOB_TYPE_CMS_SITEMAP_BUILD {
            return Err(GelyanError::Internal {
                message: format!(
                    "SitemapJobHandler cannot handle job type '{}'",
                    job.job_type
                ),
            });
        }
        let store_id = job
            .payload
            .get("store_id")
            .and_then(serde_json::Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or_else(|| GelyanError::Validation {
                code: "invalid_job_payload".to_owned(),
                message: "a sitemap job is missing store_id".to_owned(),
                fields: Default::default(),
            })?;
        build_and_store_sitemap(
            &self.pool,
            self.storage.as_ref(),
            store_id,
            OffsetDateTime::now_utc(),
        )
        .await?;
        Ok(())
    }
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "sitemap database error");
    GelyanError::Internal {
        message: "sitemap database error".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(path: &str) -> SitemapUrl {
        SitemapUrl {
            loc: format!("https://shop.example/{path}"),
            lastmod: OffsetDateTime::UNIX_EPOCH,
            image: None,
        }
    }

    #[test]
    fn xml_escaping_keeps_markup_inert() {
        assert_eq!(
            xml_escape("a & b <c> \"d\" 'e'"),
            "a &amp; b &lt;c&gt; &quot;d&quot; &apos;e&apos;"
        );
    }

    #[test]
    fn index_references_children_with_closed_names() {
        let now = OffsetDateTime::from_unix_timestamp(1_700_000_000).expect("timestamp");
        let files = build_sitemap_files(
            "https://shop.example",
            &[url(""), url("p/a"), url("legal/cgv")],
            Uuid::now_v7(),
            now,
        );
        assert_eq!(files.len(), 2);
        let index = std::str::from_utf8(&files[1].bytes).unwrap();
        let child_name = &files[0].name;
        assert!(index.contains(&format!("https://shop.example/{child_name}")));
        assert!(!index.contains("/sitemaps/"));
        assert!(index.contains("<sitemapindex"));
        assert!(
            index.contains(&format!("<lastmod>{}</lastmod>", w3c(now))),
            "the index date is the generation time, not a page date"
        );
        assert!(is_valid_sitemap_file_name(child_name), "{child_name}");
        assert!(index.contains(child_name));
        assert!(!is_valid_sitemap_file_name("../secret.xml"));
        assert!(!is_valid_sitemap_file_name("sitemap.xml"));
        assert!(!is_valid_sitemap_file_name("sitemap-abc-1.xml"));
    }

    #[test]
    fn image_extension_is_rendered_when_present() {
        let mut entry = url("p/a");
        entry.image = Some("https://shop.example/media/p/a.webp".to_owned());
        let files = build_sitemap_files(
            "https://shop.example",
            &[entry],
            Uuid::now_v7(),
            OffsetDateTime::now_utc(),
        );
        let xml = std::str::from_utf8(&files[0].bytes).unwrap();
        assert!(xml.contains(
            "<image:image><image:loc>https://shop.example/media/p/a.webp</image:loc></image:image>"
        ));
        assert!(!xml.contains("priority"));
        assert!(!xml.contains("changefreq"));
    }

    #[test]
    fn splitting_stops_at_45000_urls() {
        let entries: Vec<SitemapUrl> = (0..45_001).map(|i| url(&format!("p/{i}"))).collect();
        let files = build_sitemap_files(
            "https://shop.example",
            &entries,
            Uuid::now_v7(),
            OffsetDateTime::now_utc(),
        );
        let children: Vec<&SitemapFile> =
            files.iter().filter(|f| f.name != "sitemap.xml").collect();
        assert_eq!(children.len(), 2);
        let first = std::str::from_utf8(&children[0].bytes).unwrap();
        assert_eq!(first.matches("<url>").count(), 45_000);
        let second = std::str::from_utf8(&children[1].bytes).unwrap();
        assert_eq!(second.matches("<url>").count(), 1);
    }

    #[test]
    fn host_matching_uses_effective_ports_and_normalises_ipv6() {
        assert!(host_matches(
            "https://shop.example:8443",
            "shop.example:8443"
        ));
        assert!(!host_matches("https://shop.example:8443", "shop.example"));
        assert!(host_matches("https://shop.example", "shop.example"));
        assert!(host_matches("https://shop.example", "shop.example:443"));
        assert!(host_matches("http://shop.example", "shop.example:80"));
        assert!(!host_matches("https://shop.example", "shop.example:8443"));
        assert!(!host_matches(
            "https://shop.example",
            "shop.example:not-a-port"
        ));
        assert!(host_matches("https://[::1]:8443", "[::1]:8443"));
        assert!(!host_matches("https://[::1]:8443", "[::1]"));
        assert!(host_matches("https://[0:0:0:0:0:0:0:1]:8443", "[::1]:8443"));
    }
}

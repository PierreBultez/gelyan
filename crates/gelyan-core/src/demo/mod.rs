//! The Kopang demo shop (`gelyan-cli demo install`): 100 products, 598 variants, promotions, a
//! coupon, pages, a home page and photos (`docs/specs/demo-storefront.md` §4 to §6).

mod catalog;
mod content;
mod data;
mod download;
mod pack;
mod photos;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use gelyan_ext::MediaStorage;
use gelyan_types::GelyanError;
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;

pub use content::DEMO_COUPON_CODE;
pub use data::DemoPhoto;
pub use download::{PhotoPackSource, RELEASED_PHOTO_PACK};
pub use pack::{PhotoPackReport, pack_demo_photos};
pub use photos::{PhotoCheckReport, check_demo_photos};

use crate::media::{
    EncodedMediaSet, StagedProductMedia, delete_blobs, insert_imported_product_media_tx,
    store_media_set, stored_media_variants,
};
use crate::offers::OfferEngine;
use crate::pricing::JOB_TYPE_SEARCH_UPSERT_PRODUCT;
use crate::search::enqueue_store_reindex_tx;
use crate::seed::{SeedSummary, seed_baseline};
use catalog::{WrittenCatalog, db_err};
use data::{DEPARTMENTS, load_photos, load_products};

/// Where the photos come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DemoPhotos {
    /// No photo: the shop shows empty slots.
    None,
    /// A folder of originals, or an archive written by [`pack_demo_photos`].
    Local(PathBuf),
    /// A released pack, downloaded once into `cache_dir`.
    Download {
        source: PhotoPackSource,
        cache_dir: PathBuf,
    },
}

/// Report printed by `gelyan-cli demo install`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DemoInstallReport {
    pub baseline: SeedSummary,
    pub attributes: usize,
    pub categories: usize,
    /// Listed products, whatever their type.
    pub products: usize,
    pub configurable_products: usize,
    pub variants: usize,
    pub pages: usize,
    pub coupon_code: &'static str,
    /// Start of the coupon: 30 full days of recorded prices must come first.
    #[serde(with = "time::serde::rfc3339")]
    pub coupon_starts_at: OffsetDateTime,
    pub photos_installed: usize,
    /// Photos shown as an empty slot.
    pub missing_photos: Vec<String>,
    /// Files of the folder that match no expected photo.
    pub ignored_files: Vec<String>,
    /// Encoded files written, in bytes.
    pub media_bytes: u64,
    pub duration_seconds: u64,
}

/// Photos already checked, before any write.
enum CheckedPhotos {
    Originals(Vec<(DemoPhoto, PathBuf)>),
    Encoded(Vec<(DemoPhoto, EncodedMediaSet)>),
}

impl CheckedPhotos {
    fn is_empty(&self) -> bool {
        match self {
            Self::Originals(photos) => photos.is_empty(),
            Self::Encoded(photos) => photos.is_empty(),
        }
    }
}

/// What an installation would do with these photos.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DemoPhotosPreview {
    /// Photos that would be shown as an empty slot.
    pub missing_photos: Vec<String>,
    /// Files of the folder that match no expected photo.
    pub ignored_files: Vec<String>,
}

/// Run the photo checks of [`install_demo`] alone: no database, nothing written. A script can then
/// refuse unusable photos before it drops a database.
pub async fn preview_demo_photos(photos: &DemoPhotos) -> Result<DemoPhotosPreview, GelyanError> {
    let (_, missing_photos, ignored_files) = check_photos(photos).await?;
    Ok(DemoPhotosPreview {
        missing_photos,
        ignored_files,
    })
}

/// Write then delete a small file, so an unusable media folder is known before the first row.
async fn ensure_media_writable(storage: &dyn MediaStorage) -> Result<(), GelyanError> {
    let key = format!("demo-install-{}.tmp", Uuid::now_v7());
    storage
        .put(&key, b"demo".to_vec(), "application/octet-stream")
        .await
        .map_err(|err| {
            photos::refused(
                "demo_media_not_writable",
                format!("the photos cannot be stored (GELYAN_MEDIA_DIR): {err}. Nothing was written to the database"),
            )
        })?;
    storage.delete(&key).await
}

/// Compute the 30-day reference prices of the products on promotion, the only ones that show them.
/// The whole catalogue would take ten times longer.
async fn project_promotions(
    pool: &PgPool,
    channel_id: Uuid,
    offers: &OfferEngine,
) -> Result<(), GelyanError> {
    let products: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT product_id FROM product_promotions
         WHERE channel_id = $1 AND valid_period @> now() ORDER BY 1",
    )
    .bind(channel_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    offers.catch_up_products(pool, channel_id, &products).await
}

/// Fill an empty database with the demo shop. Everything that can be refused is refused before the
/// first write. `offers` holds the delivery and payment methods the reference prices are computed
/// with. `progress` receives the photos done and their total.
pub async fn install_demo(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    photos: &DemoPhotos,
    offers: &OfferEngine,
    mut progress: impl FnMut(usize, usize),
) -> Result<DemoInstallReport, GelyanError> {
    let started = Instant::now();
    ensure_database_empty_for_demo(pool).await?;
    ensure_owner(pool).await?;
    let products = load_products()?;
    let (checked, missing_photos, ignored_files) = check_photos(photos).await?;
    if !checked.is_empty() {
        ensure_media_writable(storage).await?;
    }

    let baseline = seed_baseline(pool).await?;
    let mut tx = pool.begin().await.map_err(db_err)?;
    crate::offers::guard_all_tx(&mut tx).await?;
    content::write_seller_tx(&mut tx, &baseline).await?;
    let written = catalog::write_catalog_tx(&mut tx, &baseline, &products).await?;
    let pages = content::write_pages_tx(&mut tx, &baseline).await?;
    tx.commit().await.map_err(db_err)?;

    // The catalogue is committed: from here on, any failure leaves an incomplete shop.
    let (coupon_starts_at, stored) = async {
        let accessories = department(&written, "accessoires")?;
        let coupon_starts_at = content::create_coupon(pool, &baseline, accessories).await?;
        let stored =
            store_photos(pool, storage, &baseline, &written, checked, &mut progress).await?;
        replace_index_jobs(pool, baseline.store_id).await?;
        Ok((coupon_starts_at, stored))
    }
    .await
    .map_err(|err: GelyanError| GelyanError::Internal {
        message: format!(
            "the catalogue is installed but the demo shop is incomplete: {err}. Recreate the database, then run `demo install` again"
        ),
    })?;

    // The first visitor of a promotion already sees its prior price. A failure here does not spoil
    // the shop: the worker of the server computes what is missing in its first minutes.
    if let Err(err) = project_promotions(pool, baseline.channel_id, offers).await {
        tracing::warn!(error = %err, "30-day reference prices left to the server");
    }

    Ok(DemoInstallReport {
        attributes: written.attributes,
        categories: written.categories,
        products: products.len(),
        configurable_products: products.iter().filter(|p| p.is_configurable()).count(),
        variants: written.products.values().map(|p| p.variants.len()).sum(),
        pages,
        coupon_code: DEMO_COUPON_CODE,
        coupon_starts_at,
        photos_installed: stored.installed,
        missing_photos,
        ignored_files,
        media_bytes: stored.bytes,
        duration_seconds: started.elapsed().as_secs(),
        baseline,
    })
}

/// Every write above queued the indexing of its product: hundreds of jobs that would delay the first
/// change of the merchant. One complete reindex replaces them. The database was empty, so they all
/// come from this installation, or are covered by the reindex.
async fn replace_index_jobs(pool: &PgPool, store_id: Uuid) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;
    sqlx::query("DELETE FROM async_jobs WHERE job_type = $1 AND status = 'pending'")
        .bind(JOB_TYPE_SEARCH_UPSERT_PRODUCT)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    enqueue_store_reindex_tx(&mut tx, store_id).await?;
    tx.commit().await.map_err(db_err)
}

async fn check_photos(
    photos: &DemoPhotos,
) -> Result<(CheckedPhotos, Vec<String>, Vec<String>), GelyanError> {
    let archive = match photos {
        DemoPhotos::None => {
            let mut missing: Vec<String> = load_photos()?.into_iter().map(|p| p.file).collect();
            missing.sort();
            return Ok((CheckedPhotos::Originals(Vec::new()), missing, Vec::new()));
        }
        DemoPhotos::Local(path) if path.is_dir() => {
            let folder = photos::read_folder(path).await?;
            pack::ensure_valid(&folder.report)?;
            return Ok((
                CheckedPhotos::Originals(folder.photos),
                folder.report.empty_slots(),
                folder.report.unexpected,
            ));
        }
        DemoPhotos::Local(path) => path.clone(),
        DemoPhotos::Download { source, cache_dir } => {
            download::fetch_pack(*source, cache_dir).await?
        }
    };
    let pack = pack::read_pack(&archive).await?;
    Ok((
        CheckedPhotos::Encoded(pack.photos),
        pack.missing,
        Vec::new(),
    ))
}

fn department(written: &WrittenCatalog, slug: &str) -> Result<Uuid, GelyanError> {
    written
        .departments
        .get(slug)
        .copied()
        .ok_or_else(|| GelyanError::Internal {
            message: format!("demo department {slug} was not written"),
        })
}

/// Store every photo, then the home page that uses some of them.
async fn store_photos(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    baseline: &SeedSummary,
    written: &WrittenCatalog,
    checked: CheckedPhotos,
    progress: &mut impl FnMut(usize, usize),
) -> Result<StoredPhotos, GelyanError> {
    let mut placer = Placer {
        pool,
        storage,
        baseline,
        written,
        home: BTreeMap::new(),
        with_photo: Vec::new(),
        stored: StoredPhotos::default(),
    };
    let mut done = 0;
    match checked {
        CheckedPhotos::Originals(photos) => {
            let total = photos.len();
            photos::encode_in_order(photos, async |original| {
                placer.place(&original.photo, original.set).await?;
                done += 1;
                progress(done, total);
                Ok(())
            })
            .await?;
        }
        CheckedPhotos::Encoded(photos) => {
            let total = photos.len();
            for (photo, set) in photos {
                placer.place(&photo, set).await?;
                done += 1;
                progress(done, total);
            }
        }
    }
    content::write_home(pool, baseline, &placer.home).await?;
    Ok(placer.stored)
}

#[derive(Default)]
struct StoredPhotos {
    installed: usize,
    bytes: u64,
}

struct Placer<'a> {
    pool: &'a PgPool,
    storage: &'a dyn MediaStorage,
    baseline: &'a SeedSummary,
    written: &'a WrittenCatalog,
    /// Home page images by photo kind, with their description.
    home: BTreeMap<String, (Uuid, String)>,
    /// Parents that already have their card photo.
    with_photo: Vec<Uuid>,
    stored: StoredPhotos,
}

impl Placer<'_> {
    async fn place(&mut self, photo: &DemoPhoto, set: EncodedMediaSet) -> Result<(), GelyanError> {
        let size = set.main.bytes.len() + set.variants.iter().map(|v| v.bytes.len()).sum::<usize>();
        self.stored.installed += 1;
        self.stored.bytes += size as u64;
        let Some(sku) = &photo.sku else {
            return self.place_site_photo(photo, set).await;
        };
        let product = self
            .written
            .products
            .get(sku)
            .ok_or_else(|| GelyanError::Internal {
                message: format!("{}: unknown product {sku}", photo.file),
            })?;
        let role = if photo.kind == "packshot" {
            "main"
        } else {
            "gallery"
        };
        if product.variants.is_empty() {
            return self.attach(product.id, photo, set, role).await;
        }
        // The smallest size of the colour carries its photos (§4.2).
        let carrier = product
            .variants
            .iter()
            .find(|(colour, _)| *colour == photo.colour)
            .map(|(_, id)| *id)
            .ok_or_else(|| GelyanError::Internal {
                message: format!("{}: unknown colour", photo.file),
            })?;
        // The first colour's packshot also illustrates the product before any choice.
        let first_colour = product.variants.first().map(|(colour, _)| colour);
        if role == "main"
            && first_colour == Some(&photo.colour)
            && !self.with_photo.contains(&product.id)
        {
            self.with_photo.push(product.id);
            self.attach(product.id, photo, set.clone(), role).await?;
            self.stored.bytes += size as u64;
        }
        self.attach(carrier, photo, set, role).await
    }

    async fn place_site_photo(
        &mut self,
        photo: &DemoPhoto,
        set: EncodedMediaSet,
    ) -> Result<(), GelyanError> {
        if let Some(department) = DEPARTMENTS.iter().find(|d| d.image == photo.file) {
            let id = self::department(self.written, department.slug)?;
            crate::categories::store_category_image(self.pool, self.storage, id, set).await?;
        } else {
            let media = crate::store_home::store_home_media(
                self.pool,
                self.storage,
                self.baseline.store_id,
                set,
            )
            .await?;
            self.home
                .insert(photo.kind.clone(), (media.id, photo.alt.clone()));
        }
        Ok(())
    }

    /// Files first, then their row: the way the Admin and the import do it.
    async fn attach(
        &self,
        product_id: Uuid,
        photo: &DemoPhoto,
        set: EncodedMediaSet,
        role: &str,
    ) -> Result<(), GelyanError> {
        let digest = Sha256::digest(&set.main.bytes);
        let media_id = Uuid::now_v7();
        let storage_key = format!("products/{product_id}/{media_id}.{}", set.main.extension);
        let stored = store_media_set(self.storage, &storage_key, set).await?;
        let staged = StagedProductMedia {
            media_id,
            storage_key,
            mime_type: stored.mime_type.to_owned(),
            width: stored.width,
            height: stored.height,
            variants: stored_media_variants(&stored.variants_json),
        };
        let saved = async {
            let mut tx = self.pool.begin().await.map_err(db_err)?;
            insert_imported_product_media_tx(
                &mut tx,
                product_id,
                &staged,
                role,
                &serde_json::json!({ "fr": photo.alt }),
                &digest,
            )
            .await?;
            crate::photos::enqueue_photo_search_jobs_tx(&mut tx, product_id).await?;
            tx.commit().await.map_err(db_err)
        }
        .await;
        if saved.is_err() {
            delete_blobs(self.storage, &stored.written_keys).await;
        }
        saved
    }
}

/// Back-dated publications belong to the owner of the schema: the application role may only read
/// them. Checked first, so a wrong role writes nothing.
async fn ensure_owner(pool: &PgPool) -> Result<(), GelyanError> {
    let allowed: bool =
        sqlx::query_scalar("SELECT has_table_privilege('product_publications', 'UPDATE')")
            .fetch_one(pool)
            .await
            .map_err(db_err)?;
    if allowed {
        return Ok(());
    }
    Err(photos::refused(
        "demo_requires_migrator_role",
        "`demo install` writes past prices and dates: connect with the `gelyan_migrator` role (MIGRATOR_DATABASE_URL)".to_owned(),
    ))
}

/// Strictly refuses a database that holds anything a merchant wrote: catalogue, customers, carts,
/// orders, document numbers, but also categories, pages, home page, legal texts and promotions.
/// What `gelyan-cli seed` writes is accepted, and so are the terms the server records when it starts
/// (`contract_documents`).
///
/// This protects the work of the merchant, the accounting tables and the document sequences.
pub async fn ensure_database_empty_for_demo(pool: &PgPool) -> Result<(), GelyanError> {
    let existing_rows: i64 = sqlx::query_scalar!(
        r#"
        SELECT (
            (SELECT COUNT(*) FROM products)
            + (SELECT COUNT(*) FROM orders)
            + (SELECT COUNT(*) FROM customers)
            + (SELECT COUNT(*) FROM carts)
            + (SELECT COUNT(*) FROM sequences)
            + (SELECT COUNT(*) FROM attribute_definitions)
            + (SELECT COUNT(*) FROM categories c
               WHERE NOT EXISTS (SELECT 1 FROM stores s WHERE s.root_category_id = c.id))
            + (SELECT COUNT(*) FROM category_media)
            + (SELECT COUNT(*) FROM cms_page_versions)
            + (SELECT COUNT(*) FROM terms_publications)
            + (SELECT COUNT(*) FROM store_home_content)
            + (SELECT COUNT(*) FROM store_media)
            + (SELECT COUNT(*) FROM sales_rules)
        ) AS "total!"
        "#
    )
    .fetch_one(pool)
    .await
    .map_err(|err| GelyanError::Internal {
        message: format!("failed to verify empty database before demo install: {err}"),
    })?;

    if existing_rows > 0 {
        return Err(GelyanError::Conflict {
            code: "demo_requires_empty_database".to_owned(),
            message: format!(
                "refusing to run `demo install` on a non-empty database ({existing_rows} existing records found: catalogue, categories, pages, home page, promotions, customers, carts or orders)"
            ),
        });
    }

    Ok(())
}

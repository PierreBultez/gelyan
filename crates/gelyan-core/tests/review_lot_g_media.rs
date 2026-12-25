//! P0 review Lot G (`m21`) — responsive WebP + AVIF lossy media variants, under `gelyan_app`:
//! - every upload stores the backward-compatible primary WebP plus `{stem}-{w}w.webp` /
//!   `{stem}-{w}w.avif` siblings, never upscaled;
//! - `product_media.width/height/variants` surface as `ProductMediaView::variants` and as
//!   `StorefrontProductSummary::image_variants` on bootstrap listings;
//! - `delete_product_media` and `delete_draft_product` remove the primary blob and every variant;
//! - a legacy row (pre-migration: no dimensions, `variants = []`) keeps working unchanged.

use gelyan_core::{
    CreateAdminProductInput, LocalMediaStorage, ProductChannelInput, ProductTranslationInput,
    ResolvedStorefrontRoute, StorefrontProductSummary, create_admin_product, delete_draft_product,
    delete_product_media, install_demo_data, list_product_media_rows, resolve_storefront_path,
    upload_product_media,
};
use gelyan_ext::MediaStorage;
use image::{DynamicImage, GenericImageView, ImageFormat, Rgb, RgbImage};
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

async fn connect_as_gelyan_app(migrator_pool: &PgPool) -> PgPool {
    let connect_options = (*migrator_pool.connect_options()).clone();
    PgPoolOptions::new()
        .max_connections(8)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(connect_options)
        .await
        .expect("gelyan_app pool")
}

fn synthetic_png(w: u32, h: u32) -> Vec<u8> {
    let mut img = RgbImage::new(w, h);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8]);
    }
    let mut buf = std::io::Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(img)
        .write_to(&mut buf, ImageFormat::Png)
        .expect("png");
    buf.into_inner()
}

fn is_avif(bytes: &[u8]) -> bool {
    bytes.len() > 12
        && &bytes[4..8] == b"ftyp"
        && (&bytes[8..12] == b"avif" || &bytes[8..12] == b"avis")
}

fn temp_storage(tag: &str) -> (std::path::PathBuf, LocalMediaStorage) {
    let dir = std::env::temp_dir().join(format!("gelyan-lot-g-{tag}-{}", Uuid::now_v7()));
    let storage = LocalMediaStorage::new(&dir);
    (dir, storage)
}

/// Every regular file under `dir` (relative keys), ignoring atomic-write temp files.
fn files_under(dir: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push(p.strip_prefix(dir).unwrap().to_string_lossy().into_owned());
            }
        }
    }
    out.sort();
    out
}

/// The demo hoodie as a product card: what the category page of the storefront lists.
async fn demo_card(pool: &PgPool, product_id: Uuid) -> StorefrontProductSummary {
    match resolve_storefront_path(pool, "vetements/hauts-hoodies", None)
        .await
        .expect("resolve category")
    {
        ResolvedStorefrontRoute::Category { category, .. } => category
            .products
            .into_iter()
            .find(|p| p.id == product_id)
            .expect("demo hoodie in its category"),
        other => panic!("expected Category route, got {other:?}"),
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m21_upload_stores_webp_and_avif_variants_without_upscaling(migrator_pool: PgPool) {
    let report = install_demo_data(&migrator_pool).await.expect("demo");
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let (dir, storage) = temp_storage("upload");
    let product_id = report.demo_product_id;

    // Landscape 2000×1000 → primary 1600×800; WebP 400/800 + AVIF 400/800/1600.
    let media = upload_product_media(
        &pool,
        &storage,
        product_id,
        synthetic_png(2000, 1000),
        "main",
        json!({ "fr-FR": "Hoodie" }),
    )
    .await
    .expect("upload");
    assert_eq!(
        media.url,
        format!("/media/{}", media.storage_key),
        "primary URL unchanged"
    );
    assert!(media.storage_key.ends_with(".webp"));
    assert_eq!((media.width, media.height), (Some(1600), Some(800)));
    let stem = media.storage_key.trim_end_matches(".webp");
    let got: Vec<(String, i32, i32, String)> = media
        .variants
        .iter()
        .map(|v| (v.format.clone(), v.width, v.height, v.url.clone()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("avif".into(), 400, 200, format!("/media/{stem}-400w.avif")),
            ("avif".into(), 800, 400, format!("/media/{stem}-800w.avif")),
            (
                "avif".into(),
                1600,
                800,
                format!("/media/{stem}-1600w.avif")
            ),
            ("webp".into(), 400, 200, format!("/media/{stem}-400w.webp")),
            ("webp".into(), 800, 400, format!("/media/{stem}-800w.webp")),
            ("webp".into(), 1600, 800, media.url.clone()),
        ]
    );
    // Every candidate exists on disk with the right bitstream and pixel width.
    for v in &media.variants {
        let key = v.url.trim_start_matches("/media/");
        let bytes = storage
            .get(key)
            .await
            .expect("get")
            .expect("variant stored");
        if v.format == "avif" {
            assert!(is_avif(&bytes), "{key} is not an AVIF file");
        } else {
            let decoded = image::load_from_memory_with_format(&bytes, ImageFormat::WebP).unwrap();
            assert_eq!(decoded.dimensions(), (v.width as u32, v.height as u32));
        }
    }
    assert_eq!(files_under(&dir).len(), 6, "primary + 5 variants");

    // Small 300×240 image: never upscaled → no extra WebP, a single 300 px AVIF.
    let small = upload_product_media(
        &pool,
        &storage,
        product_id,
        synthetic_png(300, 240),
        "gallery",
        json!({}),
    )
    .await
    .expect("small upload");
    assert_eq!((small.width, small.height), (Some(300), Some(240)));
    let small_variants: Vec<(String, i32)> = small
        .variants
        .iter()
        .map(|v| (v.format.clone(), v.width))
        .collect();
    assert_eq!(
        small_variants,
        vec![("avif".into(), 300), ("webp".into(), 300)]
    );
    assert!(small.variants.iter().all(|v| v.width <= 300));

    // Persisted & re-read through the catalog listings (SET ROLE gelyan_app).
    let listed = list_product_media_rows(&pool, product_id)
        .await
        .expect("list");
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].variants, media.variants);
    let card = demo_card(&pool, product_id).await;
    assert_eq!(card.image_url.as_deref(), Some(media.url.as_str()));
    assert_eq!(card.image_variants, media.variants);

    // Deleting a media removes the primary blob and every variant (no orphan files).
    delete_product_media(&pool, &storage, product_id, media.id)
        .await
        .expect("delete media");
    let left = files_under(&dir);
    assert_eq!(
        left.len(),
        2,
        "only the small media's 2 files remain: {left:?}"
    );
    assert!(left.iter().all(|f| !f.contains(&media.id.to_string())));
    delete_product_media(&pool, &storage, product_id, small.id)
        .await
        .expect("delete small");
    assert!(files_under(&dir).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m21_legacy_media_without_variants_stays_compatible(migrator_pool: PgPool) {
    let report = install_demo_data(&migrator_pool).await.expect("demo");
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let (dir, storage) = temp_storage("legacy");
    let product_id = report.demo_product_id;

    // A row exactly as written before the migration (no width/height, default `variants`).
    let media_id = Uuid::now_v7();
    let key = format!("products/{product_id}/{media_id}.webp");
    storage
        .put(&key, b"RIFF\0\0\0\0WEBPVP8 legacy".to_vec(), "image/webp")
        .await
        .expect("put legacy blob");
    sqlx::query(
        "INSERT INTO product_media (id, product_id, storage_key, mime_type, alt_i18n, role, position)
         VALUES ($1, $2, $3, 'image/webp', '{}'::jsonb, 'main', 0)",
    )
    .bind(media_id)
    .bind(product_id)
    .bind(&key)
    .execute(&pool)
    .await
    .expect("legacy insert under gelyan_app");

    let listed = list_product_media_rows(&pool, product_id)
        .await
        .expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].url, format!("/media/{key}"));
    assert_eq!((listed[0].width, listed[0].height), (None, None));
    assert!(
        listed[0].variants.is_empty(),
        "legacy media falls back to `url`"
    );

    // Malformed variants are tolerated as "none", and the CHECK constraints guard the shape.
    let bad = sqlx::query("UPDATE product_media SET variants = '{}'::jsonb WHERE id = $1")
        .bind(media_id)
        .execute(&pool)
        .await;
    assert!(bad.is_err(), "variants must be a JSON array");
    let bad_dims = sqlx::query("UPDATE product_media SET width = 10 WHERE id = $1")
        .bind(media_id)
        .execute(&pool)
        .await;
    assert!(bad_dims.is_err(), "width and height are set together");

    delete_product_media(&pool, &storage, product_id, media_id)
        .await
        .expect("delete legacy media");
    assert!(files_under(&dir).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn m21_deleting_a_draft_product_removes_every_variant(migrator_pool: PgPool) {
    let report = install_demo_data(&migrator_pool).await.expect("demo");
    let seed = report.baseline;
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let (dir, storage) = temp_storage("draft");
    let tax_class_id: Uuid =
        sqlx::query_scalar("SELECT id FROM tax_classes WHERE code = 'product_standard'")
            .fetch_one(&pool)
            .await
            .expect("tax class");
    let product_id = create_admin_product(
        &pool,
        &CreateAdminProductInput {
            rapidly_perishable: false,
            product_type: None,
            sku: "SKU-LOTG-DRAFT".to_owned(),
            attribute_set_id: seed.default_attribute_set_id,
            tax_class_id,
            status: "draft".to_owned(),
            visibility: "catalog_search".to_owned(),
            weight_grams: Some(200),
            unit_measure: None,
            unit_quantity: None,
            is_withdrawal_excluded: false,
            withdrawal_exclusion_reason: None,
            gpsr_manufacturer: None,
            gpsr_eu_responsible: None,
            gpsr_safety_warnings_i18n: None,
            attributes: json!({}),
            channels: vec![ProductChannelInput {
                channel_id: seed.channel_id,
                is_enabled: true,
            }],
            translations: vec![ProductTranslationInput {
                store_id: seed.store_id,
                name: "Brouillon Lot G".to_owned(),
                slug: "brouillon-lot-g".to_owned(),
                short_description: None,
                description: None,
                meta_title: None,
                meta_description: None,
                attributes_i18n: json!({}),
            }],
            category_ids: vec![],
            inventory: None,
            initial_price: None,
        },
    )
    .await
    .expect("draft product")
    .id;

    upload_product_media(
        &pool,
        &storage,
        product_id,
        synthetic_png(900, 600),
        "main",
        json!({}),
    )
    .await
    .expect("upload");
    assert_eq!(
        files_under(&dir).len(),
        6,
        "primary 900 + WebP 400/800 + AVIF 400/800/900"
    );
    delete_draft_product(&pool, Some(&storage), product_id)
        .await
        .expect("delete draft");
    assert!(
        files_under(&dir).is_empty(),
        "no orphan variant left behind"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

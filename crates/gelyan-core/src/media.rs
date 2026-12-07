//! Product media storage (`LocalMediaStorage` implementing `gelyan_ext::MediaStorage`),
//! lossy WebP image resizing pipeline, and `product_media` CRUD + drag-and-drop ordering.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use gelyan_ext::MediaStorage;
use gelyan_types::GelyanError;
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageDecoder};
use sqlx::PgPool;
use uuid::Uuid;

use crate::pricing::{JOB_TYPE_SEARCH_UPSERT_PRODUCT, enqueue_search_product_job_tx};
use crate::products::{ProductMediaView, list_product_media_rows};

/// Maximum accepted raw upload size (10 MiB).
pub const MAX_MEDIA_UPLOAD_BYTES: usize = 10 * 1024 * 1024;
/// Maximum accepted input pixel dimension per side (decompression-bomb guard).
pub const MAX_INPUT_IMAGE_DIMENSION: u32 = 8_192;
/// Maximum output edge in pixels for resized product media.
pub const DEFAULT_MAX_OUTPUT_EDGE: u32 = 1_600;
/// Default lossy WebP quality (0..=100).
pub const DEFAULT_WEBP_QUALITY: u8 = 82;

/// Allowed `product_media.role` values (matching DB `CHECK` constraint).
pub const ALLOWED_MEDIA_ROLES: &[&str] = &["main", "gallery", "thumbnail"];

/// Native local-filesystem [`MediaStorage`] implementation (zero Docker, zero S3 required in P0).
#[derive(Debug, Clone)]
pub struct LocalMediaStorage {
    root_dir: PathBuf,
}

impl LocalMediaStorage {
    /// Create a local storage rooted at `root_dir` (directory is created lazily on write).
    #[must_use]
    pub fn new(root_dir: impl Into<PathBuf>) -> Self {
        Self {
            root_dir: root_dir.into(),
        }
    }

    /// Return the configured root directory.
    #[must_use]
    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    fn resolve_safe_path(&self, storage_key: &str) -> Result<PathBuf, GelyanError> {
        validate_storage_key(storage_key)?;
        Ok(self.root_dir.join(storage_key))
    }
}

/// Strictly validate a relative media storage key against path traversal or unsafe characters.
pub fn validate_storage_key(storage_key: &str) -> Result<(), GelyanError> {
    if storage_key.is_empty() || storage_key.len() > 255 || storage_key.starts_with('/') {
        return Err(invalid_storage_key(storage_key));
    }
    if !storage_key
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.'))
    {
        return Err(invalid_storage_key(storage_key));
    }
    let path = Path::new(storage_key);
    for comp in path.components() {
        match comp {
            Component::Normal(seg) if !seg.is_empty() => {}
            _ => return Err(invalid_storage_key(storage_key)),
        }
    }
    Ok(())
}

fn invalid_storage_key(key: &str) -> GelyanError {
    let mut fields = BTreeMap::new();
    fields.insert(
        "storage_key".to_owned(),
        vec![format!("invalid media storage key '{key}'")],
    );
    GelyanError::Validation {
        code: "invalid_storage_key".to_owned(),
        message: "media storage key is invalid or contains forbidden path segments".to_owned(),
        fields,
    }
}

#[async_trait]
impl MediaStorage for LocalMediaStorage {
    async fn put(
        &self,
        storage_key: &str,
        bytes: Vec<u8>,
        _mime_type: &str,
    ) -> Result<(), GelyanError> {
        let target = self.resolve_safe_path(storage_key)?;
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|err| GelyanError::Internal {
                    message: format!("failed to create media directory: {err}"),
                })?;
        }
        // Atomic write via sibling temp file + rename.
        let tmp_name = format!(
            ".tmp-{}-{}",
            Uuid::now_v7(),
            target
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("media")
        );
        let tmp_path = target.with_file_name(tmp_name);
        tokio::fs::write(&tmp_path, &bytes)
            .await
            .map_err(|err| GelyanError::Internal {
                message: format!("failed to write temporary media file: {err}"),
            })?;
        tokio::fs::rename(&tmp_path, &target)
            .await
            .map_err(|err| GelyanError::Internal {
                message: format!("failed to persist media file: {err}"),
            })?;
        Ok(())
    }

    async fn get(&self, storage_key: &str) -> Result<Option<Vec<u8>>, GelyanError> {
        let target = self.resolve_safe_path(storage_key)?;
        match tokio::fs::read(&target).await {
            Ok(bytes) => Ok(Some(bytes)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(GelyanError::Internal {
                message: format!("failed to read media file: {err}"),
            }),
        }
    }

    async fn delete(&self, storage_key: &str) -> Result<(), GelyanError> {
        let target = self.resolve_safe_path(storage_key)?;
        match tokio::fs::remove_file(&target).await {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(GelyanError::Internal {
                message: format!("failed to delete media file: {err}"),
            }),
        }
    }
}

/// Output of the lossy WebP image processing pipeline.
#[derive(Debug, Clone)]
pub struct EncodedMediaImage {
    pub bytes: Vec<u8>,
    pub mime_type: &'static str,
    pub extension: &'static str,
    pub width: u32,
    pub height: u32,
}

/// Narrowly scoped C-FFI wrapper for `libwebp`'s lossy encoder (`webp::Encoder::encode(f32)`).
///
/// Zero monetary or domain arithmetic — exclusively passes the 0..=100 quality parameter to `libwebp`.
#[allow(clippy::disallowed_types)]
fn encode_lossy_webp_ffi(img: &DynamicImage, quality_u8: u8) -> Result<Vec<u8>, GelyanError> {
    let rgba = img.to_rgba8();
    let encoder = webp::Encoder::from_rgba(rgba.as_raw(), rgba.width(), rgba.height());
    let quality = f32::from(quality_u8.clamp(1, 100));
    let mem = encoder.encode(quality);
    Ok(mem.to_vec())
}

/// Decode an uploaded image (JPEG, PNG, WebP, GIF), enforce size & dimension bounds,
/// resize to fit within `max_edge × max_edge` preserving aspect ratio, and encode as
/// **lossy WebP** (`image/webp`).
pub fn process_uploaded_image(
    raw_bytes: &[u8],
    max_edge: u32,
    quality: u8,
) -> Result<EncodedMediaImage, GelyanError> {
    if raw_bytes.is_empty() {
        let mut fields = BTreeMap::new();
        fields.insert("file".to_owned(), vec!["image payload is empty".to_owned()]);
        return Err(GelyanError::Validation {
            code: "invalid_media".to_owned(),
            message: "uploaded image file is empty".to_owned(),
            fields,
        });
    }
    if raw_bytes.len() > MAX_MEDIA_UPLOAD_BYTES {
        let mut fields = BTreeMap::new();
        fields.insert(
            "file".to_owned(),
            vec![format!(
                "image exceeds maximum size of {MAX_MEDIA_UPLOAD_BYTES} bytes"
            )],
        );
        return Err(GelyanError::Validation {
            code: "media_too_large".to_owned(),
            message: "uploaded image exceeds maximum allowed size".to_owned(),
            fields,
        });
    }

    let reader = image::ImageReader::new(std::io::Cursor::new(raw_bytes))
        .with_guessed_format()
        .map_err(|err| invalid_image_err(&format!("unable to detect image format: {err}")))?;

    let (orig_w, orig_h) = reader
        .into_dimensions()
        .map_err(|err| invalid_image_err(&format!("invalid or unsupported image header: {err}")))?;

    if orig_w == 0
        || orig_h == 0
        || orig_w > MAX_INPUT_IMAGE_DIMENSION
        || orig_h > MAX_INPUT_IMAGE_DIMENSION
    {
        return Err(invalid_image_err(&format!(
            "image dimensions {orig_w}x{orig_h} exceed maximum {MAX_INPUT_IMAGE_DIMENSION}x{MAX_INPUT_IMAGE_DIMENSION}"
        )));
    }

    // Decode through `ImageDecoder` so the EXIF `Orientation` tag (phone photos) is applied
    // before resizing: the WebP output carries no EXIF, so it must be baked into the pixels.
    let mut decoder = image::ImageReader::new(std::io::Cursor::new(raw_bytes))
        .with_guessed_format()
        .map_err(|err| invalid_image_err(&format!("unable to detect image format: {err}")))?
        .into_decoder()
        .map_err(|err| invalid_image_err(&format!("failed to decode image: {err}")))?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder)
        .map_err(|err| invalid_image_err(&format!("failed to decode image: {err}")))?;
    img.apply_orientation(orientation);

    let (w, h) = img.dimensions();
    let resized = if w > max_edge || h > max_edge {
        img.resize(max_edge, max_edge, FilterType::Lanczos3)
    } else {
        img
    };

    let (out_w, out_h) = resized.dimensions();
    let webp_bytes = encode_lossy_webp_ffi(&resized, quality)?;

    Ok(EncodedMediaImage {
        bytes: webp_bytes,
        mime_type: "image/webp",
        extension: "webp",
        width: out_w,
        height: out_h,
    })
}

/// Bounds concurrent image decodes (`m20`): a single `8192 × 8192` upload decodes to ~268 MB of
/// RGBA pixels, so unbounded parallel uploads could exhaust memory and saturate the blocking pool.
/// Same pattern as `auth::argon2_permits`, with an owned permit so it lives inside the blocking task.
fn image_decode_permits() -> &'static Arc<tokio::sync::Semaphore> {
    static PERMITS: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
    PERMITS.get_or_init(|| {
        let cpus = std::thread::available_parallelism().map_or(2, std::num::NonZeroUsize::get);
        Arc::new(tokio::sync::Semaphore::new(cpus.clamp(2, 4)))
    })
}

/// Run [`process_uploaded_image`] on the blocking thread pool (never on an async runtime worker),
/// bounded by [`image_decode_permits`].
pub async fn process_uploaded_image_off_runtime(
    raw_bytes: Vec<u8>,
    max_edge: u32,
    quality: u8,
) -> Result<EncodedMediaImage, GelyanError> {
    process_uploaded_image_with_permits(image_decode_permits(), raw_bytes, max_edge, quality).await
}

async fn process_uploaded_image_with_permits(
    permits: &Arc<tokio::sync::Semaphore>,
    raw_bytes: Vec<u8>,
    max_edge: u32,
    quality: u8,
) -> Result<EncodedMediaImage, GelyanError> {
    let permit = Arc::clone(permits)
        .acquire_owned()
        .await
        .map_err(|_| GelyanError::Internal {
            message: "image decoding semaphore closed".to_owned(),
        })?;
    tokio::task::spawn_blocking(move || {
        // Held for the whole decode / resize / encode and released on every exit path
        // (success, decode error or panic) when the closure's captures are dropped.
        let _permit = permit;
        process_uploaded_image(&raw_bytes, max_edge, quality)
    })
    .await
    .map_err(|err| GelyanError::Internal {
        message: format!("image processing task failed: {err}"),
    })?
}

fn invalid_image_err(detail: &str) -> GelyanError {
    let mut fields = BTreeMap::new();
    fields.insert("file".to_owned(), vec![detail.to_owned()]);
    GelyanError::Validation {
        code: "invalid_media".to_owned(),
        message: detail.to_owned(),
        fields,
    }
}

/// Upload, resize, encode to lossy WebP, store in `storage`, and insert a `product_media` row.
pub async fn upload_product_media(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    product_id: Uuid,
    raw_bytes: Vec<u8>,
    role: &str,
    alt_i18n: serde_json::Value,
) -> Result<ProductMediaView, GelyanError> {
    let role = role.trim();
    let mut fields = BTreeMap::new();
    if !ALLOWED_MEDIA_ROLES.contains(&role) {
        fields.insert(
            "role".to_owned(),
            vec![format!(
                "must be one of: {}",
                ALLOWED_MEDIA_ROLES.join(", ")
            )],
        );
    }
    if !alt_i18n.is_object() {
        fields.insert(
            "alt_i18n".to_owned(),
            vec!["must be a JSON object mapping locale codes to alt text".to_owned()],
        );
    }
    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid media metadata".to_owned(),
            fields,
        });
    }

    let product_exists: bool = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM products WHERE id = $1) AS "exists!""#,
        product_id,
    )
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    if !product_exists {
        return Err(GelyanError::NotFound {
            resource: format!("product {product_id}"),
        });
    }

    // Encode lossy WebP on the bounded blocking pool (outside any SQL transaction, `m20`).
    let encoded = process_uploaded_image_off_runtime(
        raw_bytes,
        DEFAULT_MAX_OUTPUT_EDGE,
        DEFAULT_WEBP_QUALITY,
    )
    .await?;

    let media_id = Uuid::now_v7();
    let storage_key = format!("products/{product_id}/{media_id}.{}", encoded.extension);

    // Persist binary to storage before opening SQL transaction.
    storage
        .put(&storage_key, encoded.bytes, encoded.mime_type)
        .await?;

    let mut tx = pool.begin().await.map_err(db_err)?;

    let next_pos: i32 = sqlx::query_scalar!(
        r#"SELECT COALESCE(MAX(position) + 1, 0) AS "next!" FROM product_media WHERE product_id = $1"#,
        product_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    // If uploading a new 'main' image, demote any previous 'main' image to 'gallery'.
    if role == "main" {
        sqlx::query!(
            "UPDATE product_media SET role = 'gallery' WHERE product_id = $1 AND role = 'main'",
            product_id,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    let row = match sqlx::query!(
        r#"
        INSERT INTO product_media (id, product_id, storage_key, mime_type, alt_i18n, role, position)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        RETURNING id, product_id, storage_key, mime_type, alt_i18n, role, position, created_at
        "#,
        media_id,
        product_id,
        storage_key,
        encoded.mime_type,
        alt_i18n,
        role,
        next_pos,
    )
    .fetch_one(&mut *tx)
    .await
    {
        Ok(r) => r,
        Err(err) => {
            let _ = storage.delete(&storage_key).await;
            return Err(db_err(err));
        }
    };

    let is_active: bool = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM products WHERE id = $1 AND status = 'active') AS "exists!""#,
        product_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if is_active {
        enqueue_search_product_job_tx(&mut tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, product_id).await?;
    }

    tx.commit().await.map_err(db_err)?;

    Ok(ProductMediaView {
        url: format!("/media/{}", row.storage_key),
        id: row.id,
        product_id: row.product_id,
        storage_key: row.storage_key,
        mime_type: row.mime_type,
        alt_i18n: row.alt_i18n,
        role: row.role,
        position: row.position,
        created_at: row.created_at,
    })
}

/// Update `role` and/or `alt_i18n` on an existing `product_media` item.
pub async fn update_product_media(
    pool: &PgPool,
    product_id: Uuid,
    media_id: Uuid,
    role: Option<&str>,
    alt_i18n: Option<serde_json::Value>,
) -> Result<ProductMediaView, GelyanError> {
    let mut fields = BTreeMap::new();
    if let Some(r) = role
        && !ALLOWED_MEDIA_ROLES.contains(&r.trim())
    {
        fields.insert(
            "role".to_owned(),
            vec![format!(
                "must be one of: {}",
                ALLOWED_MEDIA_ROLES.join(", ")
            )],
        );
    }
    if let Some(ref alt) = alt_i18n
        && !alt.is_object()
    {
        fields.insert(
            "alt_i18n".to_owned(),
            vec!["must be a JSON object".to_owned()],
        );
    }
    if !fields.is_empty() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid media update".to_owned(),
            fields,
        });
    }

    let mut tx = pool.begin().await.map_err(db_err)?;
    let existing = sqlx::query!(
        r#"
        SELECT id, role, alt_i18n
        FROM product_media
        WHERE id = $1 AND product_id = $2
        FOR UPDATE
        "#,
        media_id,
        product_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?
    .ok_or_else(|| GelyanError::NotFound {
        resource: format!("product media {media_id}"),
    })?;

    let new_role = role.map(str::trim).unwrap_or(&existing.role).to_owned();
    let new_alt = alt_i18n.unwrap_or(existing.alt_i18n);

    if new_role == "main" && existing.role != "main" {
        sqlx::query!(
            "UPDATE product_media SET role = 'gallery' WHERE product_id = $1 AND role = 'main' AND id <> $2",
            product_id,
            media_id,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    let row = sqlx::query!(
        r#"
        UPDATE product_media
        SET role = $3, alt_i18n = $4
        WHERE id = $1 AND product_id = $2
        RETURNING id, product_id, storage_key, mime_type, alt_i18n, role, position, created_at
        "#,
        media_id,
        product_id,
        new_role,
        new_alt,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;

    let is_active: bool = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM products WHERE id = $1 AND status = 'active') AS "exists!""#,
        product_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if is_active {
        enqueue_search_product_job_tx(&mut tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, product_id).await?;
    }

    tx.commit().await.map_err(db_err)?;

    Ok(ProductMediaView {
        url: format!("/media/{}", row.storage_key),
        id: row.id,
        product_id: row.product_id,
        storage_key: row.storage_key,
        mime_type: row.mime_type,
        alt_i18n: row.alt_i18n,
        role: row.role,
        position: row.position,
        created_at: row.created_at,
    })
}

/// Atomically persist drag-and-drop media ordering (`position = 0, 1, 2, ...`).
pub async fn reorder_product_media(
    pool: &PgPool,
    product_id: Uuid,
    ordered_media_ids: &[Uuid],
) -> Result<Vec<ProductMediaView>, GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;

    let existing_ids: Vec<Uuid> = sqlx::query_scalar!(
        "SELECT id FROM product_media WHERE product_id = $1 FOR UPDATE",
        product_id,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    let existing_set: BTreeSet<Uuid> = existing_ids.into_iter().collect();
    let provided_set: BTreeSet<Uuid> = ordered_media_ids.iter().copied().collect();

    if provided_set.len() != ordered_media_ids.len() || provided_set != existing_set {
        let mut fields = BTreeMap::new();
        fields.insert(
            "media_ids".to_owned(),
            vec!["must contain every media UUID of this product exactly once".to_owned()],
        );
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid media reorder list".to_owned(),
            fields,
        });
    }

    for (pos, &mid) in ordered_media_ids.iter().enumerate() {
        sqlx::query!(
            "UPDATE product_media SET position = $3 WHERE id = $1 AND product_id = $2",
            mid,
            product_id,
            pos as i32,
        )
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    }

    let is_active: bool = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM products WHERE id = $1 AND status = 'active') AS "exists!""#,
        product_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if is_active {
        enqueue_search_product_job_tx(&mut tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, product_id).await?;
    }

    tx.commit().await.map_err(db_err)?;
    list_product_media_rows(pool, product_id).await
}

/// Delete a `product_media` record and remove its binary from [`MediaStorage`].
pub async fn delete_product_media(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    product_id: Uuid,
    media_id: Uuid,
) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;

    let storage_key: Option<String> = sqlx::query_scalar!(
        "DELETE FROM product_media WHERE id = $1 AND product_id = $2 RETURNING storage_key",
        media_id,
        product_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;

    let Some(key) = storage_key else {
        return Err(GelyanError::NotFound {
            resource: format!("product media {media_id}"),
        });
    };

    let is_active: bool = sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM products WHERE id = $1 AND status = 'active') AS "exists!""#,
        product_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    if is_active {
        enqueue_search_product_job_tx(&mut tx, JOB_TYPE_SEARCH_UPSERT_PRODUCT, product_id).await?;
    }

    tx.commit().await.map_err(db_err)?;

    // Remove binary outside the SQL transaction.
    if let Err(err) = storage.delete(&key).await {
        tracing::warn!(storage_key = %key, error = %err, "failed to delete media blob from storage");
    }

    Ok(())
}

fn db_err(err: sqlx::Error) -> GelyanError {
    tracing::error!(error = %err, "product_media database error");
    GelyanError::Internal {
        message: format!("database error: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use image::{ImageFormat, Rgb, RgbImage};

    use super::*;

    fn synthetic_png(width: u32, height: u32) -> Vec<u8> {
        let mut img = RgbImage::new(width, height);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = Rgb([
                ((x.wrapping_mul(17) + y.wrapping_mul(3)) % 256) as u8,
                ((y.wrapping_mul(13)) % 256) as u8,
                ((x ^ y) % 256) as u8,
            ]);
        }
        let mut cursor = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img)
            .write_to(&mut cursor, ImageFormat::Png)
            .expect("encode synthetic PNG");
        cursor.into_inner()
    }

    #[test]
    fn resizes_and_encodes_lossy_webp_bitstream() {
        let png = synthetic_png(2000, 1000);
        let encoded = process_uploaded_image(&png, 800, 80).expect("lossy webp encoding");
        assert_eq!(encoded.mime_type, "image/webp");
        assert_eq!(encoded.width, 800);
        assert_eq!(encoded.height, 400);
        // Verify RIFF....WEBP header and VP8 (lossy) chunk (NOT VP8L lossless).
        assert!(encoded.bytes.len() > 16);
        assert_eq!(&encoded.bytes[0..4], b"RIFF");
        assert_eq!(&encoded.bytes[8..12], b"WEBP");
        assert_eq!(&encoded.bytes[12..16], b"VP8 ");
    }

    /// Minimal JPEG with an EXIF APP1 segment carrying `Orientation = 6` (rotate 90° CW).
    fn synthetic_jpeg_with_orientation_6(width: u32, height: u32) -> Vec<u8> {
        let img = RgbImage::from_pixel(width, height, Rgb([200, 30, 30]));
        let mut jpeg = Vec::new();
        DynamicImage::ImageRgb8(img)
            .write_to(&mut std::io::Cursor::new(&mut jpeg), ImageFormat::Jpeg)
            .unwrap();
        let mut exif: Vec<u8> = b"Exif\0\0".to_vec();
        // Big-endian TIFF header, IFD0 at offset 8 with a single SHORT entry 0x0112 = 6.
        exif.extend_from_slice(&[
            b'M', b'M', 0x00, 0x2A, 0x00, 0x00, 0x00, 0x08, 0x00, 0x01, 0x01, 0x12, 0x00, 0x03,
            0x00, 0x00, 0x00, 0x01, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ]);
        let seg_len = u16::try_from(exif.len() + 2).unwrap();
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
        out.extend_from_slice(&seg_len.to_be_bytes());
        out.extend_from_slice(&exif);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    #[test]
    fn applies_exif_orientation_before_encoding() {
        let raw = synthetic_jpeg_with_orientation_6(40, 20);
        let encoded = process_uploaded_image(&raw, 2_000, 80).unwrap();
        assert_eq!((encoded.width, encoded.height), (20, 40));
    }

    #[tokio::test]
    async fn m20_decoding_waits_for_a_permit_and_releases_it_even_on_corrupt_input() {
        let permits = Arc::new(tokio::sync::Semaphore::new(1));

        // While the only permit is held elsewhere, decoding must not start.
        let held = Arc::clone(&permits).acquire_owned().await.unwrap();
        let pending = tokio::spawn({
            let permits = Arc::clone(&permits);
            async move {
                process_uploaded_image_with_permits(&permits, synthetic_png(64, 32), 32, 80).await
            }
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(!pending.is_finished(), "decode must wait for a permit");
        drop(held);
        let encoded = pending
            .await
            .unwrap()
            .expect("decodes once a permit is free");
        assert_eq!((encoded.width, encoded.height), (32, 16));
        assert_eq!(permits.available_permits(), 1);

        // A corrupt payload fails inside `spawn_blocking` and still gives the permit back.
        let corrupt = b"\x89PNG\r\n\x1a\nnot really a png".to_vec();
        let err = process_uploaded_image_with_permits(&permits, corrupt, 32, 80)
            .await
            .unwrap_err();
        assert!(matches!(err, GelyanError::Validation { .. }));
        assert_eq!(permits.available_permits(), 1);
    }

    #[test]
    fn image_decode_permits_are_bounded() {
        let available = image_decode_permits().available_permits();
        assert!((2..=4).contains(&available), "got {available}");
    }

    #[test]
    fn rejects_path_traversal_storage_keys() {
        assert!(validate_storage_key("products/123/img.webp").is_ok());
        assert!(validate_storage_key("../etc/passwd").is_err());
        assert!(validate_storage_key("/abs/path.webp").is_err());
        assert!(validate_storage_key("products/../../secret").is_err());
        assert!(validate_storage_key("").is_err());
    }
}

//! Product media storage (`LocalMediaStorage` implementing `gelyan_ext::MediaStorage`),
//! lossy WebP + AVIF responsive image pipeline (`m21`), and `product_media` CRUD + drag-and-drop
//! ordering.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use gelyan_ext::{MediaImageVariant, MediaStorage};
use gelyan_types::GelyanError;
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageDecoder};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::pricing::{JOB_TYPE_SEARCH_UPSERT_PRODUCT, enqueue_search_product_job_tx};
use crate::products::{ProductMediaView, list_product_media_rows};
use crate::worker::{AsyncJobHandler, ClaimedAsyncJob};

/// Maximum accepted raw upload size (10 MiB).
pub const MAX_MEDIA_UPLOAD_BYTES: usize = 10 * 1024 * 1024;
/// Maximum accepted input pixel dimension per side (decompression-bomb guard).
pub const MAX_INPUT_IMAGE_DIMENSION: u32 = 8_192;
/// Maximum output edge in pixels for resized product media.
pub const DEFAULT_MAX_OUTPUT_EDGE: u32 = 1_600;
/// Default lossy WebP quality (0..=100).
pub const DEFAULT_WEBP_QUALITY: u8 = 82;
/// Responsive widths generated next to the primary blob (`m21`), never above the primary width.
pub const RESPONSIVE_MEDIA_WIDTHS: &[u32] = &[400, 800, 1_600];
/// Deterministic square widths generated for visual swatch textures (64×64 button @2×, 128×128 tooltip @2×).
pub const SWATCH_IMAGE_WIDTHS: &[u32] = &[64, 128];
/// Default lossy AVIF quality (1..=100): visually close to WebP q82 at a much smaller size.
pub const DEFAULT_AVIF_QUALITY: u8 = 70;
/// Default `rav1e` speed preset (1 = slowest … 10 = fastest): fast enough for synchronous uploads.
pub const DEFAULT_AVIF_SPEED: u8 = 8;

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

    async fn metadata(&self, storage_key: &str) -> Result<Option<u64>, GelyanError> {
        let target = self.resolve_safe_path(storage_key)?;
        match tokio::fs::metadata(&target).await {
            Ok(metadata) => Ok(Some(metadata.len())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(GelyanError::Internal {
                message: format!("failed to read media metadata: {err}"),
            }),
        }
    }

    async fn open(
        &self,
        storage_key: &str,
    ) -> Result<Option<Box<dyn tokio::io::AsyncRead + Send + Unpin>>, GelyanError> {
        let target = self.resolve_safe_path(storage_key)?;
        match tokio::fs::File::open(&target).await {
            Ok(file) => Ok(Some(Box::new(file))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(GelyanError::Internal {
                message: format!("failed to open media file: {err}"),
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

/// Narrowly scoped wrapper for the pure-Rust `ravif` (rav1e) lossy AVIF encoder.
///
/// Zero monetary or domain arithmetic — `ravif` only takes its 1..=100 quality as `f32`.
/// Single-threaded on purpose: the caller already holds an `m20` image permit on the blocking
/// pool, and a rayon fan-out would escape that bound.
#[allow(clippy::disallowed_types)]
fn encode_lossy_avif(
    img: &DynamicImage,
    quality_u8: u8,
    speed: u8,
) -> Result<Vec<u8>, GelyanError> {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let to_usize = |v: u32| {
        usize::try_from(v).map_err(|_| GelyanError::Internal {
            message: "image dimension does not fit in usize".to_owned(),
        })
    };
    let pixels: Vec<ravif::RGBA8> = rgba
        .pixels()
        .map(|p| ravif::RGBA8::new(p[0], p[1], p[2], p[3]))
        .collect();
    let quality = f32::from(quality_u8.clamp(1, 100));
    let encoded = ravif::Encoder::new()
        .with_quality(quality)
        .with_alpha_quality(quality)
        .with_speed(speed.clamp(1, 10))
        .with_num_threads(Some(1))
        .encode_rgba(ravif::Img::new(
            pixels.as_slice(),
            to_usize(w)?,
            to_usize(h)?,
        ))
        .map_err(|err| GelyanError::Internal {
            message: format!("AVIF encoding failed: {err}"),
        })?;
    Ok(encoded.avif_file)
}

/// One extra responsive encoding produced next to the primary WebP (`m21`).
#[derive(Debug, Clone)]
pub struct EncodedMediaVariant {
    /// `"webp"` or `"avif"` (also the file extension).
    pub format: &'static str,
    pub mime_type: &'static str,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

/// Primary lossy WebP (backward-compatible `storage_key`) plus its responsive variants.
#[derive(Debug, Clone)]
pub struct EncodedMediaSet {
    pub main: EncodedMediaImage,
    pub variants: Vec<EncodedMediaVariant>,
}

/// Encoding parameters of [`process_uploaded_image_set`].
#[derive(Debug, Clone, Copy)]
pub struct MediaEncodingOptions {
    pub max_edge: u32,
    pub webp_quality: u8,
    pub avif_quality: u8,
    pub avif_speed: u8,
}

impl Default for MediaEncodingOptions {
    fn default() -> Self {
        Self {
            max_edge: DEFAULT_MAX_OUTPUT_EDGE,
            webp_quality: DEFAULT_WEBP_QUALITY,
            avif_quality: DEFAULT_AVIF_QUALITY,
            avif_speed: DEFAULT_AVIF_SPEED,
        }
    }
}

/// Responsive widths for a primary image `main_width` px wide: every [`RESPONSIVE_MEDIA_WIDTHS`]
/// entry strictly below it, then `main_width` itself (never upscaled, ascending, deduplicated).
#[must_use]
pub fn responsive_widths(main_width: u32) -> Vec<u32> {
    let mut widths: Vec<u32> = RESPONSIVE_MEDIA_WIDTHS
        .iter()
        .copied()
        .filter(|&w| w < main_width)
        .collect();
    if main_width > 0 {
        widths.push(main_width);
    }
    widths
}

/// Deterministic storage key of a variant: `{stem}-{width}w.{format}` next to the primary key
/// (`products/{p}/{id}.webp` → `products/{p}/{id}-800w.avif`).
#[must_use]
pub fn variant_storage_key(primary_key: &str, width: u32, format: &str) -> String {
    let stem = primary_key
        .rsplit_once('.')
        .map_or(primary_key, |(stem, _ext)| stem);
    format!("{stem}-{width}w.{format}")
}

/// Persisted shape of one `product_media.variants` element.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StoredMediaVariant {
    pub format: String,
    pub width: i32,
    pub height: i32,
    pub storage_key: String,
}

/// Parse `product_media.variants` (tolerating legacy / malformed values as "no variants").
#[must_use]
pub fn stored_media_variants(raw: &serde_json::Value) -> Vec<StoredMediaVariant> {
    serde_json::from_value(raw.clone()).unwrap_or_default()
}

/// Every storage key owned by a media row: the primary blob plus all stored variants.
#[must_use]
pub fn media_storage_keys(primary_key: &str, raw_variants: &serde_json::Value) -> Vec<String> {
    let mut keys = vec![primary_key.to_owned()];
    keys.extend(
        stored_media_variants(raw_variants)
            .into_iter()
            .map(|v| v.storage_key),
    );
    keys
}

/// Public responsive candidates of a media row (`m21`): the primary WebP (when its dimensions are
/// known) merged with the stored variants, sorted by format then ascending width. Legacy rows
/// (no dimensions, no variants) yield an empty list and consumers fall back to the primary URL.
#[must_use]
pub fn media_image_variants(
    primary_key: &str,
    width: Option<i32>,
    height: Option<i32>,
    raw_variants: &serde_json::Value,
) -> Vec<MediaImageVariant> {
    let mut out: Vec<MediaImageVariant> = stored_media_variants(raw_variants)
        .into_iter()
        .filter(|v| validate_storage_key(&v.storage_key).is_ok())
        .map(|v| MediaImageVariant {
            url: format!("/media/{}", v.storage_key),
            format: v.format,
            width: v.width,
            height: v.height,
        })
        .collect();
    if let (Some(w), Some(h)) = (width, height)
        && primary_key.ends_with(".webp")
        && !out.iter().any(|v| v.format == "webp" && v.width == w)
    {
        out.push(MediaImageVariant {
            format: "webp".to_owned(),
            width: w,
            height: h,
            url: format!("/media/{primary_key}"),
        });
    }
    out.sort_by(|a, b| a.format.cmp(&b.format).then(a.width.cmp(&b.width)));
    out
}

/// Decode an uploaded image, enforce the 10 MiB / `8192 × 8192` bounds, bake in the EXIF
/// orientation, and resize to fit within `max_edge × max_edge` (aspect ratio preserved).
fn decode_bounded_and_resize(raw_bytes: &[u8], max_edge: u32) -> Result<DynamicImage, GelyanError> {
    decode_bounded_and_resize_with_limit(raw_bytes, max_edge, MAX_MEDIA_UPLOAD_BYTES)
}

fn decode_bounded_and_resize_with_limit(
    raw_bytes: &[u8],
    max_edge: u32,
    max_bytes: usize,
) -> Result<DynamicImage, GelyanError> {
    if raw_bytes.is_empty() {
        let mut fields = BTreeMap::new();
        fields.insert("file".to_owned(), vec!["image payload is empty".to_owned()]);
        return Err(GelyanError::Validation {
            code: "invalid_media".to_owned(),
            message: "uploaded image file is empty".to_owned(),
            fields,
        });
    }
    if raw_bytes.len() > max_bytes {
        let mut fields = BTreeMap::new();
        fields.insert(
            "file".to_owned(),
            vec![format!("image exceeds maximum size of {max_bytes} bytes")],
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
    Ok(if w > max_edge || h > max_edge {
        img.resize(max_edge, max_edge, FilterType::Lanczos3)
    } else {
        img
    })
}

fn encode_primary_webp(
    resized: &DynamicImage,
    quality: u8,
) -> Result<EncodedMediaImage, GelyanError> {
    let (out_w, out_h) = resized.dimensions();
    Ok(EncodedMediaImage {
        bytes: encode_lossy_webp_ffi(resized, quality)?,
        mime_type: "image/webp",
        extension: "webp",
        width: out_w,
        height: out_h,
    })
}

/// Decode an uploaded image (JPEG, PNG, WebP, GIF), enforce size & dimension bounds,
/// resize to fit within `max_edge × max_edge` preserving aspect ratio, and encode as
/// **lossy WebP** (`image/webp`).
pub fn process_uploaded_image(
    raw_bytes: &[u8],
    max_edge: u32,
    quality: u8,
) -> Result<EncodedMediaImage, GelyanError> {
    let resized = decode_bounded_and_resize(raw_bytes, max_edge)?;
    encode_primary_webp(&resized, quality)
}

/// Full `m21` pipeline: decode once (same bounds as [`process_uploaded_image`]), encode the
/// primary lossy WebP, then one lossy **WebP** per responsive width strictly below the primary
/// width and one lossy **AVIF** per responsive width up to the primary width (never upscaled).
pub fn process_uploaded_image_set(
    raw_bytes: &[u8],
    opts: MediaEncodingOptions,
) -> Result<EncodedMediaSet, GelyanError> {
    let resized = decode_bounded_and_resize(raw_bytes, opts.max_edge)?;
    encode_media_set(&resized, opts)
}

fn encode_media_set(
    resized: &DynamicImage,
    opts: MediaEncodingOptions,
) -> Result<EncodedMediaSet, GelyanError> {
    let main = encode_primary_webp(resized, opts.webp_quality)?;
    let mut variants = Vec::new();
    for width in responsive_widths(main.width) {
        let scaled = if width == main.width {
            resized.clone()
        } else {
            resized.resize(width, u32::MAX, FilterType::Lanczos3)
        };
        let (vw, vh) = scaled.dimensions();
        if width < main.width {
            variants.push(EncodedMediaVariant {
                format: "webp",
                mime_type: "image/webp",
                width: vw,
                height: vh,
                bytes: encode_lossy_webp_ffi(&scaled, opts.webp_quality)?,
            });
        }
        variants.push(EncodedMediaVariant {
            format: "avif",
            mime_type: "image/avif",
            width: vw,
            height: vh,
            bytes: encode_lossy_avif(&scaled, opts.avif_quality, opts.avif_speed)?,
        });
    }
    Ok(EncodedMediaSet { main, variants })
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
    run_with_image_permit(permits, move || {
        process_uploaded_image(&raw_bytes, max_edge, quality)
    })
    .await
}

/// Run [`process_uploaded_image_set`] (primary WebP + responsive WebP/AVIF variants) on the
/// blocking pool under the same [`image_decode_permits`] bound as single-image processing (`m20`):
/// one permit covers the decode and every encode of the upload.
pub async fn process_uploaded_image_set_off_runtime(
    raw_bytes: Vec<u8>,
    opts: MediaEncodingOptions,
) -> Result<EncodedMediaSet, GelyanError> {
    run_with_image_permit(image_decode_permits(), move || {
        process_uploaded_image_set(&raw_bytes, opts)
    })
    .await
}

/// [`process_uploaded_image_set`] for an image read from an import archive (P1.4d), whose
/// unpacked size limit (`max_bytes`, 40 MB) is larger than a single Admin upload's.
pub fn process_import_image_set(
    raw_bytes: &[u8],
    max_bytes: usize,
) -> Result<EncodedMediaSet, GelyanError> {
    let opts = MediaEncodingOptions::default();
    let resized = decode_bounded_and_resize_with_limit(raw_bytes, opts.max_edge, max_bytes)?;
    encode_media_set(&resized, opts)
}

/// One of the shared decode permits, held by the catalog import while it encodes a batch of
/// pictures on the blocking pool (P14D-021): the import never takes more than one, so Admin
/// uploads keep the others.
pub(crate) async fn acquire_image_permit() -> Result<tokio::sync::OwnedSemaphorePermit, GelyanError>
{
    Arc::clone(image_decode_permits())
        .acquire_owned()
        .await
        .map_err(|_| GelyanError::Internal {
            message: "image permits closed".to_owned(),
        })
}

/// Run [`process_import_image_set`] on the blocking pool under the shared decode permits.
pub async fn process_import_image_set_off_runtime(
    raw_bytes: Vec<u8>,
    max_bytes: usize,
) -> Result<EncodedMediaSet, GelyanError> {
    run_with_image_permit(image_decode_permits(), move || {
        process_import_image_set(&raw_bytes, max_bytes)
    })
    .await
}

/// Center-crop an uploaded swatch texture to a 1:1 square and encode deterministic 64×64 & 128×128
/// lossy WebP (q82) + AVIF (q70, speed 8) variants (`docs/specs/configurable-products-and-swatches.md` §2.2).
///
/// The primary `main` blob is the 128×128 WebP stored at `swatches/{attribute_id}/{option_id}.webp`;
/// `variants` contains `64w` WebP, `64w` AVIF, and `128w` AVIF (the caller records `128w` WebP
/// pointing to the primary key in `swatch_image_variants` so all 4 candidates are listed cleanly
/// without duplicating the 128×128 WebP blob on disk).
pub fn process_swatch_image_set(raw_bytes: &[u8]) -> Result<EncodedMediaSet, GelyanError> {
    let decoded = decode_bounded_and_resize(raw_bytes, MAX_INPUT_IMAGE_DIMENSION)?;
    let (w, h) = decoded.dimensions();
    let side = w.min(h);
    let x = (w - side) / 2;
    let y = (h - side) / 2;
    let square = decoded.crop_imm(x, y, side, side);

    let img_128 = square.resize_exact(128, 128, FilterType::Lanczos3);
    let img_64 = square.resize_exact(64, 64, FilterType::Lanczos3);

    let main = encode_primary_webp(&img_128, DEFAULT_WEBP_QUALITY)?;
    let variants = vec![
        EncodedMediaVariant {
            format: "webp",
            mime_type: "image/webp",
            width: 64,
            height: 64,
            bytes: encode_lossy_webp_ffi(&img_64, DEFAULT_WEBP_QUALITY)?,
        },
        EncodedMediaVariant {
            format: "avif",
            mime_type: "image/avif",
            width: 64,
            height: 64,
            bytes: encode_lossy_avif(&img_64, DEFAULT_AVIF_QUALITY, DEFAULT_AVIF_SPEED)?,
        },
        EncodedMediaVariant {
            format: "avif",
            mime_type: "image/avif",
            width: 128,
            height: 128,
            bytes: encode_lossy_avif(&img_128, DEFAULT_AVIF_QUALITY, DEFAULT_AVIF_SPEED)?,
        },
    ];
    Ok(EncodedMediaSet { main, variants })
}

/// Run [`process_swatch_image_set`] on the blocking thread pool under [`image_decode_permits`].
pub async fn process_swatch_image_set_off_runtime(
    raw_bytes: Vec<u8>,
) -> Result<EncodedMediaSet, GelyanError> {
    run_with_image_permit(image_decode_permits(), move || {
        process_swatch_image_set(&raw_bytes)
    })
    .await
}

/// Clone a product media primary blob and all its stored variants under a fresh `(product_id, media_id)`
/// namespace so deleting one variant's media never orphans another variant's blobs.
pub(crate) async fn clone_product_media_blobs(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    src_primary_key: &str,
    src_mime_type: &str,
    src_variants_json: &serde_json::Value,
    dst_product_id: Uuid,
    dst_media_id: Uuid,
) -> Result<(String, serde_json::Value), GelyanError> {
    let ext = src_primary_key
        .rsplit_once('.')
        .map_or("webp", |(_, ext)| ext);
    let dst_primary_key = format!("products/{dst_product_id}/{dst_media_id}.{ext}");
    let src_variants = stored_media_variants(src_variants_json);
    MediaCleanup {
        primary: dst_primary_key.clone(),
        keys: std::iter::once(dst_primary_key.clone())
            .chain(src_variants.iter().filter_map(|variant| {
                let width = u32::try_from(variant.width).ok()?;
                Some(variant_storage_key(
                    &dst_primary_key,
                    width,
                    &variant.format,
                ))
            }))
            .collect(),
    }
    .enqueue(pool, 60)
    .await?;
    let mut written_keys = Vec::new();
    let mut dst_variants = Vec::new();

    let res: Result<(), GelyanError> = async {
        if let Some(bytes) = storage.get(src_primary_key).await? {
            storage.put(&dst_primary_key, bytes, src_mime_type).await?;
            written_keys.push(dst_primary_key.clone());
        } else {
            return Err(GelyanError::NotFound {
                resource: format!("source media blob {src_primary_key}"),
            });
        }

        for variant in src_variants {
            if let Some(bytes) = storage.get(&variant.storage_key).await? {
                let Ok(w) = u32::try_from(variant.width) else {
                    continue;
                };
                let dst_key = variant_storage_key(&dst_primary_key, w, &variant.format);
                let mime = if variant.format == "avif" {
                    "image/avif"
                } else {
                    "image/webp"
                };
                storage.put(&dst_key, bytes, mime).await?;
                written_keys.push(dst_key.clone());
                dst_variants.push(StoredMediaVariant {
                    format: variant.format,
                    width: variant.width,
                    height: variant.height,
                    storage_key: dst_key,
                });
            }
        }
        Ok(())
    }
    .await;

    if let Err(err) = res {
        delete_blobs(storage, &written_keys).await;
        return Err(err);
    }

    let variants_json =
        serde_json::to_value(&dst_variants).map_err(|err| GelyanError::Internal {
            message: format!("failed to serialize cloned media variants: {err}"),
        })?;

    Ok((dst_primary_key, variants_json))
}

async fn run_with_image_permit<T, F>(
    permits: &Arc<tokio::sync::Semaphore>,
    work: F,
) -> Result<T, GelyanError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, GelyanError> + Send + 'static,
{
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
        work()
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

/// Upload, resize, encode to lossy WebP (+ responsive WebP/AVIF variants, `m21`), store every
/// blob in `storage`, and insert a `product_media` row.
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

    // Encode the primary WebP + responsive WebP/AVIF variants on the bounded blocking pool
    // (outside any SQL transaction, `m20` / `m21`).
    let encoded =
        process_uploaded_image_set_off_runtime(raw_bytes, MediaEncodingOptions::default()).await?;

    let media_id = Uuid::now_v7();
    let storage_key = format!(
        "products/{product_id}/{media_id}.{}",
        encoded.main.extension
    );
    let main_width = dimension_i32(encoded.main.width)?;
    let main_height = dimension_i32(encoded.main.height)?;
    let mime_type = encoded.main.mime_type;

    // Persist every binary to storage before opening the SQL transaction; on any failure,
    // remove what was already written so no orphan file is left behind.
    let mut written_keys: Vec<String> = Vec::with_capacity(1 + encoded.variants.len());
    let mut stored_variants: Vec<StoredMediaVariant> = Vec::with_capacity(encoded.variants.len());
    let put_result: Result<(), GelyanError> = async {
        storage
            .put(&storage_key, encoded.main.bytes, mime_type)
            .await?;
        written_keys.push(storage_key.clone());
        for variant in encoded.variants {
            let key = variant_storage_key(&storage_key, variant.width, variant.format);
            stored_variants.push(StoredMediaVariant {
                format: variant.format.to_owned(),
                width: dimension_i32(variant.width)?,
                height: dimension_i32(variant.height)?,
                storage_key: key.clone(),
            });
            storage.put(&key, variant.bytes, variant.mime_type).await?;
            written_keys.push(key);
        }
        Ok(())
    }
    .await;
    if let Err(err) = put_result {
        delete_blobs(storage, &written_keys).await;
        return Err(err);
    }
    let variants_json =
        serde_json::to_value(&stored_variants).map_err(|err| GelyanError::Internal {
            message: format!("failed to serialize media variants: {err}"),
        })?;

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
        INSERT INTO product_media
            (id, product_id, storage_key, mime_type, alt_i18n, role, position, width, height, variants)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
        RETURNING id, product_id, storage_key, mime_type, alt_i18n, role, position, created_at,
                  width, height, variants
        "#,
        media_id,
        product_id,
        storage_key,
        mime_type,
        alt_i18n,
        role,
        next_pos,
        main_width,
        main_height,
        variants_json,
    )
    .fetch_one(&mut *tx)
    .await
    {
        Ok(r) => r,
        Err(err) => {
            drop(tx);
            delete_blobs(storage, &written_keys).await;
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
        variants: media_image_variants(&row.storage_key, row.width, row.height, &row.variants),
        width: row.width,
        height: row.height,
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

/// An imported image already encoded and written to storage under its final
/// `products/{product_id}/{media_id}.webp` key, waiting for its `product_media` row (P1.4d).
#[derive(Debug, Clone)]
pub struct StagedProductMedia {
    pub media_id: Uuid,
    pub storage_key: String,
    pub mime_type: String,
    pub width: i32,
    pub height: i32,
    pub variants: Vec<StoredMediaVariant>,
}

/// Change the role and alt texts of an image the import already linked (same source file).
/// A new `main` demotes the previous one, as on insert.
pub(crate) async fn update_imported_product_media_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
    media_id: Uuid,
    role: &str,
    alt_i18n: &serde_json::Value,
) -> Result<(), GelyanError> {
    if !ALLOWED_MEDIA_ROLES.contains(&role) || !alt_i18n.is_object() {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid imported media metadata".to_owned(),
            fields: BTreeMap::new(),
        });
    }
    if role == "main" {
        sqlx::query!(
            "UPDATE product_media SET role = 'gallery' WHERE product_id = $1 AND role = 'main' AND id <> $2",
            product_id,
            media_id,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }
    sqlx::query!(
        "UPDATE product_media SET role = $3, alt_i18n = $4 WHERE id = $1 AND product_id = $2",
        media_id,
        product_id,
        role,
        alt_i18n,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Link a staged imported image to its product inside the caller's batch transaction.
///
/// Same ordering rules as [`upload_product_media`] (appended position, a new `main` demotes the
/// previous one), plus the idempotent `source_sha256`: returns `false` and writes nothing when
/// the product already holds an image made from the same source file.
pub(crate) async fn insert_imported_product_media_tx(
    tx: &mut Transaction<'_, Postgres>,
    product_id: Uuid,
    staged: &StagedProductMedia,
    role: &str,
    alt_i18n: &serde_json::Value,
    source_sha256: &[u8],
) -> Result<bool, GelyanError> {
    if !ALLOWED_MEDIA_ROLES.contains(&role) || !alt_i18n.is_object() || source_sha256.len() != 32 {
        return Err(GelyanError::Validation {
            code: "validation_failed".to_owned(),
            message: "invalid imported media metadata".to_owned(),
            fields: BTreeMap::new(),
        });
    }
    let already: bool = sqlx::query_scalar!(
        r#"SELECT EXISTS(
            SELECT 1 FROM product_media WHERE product_id = $1 AND source_sha256 = $2
        ) AS "exists!""#,
        product_id,
        source_sha256,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;
    if already {
        return Ok(false);
    }
    let next_pos: i32 = sqlx::query_scalar!(
        r#"SELECT COALESCE(MAX(position) + 1, 0) AS "next!" FROM product_media WHERE product_id = $1"#,
        product_id,
    )
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;
    if role == "main" {
        sqlx::query!(
            "UPDATE product_media SET role = 'gallery' WHERE product_id = $1 AND role = 'main'",
            product_id,
        )
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
    }
    let variants_json =
        serde_json::to_value(&staged.variants).map_err(|err| GelyanError::Internal {
            message: format!("failed to serialize media variants: {err}"),
        })?;
    sqlx::query!(
        r#"
        INSERT INTO product_media
            (id, product_id, storage_key, mime_type, alt_i18n, role, position, width, height,
             variants, source_sha256)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
        "#,
        staged.media_id,
        product_id,
        staged.storage_key,
        staged.mime_type,
        alt_i18n,
        role,
        next_pos,
        staged.width,
        staged.height,
        variants_json,
        source_sha256,
    )
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(true)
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
        RETURNING id, product_id, storage_key, mime_type, alt_i18n, role, position, created_at,
                  width, height, variants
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
        variants: media_image_variants(&row.storage_key, row.width, row.height, &row.variants),
        width: row.width,
        height: row.height,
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

/// Delete a `product_media` record and remove its primary blob and every variant from [`MediaStorage`].
pub async fn delete_product_media(
    pool: &PgPool,
    storage: &dyn MediaStorage,
    product_id: Uuid,
    media_id: Uuid,
) -> Result<(), GelyanError> {
    let mut tx = pool.begin().await.map_err(db_err)?;

    let deleted = sqlx::query!(
        "DELETE FROM product_media WHERE id = $1 AND product_id = $2 RETURNING storage_key, variants",
        media_id,
        product_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_err)?;

    let Some(deleted) = deleted else {
        return Err(GelyanError::NotFound {
            resource: format!("product media {media_id}"),
        });
    };
    let keys = media_storage_keys(&deleted.storage_key, &deleted.variants);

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

    // Remove the primary blob and every variant outside the SQL transaction.
    delete_blobs(storage, &keys).await;

    Ok(())
}

pub(crate) const JOB_TYPE_MEDIA_CLEANUP: &str = "media.cleanup";

#[derive(Deserialize, Serialize)]
pub(crate) struct MediaCleanup {
    pub primary: String,
    pub keys: Vec<String>,
}

impl MediaCleanup {
    pub(crate) async fn enqueue<'e>(
        &self,
        db: impl sqlx::Executor<'e, Database = Postgres>,
        delay_minutes: i32,
    ) -> Result<(), GelyanError> {
        let payload = serde_json::json!(self);
        sqlx::query!(
            r#"
            INSERT INTO async_jobs (queue, job_type, payload, max_attempts, run_at)
            VALUES ('default', $1, $2, 8, now() + $3::integer * INTERVAL '1 minute')
            "#,
            JOB_TYPE_MEDIA_CLEANUP,
            payload,
            delay_minutes,
        )
        .execute(db)
        .await
        .map_err(db_err)?;
        Ok(())
    }
}

pub(crate) struct MediaCleanupJobHandler {
    pub pool: PgPool,
    pub storage: Arc<dyn MediaStorage>,
}

#[async_trait]
impl AsyncJobHandler for MediaCleanupJobHandler {
    async fn handle(&self, job: &ClaimedAsyncJob) -> Result<(), GelyanError> {
        let cleanup: MediaCleanup =
            serde_json::from_value(job.payload.clone()).map_err(|error| GelyanError::Internal {
                message: format!("invalid media cleanup job: {error}"),
            })?;
        cleanup.run(&self.pool, self.storage.as_ref()).await
    }
}

impl MediaCleanup {
    pub(crate) async fn run(
        &self,
        pool: &PgPool,
        storage: &dyn MediaStorage,
    ) -> Result<(), GelyanError> {
        let referenced = sqlx::query_scalar!(
            r#"
            SELECT (
                EXISTS (SELECT 1 FROM product_media WHERE storage_key = $1)
                OR EXISTS (SELECT 1 FROM attribute_options WHERE swatch_type = 'image' AND swatch_value = $1)
            ) AS "referenced!"
            "#,
            self.primary,
        )
        .fetch_one(pool)
        .await
        .map_err(db_err)?;
        if !referenced {
            for key in self.keys.iter().collect::<BTreeSet<_>>() {
                validate_storage_key(key)?;
                storage.delete(key).await?;
            }
        }
        Ok(())
    }
}

/// Best-effort removal of media blobs (already-missing files are not an error).
pub(crate) async fn delete_blobs(storage: &dyn MediaStorage, keys: &[String]) {
    let unique: BTreeSet<&str> = keys.iter().map(String::as_str).collect();
    for key in unique {
        if let Err(err) = storage.delete(key).await {
            tracing::warn!(storage_key = %key, error = %err, "failed to delete media blob from storage");
        }
    }
}

fn dimension_i32(value: u32) -> Result<i32, GelyanError> {
    i32::try_from(value).map_err(|_| GelyanError::Internal {
        message: format!("image dimension {value} overflows i32"),
    })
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
    fn m21_responsive_widths_never_upscale() {
        assert_eq!(responsive_widths(1600), vec![400, 800, 1600]);
        assert_eq!(responsive_widths(1000), vec![400, 800, 1000]);
        assert_eq!(responsive_widths(800), vec![400, 800]);
        assert_eq!(responsive_widths(401), vec![400, 401]);
        assert_eq!(responsive_widths(120), vec![120]);
        assert!(responsive_widths(0).is_empty());
    }

    #[test]
    fn m21_variant_keys_are_deterministic_siblings() {
        let key = "products/a/b.webp";
        assert_eq!(
            variant_storage_key(key, 800, "avif"),
            "products/a/b-800w.avif"
        );
        assert_eq!(
            variant_storage_key(key, 400, "webp"),
            "products/a/b-400w.webp"
        );
        assert!(validate_storage_key(&variant_storage_key(key, 1600, "avif")).is_ok());
    }

    #[test]
    fn m21_image_variants_merge_primary_and_tolerate_legacy_rows() {
        let stored = serde_json::json!([
            {"format": "avif", "width": 800, "height": 1000, "storage_key": "products/a/b-800w.avif"},
            {"format": "webp", "width": 400, "height": 500, "storage_key": "products/a/b-400w.webp"},
            {"format": "avif", "width": 400, "height": 500, "storage_key": "products/a/b-400w.avif"},
            {"format": "avif", "width": 1, "height": 1, "storage_key": "../escape.avif"},
        ]);
        let got = media_image_variants("products/a/b.webp", Some(800), Some(1000), &stored);
        let urls: Vec<&str> = got.iter().map(|v| v.url.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "/media/products/a/b-400w.avif",
                "/media/products/a/b-800w.avif",
                "/media/products/a/b-400w.webp",
                "/media/products/a/b.webp",
            ]
        );
        // Legacy rows: no dimensions, `[]` or malformed JSON → no candidates.
        assert!(
            media_image_variants("products/a/b.webp", None, None, &serde_json::json!([]))
                .is_empty()
        );
        assert!(
            media_image_variants(
                "products/a/b.webp",
                None,
                None,
                &serde_json::json!({"x": 1})
            )
            .is_empty()
        );
        assert_eq!(
            media_storage_keys("products/a/b.webp", &stored).len(),
            5,
            "primary + every stored variant key"
        );
    }

    #[test]
    fn m21_image_set_encodes_lossy_webp_and_avif_without_upscaling() {
        let set =
            process_uploaded_image_set(&synthetic_png(1000, 500), MediaEncodingOptions::default())
                .expect("encode set");
        assert_eq!((set.main.width, set.main.height), (1000, 500));
        let got: Vec<(&str, u32, u32)> = set
            .variants
            .iter()
            .map(|v| (v.format, v.width, v.height))
            .collect();
        assert_eq!(
            got,
            vec![
                ("webp", 400, 200),
                ("avif", 400, 200),
                ("webp", 800, 400),
                ("avif", 800, 400),
                ("avif", 1000, 500),
            ]
        );
        for v in &set.variants {
            if v.format == "avif" {
                assert_eq!(v.mime_type, "image/avif");
                assert_eq!(&v.bytes[4..12], b"ftypavif");
            } else {
                assert_eq!(&v.bytes[12..16], b"VP8 ", "lossy WebP variant");
            }
        }
        // Bounds of the shared decoder still apply to the full pipeline.
        assert!(process_uploaded_image_set(&[], MediaEncodingOptions::default()).is_err());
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

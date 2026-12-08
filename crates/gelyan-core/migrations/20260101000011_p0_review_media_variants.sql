-- P0 review Lot G (`m21`) — responsive WebP + AVIF lossy media variants.
--
-- The primary blob stays at `product_media.storage_key` (`products/{product_id}/{id}.webp`, max
-- 1600 px edge) so every existing `/media/...` URL keeps working. Each upload now also stores
-- deterministic sibling variants (`{stem}-{w}w.webp`, `{stem}-{w}w.avif`, never upscaled), listed
-- in `variants` so they can be served in `srcset` and removed together with the row.
--
-- Rows created before this migration keep `width`/`height` NULL and `variants = []`: consumers
-- fall back to the single `storage_key` URL.
-- Least-privilege `gelyan_app` DML grants on `product_media` already cover the new columns.

ALTER TABLE product_media
    ADD COLUMN width    INT   NULL,
    ADD COLUMN height   INT   NULL,
    ADD COLUMN variants JSONB NOT NULL DEFAULT '[]'::jsonb;

ALTER TABLE product_media
    -- Both NULL (legacy) or both within the upload bounds. Written NULL-safe: a plain
    -- `(a AND b) OR (...)` would evaluate to NULL (= accepted) for `width = 10, height = NULL`.
    ADD CONSTRAINT product_media_dimensions_check CHECK (
        (width IS NULL) = (height IS NULL)
        AND (width IS NULL OR (width BETWEEN 1 AND 8192 AND height BETWEEN 1 AND 8192))
    ),
    ADD CONSTRAINT product_media_variants_array_check CHECK (
        jsonb_typeof(variants) = 'array' AND jsonb_array_length(variants) <= 16
    );

COMMENT ON COLUMN product_media.width IS
    'Pixel width of the primary WebP blob (NULL for media uploaded before responsive variants).';
COMMENT ON COLUMN product_media.height IS
    'Pixel height of the primary WebP blob (NULL for media uploaded before responsive variants).';
COMMENT ON COLUMN product_media.variants IS
    'Extra encoded blobs: [{"format":"webp"|"avif","width":int,"height":int,"storage_key":text}].';

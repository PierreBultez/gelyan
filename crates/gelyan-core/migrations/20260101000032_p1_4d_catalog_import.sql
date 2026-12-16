-- Migration 32 — Sprint P1.4d: product CSV import (docs/specs/product-csv-import.md §8).
--
--   - `catalog_imports`: one row per import, with its status machine, options, mappings,
--     counters, checkpoint and the private storage keys of the uploaded files and report.
--   - `catalog_import_mappings`: mappings remembered per installation and offered again.
--   - `product_media.source_sha256`: digest of the original image file, so a product never
--     receives the same source image twice (idempotent re-import).
--
-- Invariants enforced by the database (not only by the code):
--   - at most ONE open import per installation (partial unique index on a constant);
--   - status changes follow the §2 graph (trigger), so a stale worker cannot move a finished
--     import back to `importing`;
--   - an import lease is either fully set or fully empty;
--   - `gelyan_app` cannot delete or truncate import rows: housekeeping removes files and sets
--     `files_deleted_at`, the row stays as an audit trace.
--
-- Existing data: both new tables start empty and `product_media.source_sha256` is a new
-- NULL-able column, so no existing row can violate the new constraints.

CREATE TABLE catalog_imports (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    status              TEXT NOT NULL DEFAULT 'uploaded'
                        CHECK (status IN (
                            'uploaded', 'analysing', 'awaiting_mapping', 'checking', 'checked',
                            'importing', 'completed', 'completed_with_errors', 'failed', 'canceled'
                        )),
    csv_storage_key     TEXT NOT NULL CHECK (csv_storage_key ~ '^[0-9a-f-]{36}/source\.csv$'),
    csv_bytes           BIGINT NOT NULL CHECK (csv_bytes > 0),
    images_storage_key  TEXT NULL CHECK (images_storage_key ~ '^[0-9a-f-]{36}/images\.zip$'),
    images_bytes        BIGINT NULL CHECK (images_bytes > 0),
    options             JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(options) = 'object'),
    mappings            JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(mappings) = 'object'),
    -- Values found by the analysis that need a mapping, with the number of rows concerned.
    mapping_needs       JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(mapping_needs) = 'object'),
    counts              JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(counts) = 'object'),
    preview             JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(preview) = 'array'),
    report_storage_key  TEXT NULL CHECK (report_storage_key ~ '^[0-9a-f-]{36}/report\.csv$'),
    checkpoint          JSONB NULL CHECK (checkpoint IS NULL OR jsonb_typeof(checkpoint) = 'object'),
    -- Stable code of a file-level failure (`encoding_invalid`, `header_missing_sku`, ...).
    failure_code        TEXT NULL CHECK (failure_code IS NULL OR failure_code ~ '^[a-z][a-z0-9_]{0,63}$'),
    lease_owner         UUID NULL,
    lease_expires_at    TIMESTAMPTZ NULL,
    created_by_admin_id UUID NULL REFERENCES admin_users(id) ON DELETE SET NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at         TIMESTAMPTZ NULL,
    files_deleted_at    TIMESTAMPTZ NULL,
    CHECK ((images_storage_key IS NULL) = (images_bytes IS NULL)),
    -- Every key lives in this import's own folder: a row can never point at another file.
    CHECK (split_part(csv_storage_key, '/', 1) = id::text),
    CHECK (images_storage_key IS NULL OR split_part(images_storage_key, '/', 1) = id::text),
    CHECK (report_storage_key IS NULL OR split_part(report_storage_key, '/', 1) = id::text),
    CHECK ((lease_owner IS NULL) = (lease_expires_at IS NULL)),
    CHECK (
        (finished_at IS NOT NULL)
        = (status IN ('completed', 'completed_with_errors', 'failed', 'canceled'))
    ),
    CHECK (files_deleted_at IS NULL OR finished_at IS NOT NULL)
);

-- One open import per installation. `failed` is not open: it can be resumed only while no other
-- import is open, which this same index enforces when the resume moves it back to `importing`.
CREATE UNIQUE INDEX idx_catalog_imports_single_open
    ON catalog_imports ((TRUE))
    WHERE status IN ('uploaded', 'analysing', 'awaiting_mapping', 'checking', 'checked', 'importing');

CREATE INDEX idx_catalog_imports_created ON catalog_imports (created_at DESC, id DESC);
CREATE INDEX idx_catalog_imports_files_due
    ON catalog_imports (finished_at)
    WHERE files_deleted_at IS NULL AND finished_at IS NOT NULL;

CREATE FUNCTION enforce_catalog_import_transition() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF NEW.id IS DISTINCT FROM OLD.id
       OR NEW.created_at IS DISTINCT FROM OLD.created_at
       OR NEW.created_by_admin_id IS DISTINCT FROM OLD.created_by_admin_id
          AND NEW.created_by_admin_id IS NOT NULL
       OR NEW.csv_storage_key IS DISTINCT FROM OLD.csv_storage_key
       OR NEW.images_storage_key IS DISTINCT FROM OLD.images_storage_key THEN
        RAISE EXCEPTION 'catalog_imports identity and uploaded files are immutable'
            USING ERRCODE = 'check_violation';
    END IF;
    IF NEW.status IS DISTINCT FROM OLD.status AND NOT (
        (OLD.status = 'uploaded' AND NEW.status IN ('analysing', 'failed', 'canceled'))
        OR (OLD.status = 'analysing' AND NEW.status IN ('awaiting_mapping', 'failed', 'canceled'))
        OR (OLD.status = 'awaiting_mapping' AND NEW.status IN ('checking', 'canceled'))
        OR (OLD.status = 'checking' AND NEW.status IN ('checked', 'awaiting_mapping', 'failed', 'canceled'))
        OR (OLD.status = 'checked' AND NEW.status IN ('checking', 'importing', 'canceled'))
        OR (OLD.status = 'importing' AND NEW.status IN ('completed', 'completed_with_errors', 'failed', 'canceled'))
        OR (OLD.status = 'failed' AND NEW.status = 'importing' AND OLD.checkpoint IS NOT NULL)
    ) THEN
        RAISE EXCEPTION 'illegal catalog import transition % -> %', OLD.status, NEW.status
            USING ERRCODE = 'check_violation';
    END IF;
    IF OLD.files_deleted_at IS NOT NULL AND NEW.files_deleted_at IS NULL THEN
        RAISE EXCEPTION 'catalog import files cannot be restored'
            USING ERRCODE = 'check_violation';
    END IF;
    NEW.updated_at := now();
    RETURN NEW;
END;
$$;
REVOKE ALL ON FUNCTION enforce_catalog_import_transition() FROM PUBLIC;

CREATE TRIGGER trg_catalog_imports_transition
    BEFORE UPDATE ON catalog_imports
    FOR EACH ROW EXECUTE FUNCTION enforce_catalog_import_transition();

CREATE TABLE catalog_import_mappings (
    source_kind  TEXT NOT NULL
                 CHECK (source_kind IN ('website', 'store_view', 'category_root', 'tax_class', 'attribute_set')),
    source_value TEXT NOT NULL CHECK (length(source_value) BETWEEN 1 AND 255),
    -- NULL = "ignore" (only meaningful for store views).
    target_id    UUID NULL,
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (source_kind, source_value),
    CHECK (target_id IS NOT NULL OR source_kind = 'store_view')
);

ALTER TABLE product_media
    ADD COLUMN source_sha256 BYTEA NULL
        CHECK (source_sha256 IS NULL OR octet_length(source_sha256) = 32);

-- A product never receives the same source image twice (§5 re-runs).
CREATE UNIQUE INDEX idx_product_media_source_sha256
    ON product_media (product_id, source_sha256)
    WHERE source_sha256 IS NOT NULL;

-- Least privilege: the runtime login inserts and updates imports and remembered mappings but
-- never deletes them (housekeeping only drops the files).
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_app') THEN
        REVOKE DELETE, TRUNCATE ON catalog_imports, catalog_import_mappings FROM gelyan_app;
        GRANT SELECT, INSERT, UPDATE ON catalog_imports, catalog_import_mappings TO gelyan_app;
    END IF;
END $$;

-- ============================================================================
-- P1.5a: Store content edited by the merchant
-- ============================================================================
-- Authoritative specification: docs/specs/demo-storefront.md (§3.5).
--
--   1. `category_media`: one optional image per category.
--   2. `store_media`: images of the home page, owned by one store.
--   3. `store_home_content`: layout key and typed sections of the home page, with a revision.
--   4. `product_links`: ordered « À porter avec » links between listed products.
--   5. Lookup of a product photo by storage key, for the photo frozen on an order line.
--
-- Default privileges of the first migration already give `gelyan_app` its DML rights.
-- ============================================================================

CREATE TABLE category_media (
    category_id UUID PRIMARY KEY REFERENCES categories(id) ON DELETE CASCADE,
    storage_key TEXT NOT NULL UNIQUE CHECK (char_length(storage_key) BETWEEN 1 AND 255),
    mime_type   TEXT NOT NULL,
    width       INT  NOT NULL CHECK (width BETWEEN 1 AND 8192),
    height      INT  NOT NULL CHECK (height BETWEEN 1 AND 8192),
    variants    JSONB NOT NULL DEFAULT '[]'::jsonb
        CHECK (jsonb_typeof(variants) = 'array' AND jsonb_array_length(variants) <= 16),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE store_media (
    id          UUID PRIMARY KEY DEFAULT uuidv7(),
    store_id    UUID NOT NULL REFERENCES stores(id) ON DELETE CASCADE,
    storage_key TEXT NOT NULL UNIQUE CHECK (char_length(storage_key) BETWEEN 1 AND 255),
    mime_type   TEXT NOT NULL,
    width       INT  NOT NULL CHECK (width BETWEEN 1 AND 8192),
    height      INT  NOT NULL CHECK (height BETWEEN 1 AND 8192),
    variants    JSONB NOT NULL DEFAULT '[]'::jsonb
        CHECK (jsonb_typeof(variants) = 'array' AND jsonb_array_length(variants) <= 16),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_store_media_store ON store_media (store_id, created_at);

CREATE TABLE store_home_content (
    store_id   UUID PRIMARY KEY REFERENCES stores(id) ON DELETE CASCADE,
    revision   BIGINT NOT NULL CHECK (revision > 0),
    layout_key TEXT NOT NULL CHECK (layout_key ~ '^[a-z][a-z0-9_-]{0,63}$'),
    sections   JSONB NOT NULL CHECK (jsonb_typeof(sections) = 'object'),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

COMMENT ON COLUMN store_home_content.sections IS
    'Typed home sections, validated by gelyan-core. Images are referenced by store_media id.';

-- Two editors never silently overwrite each other: every update carries a higher revision.
CREATE FUNCTION store_home_content_guard_revision() RETURNS TRIGGER
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.revision <= OLD.revision THEN
        RAISE EXCEPTION 'store_home_content revision must increase (% -> %)',
            OLD.revision, NEW.revision
            USING ERRCODE = 'check_violation',
                  CONSTRAINT = 'store_home_content_revision_increases';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_store_home_content_revision
    BEFORE UPDATE ON store_home_content
    FOR EACH ROW EXECUTE FUNCTION store_home_content_guard_revision();

-- An image stays in place while a section of the home page uses it, and an image never changes
-- store. The save locks the images it uses (`FOR SHARE`), so a concurrent delete waits for it and
-- then reads the committed sections. When the store itself is deleted, its images go with it.
CREATE FUNCTION store_media_guard() RETURNS TRIGGER
LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        IF NEW.store_id <> OLD.store_id OR NEW.id <> OLD.id THEN
            RAISE EXCEPTION 'store_media cannot move to another store'
                USING ERRCODE = 'check_violation', CONSTRAINT = 'store_media_owner_is_fixed';
        END IF;
        RETURN NEW;
    END IF;
    IF EXISTS (SELECT 1 FROM stores WHERE id = OLD.store_id)
       AND EXISTS (
           SELECT 1 FROM store_home_content h
           WHERE h.store_id = OLD.store_id
             AND jsonb_path_exists(h.sections, '$.** ? (@ == $id)',
                                   jsonb_build_object('id', OLD.id::text))
       ) THEN
        RAISE EXCEPTION 'store_media % is used by the home page', OLD.id
            USING ERRCODE = 'foreign_key_violation', CONSTRAINT = 'store_media_in_use';
    END IF;
    RETURN OLD;
END;
$$;
CREATE TRIGGER trg_store_media_guard
    BEFORE UPDATE OR DELETE ON store_media
    FOR EACH ROW EXECUTE FUNCTION store_media_guard();

CREATE TABLE product_links (
    product_id        UUID NOT NULL REFERENCES products(id) ON DELETE CASCADE,
    kind              TEXT NOT NULL DEFAULT 'related' CHECK (kind = 'related'),
    linked_product_id UUID NOT NULL REFERENCES products(id) ON DELETE CASCADE,
    position          INT  NOT NULL CHECK (position BETWEEN 0 AND 7),
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (product_id, kind, linked_product_id),
    CONSTRAINT product_links_position_key UNIQUE (product_id, kind, position),
    CONSTRAINT product_links_no_self_link CHECK (product_id <> linked_product_id)
);
CREATE INDEX idx_product_links_target ON product_links (linked_product_id);

-- Order lines keep the storage key of the photo they were bought with, and read it back here.
CREATE INDEX idx_product_media_storage_key ON product_media (storage_key);

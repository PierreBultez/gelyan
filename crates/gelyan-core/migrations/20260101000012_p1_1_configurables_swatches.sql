-- ============================================================================
-- Gelyan Core — Migration 12 (Sprint P1.1a: Configurable Products, Swatches & Virtual Products)
-- Normative specification: docs/specs/configurable-products-and-swatches.md §2
-- ============================================================================

-- 1. Variant axes per configurable product
CREATE TABLE product_variant_axes (
    product_id   UUID NOT NULL REFERENCES products(id) ON DELETE CASCADE,
    attribute_id UUID NOT NULL REFERENCES attribute_definitions(id) ON DELETE RESTRICT,
    position     INT NOT NULL DEFAULT 0 CHECK (position >= 0),
    PRIMARY KEY (product_id, attribute_id)
);

CREATE INDEX idx_product_variant_axes_attr ON product_variant_axes (attribute_id);

-- 2. Swatch metadata on attribute_definitions & attribute_options
ALTER TABLE attribute_definitions
    ADD COLUMN display_mode TEXT NOT NULL DEFAULT 'dropdown'
        CHECK (display_mode IN ('dropdown', 'text_swatch', 'visual_swatch')),
    ADD COLUMN update_preview_image BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN use_product_image_for_swatch BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN show_in_product_list BOOLEAN NOT NULL DEFAULT FALSE,
    ADD CONSTRAINT chk_attribute_definitions_display_mode_select
        CHECK (display_mode = 'dropdown' OR data_type = 'select'),
    ADD CONSTRAINT chk_attribute_definitions_variant_axis_select
        CHECK (NOT is_variant_axis OR (data_type = 'select' AND NOT is_translatable)),
    ADD CONSTRAINT chk_attribute_definitions_swatch_flags_select
        CHECK (
            (NOT update_preview_image AND NOT use_product_image_for_swatch AND NOT show_in_product_list)
            OR data_type = 'select'
        );

ALTER TABLE attribute_options
    ADD COLUMN swatch_image_variants JSONB NOT NULL DEFAULT '[]'::jsonb,
    ADD CONSTRAINT chk_attribute_options_swatch_variants_array
        CHECK (jsonb_typeof(swatch_image_variants) = 'array' AND jsonb_array_length(swatch_image_variants) <= 8);

-- 3. Canonical variant combination key & type invariants on products
ALTER TABLE products
    ADD COLUMN variant_combination_key TEXT NULL,
    ADD CONSTRAINT chk_products_variant_combination_key_sync
        CHECK ((parent_id IS NULL) = (variant_combination_key IS NULL)),
    ADD CONSTRAINT chk_products_configurable_no_parent_no_weight
        CHECK (product_type <> 'configurable' OR (parent_id IS NULL AND weight_grams IS NULL)),
    ADD CONSTRAINT chk_products_virtual_no_weight
        CHECK (product_type <> 'virtual' OR weight_grams IS NULL);

CREATE UNIQUE INDEX idx_products_parent_variant_combination
    ON products (parent_id, variant_combination_key)
    WHERE parent_id IS NOT NULL;

-- 4. PostgreSQL integrity triggers
CREATE FUNCTION validate_products_parent_hierarchy() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
AS $$
DECLARE
    v_parent_type    TEXT;
    v_parent_attrset UUID;
BEGIN
    IF NEW.parent_id IS NOT NULL THEN
        IF NEW.parent_id = NEW.id THEN
            RAISE EXCEPTION 'Product % cannot be its own parent', NEW.id;
        END IF;

        IF NEW.product_type NOT IN ('simple', 'virtual') THEN
            RAISE EXCEPTION 'Only simple or virtual products can have a parent (got %)', NEW.product_type;
        END IF;

        SELECT product_type, attribute_set_id
          INTO v_parent_type, v_parent_attrset
          FROM products
         WHERE id = NEW.parent_id;

        IF v_parent_type IS NULL THEN
            RAISE EXCEPTION 'Parent product % does not exist', NEW.parent_id;
        END IF;

        IF v_parent_type <> 'configurable' THEN
            RAISE EXCEPTION 'Parent product % must have product_type = configurable (got %)', NEW.parent_id, v_parent_type;
        END IF;

        IF v_parent_attrset <> NEW.attribute_set_id THEN
            RAISE EXCEPTION 'Variant % attribute_set_id must match parent % attribute_set_id', NEW.id, NEW.parent_id;
        END IF;
    END IF;

    IF TG_OP = 'UPDATE' THEN
        IF OLD.product_type = 'configurable' AND NEW.product_type <> 'configurable' THEN
            IF EXISTS (SELECT 1 FROM products WHERE parent_id = NEW.id)
               OR EXISTS (SELECT 1 FROM product_variant_axes WHERE product_id = NEW.id) THEN
                RAISE EXCEPTION 'Cannot change product_type of configurable product % while children or axes exist', NEW.id;
            END IF;
        END IF;

        IF NEW.attribute_set_id IS DISTINCT FROM OLD.attribute_set_id THEN
            IF NEW.product_type = 'configurable' AND (
                EXISTS (SELECT 1 FROM products WHERE parent_id = NEW.id)
                OR EXISTS (SELECT 1 FROM product_variant_axes WHERE product_id = NEW.id)
            ) THEN
                RAISE EXCEPTION 'Cannot change attribute_set_id of configurable product % while children or axes exist', NEW.id;
            END IF;

            IF OLD.parent_id IS NOT NULL AND NEW.parent_id IS NOT NULL THEN
                RAISE EXCEPTION 'Cannot change attribute_set_id of attached variant % without detaching first', NEW.id;
            END IF;
        END IF;
    END IF;

    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_products_parent_hierarchy
    BEFORE INSERT OR UPDATE OF parent_id, product_type, attribute_set_id ON products
    FOR EACH ROW EXECUTE FUNCTION validate_products_parent_hierarchy();

CREATE FUNCTION validate_product_variant_axis() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
AS $$
DECLARE
    v_product_type   TEXT;
    v_attr_set_id    UUID;
    v_data_type      TEXT;
    v_is_translatable BOOLEAN;
    v_is_variant_axis BOOLEAN;
BEGIN
    SELECT product_type, attribute_set_id
      INTO v_product_type, v_attr_set_id
      FROM products
     WHERE id = NEW.product_id;

    IF v_product_type IS NULL THEN
        RAISE EXCEPTION 'Product % does not exist', NEW.product_id;
    END IF;

    IF v_product_type <> 'configurable' THEN
        RAISE EXCEPTION 'Variant axes are only allowed on configurable products (got %)', v_product_type;
    END IF;

    SELECT data_type, is_translatable, is_variant_axis
      INTO v_data_type, v_is_translatable, v_is_variant_axis
      FROM attribute_definitions
     WHERE id = NEW.attribute_id;

    IF v_data_type IS NULL THEN
        RAISE EXCEPTION 'Attribute % does not exist', NEW.attribute_id;
    END IF;

    IF v_data_type <> 'select' OR v_is_translatable OR NOT v_is_variant_axis THEN
        RAISE EXCEPTION 'Attribute % is not a valid non-translatable select variant axis', NEW.attribute_id;
    END IF;

    IF NOT EXISTS (
        SELECT 1
          FROM attribute_set_items
         WHERE attribute_set_id = v_attr_set_id
           AND attribute_id = NEW.attribute_id
    ) THEN
        RAISE EXCEPTION 'Attribute % does not belong to product % attribute set %', NEW.attribute_id, NEW.product_id, v_attr_set_id;
    END IF;

    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_product_variant_axes_validate
    BEFORE INSERT OR UPDATE ON product_variant_axes
    FOR EACH ROW EXECUTE FUNCTION validate_product_variant_axis();

CREATE FUNCTION guard_configurable_no_direct_pricing_or_stock() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
AS $$
DECLARE
    v_product_type TEXT;
BEGIN
    SELECT product_type INTO v_product_type FROM products WHERE id = NEW.product_id;
    IF v_product_type = 'configurable' THEN
        RAISE EXCEPTION 'Configurable product % cannot have direct % rows (managed by variants)', NEW.product_id, TG_TABLE_NAME;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_product_prices_no_configurable
    BEFORE INSERT OR UPDATE OF product_id ON product_prices
    FOR EACH ROW EXECUTE FUNCTION guard_configurable_no_direct_pricing_or_stock();

CREATE TRIGGER trg_product_promotions_no_configurable
    BEFORE INSERT OR UPDATE OF product_id ON product_promotions
    FOR EACH ROW EXECUTE FUNCTION guard_configurable_no_direct_pricing_or_stock();

CREATE TRIGGER trg_inventory_items_no_configurable
    BEFORE INSERT OR UPDATE OF product_id ON inventory_items
    FOR EACH ROW EXECUTE FUNCTION guard_configurable_no_direct_pricing_or_stock();

-- 5. Updated Admin Read Views (security_invoker = true, additive trailing columns)
CREATE OR REPLACE VIEW admin_product_health WITH (security_invoker = true) AS
SELECT p.id,
       CASE
           WHEN p.product_type = 'configurable' THEN FALSE
           ELSE COALESCE(inv.manage_stock, TRUE)
       END AS manage_stock,
       CASE
           WHEN p.product_type = 'configurable' THEN NULL
           ELSE inv.quantity - inv.reserved_qty
       END AS available_qty,
       CASE
           WHEN p.product_type = 'configurable' THEN NULL::numeric(16,4)
           ELSE inv.low_stock_threshold
       END AS low_stock_threshold,
       CASE
           WHEN p.product_type = 'configurable' THEN COALESCE(cfg_stock.stock_state, 'out')
           WHEN NOT COALESCE(inv.manage_stock, TRUE) THEN 'in'
           WHEN inv.quantity IS NULL OR inv.quantity - inv.reserved_qty <= 0 THEN 'out'
           WHEN inv.quantity - inv.reserved_qty <= inv.low_stock_threshold THEN 'low'
           ELSE 'in'
       END AS stock_state,
       CASE
           WHEN p.product_type = 'configurable' THEN
               NOT EXISTS (SELECT 1 FROM product_media m WHERE m.product_id = p.id)
               AND NOT EXISTS (
                   SELECT 1
                     FROM products ch
                     JOIN product_media m ON m.product_id = ch.id
                    WHERE ch.parent_id = p.id AND ch.status = 'active'
               )
           WHEN p.parent_id IS NOT NULL THEN
               NOT EXISTS (
                   SELECT 1 FROM product_media m
                    WHERE m.product_id = p.id OR m.product_id = p.parent_id
               )
           ELSE
               NOT EXISTS (SELECT 1 FROM product_media m WHERE m.product_id = p.id)
       END AS missing_image,
       NOT (
           COALESCE(jsonb_typeof(COALESCE(p.gpsr_manufacturer, parent.gpsr_manufacturer)->'name') = 'string', FALSE)
           AND COALESCE(COALESCE(p.gpsr_manufacturer, parent.gpsr_manufacturer)->>'name' ~ '[^[:space:]]', FALSE)
       ) AS missing_gpsr_manufacturer,
       CASE
           WHEN p.parent_id IS NOT NULL AND p.visibility = 'not_visible' THEN FALSE
           ELSE NOT EXISTS (SELECT 1 FROM product_categories pc WHERE pc.product_id = p.id)
       END AS missing_category,
       EXISTS (
           SELECT 1
           FROM attribute_set_items asi
           JOIN attribute_definitions ad ON ad.id = asi.attribute_id
           WHERE asi.attribute_set_id = p.attribute_set_id AND ad.is_required
             AND NOT (
                 p.product_type = 'configurable'
                 AND EXISTS (
                     SELECT 1 FROM product_variant_axes pva
                      WHERE pva.product_id = p.id AND pva.attribute_id = ad.id
                 )
             )
             AND CASE WHEN NOT ad.is_translatable THEN
                  p.attributes->ad.code IS NULL
                  OR p.attributes->ad.code IN ('null'::jsonb, '[]'::jsonb)
                  OR (jsonb_typeof(p.attributes->ad.code) = 'string'
                      AND p.attributes->>ad.code !~ '[^[:space:]]')
             ELSE
                  NOT EXISTS (
                      SELECT 1 FROM product_channels pc
                      JOIN channels c ON c.id = pc.channel_id AND c.is_active
                      JOIN stores s ON s.channel_id = pc.channel_id AND s.is_active
                      WHERE pc.product_id = p.id AND pc.is_enabled
                  )
                  OR EXISTS (
                      SELECT 1 FROM product_channels pc
                      JOIN channels c ON c.id = pc.channel_id AND c.is_active
                      JOIN stores s ON s.channel_id = pc.channel_id AND s.is_active
                      LEFT JOIN product_translations tr ON tr.store_id = s.id AND tr.product_id = p.id
                      WHERE pc.product_id = p.id AND pc.is_enabled
                        AND (tr.attributes_i18n->ad.code IS NULL
                             OR tr.attributes_i18n->ad.code IN ('null'::jsonb, '[]'::jsonb)
                             OR (jsonb_typeof(tr.attributes_i18n->ad.code) = 'string'
                                 AND tr.attributes_i18n->>ad.code !~ '[^[:space:]]'))
                  )
             END
       ) AS missing_required_attribute,
       (
           p.product_type = 'configurable'
           AND NOT EXISTS (
               SELECT 1 FROM products ch
                WHERE ch.parent_id = p.id AND ch.status = 'active'
           )
       ) AS missing_active_variants
FROM products p
LEFT JOIN products parent ON parent.id = p.parent_id
LEFT JOIN inventory_items inv ON inv.product_id = p.id AND inv.source_code = 'default'
LEFT JOIN LATERAL (
    SELECT CASE
               WHEN BOOL_OR(child_state = 'in') THEN 'in'
               WHEN BOOL_OR(child_state = 'low') THEN 'low'
               ELSE 'out'
           END AS stock_state
    FROM (
        SELECT CASE
                   WHEN NOT COALESCE(ch_inv.manage_stock, TRUE) THEN 'in'
                   WHEN ch_inv.quantity IS NULL OR ch_inv.quantity - ch_inv.reserved_qty <= 0 THEN 'out'
                   WHEN ch_inv.quantity - ch_inv.reserved_qty <= ch_inv.low_stock_threshold THEN 'low'
                   ELSE 'in'
               END AS child_state
        FROM products ch
        LEFT JOIN inventory_items ch_inv
               ON ch_inv.product_id = ch.id AND ch_inv.source_code = 'default'
        WHERE ch.parent_id = p.id AND ch.status = 'active'
    ) states
) cfg_stock ON p.product_type = 'configurable';

CREATE OR REPLACE VIEW admin_catalog_public_price WITH (security_invoker = true) AS
SELECT p.id AS product_id,
       price.channel_id,
       price.currency_code,
       price.tax_included,
       price.minor_units,
       price.timezone,
       price.base_price,
       promo.promotional_price AS promo_price,
       upper(promo.valid_period) AS promo_ends_at,
       (promo.promotional_price IS NOT NULL AND promo.promotional_price < price.base_price) AS is_on_sale,
       FALSE AS has_price_range
FROM products p
JOIN LATERAL (
    SELECT c.id AS channel_id, pp.currency_code, pp.tax_included, cur.minor_units,
           le.timezone, pp.price AS base_price
    FROM product_channels pc
    JOIN channels c ON c.id = pc.channel_id AND c.is_active
    JOIN currencies cur ON cur.code = c.base_currency
    JOIN legal_entities le ON le.id = c.legal_entity_id
    JOIN product_prices pp ON pp.product_id = pc.product_id AND pp.channel_id = c.id
        AND pp.currency_code = c.base_currency AND pp.tax_included = c.default_tax_included
        AND pp.customer_group_id IS NULL AND pp.min_qty = 1 AND pp.valid_period @> now()
    WHERE pc.product_id = p.id AND pc.is_enabled
    ORDER BY EXISTS (
        SELECT 1 FROM stores s WHERE s.channel_id = c.id AND s.is_active AND s.is_default
    ) DESC, c.created_at, c.id, pp.id
    LIMIT 1
) price ON TRUE
LEFT JOIN LATERAL (
    SELECT pr.promotional_price, pr.valid_period
    FROM product_promotions pr
    WHERE pr.product_id = p.id AND pr.channel_id = price.channel_id
      AND pr.currency_code = price.currency_code AND pr.tax_included = price.tax_included
      AND pr.customer_group_id IS NULL AND pr.valid_period @> now()
    ORDER BY pr.promotional_price, lower(pr.valid_period), pr.id
    LIMIT 1
) promo ON TRUE
WHERE p.product_type <> 'configurable'

UNION ALL

SELECT p.id AS product_id,
       ch_ctx.channel_id,
       ch_ctx.currency_code,
       ch_ctx.tax_included,
       ch_ctx.minor_units,
       ch_ctx.timezone,
       agg.base_price,
       agg.promo_price,
       agg.promo_ends_at,
       agg.is_on_sale,
       agg.has_price_range
FROM products p
JOIN LATERAL (
    SELECT c.id AS channel_id, c.base_currency AS currency_code, c.default_tax_included AS tax_included,
           cur.minor_units, le.timezone
    FROM product_channels pc
    JOIN channels c ON c.id = pc.channel_id AND c.is_active
    JOIN currencies cur ON cur.code = c.base_currency
    JOIN legal_entities le ON le.id = c.legal_entity_id
    WHERE pc.product_id = p.id AND pc.is_enabled
    ORDER BY EXISTS (
        SELECT 1 FROM stores s WHERE s.channel_id = c.id AND s.is_active AND s.is_default
    ) DESC, c.created_at, c.id
    LIMIT 1
) ch_ctx ON TRUE
JOIN LATERAL (
    WITH priced_children AS (
        SELECT ch.id AS child_id,
               pp.price AS base_price,
               promo.promotional_price AS promo_price,
               upper(promo.valid_period) AS promo_ends_at,
               LEAST(pp.price, COALESCE(promo.promotional_price, pp.price)) AS effective_price,
               (
                   NOT COALESCE(inv.manage_stock, TRUE)
                   OR COALESCE(inv.allow_backorder, FALSE)
                   OR (inv.quantity IS NOT NULL AND inv.quantity - inv.reserved_qty > 0)
               ) AS in_stock
        FROM products ch
        JOIN product_channels ch_pc
             ON ch_pc.product_id = ch.id AND ch_pc.channel_id = ch_ctx.channel_id AND ch_pc.is_enabled
        JOIN LATERAL (
            SELECT pp_inner.price
            FROM product_prices pp_inner
            WHERE pp_inner.product_id = ch.id
              AND pp_inner.channel_id = ch_ctx.channel_id
              AND pp_inner.currency_code = ch_ctx.currency_code
              AND pp_inner.tax_included = ch_ctx.tax_included
              AND pp_inner.customer_group_id IS NULL
              AND pp_inner.min_qty = 1
              AND pp_inner.valid_period @> now()
            ORDER BY pp_inner.id
            LIMIT 1
        ) pp ON TRUE
        LEFT JOIN LATERAL (
            SELECT pr.promotional_price, pr.valid_period
            FROM product_promotions pr
            WHERE pr.product_id = ch.id
              AND pr.channel_id = ch_ctx.channel_id
              AND pr.currency_code = ch_ctx.currency_code
              AND pr.tax_included = ch_ctx.tax_included
              AND pr.customer_group_id IS NULL
              AND pr.valid_period @> now()
            ORDER BY pr.promotional_price, lower(pr.valid_period), pr.id
            LIMIT 1
        ) promo ON TRUE
        LEFT JOIN inventory_items inv
               ON inv.product_id = ch.id AND inv.source_code = 'default'
        WHERE ch.parent_id = p.id AND ch.status = 'active'
    ),
    pool AS (
        SELECT *
        FROM priced_children
        WHERE in_stock OR NOT EXISTS (SELECT 1 FROM priced_children WHERE in_stock)
    ),
    best AS (
        SELECT base_price, promo_price, promo_ends_at
        FROM pool
        ORDER BY effective_price ASC, child_id ASC
        LIMIT 1
    ),
    stats AS (
        SELECT (MIN(effective_price) < MAX(effective_price)) AS has_price_range,
               BOOL_OR(promo_price IS NOT NULL AND promo_price < base_price) AS is_on_sale
        FROM pool
    )
    SELECT best.base_price,
           best.promo_price,
           best.promo_ends_at,
           COALESCE(stats.is_on_sale, FALSE) AS is_on_sale,
           COALESCE(stats.has_price_range, FALSE) AS has_price_range
    FROM best
    CROSS JOIN stats
) agg ON TRUE
WHERE p.product_type = 'configurable';

DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_app') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON product_variant_axes TO gelyan_app;
        GRANT SELECT ON admin_product_health, admin_catalog_public_price TO gelyan_app;
    END IF;
END $$;

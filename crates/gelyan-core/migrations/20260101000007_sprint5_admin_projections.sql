-- Persist completion and provenance independently of worker leases and free-text comments.
ALTER TABLE async_jobs ADD COLUMN completed_at TIMESTAMPTZ NULL;

ALTER TABLE order_status_history
    ADD COLUMN actor_origin TEXT NOT NULL DEFAULT 'system'
        CHECK (actor_origin IN ('admin', 'storefront', 'system')),
    ADD COLUMN actor_name TEXT NULL;

UPDATE order_status_history h
SET actor_origin = 'admin',
    actor_name = NULLIF(BTRIM(CONCAT_WS(' ', a.first_name, a.last_name)), '')
FROM admin_users a
WHERE a.id = h.created_by_admin_id;

UPDATE order_status_history
SET actor_origin = 'storefront'
WHERE created_by_admin_id IS NULL AND comment = 'Order placed';

CREATE FUNCTION stamp_order_history_admin_actor() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
AS $$
BEGIN
    IF NEW.created_by_admin_id IS NOT NULL THEN
        NEW.actor_origin := 'admin';
        SELECT NULLIF(BTRIM(CONCAT_WS(' ', first_name, last_name)), '')
        INTO NEW.actor_name
        FROM admin_users WHERE id = NEW.created_by_admin_id;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_order_history_admin_actor
    BEFORE INSERT ON order_status_history
    FOR EACH ROW EXECUTE FUNCTION stamp_order_history_admin_actor();

-- List, detail and dashboard must agree on availability and completeness.
CREATE VIEW admin_product_health WITH (security_invoker = true) AS
SELECT p.id,
       COALESCE(inv.manage_stock, TRUE) AS manage_stock,
       inv.quantity - inv.reserved_qty AS available_qty,
       inv.low_stock_threshold,
       CASE
           WHEN NOT COALESCE(inv.manage_stock, TRUE) THEN 'in'
           WHEN inv.quantity IS NULL OR inv.quantity - inv.reserved_qty <= 0 THEN 'out'
           WHEN inv.quantity - inv.reserved_qty <= inv.low_stock_threshold THEN 'low'
           ELSE 'in'
       END AS stock_state,
       NOT EXISTS (SELECT 1 FROM product_media m WHERE m.product_id = p.id) AS missing_image,
       NOT (
           COALESCE(jsonb_typeof(p.gpsr_manufacturer->'name') = 'string', FALSE)
           AND COALESCE(p.gpsr_manufacturer->>'name' ~ '[^[:space:]]', FALSE)
       ) AS missing_gpsr_manufacturer,
       NOT EXISTS (SELECT 1 FROM product_categories pc WHERE pc.product_id = p.id) AS missing_category,
       EXISTS (
           SELECT 1
           FROM attribute_set_items asi
           JOIN attribute_definitions ad ON ad.id = asi.attribute_id
           WHERE asi.attribute_set_id = p.attribute_set_id AND ad.is_required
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
       ) AS missing_required_attribute
FROM products p
LEFT JOIN inventory_items inv ON inv.product_id = p.id AND inv.source_code = 'default';

-- Resolve a single public catalog price for each product. The same channel, currency and
-- tax basis are used for the base price, the promotion and the Omnibus timeline.
CREATE VIEW admin_catalog_public_price WITH (security_invoker = true) AS
SELECT p.id AS product_id,
       price.channel_id, price.currency_code, price.tax_included, price.minor_units,
       price.timezone, price.base_price, promo.promotional_price AS promo_price,
       upper(promo.valid_period) AS promo_ends_at,
       (promo.promotional_price IS NOT NULL AND promo.promotional_price < price.base_price) AS is_on_sale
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
) promo ON TRUE;

-- Use the confirmed value date for bank transfers and the first recorded paid transition
-- for other legacy orders. Late and duplicate captures never set the order's settlement date.
ALTER TABLE orders ADD COLUMN payment_settled_at TIMESTAMPTZ NULL;

UPDATE orders o
SET payment_settled_at = COALESCE(
    (SELECT CASE WHEN pg_input_is_valid(op.metadata->>'received_at', 'timestamp with time zone')
                 THEN (op.metadata->>'received_at')::timestamptz END
     FROM order_payments op
     WHERE op.order_id = o.id AND op.provider_code = 'bank_transfer'
       AND op.status IN ('captured', 'partially_refunded', 'refunded')
     ORDER BY op.attempt_number LIMIT 1),
    (SELECT MIN(h.created_at) FROM order_status_history h
     WHERE h.order_id = o.id AND h.payment_status = 'paid')
)
WHERE o.total_paid > 0 AND o.order_status NOT IN ('draft', 'canceled');

CREATE INDEX idx_orders_paid_at ON orders (payment_settled_at)
    WHERE payment_settled_at IS NOT NULL AND order_status NOT IN ('draft', 'canceled');

DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_app') THEN
        GRANT SELECT ON admin_product_health, admin_catalog_public_price TO gelyan_app;
    END IF;
END $$;

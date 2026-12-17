-- ============================================================================
-- P1.4e: Cart price rules and coupon codes
-- ============================================================================
-- Authoritative specification: docs/specs/cart-price-rules-and-coupons.md (§8).
--
-- Tables & columns:
--   1. `sales_rules` — channel-scoped typed promotion rules with TSTZRANGE validity,
--      validated closed-set `conditions`, active priority uniqueness per channel.
--   2. `sales_rule_customer_groups` — eligible customer groups per rule (incl. `guest`).
--   3. `sales_rule_coupon_batches` — async batch-generation tracking & CSV export scope.
--   4. `sales_rule_coupons` — single or batch-generated codes unique per channel.
--   5. `sales_rule_usage_counters` — per-(rule, subject_key) usage counter (customer ID
--      or guest-email HMAC; never plaintext email).
--   6. `sales_rule_usages` — per-(order, rule) lifecycle ledger (`reserved` ->
--      `consumed` | `released`, one-way, no DELETE for `gelyan_app`, blocks deleting
--      used rules, guest `subject_key` scrubbed on order anonymisation).
--   7. `carts.applied_rules_snapshot`, `orders.applied_rules_snapshot` (frozen alongside
--      `orders.coupon_code`).
--   8. GDPR access export (`privacy_subject_data`) includes used coupon codes.
-- ============================================================================

-- Verify existing carts/orders rows before adding columns & constraints.
DO $$
DECLARE
    bad_coupons BIGINT;
BEGIN
    SELECT COUNT(*) INTO bad_coupons
    FROM orders
    WHERE coupon_code IS NOT NULL AND btrim(coupon_code) = '';
    IF bad_coupons > 0 THEN
        RAISE EXCEPTION 'Migration P1.4e aborted: % order(s) have blank coupon_code', bad_coupons;
    END IF;
END $$;

-- ============================================================================
-- 1. `sales_rules` & closed-set JSONB condition key guard
-- ============================================================================

CREATE FUNCTION sales_rule_conditions_valid(cond JSONB) RETURNS BOOLEAN
LANGUAGE sql
IMMUTABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT COALESCE(
        jsonb_typeof(cond) = 'object'
        AND NOT EXISTS (
            SELECT 1
            FROM jsonb_object_keys(cond) AS k
            WHERE k NOT IN (
                'min_subtotal',
                'min_qty',
                'destination_countries',
                'include_category_ids',
                'exclude_category_ids',
                'include_skus',
                'exclude_skus',
                'include_attribute_options',
                'exclude_attribute_options',
                'exclude_on_sale'
            )
        ),
        false
    )
$$;

CREATE TABLE sales_rules (
    id                    UUID PRIMARY KEY DEFAULT uuidv7(),
    channel_id            UUID NOT NULL REFERENCES channels(id) ON DELETE RESTRICT,
    name                  TEXT NOT NULL CHECK (btrim(name) <> '' AND char_length(name) <= 160),
    label_i18n            JSONB NOT NULL CHECK (jsonb_typeof(label_i18n) = 'object'),
    is_active             BOOLEAN NOT NULL DEFAULT FALSE,
    valid_period          TSTZRANGE NOT NULL,
    coupon_mode           TEXT NOT NULL CHECK (coupon_mode IN ('automatic', 'single_code', 'generated')),
    announcement          TEXT NOT NULL CHECK (announcement IN ('public', 'personal')),
    priority              INTEGER NOT NULL CHECK (priority >= 0),
    stop_further_rules    BOOLEAN NOT NULL DEFAULT FALSE,
    action_type           TEXT NOT NULL CHECK (action_type IN ('percent', 'fixed_per_item', 'fixed_cart', 'free_shipping')),
    action_value          NUMERIC(19, 4) NOT NULL DEFAULT 0,
    max_discounted_units  INTEGER NULL CHECK (max_discounted_units IS NULL OR max_discounted_units > 0),
    applies_to_shipping   BOOLEAN NOT NULL DEFAULT FALSE,
    free_shipping_methods JSONB NOT NULL DEFAULT '[]'::jsonb
                          CHECK (jsonb_typeof(free_shipping_methods) = 'array'),
    conditions            JSONB NOT NULL DEFAULT '{}'::jsonb
                          CHECK (sales_rule_conditions_valid(conditions)),
    uses_per_customer     INTEGER NULL CHECK (uses_per_customer IS NULL OR uses_per_customer > 0),
    uses_per_guest_email  INTEGER NULL CHECK (uses_per_guest_email IS NULL OR uses_per_guest_email > 0),
    created_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at            TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (id, channel_id),
    CONSTRAINT chk_sales_rules_valid_period CHECK (
        NOT isempty(valid_period)
        AND NOT lower_inf(valid_period)
        AND lower_inc(valid_period)
        AND lower(valid_period) <> '-infinity'::timestamptz
        AND lower(valid_period) <> 'infinity'::timestamptz
        AND (
            upper_inf(valid_period)
            OR (
                NOT upper_inc(valid_period)
                AND upper(valid_period) <> 'infinity'::timestamptz
                AND upper(valid_period) <> '-infinity'::timestamptz
            )
        )
    ),
    CONSTRAINT chk_sales_rules_action_value CHECK (
        (action_type = 'percent' AND action_value > 0 AND action_value <= 100)
        OR (action_type IN ('fixed_per_item', 'fixed_cart') AND action_value > 0)
        OR (action_type = 'free_shipping' AND action_value = 0)
    ),
    CONSTRAINT chk_sales_rules_max_units_action CHECK (
        max_discounted_units IS NULL OR action_type = 'fixed_per_item'
    ),
    CONSTRAINT chk_sales_rules_shipping_action CHECK (
        NOT applies_to_shipping OR action_type = 'percent'
    ),
    -- The guest email is only known at PlaceOrder, never while the cart is priced: an automatic
    -- rule with a guest-email limit would show a discount the order then refuses (review CR-02).
    CONSTRAINT chk_sales_rules_guest_limit_needs_code CHECK (
        uses_per_guest_email IS NULL OR coupon_mode <> 'automatic'
    )
);

CREATE UNIQUE INDEX idx_sales_rules_active_priority
    ON sales_rules (channel_id, priority)
    WHERE is_active;

CREATE INDEX idx_sales_rules_channel_active_period
    ON sales_rules (channel_id, priority, created_at)
    WHERE is_active;

REVOKE TRUNCATE, REFERENCES, TRIGGER ON sales_rules FROM gelyan_app;

-- ============================================================================
-- 2. `sales_rule_customer_groups`
-- ============================================================================

CREATE TABLE sales_rule_customer_groups (
    rule_id           UUID NOT NULL REFERENCES sales_rules(id) ON DELETE CASCADE,
    customer_group_id UUID NOT NULL REFERENCES customer_groups(id) ON DELETE RESTRICT,
    PRIMARY KEY (rule_id, customer_group_id)
);

CREATE INDEX idx_sales_rule_customer_groups_group
    ON sales_rule_customer_groups (customer_group_id, rule_id);

REVOKE TRUNCATE, REFERENCES, TRIGGER ON sales_rule_customer_groups FROM gelyan_app;

-- `sales_rule_revisions`: append-only log of every committed state of a rule (review P14E-005/006).
-- The 30-day prior price of an announced reduction is taken over the 30 days before the campaign
-- started, and must include the prices other public campaigns offered to everyone in that window.
-- Both need the rule's past states, which `sales_rules` overwrites. No foreign key to the rule, so
-- the history of a deleted (never used) public campaign survives it. A deferred trigger records the
-- state at commit, after the customer groups of the same transaction are written.
CREATE TABLE sales_rule_revisions (
    id                 UUID PRIMARY KEY DEFAULT uuidv7(),
    rule_id            UUID NOT NULL,
    channel_id         UUID NOT NULL REFERENCES channels(id) ON DELETE RESTRICT,
    recorded_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    is_active          BOOLEAN NOT NULL,
    valid_period       TSTZRANGE NOT NULL,
    announcement       TEXT NOT NULL CHECK (announcement IN ('public', 'personal')),
    action_type        TEXT NOT NULL CHECK (action_type IN ('percent', 'fixed_per_item', 'fixed_cart', 'free_shipping')),
    action_value       NUMERIC(19, 4) NOT NULL,
    conditions         JSONB NOT NULL,
    customer_group_ids UUID[] NOT NULL
);

CREATE INDEX idx_sales_rule_revisions_lookup
    ON sales_rule_revisions (channel_id, rule_id, recorded_at);

REVOKE UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER ON sales_rule_revisions FROM gelyan_app;

CREATE FUNCTION record_sales_rule_revision() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
AS $$
DECLARE
    current_rule sales_rules%ROWTYPE;
BEGIN
    IF TG_OP = 'DELETE' THEN
        -- A deleted campaign stops at the commit of its deletion: record a closing, inactive
        -- state so its last period ends instead of running on forever (review P14E-044). Nothing
        -- to close when the rule never reached a committed state (created and deleted together).
        IF EXISTS (SELECT 1 FROM sales_rule_revisions WHERE rule_id = OLD.id) THEN
            INSERT INTO sales_rule_revisions (
                rule_id, channel_id, recorded_at, is_active, valid_period, announcement,
                action_type, action_value, conditions, customer_group_ids
            )
            VALUES (
                OLD.id, OLD.channel_id, now(), FALSE, OLD.valid_period, OLD.announcement,
                OLD.action_type, OLD.action_value, OLD.conditions, '{}'::uuid[]
            );
        END IF;
        RETURN NULL;
    END IF;
    SELECT * INTO current_rule FROM sales_rules WHERE id = NEW.id;
    IF NOT FOUND THEN
        RETURN NULL; -- deleted later in the same transaction: the DELETE event closes it.
    END IF;
    INSERT INTO sales_rule_revisions (
        rule_id, channel_id, recorded_at, is_active, valid_period, announcement,
        action_type, action_value, conditions, customer_group_ids
    )
    VALUES (
        current_rule.id, current_rule.channel_id, now(), current_rule.is_active,
        current_rule.valid_period, current_rule.announcement, current_rule.action_type,
        current_rule.action_value, current_rule.conditions,
        COALESCE(
            (SELECT array_agg(g.customer_group_id ORDER BY g.customer_group_id)
             FROM sales_rule_customer_groups g WHERE g.rule_id = current_rule.id),
            '{}'::uuid[]
        )
    );
    RETURN NULL;
END;
$$;

REVOKE ALL ON FUNCTION record_sales_rule_revision() FROM PUBLIC;

CREATE CONSTRAINT TRIGGER trg_sales_rules_record_revision
    AFTER INSERT OR UPDATE OR DELETE ON sales_rules
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION record_sales_rule_revision();

-- `sales_rule_accessible_prices`: append-only journal of the lowest unit price a shopper of each
-- customer group could actually get for one unit of a product through the cart rules — with no
-- code, or with any public code — as computed by the cart engine itself (review P14E-047 to 049).
-- `price` is in the channel's tax basis at the origin, `NULL` when no cart rule lowered it. A row
-- holds from `recorded_at` until the next row of the same product, channel and group. The 30-day
-- reference of an announced reduction reads this journal instead of rebuilding past campaigns.
CREATE TABLE sales_rule_accessible_prices (
    id                UUID PRIMARY KEY DEFAULT uuidv7(),
    channel_id        UUID NOT NULL REFERENCES channels(id) ON DELETE RESTRICT,
    product_id        UUID NOT NULL REFERENCES products(id) ON DELETE RESTRICT,
    customer_group_id UUID NOT NULL REFERENCES customer_groups(id) ON DELETE RESTRICT,
    tax_included      BOOLEAN NOT NULL,
    price             NUMERIC(19, 4) NULL CHECK (price IS NULL OR price >= 0),
    recorded_at       TIMESTAMPTZ NOT NULL
);

CREATE INDEX idx_sales_rule_accessible_prices_lookup
    ON sales_rule_accessible_prices (channel_id, customer_group_id, product_id, recorded_at);

REVOKE UPDATE, DELETE, TRUNCATE, REFERENCES, TRIGGER ON sales_rule_accessible_prices FROM gelyan_app;

-- Up to when each channel's journal reflects every rule, catalogue and validity change.
CREATE TABLE sales_rule_price_refresh_state (
    channel_id      UUID PRIMARY KEY REFERENCES channels(id) ON DELETE RESTRICT,
    refreshed_until TIMESTAMPTZ NOT NULL
);

REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER ON sales_rule_price_refresh_state FROM gelyan_app;

-- ============================================================================
-- 3. `sales_rule_coupon_batches` & `sales_rule_coupons`
-- ============================================================================

CREATE TABLE sales_rule_coupon_batches (
    id            UUID PRIMARY KEY DEFAULT uuidv7(),
    rule_id       UUID NOT NULL,
    channel_id    UUID NOT NULL,
    job_id        UUID NULL,
    requested_qty INTEGER NOT NULL CHECK (requested_qty BETWEEN 1 AND 100000),
    generated_qty INTEGER NOT NULL DEFAULT 0 CHECK (generated_qty >= 0 AND generated_qty <= requested_qty),
    code_length   INTEGER NOT NULL DEFAULT 12 CHECK (code_length BETWEEN 4 AND 32),
    format        TEXT NOT NULL DEFAULT 'alphanumeric'
                  CHECK (format IN ('alphanumeric', 'letters', 'digits')),
    prefix        TEXT NOT NULL DEFAULT '' CHECK (char_length(prefix) <= 16),
    suffix        TEXT NOT NULL DEFAULT '' CHECK (char_length(suffix) <= 16),
    dash_every    INTEGER NULL CHECK (dash_every IS NULL OR dash_every BETWEEN 1 AND 16),
    usage_limit   INTEGER NULL CHECK (usage_limit IS NULL OR usage_limit > 0),
    status        TEXT NOT NULL DEFAULT 'queued'
                  CHECK (status IN ('queued', 'running', 'completed', 'failed')),
    error_message TEXT NULL,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at  TIMESTAMPTZ NULL,
    FOREIGN KEY (rule_id, channel_id) REFERENCES sales_rules(id, channel_id) ON DELETE CASCADE
);

CREATE INDEX idx_sales_rule_coupon_batches_rule
    ON sales_rule_coupon_batches (rule_id, created_at DESC);

REVOKE TRUNCATE, REFERENCES, TRIGGER ON sales_rule_coupon_batches FROM gelyan_app;

CREATE TABLE sales_rule_coupons (
    id              UUID PRIMARY KEY DEFAULT uuidv7(),
    rule_id         UUID NOT NULL,
    channel_id      UUID NOT NULL,
    code            TEXT NOT NULL CHECK (char_length(btrim(code)) BETWEEN 4 AND 32),
    code_normalized TEXT NOT NULL CHECK (
                        code_normalized ~ '^[A-Z0-9-]{4,32}$'
                        AND code_normalized = upper(btrim(code))
                    ),
    usage_limit     INTEGER NULL CHECK (usage_limit IS NULL OR usage_limit > 0),
    times_used      INTEGER NOT NULL DEFAULT 0
                    CHECK (times_used >= 0 AND (usage_limit IS NULL OR times_used <= usage_limit)),
    batch_id        UUID NULL REFERENCES sales_rule_coupon_batches(id) ON DELETE SET NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    FOREIGN KEY (rule_id, channel_id) REFERENCES sales_rules(id, channel_id) ON DELETE CASCADE,
    UNIQUE (channel_id, code_normalized)
);

CREATE INDEX idx_sales_rule_coupons_rule
    ON sales_rule_coupons (rule_id, created_at DESC, id);

CREATE INDEX idx_sales_rule_coupons_batch
    ON sales_rule_coupons (batch_id, id)
    WHERE batch_id IS NOT NULL;

REVOKE TRUNCATE, REFERENCES, TRIGGER ON sales_rule_coupons FROM gelyan_app;

-- ============================================================================
-- 4. `sales_rule_usage_counters` & `sales_rule_usages`
-- ============================================================================

CREATE TABLE sales_rule_usage_counters (
    rule_id     UUID NOT NULL REFERENCES sales_rules(id) ON DELETE RESTRICT,
    subject_key BYTEA NOT NULL CHECK (octet_length(subject_key) = 32),
    uses        INTEGER NOT NULL DEFAULT 0 CHECK (uses >= 0),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (rule_id, subject_key)
);

REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER ON sales_rule_usage_counters FROM gelyan_app;

CREATE TABLE sales_rule_usages (
    id               UUID PRIMARY KEY DEFAULT uuidv7(),
    rule_id          UUID NOT NULL REFERENCES sales_rules(id) ON DELETE RESTRICT,
    coupon_id        UUID NULL REFERENCES sales_rule_coupons(id) ON DELETE RESTRICT,
    order_id         UUID NOT NULL REFERENCES orders(id) ON DELETE RESTRICT,
    subject_key      BYTEA NULL CHECK (subject_key IS NULL OR octet_length(subject_key) = 32),
    is_guest_subject BOOLEAN NOT NULL DEFAULT FALSE,
    status           TEXT NOT NULL CHECK (status IN ('reserved', 'consumed', 'released')),
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (order_id, rule_id)
);

CREATE INDEX idx_sales_rule_usages_rule_status
    ON sales_rule_usages (rule_id, status);

CREATE INDEX idx_sales_rule_usages_coupon
    ON sales_rule_usages (coupon_id)
    WHERE coupon_id IS NOT NULL;

CREATE INDEX idx_sales_rule_usages_subject
    ON sales_rule_usages (rule_id, subject_key)
    WHERE subject_key IS NOT NULL;

-- Runtime role may never delete usage audit rows (`docs/specs/cart-price-rules-and-coupons.md §8`).
REVOKE DELETE, TRUNCATE, REFERENCES, TRIGGER ON sales_rule_usages FROM gelyan_app;

-- One-way lifecycle transitions & identity immutability on `sales_rule_usages`.
CREATE FUNCTION enforce_sales_rule_usage_transitions() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF NEW.id IS DISTINCT FROM OLD.id
       OR NEW.rule_id IS DISTINCT FROM OLD.rule_id
       OR NEW.coupon_id IS DISTINCT FROM OLD.coupon_id
       OR NEW.order_id IS DISTINCT FROM OLD.order_id
       OR NEW.is_guest_subject IS DISTINCT FROM OLD.is_guest_subject
       OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
        RAISE EXCEPTION 'Sales rule usage % identity is immutable', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;

    IF NEW.status IS DISTINCT FROM OLD.status
       AND NOT (OLD.status = 'reserved' AND NEW.status IN ('consumed', 'released')) THEN
        RAISE EXCEPTION 'Sales rule usage % cannot transition from % to %', OLD.id, OLD.status, NEW.status
            USING ERRCODE = 'check_violation';
    END IF;

    IF NEW.subject_key IS DISTINCT FROM OLD.subject_key THEN
        IF OLD.is_guest_subject
           AND NEW.subject_key IS NULL
           AND EXISTS (
               SELECT 1 FROM public.orders o
               WHERE o.id = OLD.order_id AND o.anonymized_at IS NOT NULL
           ) THEN
            RETURN NEW;
        END IF;
        RAISE EXCEPTION 'Sales rule usage % subject_key can only be scrubbed for anonymized guest orders', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;

    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_sales_rule_usages_guard
    BEFORE UPDATE ON sales_rule_usages
    FOR EACH ROW EXECUTE FUNCTION enforce_sales_rule_usage_transitions();

REVOKE ALL ON FUNCTION enforce_sales_rule_usage_transitions() FROM PUBLIC;

-- ============================================================================
-- 5. `carts.applied_rules_snapshot` & `orders.applied_rules_snapshot` + immutability
-- ============================================================================

ALTER TABLE carts
    ADD COLUMN applied_rules_snapshot JSONB NOT NULL DEFAULT '[]'::jsonb
        CHECK (jsonb_typeof(applied_rules_snapshot) = 'array');

ALTER TABLE orders
    ADD COLUMN applied_rules_snapshot JSONB NOT NULL DEFAULT '[]'::jsonb
        CHECK (jsonb_typeof(applied_rules_snapshot) = 'array');

-- Freeze both `orders.coupon_code` and `orders.applied_rules_snapshot` unconditionally.
CREATE FUNCTION enforce_order_promotions_immutability() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF NEW.coupon_code IS DISTINCT FROM OLD.coupon_code
       OR NEW.applied_rules_snapshot IS DISTINCT FROM OLD.applied_rules_snapshot THEN
        RAISE EXCEPTION 'Order % coupon_code and applied_rules_snapshot are immutable', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_orders_promotions_immutability
    BEFORE UPDATE ON orders
    FOR EACH ROW EXECUTE FUNCTION enforce_order_promotions_immutability();

REVOKE ALL ON FUNCTION enforce_order_promotions_immutability() FROM PUBLIC;

-- ============================================================================
-- 6. GDPR order anonymisation: scrub guest HMAC `subject_key`
-- ============================================================================

CREATE FUNCTION scrub_sales_rule_usages_on_order_anonymization() RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    rec RECORD;
BEGIN
    FOR rec IN
        SELECT id, rule_id, subject_key
        FROM sales_rule_usages
        WHERE order_id = NEW.id
          AND is_guest_subject = TRUE
          AND subject_key IS NOT NULL
        ORDER BY id
        FOR UPDATE
    LOOP
        UPDATE sales_rule_usages
           SET subject_key = NULL,
               updated_at = transaction_timestamp()
         WHERE id = rec.id;

        -- Serialize with any concurrent PlaceOrder incrementing the same guest counter before
        -- deciding whether this counter is orphaned. Disjoint order_id rows avoid lock cycles.
        PERFORM 1
        FROM sales_rule_usage_counters
        WHERE rule_id = rec.rule_id
          AND subject_key = rec.subject_key
        FOR UPDATE;

        IF NOT EXISTS (
            SELECT 1
            FROM sales_rule_usages u
            JOIN orders o ON o.id = u.order_id
            WHERE u.rule_id = rec.rule_id
              AND u.subject_key = rec.subject_key
              AND o.anonymized_at IS NULL
        ) THEN
            DELETE FROM sales_rule_usage_counters
            WHERE rule_id = rec.rule_id
              AND subject_key = rec.subject_key;
        END IF;
    END LOOP;

    RETURN NULL;
END;
$$;

CREATE TRIGGER trg_orders_scrub_sales_rule_usages
    AFTER UPDATE OF anonymized_at ON orders
    FOR EACH ROW
    WHEN (OLD.anonymized_at IS NULL AND NEW.anonymized_at IS NOT NULL)
    EXECUTE FUNCTION scrub_sales_rule_usages_on_order_anonymization();

REVOKE ALL ON FUNCTION scrub_sales_rule_usages_on_order_anonymization() FROM PUBLIC;

-- ============================================================================
-- 7. GDPR Art. 15 export (`privacy_subject_data`): include coupon codes used
-- ============================================================================

CREATE OR REPLACE FUNCTION privacy_subject_data(p_request_id UUID, p_actor UUID) RETURNS JSONB
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
DECLARE
    req privacy_requests%ROWTYPE;
    result JSONB;
BEGIN
    SELECT * INTO req FROM privacy_requests WHERE id = p_request_id;
    IF NOT FOUND OR req.status <> 'verified' OR NOT privacy_handler_can(p_actor, req.channel_id) THEN
        RAISE EXCEPTION 'request unavailable' USING ERRCODE = '42501';
    END IF;
    IF EXISTS (SELECT 1 FROM privacy_request_records WHERE request_id = req.id AND decision = 'pending') THEN
        RAISE EXCEPTION 'identity review is pending' USING ERRCODE = '55000';
    END IF;
    SELECT jsonb_build_object(
        'accounts', COALESCE((
            SELECT jsonb_agg(jsonb_build_object(
                'email', c.email, 'first_name', c.first_name, 'last_name', c.last_name,
                'phone', c.phone, 'company_name', c.company_name, 'siren', c.siren,
                'vat_number', c.vat_number, 'created_at', c.created_at,
                'addresses', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                    'first_name', a.first_name, 'last_name', a.last_name, 'company', a.company,
                    'street_line1', a.street_line1, 'street_line2', a.street_line2, 'city', a.city,
                    'region', a.region, 'postcode', a.postcode, 'country_code', a.country_code,
                    'phone', a.phone, 'is_default_billing', a.is_default_bill,
                    'is_default_shipping', a.is_default_ship) ORDER BY a.created_at)
                    FROM customer_addresses a WHERE a.customer_id = c.id
                      AND privacy_norm(a.first_name) = privacy_norm(c.first_name)
                      AND privacy_norm(a.last_name) = privacy_norm(c.last_name)), '[]'::jsonb)))
            FROM privacy_request_records r JOIN customers c ON c.id = r.record_id
            WHERE r.request_id = req.id AND r.record_type = 'customer' AND r.decision = 'included'
              AND c.anonymized_at IS NULL), '[]'::jsonb),
        'orders', COALESCE((
            SELECT jsonb_agg(jsonb_build_object(
                'order_number', o.order_number, 'placed_at', o.created_at,
                'archived', o.restricted_at IS NOT NULL,
                'retained_until', o.retention_until,
                'contact', jsonb_build_object('email', o.customer_email, 'first_name', o.customer_first_name,
                    'last_name', o.customer_last_name, 'company_name', o.buyer_company_name,
                    'siren', o.buyer_siren, 'vat_number', o.buyer_vat_number),
                'billing_address', privacy_address_for_subject(o.billing_address_snapshot, o.customer_first_name, o.customer_last_name),
                'shipping_address', privacy_address_for_subject(o.shipping_address_snapshot, o.customer_first_name, o.customer_last_name),
                'pickup_point', o.pickup_point_snapshot,
                'shipping_method', o.shipping_description,
                'coupon_code', o.coupon_code,
                -- Projected explicitly with the public `sales_rule_id` name; line shares keyed
                -- by internal line ids stay out (review P14E-038).
                'applied_rules', COALESCE((
                    SELECT jsonb_agg(jsonb_strip_nulls(jsonb_build_object(
                        'sales_rule_id', ar->'rule_id', 'label', ar->'label',
                        'coupon_code', ar->'coupon_code',
                        'discount_amount', ar->'discount_amount',
                        'shipping_discount_amount', ar->'shipping_discount_amount',
                        'total_discount_amount', ar->'total_discount_amount',
                        'amounts_tax_included', ar->'amounts_tax_included'
                    )) ORDER BY ord)
                    FROM jsonb_array_elements(COALESCE(o.applied_rules_snapshot, '[]'::jsonb))
                         WITH ORDINALITY AS t(ar, ord)), '[]'::jsonb),
                'currency', o.currency_code,
                'grand_total', o.grand_total::text,
                'order_status', o.order_status, 'payment_status', o.payment_status,
                'fulfillment_status', o.fulfillment_status,
                'terms_version', o.terms_version, 'terms_accepted_at', o.terms_accepted_at,
                'items', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                    'sku', i.sku, 'name', i.product_name, 'qty_ordered', i.qty_ordered::text,
                    'unit_price_incl_tax', i.unit_price_incl_tax::text,
                    'row_total_incl_tax', i.row_total_incl_tax::text,
                    'selected_options', COALESCE(i.attributes_snapshot -> 'selected_options', '[]'::jsonb)) ORDER BY i.id)
                    FROM order_items i WHERE i.order_id = o.id), '[]'::jsonb),
                'payments', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                    'method', p.method_title, 'status', p.status,
                    'amount_captured', p.amount_captured::text, 'amount_refunded', p.amount_refunded::text,
                    'recorded_at', p.created_at) ORDER BY p.attempt_number)
                    FROM order_payments p WHERE p.order_id = o.id), '[]'::jsonb),
                'shipments', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                    'shipment_number', s.shipment_number, 'status', s.status,
                    'shipped_at', s.shipped_at, 'delivered_at', s.delivered_at,
                    'address', privacy_address_for_subject(s.shipping_address_snapshot, o.customer_first_name, o.customer_last_name),
                    'pickup_point', s.pickup_point_snapshot,
                    'tracking', CASE WHEN privacy_address_for_subject(s.shipping_address_snapshot,
                                           o.customer_first_name, o.customer_last_name) IS NOT NULL
                        THEN COALESCE((SELECT jsonb_agg(jsonb_build_object(
                        'carrier', t.carrier_code, 'number', t.tracking_number) ORDER BY t.created_at)
                        FROM shipment_tracks t WHERE t.shipment_id = s.id), '[]'::jsonb)
                        ELSE '[]'::jsonb END)
                    ORDER BY s.created_at) FROM shipments s WHERE s.order_id = o.id), '[]'::jsonb),
                'invoices', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                    'invoice_number', i.invoice_number, 'issued_at', i.issued_at,
                    'buyer', privacy_copy_buyer(i.buyer_snapshot), 'grand_total', i.grand_total::text,
                    'retained_until', i.retention_until) ORDER BY i.issued_at)
                    FROM invoices i WHERE i.order_id = o.id AND i.anonymized_at IS NULL), '[]'::jsonb),
                'credit_memos', COALESCE((SELECT jsonb_agg(jsonb_build_object(
                    'credit_memo_number', c.credit_memo_number, 'issued_at', c.issued_at,
                    'buyer', privacy_copy_buyer(c.buyer_snapshot), 'grand_total', c.grand_total::text,
                    'retained_until', c.retention_until) ORDER BY c.issued_at)
                    FROM credit_memos c WHERE c.order_id = o.id AND c.anonymized_at IS NULL), '[]'::jsonb)
            ) ORDER BY o.created_at)
            FROM privacy_request_records r JOIN orders o ON o.id = r.record_id
            WHERE r.request_id = req.id AND r.record_type = 'order' AND r.decision = 'included'
              AND o.anonymized_at IS NULL), '[]'::jsonb),
        'documents', COALESCE((
            SELECT jsonb_agg(jsonb_build_object('kind', d.kind, 'number', d.number,
                'issued_at', d.issued_at, 'retained_until', d.retention_until,
                'grand_total', d.grand_total::text, 'buyer', privacy_copy_buyer(d.buyer_snapshot))
                ORDER BY d.issued_at, d.id)
            FROM privacy_request_records r JOIN (
                SELECT 'invoice' AS kind, id, invoice_number AS number, issued_at, retention_until, grand_total, buyer_snapshot
                FROM invoices WHERE anonymized_at IS NULL
                UNION ALL
                SELECT 'credit_memo', id, credit_memo_number, issued_at, retention_until, grand_total, buyer_snapshot
                FROM credit_memos WHERE anonymized_at IS NULL
            ) d ON d.id = r.record_id AND d.kind = r.record_type
            WHERE r.request_id = req.id AND r.decision = 'included'), '[]'::jsonb),
        'carts', COALESCE((
            SELECT jsonb_agg(jsonb_build_object('created_at', c.created_at, 'status', c.status,
                'email', c.customer_email, 'coupon_code', c.coupon_code,
                'billing_address', privacy_address_for_subject(c.billing_address,
                    req.given_name, req.family_name), 'shipping_address', privacy_address_for_subject(c.shipping_address,
                    req.given_name, req.family_name), 'items', COALESCE((
                        SELECT jsonb_agg(jsonb_build_object('sku', p.sku, 'qty', ci.qty::text,
                            'selected_options', ci.custom_options) ORDER BY ci.id)
                        FROM cart_items ci JOIN products p ON p.id = ci.product_id WHERE ci.cart_id = c.id
                    ), '[]'::jsonb)) ORDER BY c.created_at)
            FROM carts c WHERE c.channel_id = req.channel_id AND c.status IN ('active', 'abandoned')
              AND EXISTS (SELECT 1 FROM privacy_request_records r
                WHERE r.request_id = req.id AND r.decision = 'included'
                  AND ((r.record_type = 'customer' AND r.record_id = c.customer_id)
                       OR (r.record_type = 'cart' AND r.record_id = c.id AND c.customer_id IS NULL)))), '[]'::jsonb),
        'withdrawals', COALESCE((
            SELECT jsonb_agg(jsonb_build_object(
                'case_reference', w.id, 'confirmed_at', w.confirmed_at,
                'given_name', w.given_name, 'family_name', w.family_name,
                'submitted_order_reference', w.submitted_order_reference,
                'receipt_email', w.customer_email, 'requested_items', w.requested_items,
                'reason', w.reason, 'status', rv.status) ORDER BY w.confirmed_at)
            FROM privacy_request_records r JOIN withdrawal_requests w ON w.id = r.record_id
            JOIN withdrawal_reviews rv ON rv.withdrawal_id = w.id
            WHERE r.request_id = req.id AND r.record_type = 'withdrawal' AND r.decision = 'included'
              AND w.disposed_at IS NULL), '[]'::jsonb),
        'request_submission', jsonb_build_object('given_name', req.given_name, 'family_name', req.family_name,
            'reply_email', req.reply_email, 'order_references', req.order_references)
    ) INTO result;
    INSERT INTO privacy_audit_events (request_id, actor_id, action, purpose)
    VALUES (req.id, p_actor, 'subject_data_read', 'export for a verified data subject request');
    RETURN result;
END;
$$;

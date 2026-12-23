-- ============================================================================
-- P1.4i: Announced cart reductions
-- ============================================================================
-- Authoritative specification: docs/specs/cart-announced-reductions.md (§4, §5).
-- Design notes: docs/specs/cart-announced-reductions-implementation.md.
--
--   1. Merchant declarations on `sales_rules`, `customer_groups.price_access`.
--   2. Commercial evidence: channels, changes, facts, markets, progress, launches, intervals, steps.
--   3. Channel guard, taken before any affected row lock.
--   4. Capture of every price input, finalized once per transaction just before commit.
--   5. Validated projection routines: the application never writes evidence directly.
--   6. `sales_rules` integrity: the P1.4e refusal becomes a classification with its own conditions.
--
-- Deploy with the previous application version stopped: it writes price inputs without the guard.
-- ============================================================================

-- ============================================================================
-- 1. Merchant declarations
-- ============================================================================

-- Open groups can be reached by any consumer, so they share one prior price. `closed` needs proof.
ALTER TABLE customer_groups
    ADD COLUMN price_access TEXT NOT NULL DEFAULT 'open'
        CHECK (price_access IN ('open', 'closed'));

ALTER TABLE sales_rules
    ADD COLUMN personal_reason TEXT NULL
        CHECK (personal_reason IN ('birthday', 'after_purchase', 'individual_goodwill')),
    ADD COLUMN individual_distribution_confirmed BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN offer_generation BIGINT NOT NULL DEFAULT 1 CHECK (offer_generation > 0),
    ADD COLUMN offer_class TEXT NOT NULL DEFAULT 'conditional'
        CHECK (offer_class IN ('announced', 'conditional', 'personal', 'basket', 'shipping')),
    ADD COLUMN review_reason TEXT NULL
        CHECK (review_reason IN ('personal_shared_code', 'personal_unconfirmed',
                                 'ambiguous_threshold', 'universal_free')),
    ADD COLUMN review_previous_active BOOLEAN NOT NULL DEFAULT FALSE;

-- Finds in one probe whether a code of the rule can still be used.
CREATE INDEX idx_sales_rule_coupons_usable
    ON sales_rule_coupons (rule_id)
    WHERE usage_limit IS NULL OR times_used < usage_limit;

-- ============================================================================
-- 2. Commercial evidence
-- ============================================================================

-- The database clock, read in one place. Only the owner of the schema can replace it.
CREATE FUNCTION cart_offer_clock() RETURNS TIMESTAMPTZ
LANGUAGE sql VOLATILE
SET search_path = pg_catalog, pg_temp
AS $$ SELECT clock_timestamp() $$;

CREATE FUNCTION cart_offer_us(at TIMESTAMPTZ) RETURNS BIGINT
LANGUAGE sql IMMUTABLE PARALLEL SAFE
SET search_path = pg_catalog, pg_temp
AS $$ SELECT (extract(epoch FROM at) * 1000000)::bigint $$;

-- Instant of a local time, resolved as the engine does (`compatible`): a time skipped by a clock
-- change moves forward by the gap, a time that occurs twice takes its first occurrence. PostgreSQL
-- alone would take the second one.
CREATE FUNCTION cart_offer_local_instant(local_at TIMESTAMP, zone TEXT) RETURNS TIMESTAMPTZ
LANGUAGE sql STABLE
SET search_path = pg_catalog, pg_temp
AS $$
    SELECT COALESCE(
        (SELECT min(c.at - b.back)
         FROM unnest(ARRAY[interval '2 hours', interval '1 hour', interval '30 minutes']) AS b(back)
         WHERE (c.at - b.back) AT TIME ZONE zone = local_at),
        c.at)
    FROM (SELECT local_at AT TIME ZONE zone AS at) c
$$;

-- First instant preceded by 30 complete local days of recording.
CREATE FUNCTION cart_offer_coverage_at(trusted_since TIMESTAMPTZ, zone TEXT) RETURNS TIMESTAMPTZ
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT cart_offer_local_instant(
               CASE WHEN d.local_start = d.day THEN d.day ELSE d.day + interval '1 day' END
               + interval '30 days', zone)
    FROM (SELECT trusted_since AT TIME ZONE zone AS local_start,
                 date_trunc('day', trusted_since AT TIME ZONE zone) AS day) d
$$;

-- Start of the comparison window of a reduction announced at `launched_at`: the same local time,
-- 30 calendar days before (decision 9).
CREATE FUNCTION cart_offer_window_start(launched_at TIMESTAMPTZ, zone TEXT) RETURNS TIMESTAMPTZ
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$ SELECT cart_offer_local_instant((launched_at AT TIME ZONE zone) - interval '30 days', zone) $$;

-- Projection writes belong to the application and to the schema owner. A role that only inherits
-- the reads of the application, such as the privacy service, cannot publish or alter evidence.
-- Called from owner functions, where `current_user` is the owner.
CREATE FUNCTION cart_offer_require_writer() RETURNS VOID
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
    caller TEXT := CASE current_setting('role') WHEN 'none' THEN session_user::text
                                                ELSE current_setting('role') END;
BEGIN
    IF caller NOT IN ('gelyan_app', current_user::text) THEN
        RAISE EXCEPTION 'cart_offer_writer_only: % cannot write the price history', caller
            USING ERRCODE = 'insufficient_privilege', CONSTRAINT = 'cart_offer_writer_only';
    END IF;
END;
$$;

CREATE TABLE cart_offer_channels (
    channel_id               UUID PRIMARY KEY REFERENCES channels(id) ON DELETE RESTRICT,
    head_revision            BIGINT NOT NULL DEFAULT 0 CHECK (head_revision >= 0),
    last_effective_at        TIMESTAMPTZ NOT NULL,
    trusted_since            TIMESTAMPTZ NOT NULL,
    health                   TEXT NOT NULL DEFAULT 'warming'
                             CHECK (health IN ('warming', 'ready', 'blocked')),
    health_reason            TEXT NULL CHECK (char_length(health_reason) <= 200),
    engine_version           INTEGER NOT NULL DEFAULT 1 CHECK (engine_version > 0),
    partition_revision       BIGINT NOT NULL DEFAULT 0,
    partition_dirty_revision BIGINT NOT NULL DEFAULT 0,
    swept_revision           BIGINT NOT NULL DEFAULT 0,
    announced_since          TIMESTAMPTZ NULL,
    CHECK (trusted_since <= last_effective_at),
    CHECK (partition_revision BETWEEN 0 AND head_revision),
    CHECK (partition_dirty_revision BETWEEN 0 AND head_revision),
    CHECK (swept_revision BETWEEN 0 AND head_revision)
);

CREATE TABLE cart_offer_changes (
    channel_id        UUID NOT NULL REFERENCES cart_offer_channels(channel_id) ON DELETE RESTRICT,
    revision          BIGINT NOT NULL CHECK (revision > 0),
    writer            XID8 NOT NULL,
    effective_at      TIMESTAMPTZ NOT NULL,
    schema_version    INTEGER NOT NULL DEFAULT 1 CHECK (schema_version > 0),
    engine_version    INTEGER NOT NULL CHECK (engine_version > 0),
    touches_partition BOOLEAN NOT NULL,
    deltas            JSONB NOT NULL
                      CHECK (jsonb_typeof(deltas) = 'array' AND jsonb_array_length(deltas) > 0),
    PRIMARY KEY (channel_id, revision),
    UNIQUE (channel_id, writer),
    UNIQUE (channel_id, effective_at)
);

-- The SKUs a revision can affect. The nil UUID stands for every SKU of the channel.
CREATE TABLE cart_offer_change_scopes (
    channel_id UUID NOT NULL,
    product_id UUID NOT NULL,
    revision   BIGINT NOT NULL,
    PRIMARY KEY (channel_id, product_id, revision),
    FOREIGN KEY (channel_id, revision) REFERENCES cart_offer_changes(channel_id, revision)
);
CREATE INDEX idx_cart_offer_change_scopes_revision
    ON cart_offer_change_scopes (channel_id, revision);

-- Immutable versions of the inputs of a public unit price. A change set points at the versions it
-- closes and opens, which are its before and after values. No code, customer, address or order.
CREATE TABLE cart_offer_facts (
    channel_id    UUID NOT NULL,
    kind          TEXT NOT NULL CHECK (kind IN ('context', 'tax', 'config', 'product', 'rule')),
    entity_key    TEXT NOT NULL CHECK (entity_key <> ''),
    from_revision BIGINT NOT NULL,
    to_revision   BIGINT NULL CHECK (to_revision > from_revision),
    payload       JSONB NOT NULL,
    PRIMARY KEY (channel_id, kind, entity_key, from_revision),
    FOREIGN KEY (channel_id, from_revision) REFERENCES cart_offer_changes(channel_id, revision),
    FOREIGN KEY (channel_id, to_revision) REFERENCES cart_offer_changes(channel_id, revision)
);
CREATE UNIQUE INDEX idx_cart_offer_facts_open
    ON cart_offer_facts (channel_id, kind, entity_key) WHERE to_revision IS NULL;
CREATE INDEX idx_cart_offer_facts_closed
    ON cart_offer_facts (channel_id, kind, to_revision) WHERE to_revision IS NOT NULL;

CREATE TABLE cart_offer_markets (
    id                 UUID PRIMARY KEY,
    channel_id         UUID NOT NULL REFERENCES cart_offer_channels(channel_id) ON DELETE RESTRICT,
    legal_entity_id    UUID NOT NULL REFERENCES legal_entities(id) ON DELETE RESTRICT,
    currency_code      CHAR(3) NOT NULL REFERENCES currencies(code) ON DELETE RESTRICT,
    tax_included       BOOLEAN NOT NULL CHECK (tax_included),
    audience           TEXT NOT NULL CHECK (audience ~ '^(open|closed:[0-9a-f-]{36})$'),
    zone_key           TEXT NOT NULL,
    destinations       TEXT[] NOT NULL CHECK (cardinality(destinations) > 0),
    partition_version  BIGINT NOT NULL CHECK (partition_version > 0),
    closed_revision    BIGINT NULL CHECK (closed_revision > partition_version),
    valid_during       TSTZRANGE NOT NULL
                       CHECK (NOT isempty(valid_during) AND NOT lower_inf(valid_during)),
    predecessor_ids    UUID[] NOT NULL DEFAULT '{}',
    history_market_ids UUID[] NOT NULL,
    UNIQUE (id, channel_id),
    FOREIGN KEY (channel_id, partition_version) REFERENCES cart_offer_changes(channel_id, revision),
    CHECK (id = ANY (history_market_ids) AND predecessor_ids <@ history_market_ids),
    CHECK ((closed_revision IS NULL) = upper_inf(valid_during))
);
CREATE INDEX idx_cart_offer_markets_active
    ON cart_offer_markets (channel_id) WHERE closed_revision IS NULL;

CREATE TABLE cart_offer_market_members (
    market_id         UUID NOT NULL,
    channel_id        UUID NOT NULL,
    customer_group_id UUID NOT NULL,
    destination       TEXT NOT NULL CHECK (destination ~ '^[A-Z]{2}!?$'),
    valid_during      TSTZRANGE NOT NULL
                      CHECK (NOT isempty(valid_during) AND NOT lower_inf(valid_during)),
    FOREIGN KEY (market_id, channel_id) REFERENCES cart_offer_markets(id, channel_id),
    EXCLUDE USING gist (channel_id WITH =, customer_group_id WITH =, destination WITH =,
                        valid_during WITH &&)
);
CREATE UNIQUE INDEX idx_cart_offer_members_active
    ON cart_offer_market_members (channel_id, customer_group_id, destination)
    WHERE upper_inf(valid_during);
CREATE INDEX idx_cart_offer_members_market ON cart_offer_market_members (market_id);

CREATE TABLE cart_offer_progress (
    market_id         UUID NOT NULL,
    product_id        UUID NOT NULL,
    customer_group_id UUID NOT NULL,
    channel_id        UUID NOT NULL,
    applied_revision  BIGINT NOT NULL,
    evaluated_through TIMESTAMPTZ NOT NULL,
    next_boundary     TIMESTAMPTZ NULL CHECK (next_boundary > evaluated_through),
    witness_ids       UUID[] NOT NULL DEFAULT '{}',
    state_version     INTEGER NOT NULL DEFAULT 1 CHECK (state_version > 0),
    state             JSONB NOT NULL CHECK (jsonb_typeof(state) = 'object'),
    blocked           BOOLEAN NOT NULL DEFAULT FALSE,
    prior_revision    BIGINT NULL,
    prior_through     TIMESTAMPTZ NULL,
    output_digest     TEXT NOT NULL,
    PRIMARY KEY (market_id, product_id, customer_group_id),
    FOREIGN KEY (market_id, channel_id) REFERENCES cart_offer_markets(id, channel_id),
    FOREIGN KEY (channel_id, applied_revision) REFERENCES cart_offer_changes(channel_id, revision)
);
CREATE INDEX idx_cart_offer_progress_due
    ON cart_offer_progress (channel_id, next_boundary) WHERE next_boundary IS NOT NULL;
CREATE INDEX idx_cart_offer_progress_lag ON cart_offer_progress (channel_id, applied_revision);
CREATE INDEX idx_cart_offer_progress_product ON cart_offer_progress (channel_id, product_id);
CREATE INDEX idx_cart_offer_progress_witness ON cart_offer_progress (channel_id) WHERE witness_ids <> '{}';

CREATE TABLE cart_offer_intervals (
    id                UUID PRIMARY KEY,
    market_id         UUID NOT NULL,
    channel_id        UUID NOT NULL,
    product_id        UUID NOT NULL,
    customer_group_id UUID NOT NULL,
    path_id           UUID NOT NULL,
    path_kind         TEXT NOT NULL CHECK (path_kind IN ('catalogue', 'automatic', 'code')),
    validity          TSTZRANGE NOT NULL CHECK (
                          NOT isempty(validity) AND NOT lower_inf(validity) AND lower_inc(validity)
                          AND (upper_inf(validity) OR NOT upper_inc(validity))),
    unit_amount       NUMERIC(19, 4) NOT NULL CHECK (unit_amount >= 0),
    -- 'uncertain': a catalogue price a payment or delivery module could not confirm as orderable.
    -- It never proves a reference (review P14I-047).
    witness_kind      TEXT NOT NULL CHECK (witness_kind IN ('published', 'route', 'companion',
                                                            'uncertain')),
    witness_key       TEXT NOT NULL,
    input_revision    BIGINT NOT NULL,
    UNIQUE (id, market_id, product_id, customer_group_id),
    FOREIGN KEY (market_id, channel_id) REFERENCES cart_offer_markets(id, channel_id),
    FOREIGN KEY (channel_id, input_revision) REFERENCES cart_offer_changes(channel_id, revision),
    EXCLUDE USING gist (market_id WITH =, product_id WITH =, customer_group_id WITH =,
                        path_id WITH =, validity WITH &&)
);
CREATE UNIQUE INDEX idx_cart_offer_intervals_open
    ON cart_offer_intervals (market_id, product_id, customer_group_id, path_id)
    WHERE upper_inf(validity);
CREATE INDEX idx_cart_offer_intervals_window
    ON cart_offer_intervals USING gist (product_id, market_id, validity);

CREATE TABLE cart_offer_launches (
    id                UUID PRIMARY KEY,
    market_id         UUID NOT NULL,
    channel_id        UUID NOT NULL,
    product_id        UUID NOT NULL,
    customer_group_id UUID NOT NULL,
    rule_id           UUID NOT NULL,
    generation        BIGINT NOT NULL CHECK (generation > 0),
    ordinal           INTEGER NOT NULL CHECK (ordinal > 0),
    launched_at       TIMESTAMPTZ NOT NULL,
    window_start      TIMESTAMPTZ NOT NULL,
    reference_amount  NUMERIC(19, 4) NOT NULL CHECK (reference_amount > 0),
    source_interval   UUID NOT NULL REFERENCES cart_offer_intervals(id),
    input_revision    BIGINT NOT NULL,
    engine_version    INTEGER NOT NULL CHECK (engine_version > 0),
    inherited_from    UUID NULL REFERENCES cart_offer_launches(id),
    UNIQUE (market_id, product_id, customer_group_id, rule_id, generation, ordinal),
    UNIQUE (id, market_id, product_id, customer_group_id),
    CHECK (window_start < launched_at),
    FOREIGN KEY (market_id, channel_id) REFERENCES cart_offer_markets(id, channel_id),
    FOREIGN KEY (channel_id, input_revision) REFERENCES cart_offer_changes(channel_id, revision)
);
CREATE INDEX idx_cart_offer_launches_rule ON cart_offer_launches (rule_id, launched_at DESC, id);

CREATE TABLE cart_offer_interval_launches (
    interval_id       UUID NOT NULL,
    position          INTEGER NOT NULL CHECK (position >= 0),
    launch_id         UUID NOT NULL,
    market_id         UUID NOT NULL,
    product_id        UUID NOT NULL,
    customer_group_id UUID NOT NULL,
    PRIMARY KEY (interval_id, position),
    UNIQUE (interval_id, launch_id),
    FOREIGN KEY (interval_id, market_id, product_id, customer_group_id)
        REFERENCES cart_offer_intervals(id, market_id, product_id, customer_group_id),
    FOREIGN KEY (launch_id, market_id, product_id, customer_group_id)
        REFERENCES cart_offer_launches(id, market_id, product_id, customer_group_id)
);
CREATE INDEX idx_cart_offer_interval_launches_launch ON cart_offer_interval_launches (launch_id);

-- A progressive sequence belongs to one campaign generation and never changes afterwards.
CREATE TABLE cart_offer_steps (
    campaign_id  UUID NOT NULL,
    generation   BIGINT NOT NULL CHECK (generation > 0),
    ordinal      INTEGER NOT NULL CHECK (ordinal > 0),
    starts_at    TIMESTAMPTZ NOT NULL,
    ends_at      TIMESTAMPTZ NOT NULL,
    action_value NUMERIC(19, 4) NOT NULL CHECK (action_value > 0),
    PRIMARY KEY (campaign_id, generation, ordinal),
    CHECK (starts_at < ends_at AND isfinite(starts_at) AND isfinite(ends_at))
);

-- Startup defaults that carriers and payment methods fall back to under recorded settings. The
-- module declares them without any secret (a credential by its presence only). Every version is
-- copied into the configuration facts, so a late replay reads the values of its own instant, not
-- those of the running process (review P14I-038). Each module listed here is captured like a
-- delivery or payment module.
CREATE TABLE cart_offer_runtime_defaults (
    module_id   TEXT PRIMARY KEY CHECK (module_id ~ '^[a-z0-9_-]{1,64}$'),
    startup     JSONB NOT NULL
                CHECK (jsonb_typeof(startup) = 'object' AND octet_length(startup::text) <= 65536),
    recorded_at TIMESTAMPTZ NOT NULL
);

-- Transaction-local work, empty outside a running transaction.
CREATE UNLOGGED TABLE cart_offer_guards (
    writer     XID8 NOT NULL,
    channel_id UUID NOT NULL,
    PRIMARY KEY (writer, channel_id)
);
CREATE UNLOGGED TABLE cart_offer_dirty (
    writer     XID8 NOT NULL,
    channel_id UUID NOT NULL,
    kind       TEXT NOT NULL,
    entity_key TEXT NOT NULL,
    payload    JSONB NULL,
    PRIMARY KEY (writer, channel_id, kind, entity_key)
);

-- ----------------------------------------------------------------------------
-- Immutability, whoever writes
-- ----------------------------------------------------------------------------

CREATE FUNCTION cart_offer_evidence_guard() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        -- Nested tests: one expression would need every column it names in each of the tables.
        IF TG_TABLE_NAME = 'cart_offer_facts' THEN
            IF OLD.to_revision IS NULL AND NEW.to_revision IS NOT NULL
               AND to_jsonb(NEW) - 'to_revision' = to_jsonb(OLD) - 'to_revision' THEN
                RETURN NEW;
            END IF;
        ELSIF TG_TABLE_NAME = 'cart_offer_intervals' THEN
            IF upper_inf(OLD.validity) AND NOT upper_inf(NEW.validity)
               AND lower(NEW.validity) = lower(OLD.validity)
               AND to_jsonb(NEW) - 'validity' = to_jsonb(OLD) - 'validity' THEN
                RETURN NEW;
            END IF;
        ELSIF TG_TABLE_NAME IN ('cart_offer_markets', 'cart_offer_market_members') THEN
            IF upper_inf(OLD.valid_during) AND NOT upper_inf(NEW.valid_during)
               AND lower(NEW.valid_during) = lower(OLD.valid_during)
               AND to_jsonb(NEW) - 'valid_during' - 'closed_revision'
                   = to_jsonb(OLD) - 'valid_during' - 'closed_revision' THEN
                RETURN NEW;
            END IF;
        END IF;
    END IF;
    RAISE EXCEPTION 'cart_offer_evidence_immutable: % on % is not allowed', TG_OP, TG_TABLE_NAME
        USING ERRCODE = 'check_violation', CONSTRAINT = 'cart_offer_evidence_immutable';
END;
$$;

CREATE FUNCTION cart_offer_channel_monotone() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF NEW.channel_id <> OLD.channel_id
       OR NEW.head_revision NOT IN (OLD.head_revision, OLD.head_revision + 1)
       OR NEW.last_effective_at < OLD.last_effective_at
       OR (NEW.head_revision > OLD.head_revision) <> (NEW.last_effective_at > OLD.last_effective_at)
       OR NEW.trusted_since < OLD.trusted_since
       OR NEW.engine_version < OLD.engine_version
       OR NEW.partition_revision < OLD.partition_revision
       OR NEW.partition_dirty_revision < OLD.partition_dirty_revision
       OR NEW.swept_revision < OLD.swept_revision THEN
        RAISE EXCEPTION 'cart_offer_channel_monotone: channel % cannot move backwards', OLD.channel_id
            USING ERRCODE = 'check_violation', CONSTRAINT = 'cart_offer_channel_monotone';
    END IF;
    RETURN NEW;
END;
$$;

CREATE FUNCTION cart_offer_change_order() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    previous TIMESTAMPTZ;
BEGIN
    SELECT effective_at INTO previous FROM cart_offer_changes
    WHERE channel_id = NEW.channel_id AND revision = NEW.revision - 1;
    IF (NEW.revision > 1 AND previous IS NULL) OR previous >= NEW.effective_at THEN
        RAISE EXCEPTION 'cart_offer_change_order: revision % is not the next one', NEW.revision
            USING ERRCODE = 'check_violation', CONSTRAINT = 'cart_offer_change_order';
    END IF;
    RETURN NEW;
END;
$$;

CREATE FUNCTION cart_offer_refuse_truncate() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    RAISE EXCEPTION 'cart_offer_truncate: % feeds price evidence and cannot be truncated', TG_TABLE_NAME
        USING ERRCODE = 'check_violation', CONSTRAINT = 'cart_offer_truncate';
END;
$$;

DO $$
DECLARE
    t TEXT;
BEGIN
    FOREACH t IN ARRAY ARRAY['cart_offer_changes', 'cart_offer_change_scopes', 'cart_offer_facts',
                             'cart_offer_markets', 'cart_offer_market_members',
                             'cart_offer_intervals', 'cart_offer_launches',
                             'cart_offer_interval_launches', 'cart_offer_steps'] LOOP
        EXECUTE format('CREATE TRIGGER evidence_immutable BEFORE UPDATE OR DELETE ON %I
                        FOR EACH ROW EXECUTE FUNCTION cart_offer_evidence_guard()', t);
        EXECUTE format('CREATE TRIGGER evidence_truncate BEFORE TRUNCATE ON %I
                        FOR EACH STATEMENT EXECUTE FUNCTION cart_offer_refuse_truncate()', t);
    END LOOP;
END $$;
CREATE TRIGGER channel_monotone BEFORE UPDATE ON cart_offer_channels
    FOR EACH ROW EXECUTE FUNCTION cart_offer_channel_monotone();
CREATE TRIGGER change_order BEFORE INSERT ON cart_offer_changes
    FOR EACH ROW EXECUTE FUNCTION cart_offer_change_order();

-- ============================================================================
-- 3. Channel guard
-- ============================================================================

-- Takes the topology lock, then the channel rows in ascending order. NULL means every channel.
-- Refused once the transaction holds a transaction id, because it may then hold row locks.
CREATE FUNCTION cart_offer_take_guard(p_channels UUID[]) RETURNS VOID
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF pg_current_xact_id_if_assigned() IS NOT NULL THEN
        IF NOT EXISTS (
            SELECT 1 FROM cart_offer_channels c
            WHERE (p_channels IS NULL OR c.channel_id = ANY (p_channels))
              AND NOT EXISTS (SELECT 1 FROM cart_offer_guards g
                              WHERE g.writer = pg_current_xact_id() AND g.channel_id = c.channel_id)
        ) AND EXISTS (SELECT 1 FROM cart_offer_guards WHERE writer = pg_current_xact_id()) THEN
            RETURN;
        END IF;
        RAISE EXCEPTION 'cart_offer_guard_order: the channel guard must be taken before any row lock or write'
            USING ERRCODE = 'object_not_in_prerequisite_state', CONSTRAINT = 'cart_offer_guard_order';
    END IF;
    IF p_channels IS NULL THEN
        PERFORM pg_advisory_xact_lock(hashtextextended('gelyan:cart-offer-topology', 0));
    ELSE
        PERFORM pg_advisory_xact_lock_shared(hashtextextended('gelyan:cart-offer-topology', 0));
    END IF;
    PERFORM 1 FROM cart_offer_channels
    WHERE p_channels IS NULL OR channel_id = ANY (p_channels)
    ORDER BY channel_id FOR UPDATE;
    INSERT INTO cart_offer_guards (writer, channel_id)
    SELECT pg_current_xact_id(), channel_id FROM cart_offer_channels
    WHERE p_channels IS NULL OR channel_id = ANY (p_channels);
END;
$$;

-- Guard of every channel selling one of the products, plus the given ones. Channel assignments
-- cannot move meanwhile: changing them needs the exclusive topology lock.
CREATE FUNCTION cart_offer_guard_products(p_products UUID[], p_channels UUID[]) RETURNS VOID
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    targets UUID[];
BEGIN
    IF pg_current_xact_id_if_assigned() IS NULL THEN
        PERFORM pg_advisory_xact_lock_shared(hashtextextended('gelyan:cart-offer-topology', 0));
    END IF;
    SELECT COALESCE(array_agg(DISTINCT c), '{}') INTO targets FROM (
        SELECT unnest(p_channels) AS c
        UNION ALL
        SELECT channel_id FROM product_channels WHERE product_id = ANY (p_products)
    ) s WHERE c IS NOT NULL;
    IF cardinality(targets) > 0 THEN
        PERFORM cart_offer_take_guard(targets);
    END IF;
END;
$$;

-- Guard for one order, found from the record being processed. Owner rights let it resolve an archived
-- order before the archive access is opened. It discloses nothing. Order lines never change.
CREATE FUNCTION cart_offer_guard_order(p_kind TEXT, p_target UUID) RETURNS VOID
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    target UUID := CASE p_kind
        WHEN 'order' THEN p_target
        WHEN 'shipment' THEN (SELECT order_id FROM shipments WHERE id = p_target)
        WHEN 'withdrawal' THEN (SELECT order_id FROM withdrawal_reviews WHERE withdrawal_id = p_target)
    END;
BEGIN
    IF target IS NOT NULL THEN
        PERFORM cart_offer_guard_products(
            ARRAY(SELECT product_id FROM order_items WHERE order_id = target AND product_id IS NOT NULL),
            ARRAY(SELECT channel_id FROM orders WHERE id = target));
    END IF;
END;
$$;

-- Reader side: price inputs of the channel cannot change until this transaction ends.
CREATE FUNCTION cart_offer_share_channel(p_channel UUID) RETURNS VOID
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF pg_current_xact_id_if_assigned() IS NOT NULL AND EXISTS (
        SELECT 1 FROM cart_offer_guards
        WHERE writer = pg_current_xact_id() AND channel_id = p_channel) THEN
        RETURN;
    END IF;
    PERFORM 1 FROM cart_offer_channels WHERE channel_id = p_channel FOR SHARE;
END;
$$;

-- Before any statement on a captured table. Takes the global guard itself only for a transaction
-- that has neither written nor locked a row yet.
CREATE FUNCTION cart_offer_require_guard() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF pg_current_xact_id_if_assigned() IS NULL THEN
        PERFORM cart_offer_take_guard(NULL);
    ELSIF NOT EXISTS (SELECT 1 FROM cart_offer_guards WHERE writer = pg_current_xact_id())
          AND EXISTS (SELECT 1 FROM cart_offer_channels) THEN
        RAISE EXCEPTION 'cart_offer_unguarded_write: % needs the channel guard first', TG_TABLE_NAME
            USING ERRCODE = 'object_not_in_prerequisite_state',
                  CONSTRAINT = 'cart_offer_unguarded_write';
    END IF;
    RETURN NULL;
END;
$$;

CREATE FUNCTION cart_offer_touch(p_channels UUID[], p_kind TEXT, p_key TEXT) RETURNS VOID
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM unnest(p_channels) AS c
        WHERE NOT EXISTS (SELECT 1 FROM cart_offer_guards g
                          WHERE g.writer = pg_current_xact_id() AND g.channel_id = c)
    ) THEN
        RAISE EXCEPTION 'cart_offer_unguarded_write: an affected channel is not guarded (%)', p_kind
            USING ERRCODE = 'object_not_in_prerequisite_state',
                  CONSTRAINT = 'cart_offer_unguarded_write';
    END IF;
    INSERT INTO cart_offer_dirty (writer, channel_id, kind, entity_key)
    SELECT pg_current_xact_id(), c, p_kind, p_key FROM unnest(p_channels) AS c
    ON CONFLICT DO NOTHING;
END;
$$;

CREATE FUNCTION cart_offer_touch_product(p_product UUID) RETURNS VOID
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    item RECORD;
BEGIN
    FOR item IN
        SELECT pc.product_id, array_agg(pc.channel_id) AS channels
        FROM products p JOIN product_channels pc ON pc.product_id = p.id
        WHERE p.id = p_product OR p.parent_id = p_product
        GROUP BY pc.product_id
    LOOP
        PERFORM cart_offer_touch(item.channels, 'product', item.product_id::text);
    END LOOP;
END;
$$;

-- ============================================================================
-- 4. Captured state
-- ============================================================================

-- Attribute values as the cart engine reads them: lower-case keys, lists of trimmed values.
CREATE FUNCTION cart_offer_options(attributes JSONB) RETURNS JSONB
LANGUAGE sql IMMUTABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT COALESCE(jsonb_object_agg(key, vals), '{}'::jsonb) FROM (
        SELECT lower(btrim(e.key)) AS key,
               CASE jsonb_typeof(e.value)
                   WHEN 'array' THEN (
                       SELECT jsonb_agg(btrim(v #>> '{}') ORDER BY n)
                       FROM jsonb_array_elements(e.value) WITH ORDINALITY AS a(v, n)
                       WHERE jsonb_typeof(v) = 'string' AND btrim(v #>> '{}') <> '')
                   WHEN 'string' THEN CASE WHEN btrim(e.value #>> '{}') <> ''
                                            AND char_length(e.value #>> '{}') <= 200
                                           THEN jsonb_build_array(btrim(e.value #>> '{}')) END
                   WHEN 'boolean' THEN jsonb_build_array(e.value #>> '{}')
                   WHEN 'number' THEN jsonb_build_array(e.value #>> '{}')
               END AS vals
        FROM jsonb_each(CASE WHEN jsonb_typeof(attributes) = 'object' THEN attributes
                             ELSE '{}'::jsonb END) AS e(key, value)
    ) s WHERE vals IS NOT NULL
$$;

-- Stock of one unit: `available`, `reserved` (held by unpaid or unshipped orders) or `exhausted`.
CREATE FUNCTION cart_offer_stock_state(manage BOOLEAN, backorder BOOLEAN, quantity NUMERIC,
                                       reserved NUMERIC) RETURNS TEXT
LANGUAGE sql IMMUTABLE
SET search_path = pg_catalog, pg_temp
AS $$
    SELECT CASE WHEN NOT manage OR backorder OR quantity - reserved >= 1 THEN 'available'
                WHEN quantity >= 1 THEN 'reserved' ELSE 'exhausted' END
$$;

CREATE FUNCTION cart_offer_product_facts(p_channel UUID, p_products UUID[])
RETURNS TABLE (product_id UUID, payload JSONB)
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT p.id, jsonb_build_object(
        'sku', p.sku,
        'type', p.product_type,
        'tax_class', p.tax_class_id,
        'weight', p.weight_grams,
        'perishable', p.rapidly_perishable OR COALESCE(par.rapidly_perishable, false),
        -- Stores where the SKU can be bought: null = every store of the channel.
        'stores', CASE
            WHEN NOT pc.is_enabled OR p.status <> 'active' THEN '[]'::jsonb
            WHEN p.visibility <> 'not_visible' THEN 'null'::jsonb
            WHEN par.status = 'active' AND par.visibility IN ('catalog_search', 'catalog', 'search')
                 AND ppc.is_enabled THEN (
                SELECT COALESCE(jsonb_agg(pt.store_id ORDER BY pt.store_id), '[]'::jsonb)
                FROM product_translations pt JOIN stores s ON s.id = pt.store_id
                WHERE pt.product_id = par.id AND s.channel_id = p_channel)
            ELSE '[]'::jsonb END,
        'stock', COALESCE((SELECT cart_offer_stock_state(i.manage_stock, i.allow_backorder,
                                                         i.quantity, i.reserved_qty)
                           FROM inventory_items i
                           WHERE i.product_id = p.id AND i.source_code = 'default'), 'exhausted'),
        'categories', (SELECT COALESCE(jsonb_agg(DISTINCT anc.id), '[]'::jsonb)
                       FROM product_categories link
                       JOIN categories leaf ON leaf.id = link.category_id
                       JOIN categories anc ON anc.path @> leaf.path
                       WHERE link.product_id IN (p.id, par.id)),
        'options', cart_offer_options(COALESCE(par.attributes, '{}'::jsonb))
                   || cart_offer_options(p.attributes),
        'prices', (SELECT COALESCE(jsonb_agg(jsonb_build_object(
                       'from', cart_offer_us(lower(pp.valid_period)),
                       'to', cart_offer_us(upper(pp.valid_period)),
                       'amount', pp.price::text, 'incl', pp.tax_included)
                       ORDER BY lower(pp.valid_period), pp.id), '[]'::jsonb)
                   FROM product_prices pp
                   WHERE pp.product_id = p.id AND pp.channel_id = p_channel
                     AND pp.customer_group_id IS NULL AND pp.min_qty <= 1
                     AND pp.currency_code = ch.base_currency
                     AND (upper_inf(pp.valid_period) OR upper(pp.valid_period) > cart_offer_clock())),
        'promotions', (SELECT COALESCE(jsonb_agg(jsonb_build_object(
                       'from', cart_offer_us(lower(pr.valid_period)),
                       'to', cart_offer_us(upper(pr.valid_period)),
                       'amount', pr.promotional_price::text, 'incl', pr.tax_included)
                       ORDER BY lower(pr.valid_period), pr.id), '[]'::jsonb)
                   FROM product_promotions pr
                   WHERE pr.product_id = p.id AND pr.channel_id = p_channel
                     AND pr.customer_group_id IS NULL
                     AND pr.currency_code = ch.base_currency
                     AND (upper_inf(pr.valid_period) OR upper(pr.valid_period) > cart_offer_clock()))
    )
    FROM products p
    JOIN product_channels pc ON pc.product_id = p.id AND pc.channel_id = p_channel
    JOIN channels ch ON ch.id = p_channel
    LEFT JOIN products par ON par.id = p.parent_id
    LEFT JOIN product_channels ppc ON ppc.product_id = par.id AND ppc.channel_id = p_channel
    WHERE p.id = ANY (p_products) AND p.product_type <> 'configurable'
$$;

-- Whether product filters of a rule reach a captured product. `exclude_on_sale` depends on the
-- price of the moment, so it is left to the engine.
CREATE FUNCTION cart_offer_rule_covers(cond JSONB, product JSONB) RETURNS BOOLEAN
LANGUAGE sql IMMUTABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT
        (COALESCE(jsonb_array_length(cond -> 'include_category_ids'), 0) = 0 OR EXISTS (
            SELECT 1 FROM jsonb_array_elements_text(cond -> 'include_category_ids') c
            WHERE product -> 'categories' ? lower(c)))
        AND NOT EXISTS (
            SELECT 1 FROM jsonb_array_elements_text(COALESCE(cond -> 'exclude_category_ids', '[]')) c
            WHERE product -> 'categories' ? lower(c))
        AND (COALESCE(jsonb_array_length(cond -> 'include_skus'), 0) = 0 OR EXISTS (
            SELECT 1 FROM jsonb_array_elements_text(cond -> 'include_skus') s
            WHERE lower(s) = lower(product ->> 'sku')))
        AND NOT EXISTS (
            SELECT 1 FROM jsonb_array_elements_text(COALESCE(cond -> 'exclude_skus', '[]')) s
            WHERE lower(s) = lower(product ->> 'sku'))
        AND NOT EXISTS (
            SELECT 1 FROM jsonb_array_elements(COALESCE(cond -> 'include_attribute_options', '[]')) f
            WHERE NOT EXISTS (
                SELECT 1 FROM jsonb_array_elements_text(f -> 'option_codes') o
                JOIN jsonb_array_elements_text(COALESCE(
                    product -> 'options' -> lower(btrim(f ->> 'attribute_code')), '[]')) v
                  ON lower(v) = lower(o)))
        AND NOT EXISTS (
            SELECT 1 FROM jsonb_array_elements(COALESCE(cond -> 'exclude_attribute_options', '[]')) f
            WHERE EXISTS (
                SELECT 1 FROM jsonb_array_elements_text(f -> 'option_codes') o
                JOIN jsonb_array_elements_text(COALESCE(
                    product -> 'options' -> lower(btrim(f ->> 'attribute_code')), '[]')) v
                  ON lower(v) = lower(o)))
$$;

-- `available`, `reserved` (the last use could come back), `exhausted` or `none` (no code yet).
CREATE FUNCTION cart_offer_rule_availability(p_rule UUID, p_mode TEXT) RETURNS TEXT
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT CASE
        WHEN p_mode = 'automatic' THEN 'available'
        WHEN EXISTS (SELECT 1 FROM sales_rule_coupons
                     WHERE rule_id = p_rule AND (usage_limit IS NULL OR times_used < usage_limit))
            THEN 'available'
        WHEN EXISTS (SELECT 1 FROM sales_rule_usages
                     WHERE rule_id = p_rule AND status = 'reserved' AND coupon_id IS NOT NULL)
            THEN 'reserved'
        WHEN EXISTS (SELECT 1 FROM sales_rule_coupons WHERE rule_id = p_rule) THEN 'exhausted'
        ELSE 'none' END
$$;

-- Active rules only: a draft, a deleted or an ended rule has no captured state.
CREATE FUNCTION cart_offer_rule_fact(p_rule UUID) RETURNS JSONB
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT jsonb_build_object(
        'from', cart_offer_us(lower(r.valid_period)),
        'to', cart_offer_us(upper(r.valid_period)),
        'mode', r.coupon_mode, 'class', r.offer_class, 'announcement', r.announcement,
        'priority', r.priority, 'created', cart_offer_us(r.created_at),
        'stop', r.stop_further_rules,
        'action', r.action_type, 'value', r.action_value::text,
        'max_units', r.max_discounted_units, 'ship', r.applies_to_shipping,
        'methods', r.free_shipping_methods, 'conditions', r.conditions,
        'generation', r.offer_generation,
        'groups', (SELECT COALESCE(jsonb_agg(g.customer_group_id ORDER BY g.customer_group_id), '[]')
                   FROM sales_rule_customer_groups g WHERE g.rule_id = r.id),
        'availability', cart_offer_rule_availability(r.id, r.coupon_mode),
        'steps', (SELECT COALESCE(jsonb_agg(jsonb_build_object(
                      'from', cart_offer_us(s.starts_at), 'to', cart_offer_us(s.ends_at),
                      'value', s.action_value::text) ORDER BY s.ordinal), '[]')
                  FROM cart_offer_steps s
                  WHERE s.campaign_id = r.id AND s.generation = r.offer_generation))
    FROM sales_rules r
    WHERE r.id = p_rule AND r.is_active
      AND (upper_inf(r.valid_period) OR upper(r.valid_period) > cart_offer_clock())
$$;

-- The last recorded state of a rule in force at this instant: active, inside its period, with a use
-- of a code available or only reserved. NULL when the campaign has not started, is over, or has no use
-- left: whatever makes it usable again is another launch (decision 11, reviews P14I-088 to P14I-091).
-- The class, the publication preview and its token all ask this one question. The state is the one
-- before the current transaction, which records its own at commit.
CREATE FUNCTION cart_offer_running(p_channel UUID, p_rule UUID) RETURNS JSONB
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT f.payload FROM cart_offer_facts f, cart_offer_us(cart_offer_clock()) AS now
    WHERE f.channel_id = p_channel AND f.kind = 'rule' AND f.entity_key = p_rule::text
      AND f.to_revision IS NULL
      AND (f.payload ->> 'from')::bigint <= now
      AND COALESCE((f.payload ->> 'to')::bigint > now, TRUE)
      AND f.payload ->> 'availability' IN ('available', 'reserved')
$$;

-- False when an announced offer starting then, or now if that is behind, would lack 30 days of
-- recorded prices, or when the history of the channel is blocked. Every way to start one asks this:
-- a write of the rule, new codes after the last use, and a batch written later (review P14I-094).
CREATE FUNCTION cart_offer_start_covered(p_channel UUID, p_start TIMESTAMPTZ) RETURNS BOOLEAN
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT NOT EXISTS (
        SELECT 1 FROM cart_offer_channels o
        JOIN channels c ON c.id = o.channel_id
        JOIN legal_entities le ON le.id = c.legal_entity_id
        WHERE o.channel_id = p_channel
          AND (o.health = 'blocked' OR GREATEST(p_start, cart_offer_clock())
                                       < cart_offer_coverage_at(o.trusted_since, le.timezone)))
$$;

-- True when a rule whose start is still to come only waits for it: it has a use left, or its terms
-- have never been in force. A campaign that ran, used its last code and was then put off waits for
-- nothing: whatever gives it codes is another launch, which the merchant confirms (review P14I-092).
-- Recorded states answer, not launches, which the projector may not have written yet.
CREATE FUNCTION cart_offer_scheduled(p_channel UUID, p_rule UUID) RETURNS BOOLEAN
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT EXISTS (
        SELECT 1 FROM cart_offer_facts f, cart_offer_us(cart_offer_clock()) AS now
        WHERE f.channel_id = p_channel AND f.kind = 'rule' AND f.entity_key = p_rule::text
          AND f.to_revision IS NULL AND (f.payload ->> 'from')::bigint > now
          AND (f.payload ->> 'availability' IN ('available', 'reserved') OR NOT EXISTS (
              SELECT 1 FROM cart_offer_facts past
              JOIN cart_offer_changes opened
                ON opened.channel_id = past.channel_id AND opened.revision = past.from_revision
              JOIN cart_offer_changes closed
                ON closed.channel_id = past.channel_id AND closed.revision = past.to_revision
              WHERE past.channel_id = p_channel AND past.kind = 'rule'
                AND past.entity_key = p_rule::text
                AND past.payload -> 'generation' = f.payload -> 'generation'
                AND past.payload ->> 'availability' IN ('available', 'reserved')
                AND GREATEST((past.payload ->> 'from')::bigint, cart_offer_us(opened.effective_at))
                    < LEAST((past.payload ->> 'to')::bigint, cart_offer_us(closed.effective_at)))))
$$;

-- Modules whose settings decide whether a basket can be delivered, paid or taxed: tax settings,
-- the bundled delivery and payment modules, and every module that declared startup defaults.
CREATE FUNCTION cart_offer_captures_config(p_module TEXT, p_path TEXT) RETURNS BOOLEAN
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT (p_module = 'core' AND p_path LIKE 'tax.%')
        OR ((p_module ~ '(shipping|payment)' OR p_module = 'bank_transfer'
             OR EXISTS (SELECT 1 FROM cart_offer_runtime_defaults WHERE module_id = p_module))
            AND p_path NOT LIKE 'label.%')
$$;

-- ----------------------------------------------------------------------------
-- Tax rates really charged
-- ----------------------------------------------------------------------------
-- One resolution for the class of an offer and for the price history: which rate wins, for which
-- addresses and when, by the precedence of the cart (`tax::tax_rule_order`) and inside the VAT
-- territory it reads (`tax::resolve_vat_territory`).
-- `offers::facts::tests` and the acceptance tests compare it with the cart on random settings.

-- Postcodes that leave the VAT territory of their country, or join another one: the longest prefix
-- wins, `whole` for one exact postcode. Mirrors `tax::POSTAL_ZONES`.
CREATE FUNCTION tax_postal_zones() RETURNS TABLE (country TEXT, prefix TEXT, whole BOOLEAN, apart BOOLEAN)
LANGUAGE sql IMMUTABLE PARALLEL SAFE
AS $$
    VALUES ('FR', '97', FALSE, TRUE), ('FR', '98', FALSE, TRUE), ('FR', '980', FALSE, FALSE),
           ('ES', '35', FALSE, TRUE), ('ES', '38', FALSE, TRUE), ('ES', '51', FALSE, TRUE),
           ('ES', '52', FALSE, TRUE), ('IT', '23041', TRUE, TRUE), ('IT', '22061', TRUE, TRUE),
           ('DE', '27498', TRUE, TRUE), ('DE', '78266', TRUE, TRUE), ('GR', '63086', TRUE, TRUE),
           ('FI', '22', FALSE, TRUE), ('FI', 'AX', FALSE, TRUE), ('GB', 'BT', FALSE, TRUE)
$$;

-- Digits of a postcode, for the countries of the EU whose postcodes are digits only.
CREATE FUNCTION tax_postcode_digits(p_country TEXT) RETURNS INTEGER
LANGUAGE sql IMMUTABLE PARALLEL SAFE
AS $$
    SELECT CASE WHEN p_country IN ('AT', 'BE', 'BG', 'CY', 'DK', 'HU', 'SI') THEN 4
                WHEN p_country IN ('CZ', 'DE', 'EE', 'ES', 'FR', 'GR', 'HR', 'IT', 'PL', 'SE', 'SK') THEN 5
                WHEN p_country = 'RO' THEN 6 END
$$;

-- A postcode that starts with `p_prefix` and with no longer prefix of `p_prefixes`, and is none of
-- `p_exact`: NULL when they cover every one of them, so that `p_prefix` never decides anything.
CREATE FUNCTION tax_sample_postcode(p_prefix TEXT, p_prefixes TEXT[], p_exact TEXT[], p_digits INTEGER)
RETURNS TEXT
LANGUAGE plpgsql IMMUTABLE PARALLEL SAFE
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    symbol TEXT;
    found  TEXT;
BEGIN
    IF p_digits IS NULL THEN
        IF p_prefix <> '' AND p_prefix <> ALL (p_exact) THEN RETURN p_prefix; END IF;
        IF length(p_prefix) > 32 THEN RETURN NULL; END IF;
    ELSE
        IF p_prefix !~ '^[0-9]*$' OR length(p_prefix) > p_digits THEN RETURN NULL; END IF;
        IF length(p_prefix) = p_digits THEN
            RETURN CASE WHEN p_prefix <> ALL (p_exact) THEN p_prefix END;
        END IF;
    END IF;
    FOREACH symbol IN ARRAY string_to_array(CASE WHEN p_digits IS NULL
            THEN '0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ' ELSE '0123456789' END, NULL) LOOP
        CONTINUE WHEN p_prefix || symbol = ANY (p_prefixes);
        found := tax_sample_postcode(p_prefix || symbol, p_prefixes, p_exact, p_digits);
        IF found IS NOT NULL THEN RETURN found; END IF;
    END LOOP;
    RETURN NULL;
END;
$$;

-- Winning rates by class, country, set of addresses and period, for `p_countries` or all of them.
-- `local` tells whose rates they are: TRUE for the addresses of the country itself, each `area` an
-- example of those the same rules cover; FALSE for an address of elsewhere taxed in this country
-- (the origin rate, Monaco), whose region and postcode select nothing; NULL for both, in a country
-- without any regional rule. `apart` marks the areas under other VAT rules (`tax_postal_zones`).
-- A rate that never wins has no row, nor has a rate whose category the cart refuses.
CREATE FUNCTION tax_effective_rates(p_countries TEXT[])
RETURNS TABLE (product_class UUID, customer_class UUID, country TEXT, local BOOLEAN, area TEXT,
               apart BOOLEAN, rate NUMERIC, during TSTZMULTIRANGE)
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    WITH rules AS MATERIALIZED (
        SELECT tr.id, tr.product_tax_class_id AS product_class,
               tr.customer_tax_class_id AS customer_class, btrim(tr.country_code) AS country,
               upper(btrim(tr.region_code)) AS region,
               upper(regexp_replace(tr.postcode_pattern, '[[:space:]-]', '', 'g')) AS pattern,
               tr.rate, tr.priority, tr.valid_period,
               CASE WHEN tr.rate > 0 THEN ptc.vat_category_code NOT IN ('E', 'Z')
                    ELSE ptc.vat_category_code IN ('E', 'Z') END AS usable
        FROM tax_rules tr JOIN tax_classes ptc ON ptc.id = tr.product_tax_class_id
        WHERE p_countries IS NULL OR btrim(tr.country_code) = ANY (p_countries)
    ),
    countries AS MATERIALIZED (
        SELECT r.country, bool_or(r.region <> '' OR r.pattern <> '') AS regional
        FROM rules r GROUP BY r.country
    ),
    -- Every pattern and postal zone cuts the postcodes of the country.
    cuts AS (
        SELECT c.country, rtrim(r.pattern, '*') AS prefix, r.pattern <> '' AND r.pattern NOT LIKE '%*' AS whole
        FROM countries c JOIN rules r USING (country) WHERE c.regional
        UNION
        SELECT c.country, z.prefix, z.whole FROM countries c JOIN tax_postal_zones() z USING (country)
        WHERE c.regional
        UNION
        SELECT c.country, '', FALSE FROM countries c WHERE c.regional
    ),
    borders AS MATERIALIZED (
        SELECT k.country, COALESCE(array_agg(k.prefix) FILTER (WHERE NOT k.whole), '{}') AS prefixes,
               COALESCE(array_agg(k.prefix) FILTER (WHERE k.whole), '{}') AS exact
        FROM cuts k GROUP BY k.country
    ),
    postcodes AS (
        SELECT DISTINCT k.country, CASE
                   WHEN NOT k.whole
                       THEN tax_sample_postcode(k.prefix, b.prefixes, b.exact, tax_postcode_digits(k.country))
                   WHEN tax_postcode_digits(k.country) IS NULL
                        OR k.prefix ~ '^[0-9]+$' AND length(k.prefix) = tax_postcode_digits(k.country)
                       THEN k.prefix END AS postcode
        FROM cuts k JOIN borders b USING (country)
    ),
    areas AS MATERIALIZED (
        SELECT c.country, CASE WHEN c.regional THEN FALSE END AS local, '' AS region, '' AS postcode,
               FALSE AS apart
        FROM countries c
        UNION ALL
        SELECT p.country, TRUE, g.region, p.postcode, COALESCE((
                   SELECT z.apart FROM tax_postal_zones() z
                   WHERE z.country = p.country
                     AND CASE WHEN z.whole THEN z.prefix = p.postcode
                              ELSE starts_with(p.postcode, z.prefix) END
                   ORDER BY length(z.prefix) DESC LIMIT 1), FALSE)
        FROM postcodes p
        JOIN (SELECT r.country, r.region FROM rules r
              UNION SELECT c.country, '' FROM countries c) g USING (country)
        WHERE p.postcode IS NOT NULL
    ),
    ranked AS (
        SELECT a.country, a.local, a.region, a.postcode, a.apart, r.product_class, r.customer_class,
               r.rate, r.usable, r.valid_period,
               range_agg(r.valid_period) OVER (
                   PARTITION BY a.country, a.local, a.region, a.postcode, r.product_class, r.customer_class
                   ORDER BY r.priority DESC,
                            CASE WHEN r.pattern = '' THEN 0
                                 WHEN r.pattern LIKE '%*' THEN length(r.pattern)
                                 ELSE 1000000 + length(r.pattern) END DESC,
                            (r.region <> '') DESC, r.id
                   ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING) AS masked
        FROM areas a
        JOIN rules r ON r.country = a.country AND (r.region = '' OR r.region = a.region)
             AND CASE WHEN r.pattern = '' THEN TRUE
                      WHEN r.pattern LIKE '%*'
                          THEN a.postcode <> '' AND starts_with(a.postcode, rtrim(r.pattern, '*'))
                      ELSE r.pattern = a.postcode END
    )
    SELECT w.product_class, w.customer_class, w.country, w.local, w.region || '/' || w.postcode,
           w.apart, w.rate, range_agg(w.during)
    FROM (SELECT k.*, tstzmultirange(k.valid_period) - COALESCE(k.masked, '{}'::tstzmultirange) AS during
          FROM ranked k) w
    WHERE w.usable AND NOT isempty(w.during)
    GROUP BY w.product_class, w.customer_class, w.country, w.local, w.region, w.postcode, w.apart, w.rate
$$;

-- Winning rates as the price history records them, those already over left out.
CREATE FUNCTION cart_offer_tax_fact() RETURNS JSONB
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT COALESCE(jsonb_agg(jsonb_build_object(
               'product', t.product_class, 'customer', ctc.code, 'country', t.country,
               'local', t.local, 'area', t.area, 'apart', t.apart, 'rate', t.rate::text,
               'during', (SELECT jsonb_agg(jsonb_build_array(cart_offer_us(lower(d)), cart_offer_us(upper(d)))
                                           ORDER BY lower(d))
                          FROM unnest(t.during) d
                          WHERE upper_inf(d) OR upper(d) > now.at))
               ORDER BY t.country, t.local, t.area, t.product_class, ctc.code, t.rate), '[]')
    FROM (SELECT cart_offer_clock() AS at) now
    CROSS JOIN tax_effective_rates(NULL) t
    JOIN tax_classes ctc ON ctc.id = t.customer_class
    WHERE upper_inf(t.during) OR upper(t.during) > now.at
$$;

-- Only plain commercial settings are copied. Any other value is recorded as present, never read.
CREATE FUNCTION cart_offer_entity_fact(p_channel UUID, p_kind TEXT, p_key TEXT) RETURNS JSONB
LANGUAGE plpgsql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    result JSONB;
BEGIN
    IF p_kind = 'rule' THEN
        RETURN cart_offer_rule_fact(p_key::uuid);
    ELSIF p_kind = 'context' THEN
        SELECT jsonb_build_object(
            'active', ch.is_active, 'currency', btrim(ch.base_currency),
            'minor_units', cur.minor_units, 'tax_included', ch.default_tax_included,
            'country', btrim(ch.default_country), 'legal_entity', le.id,
            'timezone', le.timezone, 'vat_exempt', le.is_vat_exempt,
            -- Tax class of a delivery, as the cart resolves it.
            'shipping_class', (SELECT t.id FROM tax_classes t WHERE t.code = 'product_standard'),
            'stores', (SELECT COALESCE(jsonb_agg(s.id ORDER BY s.id), '[]') FROM stores s
                       WHERE s.channel_id = ch.id AND s.is_active),
            'groups', (SELECT COALESCE(jsonb_agg(jsonb_build_object(
                           'id', g.id, 'access', g.price_access, 'tax_class', t.code)
                           ORDER BY g.id), '[]')
                       FROM customer_groups g JOIN tax_classes t ON t.id = g.tax_class_id),
            'countries', (SELECT COALESCE(jsonb_agg(jsonb_build_object(
                              'code', c.code, 'eu_vat', c.is_eu_vat_territory,
                              'eu_member', c.eu_member) ORDER BY c.code), '[]')
                          FROM countries c WHERE c.is_active))
        INTO result
        FROM channels ch
        JOIN currencies cur ON cur.code = ch.base_currency
        JOIN legal_entities le ON le.id = ch.legal_entity_id
        WHERE ch.id = p_channel;
    ELSIF p_kind = 'tax' THEN
        result := cart_offer_tax_fact();
    ELSIF p_kind = 'config' THEN
        SELECT jsonb_agg(jsonb_build_object(
                   'scope', cv.scope_type, 'scope_id', cv.scope_id, 'path', cv.path,
                   'value', CASE WHEN NOT cv.is_secret AND cv.path ~
                       '(enabled|price|amount|countr|weight|rows|bands|threshold|tax\.|days|seconds|method)'
                       THEN cv.value_json END,
                   'set', cv.is_secret OR (cv.value_json IS NOT NULL
                          AND cv.value_json NOT IN ('null'::jsonb, '""'::jsonb)))
                   ORDER BY cv.scope_type, cv.scope_id, cv.path)
        INTO result
        FROM config_values cv
        WHERE cv.module_id = p_key AND cart_offer_captures_config(cv.module_id, cv.path)
          AND (cv.scope_type = 'global'
               OR (cv.scope_type = 'channel' AND cv.scope_id = p_channel)
               OR (cv.scope_type = 'store'
                   AND cv.scope_id IN (SELECT id FROM stores WHERE channel_id = p_channel)));
        -- The startup defaults the module falls back to: other values are another version.
        SELECT CASE WHEN d.startup IS NULL THEN result
                    ELSE COALESCE(result, '[]'::jsonb) || jsonb_build_array(jsonb_build_object(
                             'scope', 'runtime', 'scope_id', NULL, 'path', 'defaults',
                             'value', d.startup, 'set', TRUE)) END
          INTO result
        FROM (SELECT 1) one
        LEFT JOIN cart_offer_runtime_defaults d ON d.module_id = p_key;
    END IF;
    RETURN result;
END;
$$;

-- Price of one unit in a cart from a catalogue amount: the arithmetic of `effective_unit_price`.
-- `p_origin` is the rate included in the catalogue price, `p_applied` the rate the cart charges, zero
-- for an export. The conversion is one exact fraction, so an amount that falls half-way between two
-- cents is rounded up as in the cart.
CREATE FUNCTION cart_offer_unit_amount(p_amount NUMERIC, p_included BOOLEAN, p_channel_included BOOLEAN,
                                       p_origin NUMERIC, p_applied NUMERIC, p_units SMALLINT)
RETURNS NUMERIC
LANGUAGE sql IMMUTABLE PARALLEL SAFE
AS $$
    SELECT CASE
        WHEN NOT p_channel_included THEN
            round(catalog_amount_on_tax_basis(p_amount, p_included, FALSE, p_origin), p_units)
        WHEN p_applied = p_origin THEN round(ttc.amount, p_units)
        ELSE round(ttc.amount * (100 + p_applied) / (100 + p_origin), p_units)
    END
    FROM (SELECT CASE WHEN p_included THEN p_amount
                      ELSE round(p_amount * (100 + p_origin) / 100, p_units) END AS amount) ttc
$$;

-- Class of an offer for an audience (decisions 2 to 4). A minimum subtotal makes it conditional only
-- when one unit of every eligible product stays strictly below it as long as the offer can be used,
-- for every customer group and every destination it reaches.
CREATE FUNCTION cart_offer_classify(p_rule sales_rules, p_groups UUID[]) RETURNS TEXT
LANGUAGE plpgsql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    units   SMALLINT;
    minimum NUMERIC;
    clock   TIMESTAMPTZ;
    useful  TSTZRANGE;
    running JSONB;
BEGIN
    IF p_rule.action_type = 'fixed_cart' THEN RETURN 'basket'; END IF;
    IF p_rule.action_type = 'free_shipping' THEN RETURN 'shipping'; END IF;
    IF p_rule.announcement = 'personal' THEN RETURN 'personal'; END IF;
    IF COALESCE((p_rule.conditions ->> 'min_qty')::numeric, 0) > 1 THEN RETURN 'conditional'; END IF;
    SELECT cur.minor_units INTO units
    FROM channels ch JOIN currencies cur ON cur.code = ch.base_currency
    WHERE ch.id = p_rule.channel_id;
    minimum := round(COALESCE((p_rule.conditions ->> 'min_subtotal')::numeric, 0), units);
    IF minimum <= power(10::numeric, -units) THEN RETURN 'announced'; END IF;

    -- Nobody could use the offer before it is published: only the instants from now on count,
    -- whatever start it declares (review P14I-067). An offer already over keeps its own period. A
    -- campaign announced and in force (`cart_offer_running`), saved again with the same terms, groups
    -- and conditions, keeps the class its launches rely on: the instants that made it announced may be
    -- behind. Once it ended or used its last code its launches are over, and starting it again is
    -- judged like a new campaign (reviews P14I-077, P14I-088).
    clock := cart_offer_clock();
    useful := p_rule.valid_period * tstzrange(clock, NULL);
    running := cart_offer_running(p_rule.channel_id, p_rule.id);
    IF isempty(useful) THEN
        useful := p_rule.valid_period;
    ELSIF p_rule.is_active AND lower(p_rule.valid_period) <= clock
        AND running ->> 'class' = 'announced'
        AND (running ->> 'generation')::bigint = p_rule.offer_generation
        AND running -> 'conditions' = p_rule.conditions
        AND running -> 'groups' = (SELECT COALESCE(jsonb_agg(g ORDER BY g), '[]')
                                   FROM (SELECT DISTINCT unnest(p_groups)) reached (g))
    THEN
        RETURN 'announced';
    END IF;

    -- One unit reaches the minimum at an instant of the campaign when, under a tax treatment the
    -- cart applies at that instant to a group and a destination of the offer, it has a base price
    -- there and neither a base price nor a catalogue promotion below the minimum: the effective unit
    -- price of the cart, rounded like it. A rate counts only where and while it wins
    -- (`tax_effective_rates`, reviews P14I-040, P14I-078, P14I-079), and no price exists where the
    -- product or its delivery has none (reviews P14I-046, P14I-080). Only a unit the offer can reduce
    -- counts (review P14I-054): a product is judged only under the settings of the active stores that
    -- sell it (review P14I-089), and with
    -- `exclude_on_sale` so are the periods when a promotion beats every base price, the test the cart
    -- makes. Stock is not read: a restock is no change of the offer.
    IF EXISTS (
        WITH channel AS MATERIALIZED (
            SELECT ch.id, ch.default_country AS origin, ch.default_tax_included AS included,
                   ch.base_currency AS currency, le.is_vat_exempt AS exempt,
                   c.is_eu_vat_territory AS origin_in_eu,
                   (SELECT t.id FROM tax_classes t WHERE t.code = 'product_standard') AS shipping_class
            FROM channels ch
            JOIN legal_entities le ON le.id = ch.legal_entity_id
            JOIN countries c ON c.code = ch.default_country
            WHERE ch.id = p_rule.channel_id
        ),
        -- Tax settings of the stores, resolved like the cart: store, then channel, then global. Stores
        -- with the same settings are judged together; each keeps the products it sells.
        settings AS MATERIALIZED (
            SELECT COALESCE(policy.value = '"fixed_net"'::jsonb, FALSE) AS fixed_net,
                   COALESCE(oss.value = 'true'::jsonb, FALSE) AS opted_in,
                   array_agg(store.id::text) AS stores
            FROM (SELECT s.id FROM stores s WHERE s.channel_id = p_rule.channel_id AND s.is_active
                  UNION ALL
                  SELECT NULL WHERE NOT EXISTS (
                      SELECT 1 FROM stores s
                      WHERE s.channel_id = p_rule.channel_id AND s.is_active)) store
            LEFT JOIN LATERAL (
                SELECT cv.value_json AS value FROM config_values cv
                WHERE cv.module_id = 'core' AND cv.path = 'tax.eu_cross_border_pricing_policy'
                  AND cv.value_json IS NOT NULL
                  AND (cv.scope_type = 'global'
                       OR (cv.scope_type = 'channel' AND cv.scope_id = p_rule.channel_id)
                       OR (cv.scope_type = 'store' AND cv.scope_id = store.id))
                ORDER BY array_position(ARRAY['store', 'channel', 'global'], cv.scope_type::text)
                LIMIT 1) policy ON TRUE
            LEFT JOIN LATERAL (
                SELECT cv.value_json AS value FROM config_values cv
                WHERE cv.module_id = 'core' AND cv.path = 'tax.oss_opted_in'
                  AND cv.value_json IS NOT NULL
                  AND (cv.scope_type = 'global'
                       OR (cv.scope_type = 'channel' AND cv.scope_id = p_rule.channel_id)
                       OR (cv.scope_type = 'store' AND cv.scope_id = store.id))
                ORDER BY array_position(ARRAY['store', 'channel', 'global'], cv.scope_type::text)
                LIMIT 1) oss ON TRUE
            GROUP BY 1, 2
        ),
        -- Where the offer can be delivered, as `resolve_vat_territory` reads an address: the country
        -- whose rates apply, NULL outside the VAT territory of the EU. `own` when the region and the
        -- postcode of the address select a rate; `always` when that country applies whatever the
        -- yearly threshold of distance sales.
        reached AS (
            SELECT btrim(c.code) AS code, c.is_eu_vat_territory AS in_eu
            FROM countries c
            WHERE CASE WHEN COALESCE(jsonb_array_length(p_rule.conditions -> 'destination_countries'), 0) = 0
                       THEN c.is_active
                       ELSE EXISTS (SELECT 1 FROM jsonb_array_elements_text(
                                        p_rule.conditions -> 'destination_countries') wanted (code)
                                    WHERE upper(btrim(wanted.code)) = btrim(c.code)) END
        ),
        territories AS MATERIALIZED (
            SELECT DISTINCT z.country, z.own, z.apart, z.always
            FROM reached r CROSS JOIN channel ch
            CROSS JOIN LATERAL (
                SELECT 'FR' AS country, FALSE AS own, FALSE AS apart, TRUE AS always WHERE r.code = 'MC'
                UNION ALL
                SELECT 'XI', r.code = 'XI', FALSE, btrim(ch.origin) = 'XI' WHERE r.code IN ('XI', 'GB')
                UNION ALL
                SELECT CASE WHEN r.in_eu THEN r.code END, r.in_eu OR btrim(ch.origin) = r.code, FALSE,
                       btrim(ch.origin) = r.code
                WHERE r.code NOT IN ('MC', 'XI')
                UNION ALL
                -- Overseas departments, Canary Islands, Livigno and the like, told by a postcode.
                SELECT NULL, btrim(ch.origin) = r.code, TRUE, FALSE
                WHERE r.code IN (SELECT x.country FROM tax_postal_zones() x WHERE x.country <> 'GB')) z
        ),
        -- Countries whose rate the cart may charge there. Without the OSS option the yearly threshold,
        -- counted in euros, decides between origin and destination: either may apply. An origin
        -- outside the EU charges its own rate abroad.
        charged AS (
            SELECT DISTINCT t.own, t.apart, s.fixed_net, s.opted_in, a.country, a.home
            FROM territories t CROSS JOIN settings s CROSS JOIN channel ch
            CROSS JOIN LATERAL (
                SELECT btrim(ch.origin) AS country, FALSE AS home
                WHERE t.country IS NULL AND NOT ch.origin_in_eu
                UNION ALL
                SELECT t.country, FALSE
                WHERE t.country IS NOT NULL AND (t.always OR s.opted_in OR btrim(ch.currency) = 'EUR')
                UNION ALL
                SELECT btrim(ch.origin), TRUE
                WHERE t.country IS NOT NULL AND NOT (t.always OR s.opted_in) AND btrim(ch.currency) = 'EUR') a
        ),
        rates AS MATERIALIZED (
            SELECT r.* FROM channel ch
            CROSS JOIN LATERAL tax_effective_rates(ARRAY(
                SELECT c.country FROM charged c UNION SELECT btrim(ch.origin))) r
            WHERE NOT ch.exempt
              AND r.customer_class IN (SELECT g.tax_class_id FROM customer_groups g
                                       WHERE g.id = ANY(p_groups))
        ),
        -- Rate charged on a price that includes the origin rate: the destination rate when the price
        -- before tax is kept, the origin rate when the price including tax is, zero for an export. A
        -- delivered product also needs the rates of its delivery (`delivery` tells which it is).
        origins AS MATERIALIZED (
            SELECT o.product_class, o.customer_class, o.rate, kind.delivery,
                   CASE WHEN kind.delivery THEN o.during * ship.during ELSE o.during END AS during
            FROM channel ch
            JOIN rates o ON o.country = btrim(ch.origin) AND o.local IS NOT TRUE
            CROSS JOIN (VALUES (TRUE), (FALSE)) AS kind (delivery)
            CROSS JOIN LATERAL (
                SELECT range_agg(s.during) AS during FROM rates s
                WHERE s.product_class = ch.shipping_class AND s.customer_class = o.customer_class
                  AND s.country = o.country AND s.local IS NOT TRUE) ship
        ),
        destinations AS MATERIALIZED (
            SELECT DISTINCT c.fixed_net, c.opted_in, d.product_class, d.customer_class, d.rate, kind.delivery,
                   CASE WHEN kind.delivery THEN d.during * ship.during ELSE d.during END AS during
            FROM channel ch CROSS JOIN charged c
            JOIN rates d ON d.country = c.country
                 AND CASE WHEN c.own AND NOT c.home THEN d.local IS NOT FALSE AND d.apart = c.apart
                          ELSE d.local IS NOT TRUE END
            CROSS JOIN (VALUES (TRUE), (FALSE)) AS kind (delivery)
            CROSS JOIN LATERAL (
                SELECT range_agg(s.during) AS during FROM rates s
                WHERE s.product_class = ch.shipping_class AND s.customer_class = d.customer_class
                  AND s.country = d.country AND s.local IS NOT DISTINCT FROM d.local
                  AND s.area = d.area) ship
        ),
        candidates AS (
            SELECT s.stores, o.product_class, o.delivery, o.rate AS origin, 0::numeric AS applied, o.during
            FROM origins o CROSS JOIN channel ch CROSS JOIN settings s
            WHERE ch.origin_in_eu AND EXISTS (SELECT 1 FROM territories t WHERE t.country IS NULL)
            UNION ALL
            SELECT s.stores, o.product_class, o.delivery, o.rate,
                   CASE WHEN d.fixed_net THEN d.rate ELSE o.rate END, o.during * d.during
            FROM origins o
            JOIN destinations d USING (product_class, customer_class, delivery)
            JOIN settings s USING (fixed_net, opted_in)
        ),
        -- A higher rate over the same periods reaches every minimum a lower one does.
        treatments AS MATERIALIZED (
            SELECT DISTINCT c.stores, c.product_class, c.delivery, c.origin, c.applied, c.during
            FROM candidates c
            WHERE NOT isempty(c.during) AND NOT EXISTS (
                SELECT 1 FROM candidates higher
                WHERE higher.stores = c.stores AND higher.product_class = c.product_class AND higher.delivery = c.delivery
                  AND higher.origin = c.origin
                  AND higher.applied > c.applied AND higher.during @> c.during)
            UNION ALL
            -- A channel exempt from VAT takes its catalogue prices at face value.
            SELECT s.stores, NULL, NULL, 0, 0, tstzmultirange(tstzrange(NULL, NULL))
            FROM channel CROSS JOIN settings s WHERE exempt
        )
        SELECT 1
        FROM channel ch
        JOIN product_channels pc ON pc.channel_id = ch.id
        JOIN products p ON p.id = pc.product_id
        JOIN LATERAL cart_offer_product_facts(pc.channel_id, ARRAY[pc.product_id]) f ON TRUE
        JOIN treatments t ON t.product_class IS NULL
             OR (t.product_class = p.tax_class_id
                 AND t.delivery = (p.product_type NOT IN ('virtual', 'downloadable', 'configurable')))
        CROSS JOIN LATERAL (
            SELECT range_agg(pp.valid_period) AS priced,
                   range_agg(pp.valid_period) FILTER (WHERE cart_offer_unit_amount(
                       pp.price, pp.tax_included, ch.included, t.origin, t.applied, units) < minimum)
                   AS low
            FROM product_prices pp
            WHERE pp.product_id = p.id AND pp.channel_id = pc.channel_id
              AND pp.customer_group_id IS NULL AND pp.min_qty <= 1
              AND pp.currency_code = ch.currency) b
        CROSS JOIN LATERAL (
            SELECT range_agg(pr.valid_period) FILTER (WHERE cart_offer_unit_amount(
                       pr.promotional_price, pr.tax_included, ch.included, t.origin, t.applied, units)
                       < minimum) AS low,
                   range_agg(tstzmultirange(pr.valid_period) - COALESCE((
                       SELECT range_agg(pp.valid_period)
                       FROM product_prices pp
                       WHERE pp.product_id = p.id AND pp.channel_id = pc.channel_id
                         AND pp.customer_group_id IS NULL AND pp.min_qty <= 1
                         AND pp.currency_code = ch.currency
                         AND catalog_amount_on_tax_basis(pp.price, pp.tax_included, ch.included, t.origin)
                             <= catalog_amount_on_tax_basis(pr.promotional_price, pr.tax_included,
                                                            ch.included, t.origin)),
                       '{}'::tstzmultirange))
                   FILTER (WHERE COALESCE((p_rule.conditions ->> 'exclude_on_sale')::boolean, FALSE))
                   AS left_out
            FROM product_promotions pr
            WHERE pr.product_id = p.id AND pr.channel_id = pc.channel_id
              AND pr.customer_group_id IS NULL AND pr.currency_code = ch.currency) q
        WHERE (f.payload -> 'stores' = 'null'::jsonb OR f.payload -> 'stores' ?| t.stores)
          AND cart_offer_rule_covers(p_rule.conditions, f.payload)
          AND NOT isempty((b.priced * t.during * tstzmultirange(useful))
                          - COALESCE(b.low, '{}'::tstzmultirange)
                          - COALESCE(q.low, '{}'::tstzmultirange)
                          - COALESCE(q.left_out, '{}'::tstzmultirange))
    ) THEN
        RETURN 'announced';
    END IF;
    RETURN 'conditional';
END;
$$;

-- Class of a saved offer, for the customer groups recorded for it.
CREATE FUNCTION cart_offer_classify(p_rule sales_rules) RETURNS TEXT
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT cart_offer_classify(p_rule, ARRAY(SELECT g.customer_group_id
                                             FROM sales_rule_customer_groups g
                                             WHERE g.rule_id = p_rule.id));
$$;

-- SKUs a rule version reaches, or NULL when it can reach any of them.
CREATE FUNCTION cart_offer_rule_scope(p_channel UUID, p_rule JSONB) RETURNS UUID[]
LANGUAGE plpgsql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    cond JSONB := p_rule -> 'conditions';
BEGIN
    IF p_rule IS NULL THEN RETURN '{}'; END IF;
    IF COALESCE(jsonb_array_length(cond -> 'include_skus'), 0)
       + COALESCE(jsonb_array_length(cond -> 'include_category_ids'), 0) = 0 THEN
        RETURN NULL;
    END IF;
    RETURN (SELECT COALESCE(array_agg(entity_key::uuid), '{}') FROM cart_offer_facts
            WHERE channel_id = p_channel AND kind = 'product' AND to_revision IS NULL
              AND cart_offer_rule_covers(cond, payload));
END;
$$;

-- Runs once per transaction and guarded channel, just before commit: compares the captured entities
-- with their last recorded version and appends one change set when something really changed.
CREATE FUNCTION cart_offer_finalize() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    me       CONSTANT XID8 := NEW.writer;
    target   CONSTANT UUID := NEW.channel_id;
    nil      CONSTANT UUID := '00000000-0000-0000-0000-000000000000';
    touched  UUID[];
    ch       cart_offer_channels;
    stamp    TIMESTAMPTZ;
    waited   INTEGER := 0;
    scope    UUID[];
    wildcard BOOLEAN;
    reaches  UUID[];
    rec      RECORD;
    fiscal   BOOLEAN;
    lifts    BOOLEAN;
BEGIN
    IF EXISTS (SELECT 1 FROM cart_offer_dirty WHERE writer = me AND channel_id = target) THEN
        IF EXISTS (SELECT 1 FROM cart_offer_dirty
                   WHERE writer = me AND channel_id = target AND kind = 'product' AND entity_key = '*') THEN
            INSERT INTO cart_offer_dirty (writer, channel_id, kind, entity_key)
            SELECT me, target, 'product', k FROM (
                SELECT product_id::text AS k FROM product_channels WHERE channel_id = target
                UNION
                SELECT entity_key FROM cart_offer_facts
                WHERE channel_id = target AND kind = 'product' AND to_revision IS NULL) s
            ON CONFLICT DO NOTHING;
            DELETE FROM cart_offer_dirty
            WHERE writer = me AND channel_id = target AND kind = 'product' AND entity_key = '*';
        END IF;
        SELECT COALESCE(array_agg(entity_key::uuid), '{}') INTO touched FROM cart_offer_dirty
        WHERE writer = me AND channel_id = target AND kind = 'product';

        UPDATE cart_offer_dirty d SET payload = f.payload
        FROM cart_offer_product_facts(target, touched) f
        WHERE d.writer = me AND d.channel_id = target AND d.kind = 'product'
          AND d.entity_key = f.product_id::text;

        -- A price, promotion, scope, tax rate or tax setting change that lets one unit reach the
        -- threshold of a conditional offer would silently turn it into an announced reduction:
        -- suspend it for review instead. Tax inputs reach every product of the channel.
        fiscal := EXISTS (SELECT 1 FROM cart_offer_dirty
                          WHERE writer = me AND channel_id = target
                            AND kind IN ('tax', 'context', 'config'));
        IF (cardinality(touched) > 0 OR fiscal) AND EXISTS (
            SELECT 1 FROM sales_rules WHERE channel_id = target AND is_active
              AND offer_class = 'conditional' AND conditions ? 'min_subtotal') THEN
            FOR rec IN
                SELECT r.id FROM sales_rules r
                WHERE r.channel_id = target AND r.is_active AND r.offer_class = 'conditional'
                  AND r.conditions ? 'min_subtotal'
                  AND (upper_inf(r.valid_period) OR upper(r.valid_period) > cart_offer_clock())
                  AND (fiscal OR EXISTS (
                          SELECT 1 FROM cart_offer_dirty d
                          WHERE d.writer = me AND d.channel_id = target AND d.kind = 'product'
                            AND d.payload IS NOT NULL
                            AND cart_offer_rule_covers(r.conditions, d.payload)))
                  AND cart_offer_classify(r) = 'announced'
                ORDER BY r.id
            LOOP
                UPDATE sales_rules
                   SET is_active = FALSE, review_reason = 'ambiguous_threshold',
                       review_previous_active = TRUE, updated_at = transaction_timestamp()
                 WHERE id = rec.id;
            END LOOP;
        END IF;

        -- An announced campaign that has not started takes the class it will launch with (review
        -- P14I-093): until its start, only these changes can move it. A product counts by its old
        -- state too, since losing the last one that reaches the threshold makes the offer
        -- conditional. A progressive reduction has no steps to follow then: it waits for a review.
        IF (cardinality(touched) > 0 OR fiscal) AND EXISTS (
            SELECT 1 FROM sales_rules WHERE channel_id = target AND is_active
              AND offer_class = 'announced' AND conditions ? 'min_subtotal'
              AND lower(valid_period) > cart_offer_clock()) THEN
            FOR rec IN
                SELECT r.id, EXISTS (
                           SELECT 1 FROM cart_offer_steps s
                           WHERE s.campaign_id = r.id AND s.generation = r.offer_generation) AS stepped
                FROM sales_rules r
                WHERE r.channel_id = target AND r.is_active AND r.offer_class = 'announced'
                  AND r.conditions ? 'min_subtotal' AND lower(r.valid_period) > cart_offer_clock()
                  AND (fiscal OR EXISTS (
                          SELECT 1 FROM cart_offer_dirty d
                          LEFT JOIN cart_offer_facts f ON f.channel_id = target AND f.kind = 'product'
                               AND f.entity_key = d.entity_key AND f.to_revision IS NULL
                          WHERE d.writer = me AND d.channel_id = target AND d.kind = 'product'
                            AND (cart_offer_rule_covers(r.conditions, d.payload)
                                 OR cart_offer_rule_covers(r.conditions, f.payload))))
                  AND cart_offer_classify(r) <> 'announced'
                ORDER BY r.id
            LOOP
                IF rec.stepped THEN
                    UPDATE sales_rules
                       SET is_active = FALSE, review_reason = 'ambiguous_threshold',
                           review_previous_active = TRUE, updated_at = transaction_timestamp()
                     WHERE id = rec.id;
                ELSE
                    UPDATE sales_rules SET updated_at = updated_at WHERE id = rec.id;
                END IF;
            END LOOP;
        END IF;

        -- New codes start a campaign that had none left again: it is judged like a new one, whatever
        -- wrote them (review P14I-088).
        FOR rec IN
            SELECT r.id FROM cart_offer_dirty d
            JOIN sales_rules r ON r.id::text = d.entity_key
            JOIN cart_offer_facts f ON f.channel_id = target AND f.kind = 'rule'
                 AND f.entity_key = d.entity_key AND f.to_revision IS NULL
            WHERE d.writer = me AND d.channel_id = target AND d.kind = 'rule'
              AND r.is_active AND r.offer_class = 'announced'
              AND r.valid_period @> cart_offer_clock()
              AND f.payload ->> 'availability' IN ('none', 'exhausted')
              AND cart_offer_rule_availability(r.id, r.coupon_mode) IN ('available', 'reserved')
              AND cart_offer_classify(r) <> 'announced'
            ORDER BY r.id
        LOOP
            UPDATE sales_rules SET updated_at = updated_at WHERE id = rec.id;
        END LOOP;
        -- What is still announced then starts now, with the history any start needs (P14I-094).
        IF EXISTS (
            SELECT 1 FROM cart_offer_dirty d
            JOIN sales_rules r ON r.id::text = d.entity_key
            JOIN cart_offer_facts f ON f.channel_id = target AND f.kind = 'rule'
                 AND f.entity_key = d.entity_key AND f.to_revision IS NULL
            WHERE d.writer = me AND d.channel_id = target AND d.kind = 'rule'
              AND r.is_active AND r.offer_class = 'announced'
              AND r.valid_period @> cart_offer_clock()
              AND f.payload ->> 'availability' IN ('none', 'exhausted')
              AND cart_offer_rule_availability(r.id, r.coupon_mode) IN ('available', 'reserved')
              AND NOT cart_offer_start_covered(target, lower(r.valid_period))) THEN
            RAISE EXCEPTION 'chk_sales_rules_announced_coverage: the price history does not cover the 30 days before the start'
                USING ERRCODE = 'check_violation', CONSTRAINT = 'chk_sales_rules_announced_coverage',
                      TABLE = 'sales_rules';
        END IF;

        -- A product leaving the reach of a 100 % rule with shipping, at any of its steps, can
        -- leave nothing to pay in any basket: suspend that rule for review too.
        IF cardinality(touched) > 0 THEN
            FOR rec IN
                SELECT r.id FROM sales_rules r
                WHERE r.channel_id = target AND r.is_active AND r.applies_to_shipping
                  AND r.action_type = 'percent' AND cart_offer_universal_free(r)
                ORDER BY r.id
            LOOP
                UPDATE sales_rules
                   SET is_active = FALSE, review_reason = 'universal_free',
                       review_previous_active = TRUE, updated_at = transaction_timestamp()
                 WHERE id = rec.id;
            END LOOP;
        END IF;

        UPDATE cart_offer_dirty SET payload = cart_offer_entity_fact(target, kind, entity_key)
        WHERE writer = me AND channel_id = target AND kind NOT IN ('product', 'epoch');

        -- The marker of a new epoch is kept even when nothing else changed.
        DELETE FROM cart_offer_dirty d
        WHERE d.writer = me AND d.channel_id = target AND d.kind <> 'epoch'
          AND d.payload IS NOT DISTINCT FROM (
              SELECT f.payload FROM cart_offer_facts f
              WHERE f.channel_id = target AND f.kind = d.kind AND f.entity_key = d.entity_key
                AND f.to_revision IS NULL);

        IF EXISTS (SELECT 1 FROM cart_offer_dirty WHERE writer = me AND channel_id = target) THEN
            SELECT * INTO ch FROM cart_offer_channels WHERE channel_id = target FOR UPDATE;
            stamp := cart_offer_clock();
            IF stamp < ch.last_effective_at - interval '1 second' THEN
                RAISE EXCEPTION 'cart_offer_clock_regression: the database clock moved backwards'
                    USING ERRCODE = 'object_not_in_prerequisite_state',
                          CONSTRAINT = 'cart_offer_clock_regression';
            END IF;
            WHILE stamp <= ch.last_effective_at LOOP
                waited := waited + 1;
                IF waited > 2000 THEN
                    RAISE EXCEPTION 'cart_offer_clock_regression: the database clock does not advance'
                        USING ERRCODE = 'object_not_in_prerequisite_state',
                              CONSTRAINT = 'cart_offer_clock_regression';
                END IF;
                PERFORM pg_sleep(0.0005);
                stamp := cart_offer_clock();
            END LOOP;

            INSERT INTO cart_offer_changes (channel_id, revision, writer, effective_at,
                                            engine_version, touches_partition, deltas)
            SELECT target, ch.head_revision + 1, me, stamp, ch.engine_version,
                   bool_or(d.kind IN ('context', 'tax', 'config')
                           OR (d.kind = 'rule' AND
                               (d.payload -> 'conditions' -> 'destination_countries')
                               IS DISTINCT FROM (f.payload -> 'conditions' -> 'destination_countries'))),
                   jsonb_agg(jsonb_build_object('kind', d.kind, 'key', d.entity_key,
                       'before', f.from_revision, 'after', d.payload IS NOT NULL)
                       ORDER BY d.kind, d.entity_key)
            FROM cart_offer_dirty d
            LEFT JOIN cart_offer_facts f ON f.channel_id = target AND f.kind = d.kind
                 AND f.entity_key = d.entity_key AND f.to_revision IS NULL
            WHERE d.writer = me AND d.channel_id = target;

            wildcard := EXISTS (SELECT 1 FROM cart_offer_dirty
                                WHERE writer = me AND channel_id = target
                                  AND kind IN ('context', 'tax', 'config', 'epoch'));
            SELECT COALESCE(array_agg(entity_key::uuid), '{}') INTO scope FROM cart_offer_dirty
            WHERE writer = me AND channel_id = target AND kind = 'product';

            FOR rec IN
                SELECT f.payload AS old_rule, d.payload AS new_rule
                FROM cart_offer_dirty d
                LEFT JOIN cart_offer_facts f ON f.channel_id = target AND f.kind = 'rule'
                     AND f.entity_key = d.entity_key AND f.to_revision IS NULL
                WHERE d.writer = me AND d.channel_id = target AND d.kind = 'rule' AND NOT wildcard
            LOOP
                reaches := cart_offer_rule_scope(target, rec.old_rule);
                wildcard := wildcard OR reaches IS NULL;
                scope := scope || COALESCE(reaches, '{}');
            END LOOP;

            UPDATE cart_offer_facts f SET to_revision = ch.head_revision + 1
            FROM cart_offer_dirty d
            WHERE d.writer = me AND d.channel_id = target AND d.kind <> 'epoch' AND f.channel_id = target
              AND f.kind = d.kind AND f.entity_key = d.entity_key AND f.to_revision IS NULL;
            INSERT INTO cart_offer_facts (channel_id, kind, entity_key, from_revision, payload)
            SELECT target, kind, entity_key, ch.head_revision + 1, payload FROM cart_offer_dirty
            WHERE writer = me AND channel_id = target AND kind <> 'epoch' AND payload IS NOT NULL;

            -- Scope of the new rule versions, read against the products just recorded.
            IF NOT wildcard THEN
                FOR rec IN SELECT payload FROM cart_offer_dirty
                           WHERE writer = me AND channel_id = target AND kind = 'rule' LOOP
                    reaches := cart_offer_rule_scope(target, rec.payload);
                    wildcard := wildcard OR reaches IS NULL;
                    scope := scope || COALESCE(reaches, '{}');
                END LOOP;
            END IF;
            INSERT INTO cart_offer_change_scopes (channel_id, product_id, revision)
            SELECT target, p, ch.head_revision + 1
            FROM (SELECT DISTINCT unnest(CASE WHEN wildcard THEN ARRAY[nil] ELSE scope END) AS p) s;

            UPDATE cart_offer_channels c
               SET head_revision = ch.head_revision + 1,
                   last_effective_at = stamp,
                   partition_dirty_revision = CASE WHEN chg.touches_partition
                       THEN ch.head_revision + 1 ELSE c.partition_dirty_revision END,
                   announced_since = COALESCE(c.announced_since, CASE WHEN EXISTS (
                       SELECT 1 FROM cart_offer_dirty WHERE writer = me AND channel_id = target
                         AND kind = 'rule' AND payload ->> 'class' = 'announced') THEN stamp END)
            FROM cart_offer_changes chg
            WHERE c.channel_id = target AND chg.channel_id = target
              AND chg.revision = ch.head_revision + 1;
            -- A restarted history is trusted from this change set on, dated under the guard.
            IF EXISTS (SELECT 1 FROM cart_offer_dirty
                       WHERE writer = me AND channel_id = target AND kind = 'epoch') THEN
                -- Only a restart by an operator lifts a block.
                lifts := ch.health <> 'blocked' OR EXISTS (
                    SELECT 1 FROM cart_offer_dirty
                    WHERE writer = me AND channel_id = target AND kind = 'epoch'
                      AND entity_key = 'restart');
                UPDATE cart_offer_channels
                   SET trusted_since = stamp,
                       health = CASE WHEN lifts THEN 'warming' ELSE health END,
                       health_reason = CASE WHEN lifts THEN NULL ELSE health_reason END
                 WHERE channel_id = target;
            END IF;
            -- Only wakes the projector sooner: the stream itself is what it reads.
            PERFORM pg_notify('gelyan_cart_offers', target::text);
        END IF;
        DELETE FROM cart_offer_dirty WHERE writer = me AND channel_id = target;
    END IF;
    DELETE FROM cart_offer_guards WHERE writer = me AND channel_id = target;
    RETURN NULL;
END;
$$;

CREATE CONSTRAINT TRIGGER finalize_change_set AFTER INSERT ON cart_offer_guards
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION cart_offer_finalize();

-- ----------------------------------------------------------------------------
-- Capture triggers
-- ----------------------------------------------------------------------------

CREATE FUNCTION cart_offer_all_channels() RETURNS UUID[]
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$ SELECT COALESCE(array_agg(channel_id), '{}') FROM cart_offer_channels $$;

CREATE FUNCTION cart_offer_capture() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    o JSONB := CASE WHEN TG_OP <> 'INSERT' THEN to_jsonb(OLD) END;
    n JSONB := CASE WHEN TG_OP <> 'DELETE' THEN to_jsonb(NEW) END;
    r JSONB;
    channels UUID[];
BEGIN
    CASE TG_TABLE_NAME
    WHEN 'products' THEN
        PERFORM cart_offer_touch_product((n ->> 'id')::uuid);
    WHEN 'product_channels', 'product_prices', 'product_promotions' THEN
        FOREACH r IN ARRAY array_remove(ARRAY[o, n], NULL) LOOP
            IF TG_TABLE_NAME = 'product_channels' THEN
                PERFORM cart_offer_touch(ARRAY[(r ->> 'channel_id')::uuid], 'product', r ->> 'product_id');
                PERFORM cart_offer_touch_product((r ->> 'product_id')::uuid);
            ELSIF r ->> 'customer_group_id' IS NULL
                  AND COALESCE((r ->> 'min_qty')::numeric, 1) <= 1 THEN
                PERFORM cart_offer_touch(ARRAY[(r ->> 'channel_id')::uuid], 'product', r ->> 'product_id');
            END IF;
        END LOOP;
    WHEN 'product_categories', 'product_translations', 'inventory_items' THEN
        FOREACH r IN ARRAY array_remove(ARRAY[o, n], NULL) LOOP
            PERFORM cart_offer_touch_product((r ->> 'product_id')::uuid);
        END LOOP;
    WHEN 'categories' THEN
        PERFORM cart_offer_touch(cart_offer_all_channels(), 'product', '*');
    WHEN 'tax_rules', 'tax_classes' THEN
        PERFORM cart_offer_touch(cart_offer_all_channels(), 'tax', '*');
        IF TG_TABLE_NAME = 'tax_classes' THEN
            PERFORM cart_offer_touch(cart_offer_all_channels(), 'context', '*');
        END IF;
    WHEN 'config_values' THEN
        FOREACH r IN ARRAY array_remove(ARRAY[o, n], NULL) LOOP
            CONTINUE WHEN NOT cart_offer_captures_config(r ->> 'module_id', r ->> 'path');
            channels := CASE r ->> 'scope_type'
                WHEN 'global' THEN cart_offer_all_channels()
                WHEN 'channel' THEN ARRAY(SELECT channel_id FROM cart_offer_channels
                                          WHERE channel_id = (r ->> 'scope_id')::uuid)
                ELSE ARRAY(SELECT channel_id FROM stores WHERE id = (r ->> 'scope_id')::uuid) END;
            PERFORM cart_offer_touch(channels, 'config', r ->> 'module_id');
        END LOOP;
    WHEN 'channels' THEN
        IF TG_OP = 'INSERT' THEN
            INSERT INTO cart_offer_channels (channel_id, last_effective_at, trusted_since)
            SELECT NEW.id, at, at FROM (SELECT cart_offer_clock() AS at) c;
            INSERT INTO cart_offer_guards (writer, channel_id) VALUES (pg_current_xact_id(), NEW.id);
            PERFORM cart_offer_touch(ARRAY[NEW.id], 'tax', '*');
            FOR r IN SELECT to_jsonb(module_id) FROM config_values
                     WHERE cart_offer_captures_config(module_id, path)
                     UNION SELECT to_jsonb(module_id) FROM cart_offer_runtime_defaults LOOP
                PERFORM cart_offer_touch(ARRAY[NEW.id], 'config', r #>> '{}');
            END LOOP;
        ELSIF o -> 'base_currency' IS DISTINCT FROM n -> 'base_currency' THEN
            PERFORM cart_offer_touch(ARRAY[NEW.id], 'product', '*');
        END IF;
        PERFORM cart_offer_touch(ARRAY[(n ->> 'id')::uuid], 'context', '*');
    WHEN 'stores' THEN
        FOREACH r IN ARRAY array_remove(ARRAY[o, n], NULL) LOOP
            PERFORM cart_offer_touch(ARRAY[(r ->> 'channel_id')::uuid], 'context', '*');
            IF TG_OP = 'UPDATE' AND o -> 'channel_id' IS DISTINCT FROM n -> 'channel_id' THEN
                PERFORM cart_offer_touch(ARRAY[(r ->> 'channel_id')::uuid], 'product', '*');
                -- Settings saved for the store leave one channel and join the other.
                PERFORM cart_offer_touch(ARRAY[(r ->> 'channel_id')::uuid], 'config', cv.module_id)
                FROM (SELECT DISTINCT module_id FROM config_values
                      WHERE scope_type = 'store' AND scope_id = (r ->> 'id')::uuid
                        AND cart_offer_captures_config(module_id, path)) cv;
            END IF;
        END LOOP;
    WHEN 'sales_rules' THEN
        r := COALESCE(n, o);
        PERFORM cart_offer_touch(ARRAY[(r ->> 'channel_id')::uuid], 'rule', r ->> 'id');
    WHEN 'sales_rule_customer_groups', 'sales_rule_usages', 'sales_rule_coupons' THEN
        FOREACH r IN ARRAY array_remove(ARRAY[o, n], NULL) LOOP
            -- A deleted parent rule is already captured by its own trigger.
            SELECT ARRAY(SELECT channel_id FROM sales_rules WHERE id = (r ->> 'rule_id')::uuid)
            INTO channels;
            PERFORM cart_offer_touch(channels, 'rule', r ->> 'rule_id');
        END LOOP;
    ELSE
        -- countries, currencies, legal_entities, customer_groups
        PERFORM cart_offer_touch(cart_offer_all_channels(), 'context', '*');
    END CASE;
    RETURN NULL;
END;
$$;

-- 100,000 codes are inserted or deleted in chunks: capture their rules once per statement.
CREATE FUNCTION cart_offer_capture_coupons() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    rec RECORD;
BEGIN
    FOR rec IN SELECT DISTINCT rule_id, channel_id FROM changed_coupons LOOP
        PERFORM cart_offer_touch(ARRAY[rec.channel_id], 'rule', rec.rule_id::text);
    END LOOP;
    RETURN NULL;
END;
$$;

CREATE TRIGGER offer_capture_ins AFTER INSERT ON sales_rule_coupons
    REFERENCING NEW TABLE AS changed_coupons
    FOR EACH STATEMENT EXECUTE FUNCTION cart_offer_capture_coupons();
CREATE TRIGGER offer_capture_del AFTER DELETE ON sales_rule_coupons
    REFERENCING OLD TABLE AS changed_coupons
    FOR EACH STATEMENT EXECUTE FUNCTION cart_offer_capture_coupons();
CREATE TRIGGER offer_capture_upd AFTER UPDATE ON sales_rule_coupons FOR EACH ROW
    WHEN (OLD.rule_id IS DISTINCT FROM NEW.rule_id
          OR OLD.code_normalized IS DISTINCT FROM NEW.code_normalized
          OR (OLD.usage_limit IS NULL OR OLD.times_used < OLD.usage_limit)
             IS DISTINCT FROM (NEW.usage_limit IS NULL OR NEW.times_used < NEW.usage_limit))
    EXECUTE FUNCTION cart_offer_capture();

CREATE TRIGGER offer_capture AFTER UPDATE ON products FOR EACH ROW
    WHEN ((OLD.sku, OLD.product_type, OLD.parent_id, OLD.tax_class_id, OLD.status, OLD.visibility,
           OLD.weight_grams, OLD.attributes, OLD.rapidly_perishable)
          IS DISTINCT FROM
          (NEW.sku, NEW.product_type, NEW.parent_id, NEW.tax_class_id, NEW.status, NEW.visibility,
           NEW.weight_grams, NEW.attributes, NEW.rapidly_perishable))
    EXECUTE FUNCTION cart_offer_capture();
CREATE TRIGGER offer_capture AFTER INSERT OR UPDATE OR DELETE ON product_channels
    FOR EACH ROW EXECUTE FUNCTION cart_offer_capture();
CREATE TRIGGER offer_capture AFTER INSERT OR DELETE ON product_translations
    FOR EACH ROW EXECUTE FUNCTION cart_offer_capture();
CREATE TRIGGER offer_capture AFTER INSERT OR DELETE OR UPDATE OF product_id, category_id ON product_categories
    FOR EACH ROW EXECUTE FUNCTION cart_offer_capture();
-- Compared as text: `pg_restore` creates triggers without `public` in the search path, where the
-- operators of `ltree` are not found (review P14I-075).
CREATE TRIGGER offer_capture AFTER UPDATE ON categories FOR EACH ROW
    WHEN (OLD.path::text IS DISTINCT FROM NEW.path::text) EXECUTE FUNCTION cart_offer_capture();
CREATE TRIGGER offer_capture AFTER INSERT OR UPDATE OR DELETE ON product_prices
    FOR EACH ROW EXECUTE FUNCTION cart_offer_capture();
CREATE TRIGGER offer_capture AFTER INSERT OR UPDATE OR DELETE ON product_promotions
    FOR EACH ROW EXECUTE FUNCTION cart_offer_capture();
CREATE TRIGGER offer_capture AFTER INSERT OR DELETE ON inventory_items
    FOR EACH ROW EXECUTE FUNCTION cart_offer_capture();
CREATE TRIGGER offer_capture_upd AFTER UPDATE ON inventory_items FOR EACH ROW
    WHEN (cart_offer_stock_state(OLD.manage_stock, OLD.allow_backorder, OLD.quantity, OLD.reserved_qty)
          IS DISTINCT FROM
          cart_offer_stock_state(NEW.manage_stock, NEW.allow_backorder, NEW.quantity, NEW.reserved_qty)
          OR OLD.product_id IS DISTINCT FROM NEW.product_id
          OR OLD.source_code IS DISTINCT FROM NEW.source_code)
    EXECUTE FUNCTION cart_offer_capture();
CREATE TRIGGER offer_capture AFTER INSERT OR UPDATE OF is_active, base_currency, default_country,
    default_tax_included, legal_entity_id ON channels
    FOR EACH ROW EXECUTE FUNCTION cart_offer_capture();
CREATE TRIGGER offer_capture AFTER INSERT OR DELETE OR UPDATE OF is_active, channel_id ON stores
    FOR EACH ROW EXECUTE FUNCTION cart_offer_capture();
CREATE TRIGGER offer_capture AFTER UPDATE OF timezone, is_vat_exempt ON legal_entities
    FOR EACH ROW EXECUTE FUNCTION cart_offer_capture();
CREATE TRIGGER offer_capture AFTER UPDATE OF minor_units ON currencies
    FOR EACH ROW EXECUTE FUNCTION cart_offer_capture();
CREATE TRIGGER offer_capture AFTER INSERT OR UPDATE OR DELETE ON countries
    FOR EACH ROW EXECUTE FUNCTION cart_offer_capture();
CREATE TRIGGER offer_capture AFTER INSERT OR UPDATE OR DELETE ON customer_groups
    FOR EACH ROW EXECUTE FUNCTION cart_offer_capture();
CREATE TRIGGER offer_capture AFTER UPDATE OF code, vat_category_code ON tax_classes
    FOR EACH ROW EXECUTE FUNCTION cart_offer_capture();
CREATE TRIGGER offer_capture AFTER INSERT OR UPDATE OR DELETE ON tax_rules
    FOR EACH ROW EXECUTE FUNCTION cart_offer_capture();
CREATE TRIGGER offer_capture AFTER INSERT OR UPDATE OR DELETE ON config_values
    FOR EACH ROW EXECUTE FUNCTION cart_offer_capture();
CREATE TRIGGER offer_capture AFTER INSERT OR UPDATE OR DELETE ON sales_rules
    FOR EACH ROW EXECUTE FUNCTION cart_offer_capture();
CREATE TRIGGER offer_capture AFTER INSERT OR UPDATE OR DELETE ON sales_rule_customer_groups
    FOR EACH ROW EXECUTE FUNCTION cart_offer_capture();
CREATE TRIGGER offer_capture AFTER INSERT OR DELETE OR UPDATE OF status ON sales_rule_usages
    FOR EACH ROW EXECUTE FUNCTION cart_offer_capture();

DO $$
DECLARE
    item TEXT[];
BEGIN
    FOREACH item SLICE 1 IN ARRAY ARRAY[
        ['products', 'INSERT OR DELETE OR UPDATE OF sku, product_type, parent_id, tax_class_id, status, visibility, weight_grams, attributes, rapidly_perishable, is_withdrawal_excluded, withdrawal_exclusion_reason'],
        ['product_channels', 'INSERT OR UPDATE OR DELETE'],
        ['product_translations', 'INSERT OR DELETE'],
        ['product_categories', 'INSERT OR DELETE OR UPDATE OF product_id, category_id'],
        ['categories', 'DELETE OR UPDATE OF parent_id, path'],
        ['product_prices', 'INSERT OR UPDATE OR DELETE'],
        ['product_promotions', 'INSERT OR UPDATE OR DELETE'],
        ['inventory_items', 'INSERT OR UPDATE OR DELETE'],
        ['channels', 'INSERT OR UPDATE OF is_active, base_currency, default_country, default_tax_included, legal_entity_id'],
        ['stores', 'INSERT OR DELETE OR UPDATE OF is_active, channel_id'],
        ['legal_entities', 'UPDATE OF timezone, is_vat_exempt'],
        ['currencies', 'UPDATE OF minor_units'],
        ['countries', 'INSERT OR UPDATE OR DELETE'],
        ['customer_groups', 'INSERT OR UPDATE OR DELETE'],
        ['tax_classes', 'UPDATE OF code, vat_category_code'],
        ['tax_rules', 'INSERT OR UPDATE OR DELETE'],
        ['config_values', 'INSERT OR UPDATE OR DELETE'],
        ['sales_rules', 'INSERT OR UPDATE OR DELETE'],
        ['sales_rule_customer_groups', 'INSERT OR UPDATE OR DELETE'],
        ['sales_rule_coupon_batches', 'INSERT OR DELETE OR UPDATE OF usage_limit'],
        ['sales_rule_coupons', 'INSERT OR UPDATE OR DELETE'],
        ['sales_rule_usages', 'INSERT OR DELETE OR UPDATE OF status']
    ] LOOP
        EXECUTE format('CREATE TRIGGER aa_offer_guard BEFORE %s ON %I
                        FOR EACH STATEMENT EXECUTE FUNCTION cart_offer_require_guard()', item[2], item[1]);
        EXECUTE format('CREATE TRIGGER aa_offer_truncate BEFORE TRUNCATE ON %I
                        FOR EACH STATEMENT EXECUTE FUNCTION cart_offer_refuse_truncate()', item[1]);
    END LOOP;
END $$;

-- ============================================================================
-- 5. Validated projection
-- ============================================================================

CREATE FUNCTION cart_offer_refuse_output(p_message TEXT) RETURNS VOID
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
    RAISE EXCEPTION 'cart_offer_invalid_projection: %', p_message
        USING ERRCODE = 'check_violation', CONSTRAINT = 'cart_offer_invalid_projection';
END;
$$;

-- Applies one partition revision. Returns FALSE when another projector already did it.
CREATE FUNCTION cart_offer_publish_markets(p_channel UUID, p_expected BIGINT, p_revision BIGINT,
                                           p_output JSONB) RETURNS BOOLEAN
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    ch      cart_offer_channels;
    stamp   TIMESTAMPTZ;
    context JSONB;
BEGIN
    PERFORM cart_offer_require_writer();
    PERFORM cart_offer_take_guard(ARRAY[p_channel]);
    SELECT * INTO ch FROM cart_offer_channels WHERE channel_id = p_channel;
    IF ch.partition_revision <> p_expected THEN RETURN FALSE; END IF;
    IF p_revision <= p_expected OR p_revision > ch.head_revision OR EXISTS (
        SELECT 1 FROM cart_offer_changes WHERE channel_id = p_channel AND touches_partition
          AND revision > p_expected AND revision < p_revision) THEN
        PERFORM cart_offer_refuse_output('partition revisions must be applied in order');
    END IF;
    SELECT effective_at INTO stamp FROM cart_offer_changes
    WHERE channel_id = p_channel AND revision = p_revision;
    SELECT payload INTO context FROM cart_offer_facts
    WHERE channel_id = p_channel AND kind = 'context' AND from_revision <= p_revision
      AND (to_revision IS NULL OR to_revision > p_revision);

    UPDATE cart_offer_market_members m SET valid_during = tstzrange(lower(m.valid_during), stamp, '[)')
    FROM jsonb_to_recordset(p_output -> 'members_close')
         AS x(market_id UUID, customer_group_id UUID, destination TEXT)
    WHERE m.market_id = x.market_id AND m.channel_id = p_channel AND upper_inf(m.valid_during)
      AND m.customer_group_id = x.customer_group_id AND m.destination = x.destination;
    UPDATE cart_offer_market_members SET valid_during = tstzrange(lower(valid_during), stamp, '[)')
    WHERE channel_id = p_channel AND upper_inf(valid_during)
      AND market_id IN (SELECT value::uuid FROM jsonb_array_elements_text(p_output -> 'close'));
    UPDATE cart_offer_markets SET valid_during = tstzrange(lower(valid_during), stamp, '[)'),
                                  closed_revision = p_revision
    WHERE channel_id = p_channel AND closed_revision IS NULL
      AND id IN (SELECT value::uuid FROM jsonb_array_elements_text(p_output -> 'close'));

    INSERT INTO cart_offer_markets (id, channel_id, legal_entity_id, currency_code, tax_included,
                                    audience, zone_key, destinations, partition_version, valid_during,
                                    predecessor_ids, history_market_ids)
    SELECT x.id, p_channel, (context ->> 'legal_entity')::uuid, context ->> 'currency',
           (context ->> 'tax_included')::boolean, x.audience, x.zone_key, x.destinations, p_revision,
           tstzrange(stamp, NULL, '[)'), x.predecessor_ids, x.history_market_ids
    FROM jsonb_to_recordset(p_output -> 'open') AS x(id UUID, audience TEXT, zone_key TEXT,
         destinations TEXT[], predecessor_ids UUID[], history_market_ids UUID[]);
    INSERT INTO cart_offer_market_members (market_id, channel_id, customer_group_id, destination,
                                           valid_during)
    SELECT x.market_id, p_channel, x.customer_group_id, x.destination, tstzrange(stamp, NULL, '[)')
    FROM jsonb_to_recordset(p_output -> 'members_open')
         AS x(market_id UUID, customer_group_id UUID, destination TEXT);

    -- A new market inherits every market it replaces: renaming or splitting never erases a low.
    IF EXISTS (
        SELECT 1 FROM cart_offer_markets fresh
        JOIN cart_offer_markets old ON old.channel_id = p_channel AND old.closed_revision = p_revision
             AND old.destinations && fresh.destinations
             AND (old.audience = fresh.audience OR old.audience = 'open' OR EXISTS (
                  SELECT 1 FROM cart_offer_market_members a
                  JOIN cart_offer_market_members b ON b.customer_group_id = a.customer_group_id
                  WHERE a.market_id = fresh.id AND b.market_id = old.id AND upper(b.valid_during) = stamp))
        WHERE fresh.channel_id = p_channel AND fresh.partition_version = p_revision
          AND old.currency_code = fresh.currency_code
          AND NOT old.history_market_ids <@ fresh.history_market_ids) THEN
        PERFORM cart_offer_refuse_output('a market does not inherit the history it replaces');
    END IF;
    UPDATE cart_offer_channels SET partition_revision = p_revision WHERE channel_id = p_channel;
    RETURN TRUE;
END;
$$;

-- Publishes evaluated keys under the guard by compare-and-swap. Stale keys are skipped and left to
-- a retry. Everything a caller could get wrong is checked again here, the reference included.
-- Returns the accepted keys as `market:product:group`.
CREATE FUNCTION cart_offer_publish_keys(p_channel UUID, p_output JSONB) RETURNS TEXT[]
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    ch       cart_offer_channels;
    now_at   TIMESTAMPTZ;
    coverage TIMESTAMPTZ;
    accepted TEXT[];
    units    SMALLINT;
    zone     TEXT;
BEGIN
    PERFORM cart_offer_require_writer();
    PERFORM cart_offer_take_guard(ARRAY[p_channel]);
    SELECT * INTO ch FROM cart_offer_channels WHERE channel_id = p_channel;
    now_at := cart_offer_clock();
    SELECT cart_offer_coverage_at(ch.trusted_since, le.timezone), cur.minor_units, le.timezone
      INTO coverage, units, zone
    FROM channels c JOIN legal_entities le ON le.id = c.legal_entity_id
    JOIN currencies cur ON cur.code = c.base_currency
    WHERE c.id = p_channel;

    -- A second projector replaying the same step must reach the same result.
    UPDATE cart_offer_progress p SET blocked = TRUE
    FROM jsonb_to_recordset(p_output -> 'keys') AS k(market_id UUID, product_id UUID,
         customer_group_id UUID, expected_revision BIGINT, expected_through TIMESTAMPTZ,
         applied_revision BIGINT, evaluated_through TIMESTAMPTZ, digest TEXT)
    WHERE p.market_id = k.market_id AND p.product_id = k.product_id
      AND p.customer_group_id = k.customer_group_id AND p.channel_id = p_channel
      AND p.prior_revision IS NOT DISTINCT FROM k.expected_revision
      AND p.prior_through IS NOT DISTINCT FROM k.expected_through
      AND p.applied_revision = k.applied_revision AND p.evaluated_through = k.evaluated_through
      AND p.output_digest <> k.digest;

    SELECT COALESCE(array_agg(k.market_id || ':' || k.product_id || ':' || k.customer_group_id), '{}')
      INTO accepted
    FROM jsonb_to_recordset(p_output -> 'keys') AS k(market_id UUID, product_id UUID,
         customer_group_id UUID, expected_revision BIGINT, expected_through TIMESTAMPTZ)
    LEFT JOIN cart_offer_progress p ON p.market_id = k.market_id AND p.product_id = k.product_id
         AND p.customer_group_id = k.customer_group_id
    WHERE COALESCE(NOT p.blocked, TRUE)
      AND p.applied_revision IS NOT DISTINCT FROM k.expected_revision
      AND p.evaluated_through IS NOT DISTINCT FROM k.expected_through;
    IF cardinality(accepted) = 0 THEN RETURN accepted; END IF;

    IF EXISTS (
        SELECT 1 FROM jsonb_to_recordset(p_output -> 'keys') AS k(market_id UUID, product_id UUID,
             customer_group_id UUID, expected_revision BIGINT, expected_through TIMESTAMPTZ,
             applied_revision BIGINT, evaluated_through TIMESTAMPTZ)
        LEFT JOIN cart_offer_markets m ON m.id = k.market_id AND m.channel_id = p_channel
        WHERE m.id IS NULL OR k.applied_revision > ch.head_revision
           OR k.applied_revision < COALESCE(k.expected_revision, m.partition_version)
           OR k.evaluated_through > now_at
           OR k.evaluated_through < COALESCE(k.expected_through, lower(m.valid_during))
           OR k.evaluated_through < (SELECT effective_at FROM cart_offer_changes
                WHERE channel_id = p_channel AND revision = k.applied_revision)
           OR EXISTS (SELECT 1 FROM cart_offer_changes c WHERE c.channel_id = p_channel
                AND c.touches_partition AND c.revision > ch.partition_revision
                AND c.revision <= k.applied_revision)
    ) THEN
        PERFORM cart_offer_refuse_output('a checkpoint is outside its allowed range');
    END IF;

    -- Nothing may start or end below the sealed frontier of its key, nor after its checkpoint.
    IF EXISTS (
        SELECT 1
        FROM (SELECT market_id, product_id, customer_group_id, ends_at AS at
              FROM jsonb_to_recordset(p_output -> 'closes') AS x(market_id UUID, product_id UUID,
                   customer_group_id UUID, ends_at TIMESTAMPTZ)
              UNION ALL
              SELECT market_id, product_id, customer_group_id, starts_at
              FROM jsonb_to_recordset(p_output -> 'intervals') AS x(market_id UUID, product_id UUID,
                   customer_group_id UUID, starts_at TIMESTAMPTZ)
              UNION ALL
              SELECT market_id, product_id, customer_group_id, launched_at
              FROM jsonb_to_recordset(p_output -> 'launches') AS x(market_id UUID, product_id UUID,
                   customer_group_id UUID, launched_at TIMESTAMPTZ, inherited_from UUID)
              WHERE inherited_from IS NULL) e
        LEFT JOIN jsonb_to_recordset(p_output -> 'keys') AS k(market_id UUID, product_id UUID,
             customer_group_id UUID, expected_through TIMESTAMPTZ, evaluated_through TIMESTAMPTZ)
          USING (market_id, product_id, customer_group_id)
        LEFT JOIN cart_offer_markets m ON m.id = e.market_id
        WHERE k.market_id IS NULL OR e.at > k.evaluated_through
           OR e.at < COALESCE(k.expected_through, lower(m.valid_during))
    ) THEN
        PERFORM cart_offer_refuse_output('an output lies outside the evaluated period');
    END IF;

    UPDATE cart_offer_intervals i SET validity = tstzrange(lower(i.validity), x.ends_at, '[)')
    FROM jsonb_to_recordset(p_output -> 'closes') AS x(interval_id UUID, market_id UUID,
         product_id UUID, customer_group_id UUID, ends_at TIMESTAMPTZ)
    WHERE i.id = x.interval_id AND i.market_id = x.market_id AND i.product_id = x.product_id
      AND i.customer_group_id = x.customer_group_id AND upper_inf(i.validity)
      AND x.market_id || ':' || x.product_id || ':' || x.customer_group_id = ANY (accepted);

    INSERT INTO cart_offer_intervals (id, market_id, channel_id, product_id, customer_group_id,
                                      path_id, path_kind, validity, unit_amount, witness_kind,
                                      witness_key, input_revision)
    SELECT x.id, x.market_id, p_channel, x.product_id, x.customer_group_id, x.path_id, x.path_kind,
           tstzrange(x.starts_at, x.ends_at, '[)'), x.unit_amount, x.witness_kind, x.witness_key,
           x.input_revision
    FROM jsonb_to_recordset(p_output -> 'intervals') AS x(id UUID, market_id UUID, product_id UUID,
         customer_group_id UUID, path_id UUID, path_kind TEXT, starts_at TIMESTAMPTZ,
         ends_at TIMESTAMPTZ, unit_amount NUMERIC, witness_kind TEXT, witness_key TEXT,
         input_revision BIGINT)
    WHERE x.market_id || ':' || x.product_id || ':' || x.customer_group_id = ANY (accepted);

    INSERT INTO cart_offer_launches (id, market_id, channel_id, product_id, customer_group_id, rule_id,
                                     generation, ordinal, launched_at, window_start, reference_amount,
                                     source_interval, input_revision, engine_version, inherited_from)
    SELECT x.id, x.market_id, p_channel, x.product_id, x.customer_group_id, x.rule_id, x.generation,
           x.ordinal, x.launched_at, x.window_start, x.reference_amount, x.source_interval,
           x.input_revision, ch.engine_version, x.inherited_from
    FROM jsonb_to_recordset(p_output -> 'launches') AS x(id UUID, market_id UUID, product_id UUID,
         customer_group_id UUID, rule_id UUID, generation BIGINT, ordinal INTEGER,
         launched_at TIMESTAMPTZ, window_start TIMESTAMPTZ, reference_amount NUMERIC,
         source_interval UUID, input_revision BIGINT, inherited_from UUID)
    WHERE x.market_id || ':' || x.product_id || ':' || x.customer_group_id = ANY (accepted);

    INSERT INTO cart_offer_interval_launches (interval_id, position, launch_id, market_id, product_id,
                                              customer_group_id)
    SELECT x.interval_id, x.position, x.launch_id, x.market_id, x.product_id, x.customer_group_id
    FROM jsonb_to_recordset(p_output -> 'links') AS x(interval_id UUID, position INTEGER,
         launch_id UUID, market_id UUID, product_id UUID, customer_group_id UUID)
    WHERE x.market_id || ':' || x.product_id || ':' || x.customer_group_id = ANY (accepted);

    IF EXISTS (
        SELECT 1 FROM jsonb_to_recordset(p_output -> 'intervals') AS x(id UUID, unit_amount NUMERIC)
        WHERE x.unit_amount <> round(x.unit_amount, units)) THEN
        PERFORM cart_offer_refuse_output('an amount is finer than the currency');
    END IF;

    -- The reference is recomputed from the stored prices of the comparison market.
    IF EXISTS (
        SELECT 1
        FROM jsonb_to_recordset(p_output -> 'launches') AS x(id UUID)
        JOIN cart_offer_launches l ON l.id = x.id
        JOIN cart_offer_markets m ON m.id = l.market_id
        JOIN cart_offer_intervals src ON src.id = l.source_interval
        WHERE (l.inherited_from IS NULL AND (
                  ch.health = 'blocked'
                  OR l.launched_at < coverage
                  OR l.window_start <> cart_offer_window_start(l.launched_at, zone)
                  OR l.reference_amount IS DISTINCT FROM (
                        SELECT min(i.unit_amount) FROM cart_offer_intervals i
                        WHERE i.product_id = l.product_id AND i.market_id = ANY (m.history_market_ids)
                          AND i.validity && tstzrange(l.window_start, l.launched_at, '[)'))
                  OR src.witness_kind = 'uncertain'
                  OR src.unit_amount <> l.reference_amount OR src.product_id <> l.product_id
                  OR NOT src.market_id = ANY (m.history_market_ids)
                  OR NOT src.validity && tstzrange(l.window_start, l.launched_at, '[)')))
           OR (l.inherited_from IS NOT NULL AND NOT EXISTS (
                  SELECT 1 FROM cart_offer_launches p
                  WHERE p.id = l.inherited_from AND p.market_id = ANY (m.predecessor_ids)
                    AND (p.product_id, p.customer_group_id, p.rule_id, p.generation, p.launched_at,
                         p.window_start, p.reference_amount, p.source_interval)
                      = (l.product_id, l.customer_group_id, l.rule_id, l.generation, l.launched_at,
                         l.window_start, l.reference_amount, l.source_interval)))
    ) THEN
        PERFORM cart_offer_refuse_output('a reference price does not match the recorded prices');
    END IF;

    -- A cart reads the state of its key: every launch it names, running or suspended, must be a
    -- launch of that key, rule and generation, with the same frozen reference and window.
    IF EXISTS (
        SELECT 1
        FROM jsonb_to_recordset(p_output -> 'keys') AS k(market_id UUID, product_id UUID,
             customer_group_id UUID, state JSONB)
        CROSS JOIN LATERAL jsonb_each(COALESCE(k.state -> 'rules', '{}'::jsonb)) AS r(rule, campaign)
        LEFT JOIN cart_offer_launches l ON l.id = (r.campaign -> 'launch' ->> 'id')::uuid
        WHERE k.market_id || ':' || k.product_id || ':' || k.customer_group_id = ANY (accepted)
          AND jsonb_typeof(r.campaign -> 'launch') IS DISTINCT FROM 'null'
          AND (l.id IS NULL
               OR (l.market_id, l.product_id, l.customer_group_id, l.rule_id, l.generation)
                  IS DISTINCT FROM (k.market_id, k.product_id, k.customer_group_id, r.rule::uuid,
                                    (r.campaign ->> 'generation')::bigint)
               OR l.reference_amount IS DISTINCT FROM (r.campaign -> 'launch' ->> 'reference')::numeric
               OR cart_offer_us(l.launched_at) IS DISTINCT FROM (r.campaign -> 'launch' ->> 'at')::bigint
               OR cart_offer_us(l.window_start)
                  IS DISTINCT FROM (r.campaign -> 'launch' ->> 'window_start')::bigint
               OR l.source_interval IS DISTINCT FROM (r.campaign -> 'launch' ->> 'source')::uuid)
    ) THEN
        PERFORM cart_offer_refuse_output('a campaign state does not match its frozen launch');
    END IF;

    INSERT INTO cart_offer_progress (market_id, product_id, customer_group_id, channel_id,
                                     applied_revision, evaluated_through, next_boundary, witness_ids,
                                     state, prior_revision, prior_through, output_digest)
    SELECT k.market_id, k.product_id, k.customer_group_id, p_channel, k.applied_revision,
           k.evaluated_through, k.next_boundary, k.witness_ids, k.state, k.expected_revision,
           k.expected_through, k.digest
    FROM jsonb_to_recordset(p_output -> 'keys') AS k(market_id UUID, product_id UUID,
         customer_group_id UUID, expected_revision BIGINT, expected_through TIMESTAMPTZ,
         applied_revision BIGINT, evaluated_through TIMESTAMPTZ, next_boundary TIMESTAMPTZ,
         witness_ids UUID[], state JSONB, digest TEXT)
    WHERE k.market_id || ':' || k.product_id || ':' || k.customer_group_id = ANY (accepted)
    ON CONFLICT (market_id, product_id, customer_group_id) DO UPDATE
    SET applied_revision = EXCLUDED.applied_revision, evaluated_through = EXCLUDED.evaluated_through,
        next_boundary = EXCLUDED.next_boundary, witness_ids = EXCLUDED.witness_ids,
        state = EXCLUDED.state, prior_revision = EXCLUDED.prior_revision,
        prior_through = EXCLUDED.prior_through, output_digest = EXCLUDED.output_digest;
    RETURN accepted;
END;
$$;

-- Work cursor of the projector. Reads never rely on it: every key carries its own checkpoint.
CREATE FUNCTION cart_offer_mark_swept(p_channel UUID, p_expected BIGINT, p_revision BIGINT)
RETURNS BOOLEAN
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    moved BIGINT;
BEGIN
    PERFORM cart_offer_require_writer();
    PERFORM cart_offer_take_guard(ARRAY[p_channel]);
    UPDATE cart_offer_channels c
       SET swept_revision = p_revision,
           health = CASE WHEN c.health = 'warming' AND cart_offer_clock() >= (
               SELECT cart_offer_coverage_at(c.trusted_since, le.timezone)
               FROM channels ch JOIN legal_entities le ON le.id = ch.legal_entity_id
               WHERE ch.id = c.channel_id) THEN 'ready' ELSE c.health END
     WHERE c.channel_id = p_channel AND c.swept_revision = p_expected
       AND p_revision BETWEEN p_expected AND c.head_revision;
    GET DIAGNOSTICS moved = ROW_COUNT;
    RETURN moved = 1;
END;
$$;

-- The application may stop announcements at once. Only the migrator can start a new epoch.
CREATE FUNCTION cart_offer_block_channel(p_channel UUID, p_reason TEXT) RETURNS VOID
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    PERFORM cart_offer_require_writer();
    PERFORM cart_offer_take_guard(ARRAY[p_channel]);
    UPDATE cart_offer_channels SET health = 'blocked', health_reason = left(p_reason, 200)
    WHERE channel_id = p_channel;
END;
$$;

-- Every input of a channel, marked for capture by the current transaction.
CREATE FUNCTION cart_offer_touch_channel(p_channel UUID) RETURNS VOID
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    item TEXT;
BEGIN
    PERFORM cart_offer_touch(ARRAY[p_channel], 'product', '*');
    PERFORM cart_offer_touch(ARRAY[p_channel], 'context', '*');
    PERFORM cart_offer_touch(ARRAY[p_channel], 'tax', '*');
    FOR item IN
        SELECT module_id FROM config_values WHERE cart_offer_captures_config(module_id, path)
        UNION
        SELECT module_id FROM cart_offer_runtime_defaults
        UNION
        SELECT entity_key FROM cart_offer_facts
        WHERE channel_id = p_channel AND kind = 'config' AND to_revision IS NULL
    LOOP
        PERFORM cart_offer_touch(ARRAY[p_channel], 'config', item);
    END LOOP;
    FOR item IN
        SELECT id::text FROM sales_rules WHERE channel_id = p_channel
        UNION
        SELECT entity_key FROM cart_offer_facts
        WHERE channel_id = p_channel AND kind = 'rule' AND to_revision IS NULL
    LOOP
        PERFORM cart_offer_touch(ARRAY[p_channel], 'rule', item);
    END LOOP;
END;
$$;

-- A recorded version as it stands now: prices, tax rules and rules that have since ended are left
-- out, as a capture made now would leave them out.
CREATE FUNCTION cart_offer_live_payload(p_kind TEXT, p_payload JSONB) RETURNS JSONB
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    WITH t AS (SELECT cart_offer_us(cart_offer_clock()) AS now_us)
    SELECT CASE
        WHEN p_payload IS NULL THEN NULL
        WHEN p_kind = 'product' THEN p_payload
            || jsonb_build_object(
                   'prices', (SELECT COALESCE(jsonb_agg(e ORDER BY n), '[]'::jsonb)
                              FROM jsonb_array_elements(p_payload -> 'prices') WITH ORDINALITY AS a(e, n)
                              WHERE jsonb_typeof(e -> 'to') <> 'number' OR (e ->> 'to')::bigint > t.now_us),
                   'promotions', (SELECT COALESCE(jsonb_agg(e ORDER BY n), '[]'::jsonb)
                                  FROM jsonb_array_elements(p_payload -> 'promotions') WITH ORDINALITY AS a(e, n)
                                  WHERE jsonb_typeof(e -> 'to') <> 'number' OR (e ->> 'to')::bigint > t.now_us))
        WHEN p_kind = 'tax' THEN (
            SELECT COALESCE(jsonb_agg(jsonb_set(e, '{during}', left_over.during) ORDER BY n), '[]'::jsonb)
            FROM jsonb_array_elements(p_payload) WITH ORDINALITY AS a(e, n)
            CROSS JOIN LATERAL (
                SELECT jsonb_agg(d ORDER BY m) AS during
                FROM jsonb_array_elements(e -> 'during') WITH ORDINALITY AS b(d, m)
                WHERE jsonb_typeof(d -> 1) <> 'number' OR (d ->> 1)::bigint > t.now_us) left_over
            WHERE left_over.during IS NOT NULL)
        WHEN p_kind = 'rule' AND jsonb_typeof(p_payload -> 'to') = 'number'
             AND (p_payload ->> 'to')::bigint <= t.now_us THEN NULL
        ELSE p_payload END
    FROM t
$$;

-- Restarts the trusted history of a channel after a gap. The new epoch is the change set written
-- at commit, under the guard: every input is captured again, the history is trusted from that
-- instant only, and nothing can be announced before 30 more complete local days. Older evidence
-- stays; launches frozen before the new coverage are never served again.
CREATE FUNCTION cart_offer_restart_coverage(p_channel UUID) RETURNS VOID
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    PERFORM cart_offer_take_guard(ARRAY[p_channel]);
    PERFORM cart_offer_touch(ARRAY[p_channel], 'epoch', 'restart');
    PERFORM cart_offer_touch_channel(p_channel);
    UPDATE cart_offer_channels SET health = 'warming', health_reason = NULL
     WHERE channel_id = p_channel;
    UPDATE cart_offer_progress SET blocked = FALSE WHERE channel_id = p_channel AND blocked;
END;
$$;

-- Lifts a block decided as a precaution, keeping the epoch, only when every recorded input of the
-- channel still matches the database. Returns FALSE and changes nothing otherwise: a restart is
-- then needed. It cannot show what happened while capture was off: after a restore, disabled
-- triggers or any write that bypassed capture, restart instead.
CREATE FUNCTION cart_offer_resume_verified(p_channel UUID) RETURNS BOOLEAN
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    differs BOOLEAN;
BEGIN
    PERFORM cart_offer_take_guard(ARRAY[p_channel]);
    WITH current AS (
        SELECT 'product'::text AS kind, f.product_id::text AS entity_key, f.payload
        FROM cart_offer_product_facts(p_channel, ARRAY(
                 SELECT product_id FROM product_channels WHERE channel_id = p_channel)) f
        UNION ALL
        SELECT kind, entity_key, cart_offer_entity_fact(p_channel, kind, entity_key)
        FROM (SELECT 'context' AS kind, '*' AS entity_key
              UNION ALL SELECT 'tax', '*'
              UNION SELECT 'config', module_id FROM config_values
                    WHERE cart_offer_captures_config(module_id, path)
              UNION SELECT 'config', module_id FROM cart_offer_runtime_defaults
              UNION SELECT 'rule', id::text FROM sales_rules WHERE channel_id = p_channel
              UNION SELECT kind, entity_key FROM cart_offer_facts
                    WHERE channel_id = p_channel AND kind IN ('config', 'rule')
                      AND to_revision IS NULL) keys
    ), recorded AS (
        SELECT kind, entity_key, cart_offer_live_payload(kind, payload) AS payload
        FROM cart_offer_facts WHERE channel_id = p_channel AND to_revision IS NULL
    )
    SELECT EXISTS (SELECT 1 FROM current c FULL JOIN recorded r USING (kind, entity_key)
                   WHERE c.payload IS DISTINCT FROM r.payload)
      INTO differs;
    IF differs THEN RETURN FALSE; END IF;
    UPDATE cart_offer_channels SET health = 'warming', health_reason = NULL
     WHERE channel_id = p_channel AND health = 'blocked';
    UPDATE cart_offer_progress SET blocked = FALSE WHERE channel_id = p_channel AND blocked;
    RETURN TRUE;
END;
$$;

-- Records the startup defaults of each module, before the server publishes anything. Only a changed
-- value takes the guard of every channel and becomes a dated change of their price history.
-- `p_uncertain_since` is set when an earlier attempt failed: from then on the process may have served
-- orders with values the history does not hold. A channel where a price input changed or fell due
-- since starts a new epoch, so nothing recorded in between proves a reference (review P14I-055).
CREATE FUNCTION cart_offer_record_defaults(p_defaults JSONB, p_uncertain_since TIMESTAMPTZ DEFAULT NULL)
RETURNS INTEGER
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    item    RECORD;
    changed INTEGER := 0;
BEGIN
    PERFORM cart_offer_require_writer();
    IF NOT EXISTS (
        SELECT 1 FROM jsonb_each(p_defaults) AS x(module_id, startup)
        LEFT JOIN cart_offer_runtime_defaults d USING (module_id)
        WHERE d.startup IS DISTINCT FROM x.startup) THEN
        RETURN 0;
    END IF;
    PERFORM cart_offer_take_guard(NULL);
    PERFORM cart_offer_touch(ARRAY[c.channel_id], 'epoch', 'uncertain')
    FROM cart_offer_channels c
    WHERE EXISTS (SELECT 1 FROM cart_offer_changes x
                  WHERE x.channel_id = c.channel_id AND x.effective_at >= p_uncertain_since)
       OR EXISTS (SELECT 1 FROM cart_offer_progress p
                  WHERE p.channel_id = c.channel_id
                    AND p.next_boundary BETWEEN p_uncertain_since AND cart_offer_clock());
    FOR item IN
        SELECT x.module_id, x.startup FROM jsonb_each(p_defaults) AS x(module_id, startup)
        LEFT JOIN cart_offer_runtime_defaults d USING (module_id)
        WHERE d.startup IS DISTINCT FROM x.startup
        ORDER BY x.module_id
    LOOP
        INSERT INTO cart_offer_runtime_defaults (module_id, startup, recorded_at)
        VALUES (item.module_id, item.startup, cart_offer_clock())
        ON CONFLICT (module_id) DO UPDATE
        SET startup = EXCLUDED.startup, recorded_at = EXCLUDED.recorded_at;
        PERFORM cart_offer_touch(cart_offer_all_channels(), 'config', item.module_id);
        changed := changed + 1;
    END LOOP;
    RETURN changed;
END;
$$;

-- Declares the progressive steps of a rule. Other steps mean another campaign generation.
CREATE FUNCTION cart_offer_set_steps(p_rule UUID, p_steps JSONB) RETURNS VOID
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    rule_generation BIGINT;
    rule_channel    UUID;
    same            BOOLEAN;
    has_rows        BOOLEAN;
BEGIN
    PERFORM cart_offer_require_writer();
    SELECT offer_generation, channel_id INTO rule_generation, rule_channel
    FROM sales_rules WHERE id = p_rule FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'cart_offer_steps: unknown rule' USING ERRCODE = 'check_violation';
    END IF;
    SELECT NOT EXISTS (
        (SELECT ordinal, starts_at, ends_at, action_value FROM cart_offer_steps
         WHERE campaign_id = p_rule AND generation = rule_generation
         EXCEPT
         SELECT n::int, (v ->> 'starts_at')::timestamptz, (v ->> 'ends_at')::timestamptz,
                (v ->> 'action_value')::numeric(19, 4)
         FROM jsonb_array_elements(p_steps) WITH ORDINALITY AS s(v, n))
        UNION ALL
        (SELECT n::int, (v ->> 'starts_at')::timestamptz, (v ->> 'ends_at')::timestamptz,
                (v ->> 'action_value')::numeric(19, 4)
         FROM jsonb_array_elements(p_steps) WITH ORDINALITY AS s(v, n)
         EXCEPT
         SELECT ordinal, starts_at, ends_at, action_value FROM cart_offer_steps
         WHERE campaign_id = p_rule AND generation = rule_generation)),
        EXISTS (SELECT 1 FROM cart_offer_steps
                WHERE campaign_id = p_rule AND generation = rule_generation)
        OR EXISTS (SELECT 1 FROM cart_offer_launches
                   WHERE rule_id = p_rule AND generation = rule_generation)
      INTO same, has_rows;
    IF same THEN RETURN; END IF;
    IF has_rows THEN
        rule_generation := rule_generation + 1;
        UPDATE sales_rules SET offer_generation = rule_generation WHERE id = p_rule;
    END IF;
    INSERT INTO cart_offer_steps (campaign_id, generation, ordinal, starts_at, ends_at, action_value)
    SELECT p_rule, rule_generation, n, (v ->> 'starts_at')::timestamptz,
           (v ->> 'ends_at')::timestamptz, (v ->> 'action_value')::numeric
    FROM jsonb_array_elements(p_steps) WITH ORDINALITY AS s(v, n);
    PERFORM cart_offer_touch(ARRAY[rule_channel], 'rule', p_rule::text);
END;
$$;

-- Steps must fill the rule period without a gap, with a benefit that only grows.
CREATE FUNCTION cart_offer_verify_steps() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    rule sales_rules;
BEGIN
    IF TG_TABLE_NAME = 'sales_rules' THEN
        SELECT * INTO rule FROM sales_rules WHERE id = NEW.id;
    ELSE
        SELECT * INTO rule FROM sales_rules WHERE id = NEW.campaign_id;
        IF FOUND AND NEW.generation <> rule.offer_generation THEN RETURN NULL; END IF;
    END IF;
    IF rule.id IS NULL OR NOT EXISTS (
        SELECT 1 FROM cart_offer_steps
        WHERE campaign_id = rule.id AND generation = rule.offer_generation) THEN
        RETURN NULL;
    END IF;
    -- A campaign suspended because it stopped being announced keeps its steps until its review.
    IF (rule.offer_class <> 'announced' AND rule.review_reason IS NULL) OR EXISTS (
        SELECT 1 FROM (
            SELECT ordinal, starts_at, action_value,
                   row_number() OVER w AS n, lag(ends_at) OVER w AS previous_end,
                   lag(action_value) OVER w AS previous_value
            FROM cart_offer_steps
            WHERE campaign_id = rule.id AND generation = rule.offer_generation
            WINDOW w AS (ORDER BY ordinal)) s
        WHERE s.ordinal <> s.n
           OR (s.n > 1 AND (s.starts_at <> s.previous_end OR s.action_value <= s.previous_value))
           OR (s.n = 1 AND (s.starts_at <> lower(rule.valid_period)
                            OR s.action_value <> rule.action_value))
           OR (rule.action_type = 'percent' AND s.action_value > 100))
       OR (SELECT max(ends_at) FROM cart_offer_steps
           WHERE campaign_id = rule.id AND generation = rule.offer_generation)
          IS DISTINCT FROM upper(rule.valid_period) THEN
        RAISE EXCEPTION 'cart_offer_steps: progressive steps must fill the campaign period with a growing benefit'
            USING ERRCODE = 'check_violation', CONSTRAINT = 'cart_offer_steps';
    END IF;
    IF rule.is_active AND cart_offer_universal_free(rule) THEN
        RAISE EXCEPTION 'chk_sales_rules_universal_free_steps: a step at 100 %% with shipping must leave something to pay'
            USING ERRCODE = 'check_violation', CONSTRAINT = 'chk_sales_rules_universal_free_steps',
                  TABLE = 'sales_rules';
    END IF;
    RETURN NULL;
END;
$$;
CREATE CONSTRAINT TRIGGER verify_steps AFTER INSERT ON cart_offer_steps
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION cart_offer_verify_steps();
CREATE CONSTRAINT TRIGGER verify_steps AFTER UPDATE ON sales_rules
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION cart_offer_verify_steps();

-- ============================================================================
-- 6. `sales_rules` integrity
-- ============================================================================

-- True when an active rule including shipping reaches 100 %, at once or at one of the steps of its
-- generation, and leaves no published product outside its reach: every basket it applies to would
-- be free and impossible to order, with or without a code.
CREATE FUNCTION cart_offer_universal_free(p_rule sales_rules) RETURNS BOOLEAN
LANGUAGE sql STABLE
SET search_path = pg_catalog, public, pg_temp
AS $$
    SELECT p_rule.action_type = 'percent' AND p_rule.applies_to_shipping
       AND GREATEST(p_rule.action_value, (SELECT max(s.action_value) FROM cart_offer_steps s
                                          WHERE s.campaign_id = p_rule.id
                                            AND s.generation = p_rule.offer_generation)) >= 100
       AND (
            (COALESCE(jsonb_array_length(p_rule.conditions -> 'include_category_ids'), 0)
             + COALESCE(jsonb_array_length(p_rule.conditions -> 'include_skus'), 0)
             + COALESCE(jsonb_array_length(p_rule.conditions -> 'include_attribute_options'), 0)
             + COALESCE(jsonb_array_length(p_rule.conditions -> 'exclude_category_ids'), 0)
             + COALESCE(jsonb_array_length(p_rule.conditions -> 'exclude_skus'), 0)
             + COALESCE(jsonb_array_length(p_rule.conditions -> 'exclude_attribute_options'), 0) = 0
             AND NOT COALESCE((p_rule.conditions ->> 'exclude_on_sale')::boolean, false))
            OR (NOT COALESCE((p_rule.conditions ->> 'exclude_on_sale')::boolean, false)
                AND EXISTS (SELECT 1 FROM product_channels WHERE channel_id = p_rule.channel_id)
                AND NOT EXISTS (
                    SELECT 1 FROM product_channels pc
                    JOIN LATERAL cart_offer_product_facts(pc.channel_id, ARRAY[pc.product_id]) f ON TRUE
                    WHERE pc.channel_id = p_rule.channel_id AND f.payload -> 'stores' <> '[]'::jsonb
                      AND NOT cart_offer_rule_covers(p_rule.conditions, f.payload))))
$$;

-- Existing rules the new policy cannot accept wait for a review, inactive. They are never turned
-- into public campaigns, and orders already placed keep their frozen conditions.
ALTER TABLE sales_rules DISABLE TRIGGER USER;
ALTER TABLE sales_rule_coupons DISABLE TRIGGER USER;
UPDATE sales_rules r
   SET review_reason = CASE
           WHEN r.announcement = 'personal' AND r.coupon_mode <> 'generated' THEN 'personal_shared_code'
           WHEN r.announcement = 'personal' THEN 'personal_unconfirmed'
           WHEN cart_offer_universal_free(r) THEN 'universal_free'
           ELSE 'ambiguous_threshold' END,
       review_previous_active = r.is_active,
       is_active = FALSE,
       updated_at = now()
 WHERE r.announcement = 'personal'
    OR cart_offer_universal_free(r)
    OR cart_offer_classify(r) = 'announced'
    OR COALESCE((r.conditions ->> 'min_subtotal')::numeric, 0) <> round(
           COALESCE((r.conditions ->> 'min_subtotal')::numeric, 0),
           (SELECT cur.minor_units::int FROM channels ch
            JOIN currencies cur ON cur.code = ch.base_currency WHERE ch.id = r.channel_id));
UPDATE sales_rules r SET offer_class = cart_offer_classify(r);
ALTER TABLE sales_rules ENABLE TRIGGER USER;
ALTER TABLE sales_rule_coupons ENABLE TRIGGER USER;

-- Personal means generated, one use, given individually and declared as such (decision 3).
ALTER TABLE sales_rules ADD CONSTRAINT chk_sales_rules_personal_is_individual CHECK (
    (review_reason IS NOT NULL AND NOT is_active)
    OR (announcement = 'personal' AND coupon_mode = 'generated'
        AND personal_reason IS NOT NULL AND individual_distribution_confirmed)
    OR (announcement = 'public' AND personal_reason IS NULL
        AND NOT individual_distribution_confirmed)
);

CREATE OR REPLACE FUNCTION enforce_sales_rule_integrity() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    units    SMALLINT;
    ttc      BOOLEAN;
    minimum  NUMERIC;
    starting BOOLEAN;
BEGIN
    SELECT cur.minor_units, c.default_tax_included INTO units, ttc
    FROM channels c JOIN currencies cur ON cur.code = c.base_currency
    WHERE c.id = NEW.channel_id;
    units := COALESCE(units, 2);
    minimum := COALESCE((NEW.conditions ->> 'min_subtotal')::numeric, 0);

    IF minimum <> round(minimum, units)
       AND (TG_OP = 'INSERT' OR NEW.is_active OR NEW.conditions IS DISTINCT FROM OLD.conditions) THEN
        RAISE EXCEPTION 'chk_sales_rules_threshold_precision: the minimum subtotal is finer than the currency'
            USING ERRCODE = 'check_violation', CONSTRAINT = 'chk_sales_rules_threshold_precision',
                  TABLE = 'sales_rules';
    END IF;

    -- The generation only moves with the commercial terms, one step at a time.
    IF TG_OP = 'INSERT' THEN
        NEW.offer_generation := 1;
    ELSE
        IF NEW.offer_generation NOT IN (OLD.offer_generation, OLD.offer_generation + 1) THEN
            RAISE EXCEPTION 'chk_sales_rules_generation: the campaign generation is managed by the database'
                USING ERRCODE = 'check_violation', CONSTRAINT = 'chk_sales_rules_generation',
                      TABLE = 'sales_rules';
        END IF;
        IF (NEW.action_type, NEW.action_value, NEW.max_discounted_units, NEW.applies_to_shipping,
            NEW.coupon_mode, NEW.announcement)
           IS DISTINCT FROM
           (OLD.action_type, OLD.action_value, OLD.max_discounted_units, OLD.applies_to_shipping,
            OLD.coupon_mode, OLD.announcement) THEN
            NEW.offer_generation := OLD.offer_generation + 1;
        END IF;
        IF NEW.is_active THEN
            NEW.review_reason := NULL;
            NEW.review_previous_active := FALSE;
        END IF;
    END IF;

    NEW.offer_class := cart_offer_classify(NEW);

    IF NEW.is_active AND cart_offer_universal_free(NEW) THEN
        RAISE EXCEPTION 'chk_sales_rules_universal_free_automatic: a 100 %% rule with shipping must leave something to pay'
            USING ERRCODE = 'check_violation', CONSTRAINT = 'chk_sales_rules_universal_free_automatic',
                  TABLE = 'sales_rules';
    END IF;

    IF NEW.offer_class = 'announced' AND NEW.review_reason IS NULL THEN
        IF NOT ttc THEN
            RAISE EXCEPTION 'chk_sales_rules_announced_market: announced reductions need a channel with prices including tax'
                USING ERRCODE = 'check_violation', CONSTRAINT = 'chk_sales_rules_announced_market',
                      TABLE = 'sales_rules';
        END IF;
        starting := TG_OP = 'INSERT' OR NOT OLD.is_active OR OLD.offer_class <> 'announced'
                    OR lower(OLD.valid_period) <> lower(NEW.valid_period)
                    OR (upper(OLD.valid_period) <= cart_offer_clock()
                        AND COALESCE(upper(NEW.valid_period) > cart_offer_clock(), TRUE))
                    OR OLD.offer_generation <> NEW.offer_generation;
        IF NEW.is_active AND starting
           AND NOT cart_offer_start_covered(NEW.channel_id, lower(NEW.valid_period)) THEN
            RAISE EXCEPTION 'chk_sales_rules_announced_coverage: the price history does not cover the 30 days before the start'
                USING ERRCODE = 'check_violation', CONSTRAINT = 'chk_sales_rules_announced_coverage',
                      TABLE = 'sales_rules';
        END IF;
    END IF;
    RETURN NEW;
END;
$$;

-- A batch queued as more codes for a campaign in force, which nobody was asked to confirm, never
-- launches another one if the last use goes before it is written (review P14I-095).
ALTER TABLE sales_rule_coupon_batches ADD COLUMN may_launch BOOLEAN NOT NULL DEFAULT TRUE;

-- A personal campaign only holds one-use codes, and replacing a shared code starts a new generation.
CREATE FUNCTION enforce_sales_rule_code_integrity() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    rule sales_rules;
BEGIN
    SELECT * INTO rule FROM sales_rules WHERE id = NEW.rule_id;
    IF rule.announcement = 'personal' AND rule.review_reason IS NULL
       AND NEW.usage_limit IS DISTINCT FROM 1 THEN
        RAISE EXCEPTION 'chk_sales_rule_codes_personal_single_use: personal codes can be used once'
            USING ERRCODE = 'check_violation',
                  CONSTRAINT = 'chk_sales_rule_codes_personal_single_use', TABLE = TG_TABLE_NAME;
    END IF;
    IF TG_TABLE_NAME = 'sales_rule_coupons' AND TG_OP = 'UPDATE' THEN
        IF NEW.code_normalized IS DISTINCT FROM OLD.code_normalized THEN
            UPDATE sales_rules SET offer_generation = offer_generation + 1 WHERE id = NEW.rule_id;
        END IF;
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER personal_single_use BEFORE INSERT OR UPDATE OF usage_limit, code_normalized, rule_id
    ON sales_rule_coupons FOR EACH ROW EXECUTE FUNCTION enforce_sales_rule_code_integrity();
CREATE TRIGGER personal_single_use BEFORE INSERT OR UPDATE OF usage_limit, rule_id
    ON sales_rule_coupon_batches FOR EACH ROW EXECUTE FUNCTION enforce_sales_rule_code_integrity();

-- A campaign attested as personal cannot keep codes that can be used several times.
CREATE FUNCTION enforce_personal_rule_codes() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM sales_rule_coupons
               WHERE rule_id = NEW.id AND usage_limit IS DISTINCT FROM 1)
       OR EXISTS (SELECT 1 FROM sales_rule_coupon_batches
                  WHERE rule_id = NEW.id AND usage_limit IS DISTINCT FROM 1) THEN
        RAISE EXCEPTION 'chk_sales_rule_codes_personal_single_use: personal codes can be used once'
            USING ERRCODE = 'check_violation',
                  CONSTRAINT = 'chk_sales_rule_codes_personal_single_use', TABLE = 'sales_rules';
    END IF;
    RETURN NULL;
END;
$$;
CREATE CONSTRAINT TRIGGER personal_codes AFTER UPDATE OF announcement, review_reason, is_active ON sales_rules
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW
    WHEN (NEW.announcement = 'personal' AND NEW.review_reason IS NULL)
    EXECUTE FUNCTION enforce_personal_rule_codes();

-- The class of an active offer is decided for the customer groups it reaches (review P14I-046): the
-- service writes the rule row, which classifies it, once its groups are recorded. A group added or
-- removed apart from that leaves a class decided for another audience, and is refused.
CREATE FUNCTION cart_offer_check_audience() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    target UUID;
    rule   sales_rules;
BEGIN
    IF TG_OP = 'DELETE' THEN target := OLD.rule_id; ELSE target := NEW.rule_id; END IF;
    SELECT * INTO rule FROM sales_rules WHERE id = target;
    IF FOUND AND rule.is_active AND rule.review_reason IS NULL
       AND rule.offer_class IS DISTINCT FROM cart_offer_classify(rule) THEN
        RAISE EXCEPTION 'chk_sales_rules_offer_audience: the class of the offer was decided for other customer groups'
            USING ERRCODE = 'check_violation', CONSTRAINT = 'chk_sales_rules_offer_audience',
                  TABLE = 'sales_rule_customer_groups';
    END IF;
    RETURN NULL;
END;
$$;
CREATE CONSTRAINT TRIGGER offer_audience AFTER INSERT OR UPDATE OR DELETE ON sales_rule_customer_groups
    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION cart_offer_check_audience();

-- ============================================================================
-- 7. Privileges
-- ============================================================================

DO $$
DECLARE
    item TEXT;
BEGIN
    FOR item IN SELECT p.oid::regprocedure::text FROM pg_proc p
                WHERE p.pronamespace = 'public'::regnamespace
                  AND (p.proname LIKE 'cart\_offer\_%'
                       OR p.proname IN ('tax_postal_zones', 'tax_postcode_digits', 'tax_sample_postcode',
                                        'tax_effective_rates', 'enforce_sales_rule_code_integrity', 'enforce_personal_rule_codes'))
    LOOP
        EXECUTE format('REVOKE ALL ON FUNCTION %s FROM PUBLIC', item);
    END LOOP;
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_app') THEN
        REVOKE ALL ON cart_offer_channels, cart_offer_changes, cart_offer_change_scopes,
            cart_offer_facts, cart_offer_markets, cart_offer_market_members, cart_offer_progress,
            cart_offer_intervals, cart_offer_launches, cart_offer_interval_launches, cart_offer_steps,
            cart_offer_runtime_defaults, cart_offer_guards, cart_offer_dirty FROM gelyan_app;
        GRANT SELECT ON cart_offer_channels, cart_offer_changes, cart_offer_change_scopes,
            cart_offer_facts, cart_offer_markets, cart_offer_market_members, cart_offer_progress,
            cart_offer_intervals, cart_offer_launches, cart_offer_interval_launches, cart_offer_steps
            TO gelyan_app;
        -- Read helpers and the rule trigger run with the caller's rights.
        GRANT EXECUTE ON FUNCTION cart_offer_clock(), cart_offer_us(TIMESTAMPTZ),
            cart_offer_local_instant(TIMESTAMP, TEXT), cart_offer_coverage_at(TIMESTAMPTZ, TEXT),
            cart_offer_window_start(TIMESTAMPTZ, TEXT), cart_offer_options(JSONB),
            cart_offer_stock_state(BOOLEAN, BOOLEAN, NUMERIC, NUMERIC),
            cart_offer_product_facts(UUID, UUID[]), cart_offer_rule_covers(JSONB, JSONB),
            cart_offer_rule_availability(UUID, TEXT), cart_offer_running(UUID, UUID),
            cart_offer_scheduled(UUID, UUID), cart_offer_start_covered(UUID, TIMESTAMPTZ),
            cart_offer_classify(sales_rules),
            cart_offer_classify(sales_rules, UUID[]),
            cart_offer_unit_amount(NUMERIC, BOOLEAN, BOOLEAN, NUMERIC, NUMERIC, SMALLINT),
            tax_postal_zones(), tax_postcode_digits(TEXT),
            tax_sample_postcode(TEXT, TEXT[], TEXT[], INTEGER), tax_effective_rates(TEXT[]),
            cart_offer_universal_free(sales_rules) TO gelyan_app;
        GRANT EXECUTE ON FUNCTION cart_offer_take_guard(UUID[]),
            cart_offer_guard_products(UUID[], UUID[]), cart_offer_guard_order(TEXT, UUID),
            cart_offer_share_channel(UUID),
            cart_offer_publish_markets(UUID, BIGINT, BIGINT, JSONB),
            cart_offer_publish_keys(UUID, JSONB), cart_offer_mark_swept(UUID, BIGINT, BIGINT),
            cart_offer_block_channel(UUID, TEXT), cart_offer_set_steps(UUID, JSONB),
            cart_offer_record_defaults(JSONB, TIMESTAMPTZ) TO gelyan_app;
        GRANT SELECT ON cart_offer_runtime_defaults TO gelyan_app;
    END IF;
    -- `gelyan_privacy` is a member of `gelyan_app` (P1.3c): it reads what the application reads
    -- and can neither write nor erase commercial evidence. The projection writers also refuse it
    -- (`cart_offer_require_writer`), although it inherits their EXECUTE right. Who may consult the
    -- evidence is decided by the Admin marketing permissions.
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_privacy') THEN
        GRANT EXECUTE ON FUNCTION cart_offer_stock_state(BOOLEAN, BOOLEAN, NUMERIC, NUMERIC)
            TO gelyan_privacy;
    END IF;
END $$;

-- ============================================================================
-- 7b. Privacy access export (format 2.6)
-- ============================================================================
-- What the customer saw on each line of an included order: label, prior price, quantity,
-- reduction and resulting line amount. One array per item, in the item order of
-- `privacy_subject_data`. No rule, launch or line identifiers.

CREATE FUNCTION privacy_subject_cart_reductions(p_request_id UUID, p_actor UUID) RETURNS JSONB
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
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
    SELECT COALESCE(jsonb_object_agg(o.order_number, (
               SELECT COALESCE(jsonb_agg((
                   SELECT COALESCE(jsonb_agg(jsonb_build_object(
                              'label', rule.value ->> 'label',
                              'currency', share.value #>> '{amount,currency}',
                              'reference_unit_price', share.value #>> '{reference,unit_amount,amount}',
                              'discounted_quantity', share.value #>> '{reference,discounted_quantity}',
                              'discount_amount', share.value #>> '{amount,amount}',
                              'resulting_line_amount',
                                  share.value #>> '{reference,resulting_line_amount,amount}')
                              ORDER BY rule.ordinality), '[]'::jsonb)
                   FROM jsonb_array_elements(o.applied_rules_snapshot)
                        WITH ORDINALITY AS rule(value, ordinality)
                   CROSS JOIN LATERAL jsonb_array_elements(
                        CASE WHEN jsonb_typeof(rule.value -> 'line_shares') = 'array'
                             THEN rule.value -> 'line_shares' ELSE '[]'::jsonb END) AS share(value)
                   WHERE share.value ->> 'item_id' = i.id::text
                     AND jsonb_typeof(share.value -> 'reference') = 'object'
               ) ORDER BY i.id), '[]'::jsonb)
               FROM order_items i WHERE i.order_id = o.id)), '{}'::jsonb)
      INTO result
      FROM privacy_request_records r
      JOIN orders o ON o.id = r.record_id
     WHERE r.request_id = req.id
       AND r.record_type = 'order'
       AND r.decision = 'included'
       AND o.anonymized_at IS NULL;
    RETURN result;
END;
$$;

REVOKE ALL ON FUNCTION privacy_subject_cart_reductions(UUID, UUID) FROM PUBLIC;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_privacy') THEN
        GRANT EXECUTE ON FUNCTION privacy_subject_cart_reductions(UUID, UUID) TO gelyan_privacy;
    END IF;
END $$;

-- ============================================================================
-- 8. Start of the trusted epoch
-- ============================================================================
-- Nothing before this instant is inferred from today's rows. The state of every existing channel is
-- recorded as revision 1 when the migration commits.

INSERT INTO cart_offer_channels (channel_id, last_effective_at, trusted_since)
SELECT c.id, at, at FROM channels c, (SELECT cart_offer_clock() AS at) t;
INSERT INTO cart_offer_guards (writer, channel_id)
SELECT pg_current_xact_id(), channel_id FROM cart_offer_channels;
INSERT INTO cart_offer_dirty (writer, channel_id, kind, entity_key)
SELECT pg_current_xact_id(), c.channel_id, k.kind, k.entity_key
FROM cart_offer_channels c, LATERAL (
    SELECT 'context' AS kind, '*' AS entity_key
    UNION ALL SELECT 'tax', '*'
    UNION ALL SELECT 'product', '*'
    UNION ALL SELECT 'rule', r.id::text FROM sales_rules r WHERE r.channel_id = c.channel_id
    UNION ALL SELECT DISTINCT 'config', cv.module_id FROM config_values cv
              WHERE cart_offer_captures_config(cv.module_id, cv.path)) k;

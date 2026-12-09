-- Gelyan Sprint P1.2a Migration — Shipments, Immutable Invoices & Credit Memos
--
-- Scope (docs/specs/invoicing-and-credit-memos.md §2 & docs/04-data-model.md §6):
--   - Shipments: `shipments`, `shipment_items`, `shipment_tracks`, deferred-delivery retention
--     extension (`trg_shipments_extend_order_retention`), and GDPR anonymization scrubbing
--     integrated into `scrub_order_children_on_anonymization()`.
--   - Immutable Accounting Ledgers: `invoices`, `invoice_items`, `credit_memos`,
--     `credit_memo_items` with:
--       * `BEFORE INSERT` server-authoritative issuance stamp (`created_xid`, `issued_at = now()`,
--         fiscal-year-end + 10y `retention_until`).
--       * Same-transaction AND post-restore-safe line lock checking BOTH `created_xid` AND
--         `issued_at = now()`.
--       * `DEFERRABLE INITIALLY DEFERRED` consistency triggers verifying non-empty lines and
--         exact arithmetic totals at `COMMIT`.
--       * Strict JSONB whitelist header immutability trigger (blocks DELETE, enforces one-way
--         `NULL -> NOT NULL` sealing of `pdf_storage_key` + `pdf_sha256`, and coupled
--         post-retention GDPR anonymization of `anonymized_at` + `buyer_snapshot`).
--       * Unconditional line immutability (`BEFORE UPDATE OR DELETE`) and `BEFORE TRUNCATE`
--         statement triggers on all four accounting tables.
--       * Least-privilege `gelyan_app` revocations (`DELETE, TRUNCATE` on all 4 accounting tables
--         and `shipments`/`shipment_items`; `UPDATE` on `invoice_items` & `credit_memo_items`).
--   - Wire `payment_refunds.credit_memo_id` foreign key (`ON DELETE RESTRICT`).

-- ============================================================================
-- 1. Shipments (`shipments`, `shipment_items`, `shipment_tracks`)
-- ============================================================================

CREATE TABLE shipments (
    id                        UUID PRIMARY KEY DEFAULT uuidv7(),
    shipment_number           TEXT NOT NULL,
    legal_entity_id           UUID NOT NULL REFERENCES legal_entities(id) ON DELETE RESTRICT,
    order_id                  UUID NOT NULL REFERENCES orders(id) ON DELETE RESTRICT,
    source_code               TEXT NOT NULL DEFAULT 'default',
    carrier_code              TEXT NOT NULL,
    method_code               TEXT NOT NULL,
    pickup_point_snapshot     JSONB NULL,
    shipping_address_snapshot JSONB NOT NULL,
    status                    TEXT NOT NULL DEFAULT 'created'
                              CHECK (status IN ('created', 'shipped', 'in_transit', 'delivered', 'returned', 'canceled')),
    shipped_at                TIMESTAMPTZ NULL,
    delivered_at              TIMESTAMPTZ NULL,
    created_at                TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at                TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (legal_entity_id, shipment_number)
);

CREATE INDEX idx_shipments_order ON shipments (order_id);

-- Automatically extends orders.retention_until when delivery is recorded (Art. L213-1 deferred delivery rule).
CREATE OR REPLACE FUNCTION extend_order_retention_on_delivery() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
AS $$
BEGIN
    IF NEW.delivered_at IS NOT NULL THEN
        UPDATE orders
           SET retention_until = GREATEST(
                   retention_until,
                   (NEW.delivered_at AT TIME ZONE 'UTC' + interval '10 years') AT TIME ZONE 'UTC'
               ),
               updated_at = now()
         WHERE id = NEW.order_id
           AND anonymized_at IS NULL;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_shipments_extend_order_retention
    AFTER INSERT OR UPDATE OF delivered_at ON shipments
    FOR EACH ROW EXECUTE FUNCTION extend_order_retention_on_delivery();

CREATE TABLE shipment_items (
    id            UUID PRIMARY KEY DEFAULT uuidv7(),
    shipment_id   UUID NOT NULL REFERENCES shipments(id) ON DELETE RESTRICT,
    order_item_id UUID NOT NULL REFERENCES order_items(id) ON DELETE RESTRICT,
    qty           NUMERIC(16, 4) NOT NULL CHECK (qty > 0),
    UNIQUE (shipment_id, order_item_id)
);

CREATE INDEX idx_shipment_items_shipment ON shipment_items (shipment_id);
CREATE INDEX idx_shipment_items_order_item ON shipment_items (order_item_id);

CREATE TABLE shipment_tracks (
    id              UUID PRIMARY KEY DEFAULT uuidv7(),
    shipment_id     UUID NOT NULL REFERENCES shipments(id) ON DELETE CASCADE,
    carrier_code    TEXT NOT NULL,
    tracking_number TEXT NOT NULL,
    tracking_url    TEXT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX idx_shipment_tracks_shipment ON shipment_tracks (shipment_id);

-- Extend GDPR child-table scrubbing to cover shipments.shipping_address_snapshot & pickup_point_snapshot.
-- Runs SECURITY DEFINER so `gelyan_app` (which has UPDATE revoked on `order_items.attributes_snapshot`)
-- still scrubs all child PII atomically once `trg_orders_retention_guard` authorizes anonymization.
CREATE OR REPLACE FUNCTION scrub_order_children_on_anonymization() RETURNS TRIGGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = public, pg_temp
AS $$
BEGIN
    IF OLD.anonymized_at IS NULL AND NEW.anonymized_at IS NOT NULL THEN
        UPDATE order_items
           SET attributes_snapshot = '{}'::jsonb,
               extension_data = '{}'::jsonb
         WHERE order_id = NEW.id;

        UPDATE order_payments
           SET metadata = '{}'::jsonb,
               updated_at = now()
         WHERE order_id = NEW.id;

        UPDATE shipments
           SET shipping_address_snapshot = '{"anonymized": true}'::jsonb,
               pickup_point_snapshot = NULL,
               updated_at = now()
         WHERE order_id = NEW.id;
    END IF;
    RETURN NEW;
END;
$$;

-- ============================================================================
-- 2. Shared Hardened Accounting Trigger Functions
-- ============================================================================

-- Server-authoritative stamp on INSERT for invoices & credit_memos:
-- Forces created_xid, issued_at = now(), and fiscal-year-end + 10y retention_until.
CREATE OR REPLACE FUNCTION stamp_accounting_doc_issuance() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
AS $$
DECLARE
    v_min_retention TIMESTAMPTZ;
BEGIN
    NEW.created_xid := pg_current_xact_id();
    NEW.issued_at := now();
    v_min_retention := compute_statutory_retention_until(NEW.legal_entity_id, NEW.issued_at);
    IF NEW.retention_until IS NULL OR NEW.retention_until < v_min_retention THEN
        NEW.retention_until := v_min_retention;
    END IF;
    RETURN NEW;
END;
$$;

-- Hardened shared trigger for invoice and credit_memo HEADERS:
--   1. Blocks DELETE unconditionally.
--   2. Strict JSONB whitelist: any future column added via ALTER TABLE is immutable by default.
--   3. Enforces one-way NULL -> NOT NULL assignment on Factur-X pdf_storage_key & pdf_sha256 together.
--   4. Couples anonymized_at and buyer_snapshot atomically strictly after now() >= retention_until.
CREATE OR REPLACE FUNCTION enforce_accounting_doc_immutability() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
AS $$
DECLARE
    mutable_cols CONSTANT TEXT[] := ARRAY[
        'e_invoice_status',
        'e_invoice_external_id',
        'pdf_storage_key',
        'pdf_sha256',
        'anonymized_at',
        'buyer_snapshot'
    ];
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Accounting documents (%) are immutable and cannot be deleted', TG_TABLE_NAME
            USING ERRCODE = 'check_violation';
    END IF;

    IF (to_jsonb(NEW) - mutable_cols) IS DISTINCT FROM (to_jsonb(OLD) - mutable_cols) THEN
        RAISE EXCEPTION 'Accounting fields on % are immutable after issuance', TG_TABLE_NAME
            USING ERRCODE = 'check_violation';
    END IF;

    IF NEW.pdf_storage_key IS DISTINCT FROM OLD.pdf_storage_key
       OR NEW.pdf_sha256 IS DISTINCT FROM OLD.pdf_sha256 THEN
        IF OLD.pdf_storage_key IS NOT NULL OR OLD.pdf_sha256 IS NOT NULL THEN
            RAISE EXCEPTION 'Factur-X PDF reference on % is immutable once generated', TG_TABLE_NAME
                USING ERRCODE = 'check_violation';
        END IF;
        IF NEW.pdf_storage_key IS NULL OR NEW.pdf_sha256 IS NULL THEN
            RAISE EXCEPTION 'pdf_storage_key and pdf_sha256 must be populated together on %', TG_TABLE_NAME
                USING ERRCODE = 'check_violation';
        END IF;
    END IF;

    IF NEW.anonymized_at IS DISTINCT FROM OLD.anonymized_at
       OR NEW.buyer_snapshot IS DISTINCT FROM OLD.buyer_snapshot THEN
        IF OLD.anonymized_at IS NOT NULL THEN
            RAISE EXCEPTION 'Accounting document % is already anonymized', TG_TABLE_NAME
                USING ERRCODE = 'check_violation';
        END IF;
        IF NEW.anonymized_at IS NULL
           OR NEW.buyer_snapshot IS DISTINCT FROM '{"anonymized": true}'::jsonb THEN
            RAISE EXCEPTION 'anonymized_at and canonical buyer_snapshot placeholder must change together on %', TG_TABLE_NAME
                USING ERRCODE = 'check_violation';
        END IF;
        IF now() < OLD.retention_until THEN
            RAISE EXCEPTION 'Cannot anonymize % before statutory retention_until (%)', TG_TABLE_NAME, OLD.retention_until
                USING ERRCODE = 'check_violation';
        END IF;
    END IF;

    RETURN NEW;
END;
$$;

CREATE OR REPLACE FUNCTION forbid_accounting_line_mutation() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
AS $$
BEGIN
    RAISE EXCEPTION 'Accounting line table % is strictly immutable (no UPDATE or DELETE allowed)', TG_TABLE_NAME
        USING ERRCODE = 'check_violation';
END;
$$;

CREATE OR REPLACE FUNCTION forbid_accounting_truncate() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
AS $$
BEGIN
    RAISE EXCEPTION 'TRUNCATE is forbidden on immutable accounting table %', TG_TABLE_NAME
        USING ERRCODE = 'check_violation';
END;
$$;

-- ============================================================================
-- 3. Immutable Invoices (`invoices`, `invoice_items`)
-- ============================================================================

CREATE TABLE invoices (
    id                     UUID PRIMARY KEY DEFAULT uuidv7(),
    invoice_number         TEXT NOT NULL,
    legal_entity_id        UUID NOT NULL REFERENCES legal_entities(id) ON DELETE RESTRICT,
    order_id               UUID NOT NULL REFERENCES orders(id) ON DELETE RESTRICT,
    currency_code          CHAR(3) NOT NULL REFERENCES currencies(code) ON DELETE RESTRICT,
    seller_snapshot        JSONB NOT NULL,
    buyer_snapshot         JSONB NOT NULL,
    tax_breakdown_snapshot JSONB NOT NULL,
    subtotal_excl_tax      NUMERIC(19, 4) NOT NULL,
    discount_amount        NUMERIC(19, 4) NOT NULL DEFAULT 0,
    shipping_excl_tax      NUMERIC(19, 4) NOT NULL DEFAULT 0,
    shipping_tax_amount    NUMERIC(19, 4) NOT NULL DEFAULT 0,
    tax_amount             NUMERIC(19, 4) NOT NULL,
    rounding_amount        NUMERIC(19, 4) NOT NULL DEFAULT 0
                           CHECK (rounding_amount >= -0.01 AND rounding_amount <= 0.01),
    grand_total            NUMERIC(19, 4) NOT NULL,
    notes                  TEXT NULL,
    pdf_storage_key        TEXT NULL,
    pdf_sha256             TEXT NULL CHECK (pdf_sha256 IS NULL OR pdf_sha256 ~ '^[0-9a-f]{64}$'),
    e_invoice_status       TEXT NOT NULL DEFAULT 'not_submitted',
    e_invoice_external_id  TEXT NULL,
    created_xid            XID8 NOT NULL DEFAULT pg_current_xact_id(),
    retention_until        TIMESTAMPTZ NOT NULL,
    anonymized_at          TIMESTAMPTZ NULL,
    issued_at              TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK ((pdf_storage_key IS NULL) = (pdf_sha256 IS NULL)),
    CHECK (retention_until >= (issued_at AT TIME ZONE 'UTC' + interval '10 years') AT TIME ZONE 'UTC'),
    UNIQUE (legal_entity_id, invoice_number)
);

CREATE INDEX idx_invoices_order ON invoices (order_id);
CREATE INDEX idx_invoices_currency ON invoices (currency_code);
CREATE INDEX idx_invoices_legal_entity_issued ON invoices (legal_entity_id, issued_at DESC);

CREATE TRIGGER trg_invoices_stamp_issuance
    BEFORE INSERT ON invoices
    FOR EACH ROW EXECUTE FUNCTION stamp_accounting_doc_issuance();

CREATE TRIGGER trg_invoices_immutable
    BEFORE UPDATE OR DELETE ON invoices
    FOR EACH ROW EXECUTE FUNCTION enforce_accounting_doc_immutability();

CREATE TRIGGER trg_invoices_no_truncate
    BEFORE TRUNCATE ON invoices
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_accounting_truncate();

CREATE TABLE invoice_items (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    invoice_id          UUID NOT NULL REFERENCES invoices(id) ON DELETE RESTRICT,
    order_item_id       UUID NOT NULL REFERENCES order_items(id) ON DELETE RESTRICT,
    sku                 TEXT NOT NULL,
    product_name        TEXT NOT NULL,
    qty                 NUMERIC(16, 4) NOT NULL CHECK (qty > 0),
    unit_price_excl_tax NUMERIC(19, 4) NOT NULL,
    tax_rate            NUMERIC(7, 4) NOT NULL,
    vat_category_code   TEXT NOT NULL DEFAULT 'S'
                        CHECK (vat_category_code IN ('S', 'Z', 'E', 'AE', 'K', 'G', 'O')),
    row_tax_amount      NUMERIC(19, 4) NOT NULL,
    row_discount_amount NUMERIC(19, 4) NOT NULL DEFAULT 0,
    row_total_excl_tax  NUMERIC(19, 4) NOT NULL,
    row_total_incl_tax  NUMERIC(19, 4) NOT NULL
);

CREATE INDEX idx_invoice_items_invoice ON invoice_items (invoice_id);
CREATE INDEX idx_invoice_items_order_item ON invoice_items (order_item_id);

CREATE OR REPLACE FUNCTION enforce_invoice_item_same_tx() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
AS $$
DECLARE
    parent_xid       XID8;
    parent_issued_at TIMESTAMPTZ;
BEGIN
    SELECT created_xid, issued_at INTO parent_xid, parent_issued_at
      FROM invoices
     WHERE id = NEW.invoice_id;

    -- Checking BOTH created_xid AND issued_at = now() prevents post-restore XID reset abuse.
    IF parent_xid IS DISTINCT FROM pg_current_xact_id()
       OR parent_issued_at IS DISTINCT FROM now() THEN
        RAISE EXCEPTION 'Cannot add invoice_items to an already-issued or restored invoice %', NEW.invoice_id
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_invoice_items_same_tx
    BEFORE INSERT ON invoice_items
    FOR EACH ROW EXECUTE FUNCTION enforce_invoice_item_same_tx();

CREATE TRIGGER trg_invoice_items_immutable
    BEFORE UPDATE OR DELETE ON invoice_items
    FOR EACH ROW EXECUTE FUNCTION forbid_accounting_line_mutation();

CREATE TRIGGER trg_invoice_items_no_truncate
    BEFORE TRUNCATE ON invoice_items
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_accounting_truncate();

-- Deferred consistency trigger on invoices: rejects empty invoices or mismatched totals at COMMIT.
CREATE OR REPLACE FUNCTION verify_invoice_lines_and_totals() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
AS $$
DECLARE
    v_line_count     BIGINT;
    v_sum_excl_tax   NUMERIC(19, 4);
    v_sum_tax        NUMERIC(19, 4);
    v_expected_grand NUMERIC(19, 4);
BEGIN
    SELECT COUNT(*),
           COALESCE(SUM(row_total_excl_tax), 0),
           COALESCE(SUM(row_tax_amount), 0)
      INTO v_line_count, v_sum_excl_tax, v_sum_tax
      FROM invoice_items
     WHERE invoice_id = NEW.id;

    IF v_line_count < 1 THEN
        RAISE EXCEPTION 'Invoice % must have at least one invoice_items row before COMMIT', NEW.id
            USING ERRCODE = 'check_violation';
    END IF;
    IF v_sum_excl_tax <> NEW.subtotal_excl_tax THEN
        RAISE EXCEPTION 'Invoice % subtotal_excl_tax (%) does not match sum of lines (%)',
            NEW.id, NEW.subtotal_excl_tax, v_sum_excl_tax
            USING ERRCODE = 'check_violation';
    END IF;
    IF (v_sum_tax + NEW.shipping_tax_amount) <> NEW.tax_amount THEN
        RAISE EXCEPTION 'Invoice % tax_amount (%) does not match sum of line tax + shipping_tax_amount (%)',
            NEW.id, NEW.tax_amount, (v_sum_tax + NEW.shipping_tax_amount)
            USING ERRCODE = 'check_violation';
    END IF;
    v_expected_grand := NEW.subtotal_excl_tax - NEW.discount_amount + NEW.shipping_excl_tax + NEW.tax_amount + NEW.rounding_amount;
    IF NEW.grand_total <> v_expected_grand THEN
        RAISE EXCEPTION 'Invoice % grand_total (%) does not match computed header total (%)',
            NEW.id, NEW.grand_total, v_expected_grand
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NULL;
END;
$$;

CREATE CONSTRAINT TRIGGER trg_invoices_verify_lines
    AFTER INSERT ON invoices
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION verify_invoice_lines_and_totals();

-- ============================================================================
-- 4. Immutable Credit Memos (`credit_memos`, `credit_memo_items`) & Refund FK
-- ============================================================================

CREATE TABLE credit_memos (
    id                           UUID PRIMARY KEY DEFAULT uuidv7(),
    credit_memo_number           TEXT NOT NULL,
    legal_entity_id              UUID NOT NULL REFERENCES legal_entities(id) ON DELETE RESTRICT,
    order_id                     UUID NOT NULL REFERENCES orders(id) ON DELETE RESTRICT,
    invoice_id                   UUID NOT NULL REFERENCES invoices(id) ON DELETE RESTRICT,
    currency_code                CHAR(3) NOT NULL REFERENCES currencies(code) ON DELETE RESTRICT,
    seller_snapshot              JSONB NOT NULL,
    buyer_snapshot               JSONB NOT NULL,
    tax_breakdown_snapshot       JSONB NOT NULL,
    subtotal_excl_tax            NUMERIC(19, 4) NOT NULL,
    discount_amount              NUMERIC(19, 4) NOT NULL DEFAULT 0,
    shipping_excl_tax            NUMERIC(19, 4) NOT NULL DEFAULT 0,
    shipping_tax_amount          NUMERIC(19, 4) NOT NULL DEFAULT 0,
    adjustment_amount            NUMERIC(19, 4) NOT NULL DEFAULT 0,
    adjustment_tax_amount        NUMERIC(19, 4) NOT NULL DEFAULT 0,
    adjustment_tax_rate          NUMERIC(7, 4) NOT NULL DEFAULT 0 CHECK (adjustment_tax_rate >= 0),
    adjustment_vat_category_code TEXT NOT NULL DEFAULT 'S'
                                 CHECK (adjustment_vat_category_code IN ('S', 'Z', 'E', 'AE', 'K', 'G', 'O')),
    adjustment_label             TEXT NULL,
    reason                       TEXT NULL,
    tax_amount                   NUMERIC(19, 4) NOT NULL,
    grand_total                  NUMERIC(19, 4) NOT NULL CHECK (grand_total > 0),
    pdf_storage_key              TEXT NULL,
    pdf_sha256                   TEXT NULL CHECK (pdf_sha256 IS NULL OR pdf_sha256 ~ '^[0-9a-f]{64}$'),
    e_invoice_status             TEXT NOT NULL DEFAULT 'not_submitted',
    e_invoice_external_id        TEXT NULL,
    created_xid                  XID8 NOT NULL DEFAULT pg_current_xact_id(),
    retention_until              TIMESTAMPTZ NOT NULL,
    anonymized_at                TIMESTAMPTZ NULL,
    issued_at                    TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK ((pdf_storage_key IS NULL) = (pdf_sha256 IS NULL)),
    CHECK (adjustment_amount = 0 OR NULLIF(BTRIM(adjustment_label), '') IS NOT NULL),
    CHECK (retention_until >= (issued_at AT TIME ZONE 'UTC' + interval '10 years') AT TIME ZONE 'UTC'),
    UNIQUE (legal_entity_id, credit_memo_number)
);

CREATE INDEX idx_credit_memos_order ON credit_memos (order_id);
CREATE INDEX idx_credit_memos_invoice ON credit_memos (invoice_id);
CREATE INDEX idx_credit_memos_currency ON credit_memos (currency_code);
CREATE INDEX idx_credit_memos_legal_entity_issued ON credit_memos (legal_entity_id, issued_at DESC);

CREATE TRIGGER trg_credit_memos_stamp_issuance
    BEFORE INSERT ON credit_memos
    FOR EACH ROW EXECUTE FUNCTION stamp_accounting_doc_issuance();

CREATE TRIGGER trg_credit_memos_immutable
    BEFORE UPDATE OR DELETE ON credit_memos
    FOR EACH ROW EXECUTE FUNCTION enforce_accounting_doc_immutability();

CREATE TRIGGER trg_credit_memos_no_truncate
    BEFORE TRUNCATE ON credit_memos
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_accounting_truncate();

ALTER TABLE payment_refunds
    ADD CONSTRAINT fk_payment_refunds_credit_memo
    FOREIGN KEY (credit_memo_id) REFERENCES credit_memos(id) ON DELETE RESTRICT;

CREATE TABLE credit_memo_items (
    id                  UUID PRIMARY KEY DEFAULT uuidv7(),
    credit_memo_id      UUID NOT NULL REFERENCES credit_memos(id) ON DELETE RESTRICT,
    order_item_id       UUID NOT NULL REFERENCES order_items(id) ON DELETE RESTRICT,
    sku                 TEXT NOT NULL,
    product_name        TEXT NOT NULL,
    qty                 NUMERIC(16, 4) NOT NULL CHECK (qty > 0),
    unit_price_excl_tax NUMERIC(19, 4) NOT NULL,
    tax_rate            NUMERIC(7, 4) NOT NULL,
    vat_category_code   TEXT NOT NULL DEFAULT 'S'
                        CHECK (vat_category_code IN ('S', 'Z', 'E', 'AE', 'K', 'G', 'O')),
    row_tax_amount      NUMERIC(19, 4) NOT NULL,
    row_discount_amount NUMERIC(19, 4) NOT NULL DEFAULT 0,
    row_total_excl_tax  NUMERIC(19, 4) NOT NULL,
    row_total_incl_tax  NUMERIC(19, 4) NOT NULL,
    returned_to_stock   BOOLEAN NOT NULL DEFAULT FALSE
);

CREATE INDEX idx_credit_memo_items_cm ON credit_memo_items (credit_memo_id);
CREATE INDEX idx_credit_memo_items_order_item ON credit_memo_items (order_item_id);

CREATE OR REPLACE FUNCTION enforce_credit_memo_item_same_tx() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
AS $$
DECLARE
    parent_xid       XID8;
    parent_issued_at TIMESTAMPTZ;
BEGIN
    SELECT created_xid, issued_at INTO parent_xid, parent_issued_at
      FROM credit_memos
     WHERE id = NEW.credit_memo_id;

    IF parent_xid IS DISTINCT FROM pg_current_xact_id()
       OR parent_issued_at IS DISTINCT FROM now() THEN
        RAISE EXCEPTION 'Cannot add credit_memo_items to an already-issued or restored credit memo %', NEW.credit_memo_id
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_credit_memo_items_same_tx
    BEFORE INSERT ON credit_memo_items
    FOR EACH ROW EXECUTE FUNCTION enforce_credit_memo_item_same_tx();

CREATE TRIGGER trg_credit_memo_items_immutable
    BEFORE UPDATE OR DELETE ON credit_memo_items
    FOR EACH ROW EXECUTE FUNCTION forbid_accounting_line_mutation();

CREATE TRIGGER trg_credit_memo_items_no_truncate
    BEFORE TRUNCATE ON credit_memo_items
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_accounting_truncate();

CREATE OR REPLACE FUNCTION verify_credit_memo_lines_and_totals() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
AS $$
DECLARE
    v_line_count     BIGINT;
    v_sum_excl_tax   NUMERIC(19, 4);
    v_sum_tax        NUMERIC(19, 4);
    v_expected_grand NUMERIC(19, 4);
BEGIN
    SELECT COUNT(*),
           COALESCE(SUM(row_total_excl_tax), 0),
           COALESCE(SUM(row_tax_amount), 0)
      INTO v_line_count, v_sum_excl_tax, v_sum_tax
      FROM credit_memo_items
     WHERE credit_memo_id = NEW.id;

    IF v_line_count < 1 AND NEW.shipping_excl_tax <= 0 AND NEW.adjustment_amount = 0 THEN
        RAISE EXCEPTION 'Credit memo % must contain lines or a non-zero shipping/adjustment refund before COMMIT', NEW.id
            USING ERRCODE = 'check_violation';
    END IF;
    IF v_sum_excl_tax <> NEW.subtotal_excl_tax THEN
        RAISE EXCEPTION 'Credit memo % subtotal_excl_tax (%) does not match sum of lines (%)',
            NEW.id, NEW.subtotal_excl_tax, v_sum_excl_tax
            USING ERRCODE = 'check_violation';
    END IF;
    IF (v_sum_tax + NEW.shipping_tax_amount + NEW.adjustment_tax_amount) <> NEW.tax_amount THEN
        RAISE EXCEPTION 'Credit memo % tax_amount (%) does not match sum of line/shipping/adjustment taxes (%)',
            NEW.id, NEW.tax_amount, (v_sum_tax + NEW.shipping_tax_amount + NEW.adjustment_tax_amount)
            USING ERRCODE = 'check_violation';
    END IF;
    v_expected_grand := NEW.subtotal_excl_tax - NEW.discount_amount + NEW.shipping_excl_tax + NEW.adjustment_amount + NEW.tax_amount;
    IF NEW.grand_total <> v_expected_grand THEN
        RAISE EXCEPTION 'Credit memo % grand_total (%) does not match computed header total (%)',
            NEW.id, NEW.grand_total, v_expected_grand
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NULL;
END;
$$;

CREATE CONSTRAINT TRIGGER trg_credit_memos_verify_lines
    AFTER INSERT ON credit_memos
    DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION verify_credit_memo_lines_and_totals();

-- ============================================================================
-- 5. Least-Privilege Runtime Grants for `gelyan_app`
-- ============================================================================

DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_app') THEN
        REVOKE DELETE, TRUNCATE ON shipments, shipment_items FROM gelyan_app;
        REVOKE DELETE, TRUNCATE ON invoices, invoice_items, credit_memos, credit_memo_items FROM gelyan_app;
        REVOKE UPDATE ON invoice_items, credit_memo_items FROM gelyan_app;
    END IF;
END $$;

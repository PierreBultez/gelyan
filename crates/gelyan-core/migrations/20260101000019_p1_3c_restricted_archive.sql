-- P1.3c (1/4) — Customer addresses, restricted legal archive and accounting scrub.
--
-- Spec: docs/specs/withdrawal-privacy-and-transactional-emails.md §3 and §6 (G1, G2).
--
--   1. `customer_addresses` (blueprint §5) — erased with the operational profile.
--   2. Three data levels on orders: active (`restricted_at IS NULL`), restricted
--      (`restricted_at` set: verified erasure or end of ordinary purpose) and anonymised
--      (`anonymized_at` set). Row-level security closes every ordinary `gelyan_app` read of a
--      restricted order and its children (items, payments, history, shipments, documents,
--      refunds, alerts). Narrow, temporary and audited `archive_access_exceptions` reopen a
--      single order for an open delivery, refund, payment or dispute.
--   3. Privacy requests, verification challenges (no secret stored), record linkage, exports,
--      responses, recipient follow-up, privacy handler grants and an append-only audit trail.
--   4. Finite evidence periods for withdrawal and privacy files, reviewed holds, controlled
--      disposal of withdrawal declarations and SECURITY DEFINER disposal functions that recheck
--      the SQL clock, scope, holds and each record's own `retention_until` under lock.
--   5. An append-only erasure journal (identifiers only) replayed after a backup restore.

-- ============================================================================
-- 1. Customer addresses (P1 blueprint)
-- ============================================================================

CREATE TABLE customer_addresses (
    id              UUID PRIMARY KEY DEFAULT uuidv7(),
    customer_id     UUID NOT NULL REFERENCES customers(id) ON DELETE CASCADE,
    first_name      TEXT NOT NULL,
    last_name       TEXT NOT NULL,
    company         TEXT NULL,
    street_line1    TEXT NOT NULL,
    street_line2    TEXT NULL,
    city            TEXT NOT NULL,
    region          TEXT NULL,
    postcode        TEXT NOT NULL,
    country_code    CHAR(2) NOT NULL REFERENCES countries(code) ON DELETE RESTRICT,
    phone           TEXT NULL,
    is_default_bill BOOLEAN NOT NULL DEFAULT FALSE,
    is_default_ship BOOLEAN NOT NULL DEFAULT FALSE,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX idx_customer_addresses_customer ON customer_addresses (customer_id);
CREATE INDEX idx_customer_addresses_country ON customer_addresses (country_code);
REVOKE TRUNCATE, REFERENCES, TRIGGER ON customer_addresses FROM gelyan_app;

CREATE INDEX idx_customers_channel_email ON customers (channel_id, lower(email));
CREATE INDEX idx_orders_channel_email ON orders (channel_id, lower(customer_email));
CREATE INDEX idx_carts_customer_email ON carts (channel_id, lower(customer_email))
    WHERE customer_email IS NOT NULL;
CREATE INDEX idx_withdrawal_requests_email ON withdrawal_requests (store_id, lower(customer_email));

-- ============================================================================
-- 2. Restricted archive on orders
-- ============================================================================

ALTER TABLE orders
    ADD COLUMN restricted_at TIMESTAMPTZ NULL,
    ADD COLUMN restriction_reason TEXT NULL
        CHECK (restriction_reason IN ('erasure', 'purpose_ended')),
    ADD CONSTRAINT chk_orders_restriction_pair
        CHECK ((restricted_at IS NULL) = (restriction_reason IS NULL));
CREATE INDEX idx_orders_restricted ON orders (restricted_at) WHERE restricted_at IS NOT NULL;
CREATE INDEX idx_orders_retention_due ON orders (retention_until) WHERE anonymized_at IS NULL;
CREATE INDEX idx_invoices_retention_due ON invoices (retention_until) WHERE anonymized_at IS NULL;
CREATE INDEX idx_credit_memos_retention_due ON credit_memos (retention_until) WHERE anonymized_at IS NULL;

-- A restriction is one-way: an order never silently returns to ordinary operations.
CREATE FUNCTION guard_order_restriction() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF OLD.restricted_at IS NOT NULL AND (
        NEW.restricted_at IS DISTINCT FROM OLD.restricted_at
        OR NEW.restriction_reason IS DISTINCT FROM OLD.restriction_reason) THEN
        RAISE EXCEPTION 'order % is already restricted', OLD.id USING ERRCODE = '23514';
    END IF;
    IF OLD.restricted_at IS NULL AND NEW.restricted_at IS NOT NULL
       AND NEW.restricted_at <> transaction_timestamp() THEN
        RAISE EXCEPTION 'a restriction is stamped with the database clock' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_orders_restriction_guard BEFORE UPDATE OF restricted_at, restriction_reason ON orders
    FOR EACH ROW EXECUTE FUNCTION guard_order_restriction();

-- Temporary, audited and minimal reopening of ONE restricted order for an open purpose.
CREATE TABLE archive_access_exceptions (
    id          UUID PRIMARY KEY DEFAULT uuidv7(),
    order_id    UUID NOT NULL REFERENCES orders(id) ON DELETE RESTRICT,
    purpose     TEXT NOT NULL CHECK (purpose IN ('open_payment', 'open_delivery', 'open_refund', 'document_sealing', 'dispute')),
    reason      TEXT NOT NULL CHECK (length(reason) <= 2000 AND btrim(reason) <> ''),
    created_by  UUID NULL REFERENCES admin_users(id) ON DELETE RESTRICT,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT transaction_timestamp(),
    ends_at     TIMESTAMPTZ NOT NULL,
    closed_at   TIMESTAMPTZ NULL,
    close_reason TEXT NULL CHECK (close_reason IS NULL OR (length(close_reason) <= 2000 AND btrim(close_reason) <> '')),
    CHECK (ends_at > created_at AND ends_at <= created_at + interval '180 days'),
    CHECK ((closed_at IS NULL) = (close_reason IS NULL))
);
CREATE INDEX idx_archive_access_exceptions_order ON archive_access_exceptions (order_id)
    WHERE closed_at IS NULL;
CREATE INDEX idx_archive_access_exceptions_admin ON archive_access_exceptions (created_by);

-- SECURITY DEFINER: evaluated by the policies below without recursing into them.
-- An exception authorizes a particular transaction to carry out an operation. It never
-- changes visibility for ordinary reads on other connections or in later transactions.
CREATE TABLE archive_operation_transactions (
    xid xid8 NOT NULL,
    order_id UUID NOT NULL,
    PRIMARY KEY (xid, order_id)
);
REVOKE ALL ON archive_operation_transactions FROM gelyan_app;

CREATE FUNCTION privacy_finish_archive_operation() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    DELETE FROM archive_operation_transactions WHERE xid = NEW.xid AND order_id = NEW.order_id;
    RETURN NULL;
END;
$$;
REVOKE ALL ON FUNCTION privacy_finish_archive_operation() FROM PUBLIC;
CREATE CONSTRAINT TRIGGER trg_archive_operation_finish
    AFTER INSERT ON archive_operation_transactions DEFERRABLE INITIALLY DEFERRED
    FOR EACH ROW EXECUTE FUNCTION privacy_finish_archive_operation();

CREATE FUNCTION privacy_order_has_exception(p_order_id UUID) RETURNS BOOLEAN
LANGUAGE sql STABLE SECURITY DEFINER COST 500
SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT EXISTS (
        SELECT 1 FROM archive_operation_transactions t
        WHERE t.order_id = p_order_id AND t.xid = pg_current_xact_id_if_assigned()
    );
$$;

-- Open to ordinary operations: active, or restricted with a live exception.
CREATE FUNCTION privacy_order_open(p_order_id UUID) RETURNS BOOLEAN
LANGUAGE sql STABLE SECURITY DEFINER COST 500
SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT EXISTS (
        SELECT 1 FROM orders o WHERE o.id = p_order_id
          AND o.anonymized_at IS NULL
          AND (o.restricted_at IS NULL OR privacy_order_has_exception(o.id))
    );
$$;

-- Readable through ordinary paths: open, or already anonymised (no personal data left).
CREATE FUNCTION privacy_order_readable(p_order_id UUID) RETURNS BOOLEAN
LANGUAGE sql STABLE SECURITY DEFINER COST 500
SET search_path = pg_catalog, public, pg_temp AS $$
    SELECT EXISTS (
        SELECT 1 FROM orders o WHERE o.id = p_order_id
          AND (o.restricted_at IS NULL OR o.anonymized_at IS NOT NULL
               OR privacy_order_has_exception(o.id))
    );
$$;

REVOKE ALL ON FUNCTION privacy_order_has_exception(UUID), privacy_order_open(UUID),
    privacy_order_readable(UUID) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION privacy_order_has_exception(UUID), privacy_order_open(UUID),
    privacy_order_readable(UUID) TO gelyan_app;

-- Row-level security applies to the runtime role only; the owner (migrator, SECURITY DEFINER
-- disposal functions) is unaffected because the policies are not FORCEd.
ALTER TABLE orders ENABLE ROW LEVEL SECURITY;
CREATE POLICY orders_runtime_read ON orders FOR SELECT TO gelyan_app
    USING (restricted_at IS NULL OR anonymized_at IS NOT NULL OR privacy_order_has_exception(id));
CREATE POLICY orders_runtime_insert ON orders FOR INSERT TO gelyan_app
    WITH CHECK (restricted_at IS NULL);
CREATE POLICY orders_runtime_update ON orders FOR UPDATE TO gelyan_app
    USING (anonymized_at IS NULL AND (restricted_at IS NULL OR privacy_order_has_exception(id)))
    WITH CHECK (true);

DO $$
DECLARE
    t TEXT;
BEGIN
    FOREACH t IN ARRAY ARRAY['order_items', 'order_payments', 'order_status_history', 'shipments'] LOOP
        EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format(
            'CREATE POLICY %I ON %I FOR ALL TO gelyan_app USING (privacy_order_readable(order_id)) WITH CHECK (privacy_order_open(order_id))',
            t || '_runtime_scope', t);
    END LOOP;
END $$;

ALTER TABLE payment_alerts ENABLE ROW LEVEL SECURITY;
CREATE POLICY payment_alerts_runtime_scope ON payment_alerts FOR ALL TO gelyan_app
    USING (order_id IS NULL OR privacy_order_readable(order_id))
    WITH CHECK (order_id IS NULL OR privacy_order_open(order_id));

ALTER TABLE shipment_items ENABLE ROW LEVEL SECURITY;
CREATE POLICY shipment_items_runtime_scope ON shipment_items FOR ALL TO gelyan_app
    USING (EXISTS (SELECT 1 FROM shipments s WHERE s.id = shipment_id))
    WITH CHECK (EXISTS (SELECT 1 FROM shipments s WHERE s.id = shipment_id AND privacy_order_open(s.order_id)));
ALTER TABLE shipment_tracks ENABLE ROW LEVEL SECURITY;
CREATE POLICY shipment_tracks_runtime_scope ON shipment_tracks FOR ALL TO gelyan_app
    USING (EXISTS (SELECT 1 FROM shipments s WHERE s.id = shipment_id))
    WITH CHECK (EXISTS (SELECT 1 FROM shipments s WHERE s.id = shipment_id AND privacy_order_open(s.order_id)));

-- Accounting documents carry their own buyer snapshot: an anonymised order does not make a
-- younger, still personal document readable.
ALTER TABLE invoices ENABLE ROW LEVEL SECURITY;
CREATE POLICY invoices_runtime_scope ON invoices FOR ALL TO gelyan_app
    USING (anonymized_at IS NOT NULL OR privacy_order_open(order_id))
    WITH CHECK (privacy_order_open(order_id));
ALTER TABLE credit_memos ENABLE ROW LEVEL SECURITY;
CREATE POLICY credit_memos_runtime_scope ON credit_memos FOR ALL TO gelyan_app
    USING (anonymized_at IS NOT NULL OR privacy_order_open(order_id))
    WITH CHECK (privacy_order_open(order_id));
ALTER TABLE invoice_items ENABLE ROW LEVEL SECURITY;
CREATE POLICY invoice_items_runtime_scope ON invoice_items FOR ALL TO gelyan_app
    USING (EXISTS (SELECT 1 FROM invoices i WHERE i.id = invoice_id))
    WITH CHECK (EXISTS (SELECT 1 FROM invoices i WHERE i.id = invoice_id));
ALTER TABLE credit_memo_items ENABLE ROW LEVEL SECURITY;
CREATE POLICY credit_memo_items_runtime_scope ON credit_memo_items FOR ALL TO gelyan_app
    USING (EXISTS (SELECT 1 FROM credit_memos c WHERE c.id = credit_memo_id))
    WITH CHECK (EXISTS (SELECT 1 FROM credit_memos c WHERE c.id = credit_memo_id));
ALTER TABLE payment_refunds ENABLE ROW LEVEL SECURITY;
CREATE POLICY payment_refunds_runtime_scope ON payment_refunds FOR ALL TO gelyan_app
    USING (EXISTS (SELECT 1 FROM order_payments p WHERE p.id = order_payment_id))
    WITH CHECK (EXISTS (SELECT 1 FROM order_payments p WHERE p.id = order_payment_id AND privacy_order_open(p.order_id)));

-- Statutory retention must be extended even for a restricted order whose delivery is recorded.
CREATE OR REPLACE FUNCTION extend_order_retention_on_delivery() RETURNS TRIGGER
LANGUAGE plpgsql SECURITY DEFINER
SET search_path = pg_catalog, public, pg_temp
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
REVOKE ALL ON FUNCTION extend_order_retention_on_delivery() FROM PUBLIC;

-- Fiscal projections without personal data: legal aggregates (EU OSS threshold, cash
-- receipts) keep counting restricted orders. These views run with their owner's rights.
CREATE VIEW order_fiscal_facts AS
SELECT o.id, o.legal_entity_id, o.channel_id, o.store_id, o.created_at, o.order_status,
       o.payment_status, o.currency_code, o.base_currency_code, o.currency_rate,
       o.subtotal_excl_tax, o.shipping_excl_tax, o.total_paid, o.total_refunded,
       o.payment_settled_at, o.vat_destination_country, o.tax_breakdown_snapshot
FROM orders o;
CREATE VIEW order_item_quantity_facts AS
SELECT i.order_id, i.qty_ordered, i.qty_canceled FROM order_items i;
CREATE VIEW credit_memo_fiscal_facts AS
SELECT c.id, c.order_id, c.issued_at, c.subtotal_excl_tax, c.discount_amount,
       c.shipping_excl_tax, c.adjustment_amount
FROM credit_memos c;
REVOKE ALL ON order_fiscal_facts, order_item_quantity_facts, credit_memo_fiscal_facts FROM gelyan_app;
GRANT SELECT ON order_fiscal_facts, order_item_quantity_facts, credit_memo_fiscal_facts TO gelyan_app;

-- ============================================================================
-- 3. Accounting free text and child copies at anonymisation
-- ============================================================================

-- Free text on issued documents (`notes`, credit `reason`, `adjustment_label`) may carry
-- personal data. It stays as issued until the document's own `retention_until`, then is
-- replaced by a fixed placeholder in the same statement as the buyer snapshot.
CREATE OR REPLACE FUNCTION enforce_accounting_doc_immutability() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
AS $$
DECLARE
    mutable_cols CONSTANT TEXT[] := ARRAY[
        'e_invoice_status', 'e_invoice_external_id', 'pdf_storage_key', 'pdf_sha256',
        'anonymized_at', 'buyer_snapshot', 'notes', 'reason', 'adjustment_label'
    ];
    old_doc JSONB := to_jsonb(OLD);
    new_doc JSONB := to_jsonb(NEW);
    text_col TEXT;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Accounting documents (%) are immutable and cannot be deleted', TG_TABLE_NAME
            USING ERRCODE = 'check_violation';
    END IF;

    IF (new_doc - mutable_cols) IS DISTINCT FROM (old_doc - mutable_cols) THEN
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
        -- The same statement replaces any personal free text (compiled per table).
        IF TG_TABLE_NAME = 'invoices' THEN
            IF OLD.notes IS NOT NULL THEN NEW.notes := '[REDACTED]'; END IF;
        ELSE
            IF OLD.reason IS NOT NULL THEN NEW.reason := '[REDACTED]'; END IF;
            IF OLD.adjustment_label IS NOT NULL THEN NEW.adjustment_label := '[REDACTED]'; END IF;
        END IF;
        new_doc := to_jsonb(NEW);
    END IF;

    FOREACH text_col IN ARRAY ARRAY['notes', 'reason', 'adjustment_label'] LOOP
        IF (new_doc -> text_col) IS DISTINCT FROM (old_doc -> text_col) THEN
            IF OLD.anonymized_at IS NOT NULL OR NEW.anonymized_at IS NULL
               OR (new_doc ->> text_col) IS DISTINCT FROM '[REDACTED]' THEN
                RAISE EXCEPTION 'free text on % is replaced only by anonymisation', TG_TABLE_NAME
                    USING ERRCODE = 'check_violation';
            END IF;
        END IF;
    END LOOP;

    RETURN NEW;
END;
$$;


REVOKE UPDATE (anonymized_at) ON orders FROM gelyan_app;
REVOKE UPDATE (anonymized_at, buyer_snapshot) ON invoices, credit_memos FROM gelyan_app;

-- Only the owner-run GDPR transition may clear a frozen payment reference.
CREATE OR REPLACE FUNCTION enforce_order_payment_immutability() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    v_settled CONSTANT TEXT[] := ARRAY['captured', 'partially_refunded', 'refunded'];
BEGIN
    IF NEW.order_id IS DISTINCT FROM OLD.order_id
       OR NEW.attempt_number IS DISTINCT FROM OLD.attempt_number
       OR NEW.provider_code IS DISTINCT FROM OLD.provider_code
       OR NEW.method_title IS DISTINCT FROM OLD.method_title
       OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
        RAISE EXCEPTION 'Order payment % attempt identity is immutable', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;

    IF OLD.provider_transaction_id IS NOT NULL
       AND NEW.provider_transaction_id IS DISTINCT FROM OLD.provider_transaction_id
       AND NOT (current_user NOT IN ('gelyan_app', 'gelyan_privacy') AND NEW.provider_transaction_id IS NULL
                AND EXISTS (SELECT 1 FROM orders WHERE id = NEW.order_id AND anonymized_at IS NOT NULL)) THEN
        RAISE EXCEPTION 'Order payment % provider_transaction_id is immutable once recorded', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;

    IF OLD.status = ANY (v_settled) THEN
        -- A settled capture may only move forward through refunds; its cash record is frozen.
        IF NOT (NEW.status = ANY (v_settled))
           OR (OLD.status = 'refunded' AND NEW.status <> 'refunded')
           OR (OLD.status = 'partially_refunded' AND NEW.status = 'captured')
           OR NEW.currency_code IS DISTINCT FROM OLD.currency_code
           OR NEW.amount_captured IS DISTINCT FROM OLD.amount_captured
           OR NEW.amount_refunded < OLD.amount_refunded THEN
            RAISE EXCEPTION 'Order payment % is settled (%): its capture cannot be rewritten or reopened', OLD.id, OLD.status
                USING ERRCODE = 'check_violation';
        END IF;
    ELSIF NEW.status = 'pending' AND OLD.status <> 'pending' THEN
        RAISE EXCEPTION 'Order payment % cannot return to pending from %', OLD.id, OLD.status
            USING ERRCODE = 'check_violation';
    END IF;

    RETURN NEW;
END;
$$;

-- Shipment tracking numbers and refund metadata are scrubbed with the order.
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
           SET metadata = '{}'::jsonb, provider_transaction_id = NULL,
               updated_at = now()
         WHERE order_id = NEW.id;

        UPDATE shipments
           SET shipping_address_snapshot = '{"anonymized": true}'::jsonb,
               pickup_point_snapshot = NULL,
               updated_at = now()
         WHERE order_id = NEW.id;

        UPDATE shipment_tracks t
           SET tracking_number = 'ANONYMIZED', tracking_url = NULL
          FROM shipments s
         WHERE s.id = t.shipment_id AND s.order_id = NEW.id;

        UPDATE payment_refunds r
           SET metadata = jsonb_strip_nulls(jsonb_build_object(
                   'refund_mode', r.metadata ->> 'refund_mode', 'order_id', r.metadata ->> 'order_id')),
               updated_at = now()
          FROM order_payments p
         WHERE p.id = r.order_payment_id AND p.order_id = NEW.id;

        UPDATE payment_alerts SET details = '{}'::jsonb WHERE order_id = NEW.id;

        UPDATE email_outbox_recipients r
           SET recipient_email = NULL, erased_at = now()
          FROM email_outbox e
         WHERE e.id = r.email_id AND r.recipient_email IS NOT NULL
           AND e.payload ->> 'order_id' = NEW.id::text;
    END IF;
    RETURN NEW;
END;
$$;

-- `redact_order_history_comments` is SECURITY DEFINER and must also see restricted orders.
CREATE OR REPLACE FUNCTION redact_order_history_comments(p_order_id UUID)
RETURNS INTEGER
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = public, pg_temp
AS $$
DECLARE
    v_anonymized_at TIMESTAMPTZ;
    v_updated       INTEGER;
BEGIN
    SELECT anonymized_at INTO v_anonymized_at FROM orders WHERE id = p_order_id;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'Order % not found', p_order_id;
    END IF;
    IF v_anonymized_at IS NULL THEN
        RAISE EXCEPTION 'Cannot redact order_status_history comments before parent order % is anonymized', p_order_id;
    END IF;
    UPDATE order_status_history
       SET comment = '[REDACTED - GDPR]',
           comment_redacted_at = now()
     WHERE order_id = p_order_id
       AND comment IS NOT NULL
       AND comment_redacted_at IS NULL;
    GET DIAGNOSTICS v_updated = ROW_COUNT;
    RETURN v_updated;
END;
$$;

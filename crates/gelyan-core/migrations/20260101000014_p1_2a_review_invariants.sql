-- Follow migration 13 so installations that have already issued documents can upgrade.
ALTER TABLE orders ADD COLUMN shipping_vat_group JSONB, ADD COLUMN sale_tax_context JSONB;
ALTER TABLE order_items
    ADD COLUMN vat_group JSONB,
    ADD COLUMN qty_released_by_credit NUMERIC(16, 4) NOT NULL DEFAULT 0,
    ADD CHECK (qty_released_by_credit >= 0
        AND qty_released_by_credit <= qty_refunded
        AND qty_released_by_credit + qty_shipped + qty_canceled <= qty_ordered);
ALTER TABLE inventory_reservations ADD COLUMN shipment_item_id UUID REFERENCES shipment_items(id);
GRANT UPDATE (qty_released_by_credit) ON order_items TO gelyan_app;
CREATE INDEX idx_inventory_reservations_shipment_return
    ON inventory_reservations (shipment_item_id) WHERE shipment_item_id IS NOT NULL;
ALTER TABLE invoices ADD COLUMN shipping_vat_group JSONB;
ALTER TABLE invoice_items ADD COLUMN vat_group JSONB;
ALTER TABLE credit_memos ADD COLUMN shipping_vat_group JSONB;
ALTER TABLE credit_memo_items ADD COLUMN vat_group JSONB;

ALTER TABLE payment_refunds
    ADD COLUMN psp_attempt INTEGER NOT NULL DEFAULT 1 CHECK (psp_attempt > 0),
    ADD COLUMN psp_started_at TIMESTAMPTZ,
    ADD COLUMN psp_terminal BOOLEAN NOT NULL DEFAULT FALSE;

GRANT UPDATE (psp_attempt, psp_started_at, psp_terminal) ON payment_refunds TO gelyan_app;

-- A pre-upgrade job that may already have reached the PSP must keep its original resend window.
UPDATE payment_refunds pr SET psp_started_at = (
    SELECT min(j.created_at) FROM async_jobs j
    WHERE j.job_type = 'payment.execute_refund' AND j.attempts > 0
      AND j.payload->>'payment_refund_id' = pr.id::text
)
WHERE pr.credit_memo_id IS NOT NULL AND pr.status = 'pending' AND pr.provider_refund_id IS NULL;

ALTER TABLE invoice_items ADD CONSTRAINT chk_invoice_item_vat_arithmetic
    CHECK (row_tax_amount >= 0 AND row_total_incl_tax = row_total_excl_tax + row_tax_amount) NOT VALID;
ALTER TABLE credit_memo_items ADD CONSTRAINT chk_credit_memo_item_vat_arithmetic
    CHECK (row_tax_amount >= 0 AND row_total_incl_tax = row_total_excl_tax + row_tax_amount) NOT VALID;

CREATE UNIQUE INDEX idx_payment_refunds_unique_credit_memo
    ON payment_refunds (credit_memo_id) WHERE credit_memo_id IS NOT NULL;

CREATE OR REPLACE FUNCTION enforce_payment_refund_transitions() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
DECLARE
    retry BOOLEAN := OLD.credit_memo_id IS NOT NULL AND OLD.status = 'failed'
        AND OLD.psp_terminal AND NEW.status = 'pending'
        AND NEW.psp_attempt = OLD.psp_attempt + 1
        AND NEW.provider_refund_id IS NULL AND NEW.psp_started_at IS NULL
        AND NOT NEW.psp_terminal;
BEGIN
    IF (NEW.psp_attempt <> OLD.psp_attempt AND NOT retry)
       OR (NEW.status IS DISTINCT FROM OLD.status AND NOT (
           (OLD.status = 'pending' AND NEW.status IN ('succeeded', 'failed'))
           OR (OLD.status = 'failed' AND NEW.status = 'succeeded')
           OR retry
       )) THEN
        RAISE EXCEPTION 'Invalid transition for payment refund %', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;
    IF OLD.provider_refund_id IS NOT NULL
       AND NEW.provider_refund_id IS DISTINCT FROM OLD.provider_refund_id AND NOT retry THEN
        RAISE EXCEPTION 'Payment refund % provider_refund_id is immutable within an attempt', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$;

CREATE OR REPLACE FUNCTION stamp_accounting_doc_issuance() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
BEGIN
    IF NEW.pdf_storage_key IS NOT NULL OR NEW.pdf_sha256 IS NOT NULL
       OR NEW.anonymized_at IS NOT NULL OR NEW.buyer_snapshot = '{"anonymized": true}'::jsonb
       OR NEW.e_invoice_status <> 'not_submitted' OR NEW.e_invoice_external_id IS NOT NULL THEN
        RAISE EXCEPTION 'Accounting documents must be issued unsealed and unanonymized'
            USING ERRCODE = 'check_violation';
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM orders o WHERE o.id = NEW.order_id
          AND o.legal_entity_id = NEW.legal_entity_id AND o.currency_code = NEW.currency_code
          AND o.anonymized_at IS NULL
    ) THEN
        RAISE EXCEPTION 'Accounting document does not match an active order'
            USING ERRCODE = 'foreign_key_violation';
    END IF;
    IF TG_TABLE_NAME = 'credit_memos' THEN
        IF NOT EXISTS (
            SELECT 1 FROM invoices i WHERE i.id = NEW.invoice_id
              AND i.order_id = NEW.order_id
              AND i.legal_entity_id = NEW.legal_entity_id AND i.currency_code = NEW.currency_code
        ) THEN
            RAISE EXCEPTION 'Credit memo does not match its invoice'
                USING ERRCODE = 'foreign_key_violation';
        END IF;
    END IF;
    NEW.created_xid := pg_current_xact_id();
    NEW.issued_at := now();
    NEW.retention_until := compute_statutory_retention_until(NEW.legal_entity_id, NEW.issued_at);
    RETURN NEW;
END;
$$;

CREATE FUNCTION verify_accounting_line_reference() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
BEGIN
    IF TG_TABLE_NAME = 'invoice_items' THEN
        IF EXISTS (
            SELECT 1 FROM invoices i JOIN order_items oi ON oi.order_id = i.order_id
            WHERE i.id = NEW.invoice_id AND oi.id = NEW.order_item_id
        ) THEN
            RETURN NEW;
        END IF;
    ELSE
        IF EXISTS (
            SELECT 1 FROM credit_memos cm
            JOIN invoice_items ii ON ii.invoice_id = cm.invoice_id
            JOIN order_items oi ON oi.id = ii.order_item_id AND oi.order_id = cm.order_id
            WHERE cm.id = NEW.credit_memo_id AND oi.id = NEW.order_item_id
        ) THEN
            RETURN NEW;
        END IF;
    END IF;
    RAISE EXCEPTION 'Accounting line does not belong to its parent document'
        USING ERRCODE = 'foreign_key_violation';
END;
$$;

CREATE TRIGGER trg_invoice_items_reference
    BEFORE INSERT ON invoice_items FOR EACH ROW EXECUTE FUNCTION verify_accounting_line_reference();
CREATE TRIGGER trg_credit_memo_items_reference
    BEFORE INSERT ON credit_memo_items FOR EACH ROW EXECUTE FUNCTION verify_accounting_line_reference();

CREATE FUNCTION verify_credit_refund_reference() RETURNS TRIGGER
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        IF ROW(NEW.credit_memo_id, NEW.order_payment_id, NEW.provider_code, NEW.currency_code, NEW.amount)
            IS DISTINCT FROM
           ROW(OLD.credit_memo_id, OLD.order_payment_id, OLD.provider_code, OLD.currency_code, OLD.amount) THEN
            RAISE EXCEPTION 'Refund accounting references and amount are immutable'
                USING ERRCODE = 'check_violation';
        END IF;
        RETURN NEW;
    END IF;
    IF NEW.credit_memo_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM credit_memos cm JOIN order_payments op ON op.order_id = cm.order_id
        WHERE cm.id = NEW.credit_memo_id AND op.id = NEW.order_payment_id
          AND cm.currency_code = NEW.currency_code AND op.currency_code = NEW.currency_code
          AND op.provider_code = NEW.provider_code AND cm.grand_total = NEW.amount
    ) THEN
        RAISE EXCEPTION 'Refund does not match its credit memo and payment'
            USING ERRCODE = 'foreign_key_violation';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER trg_payment_refunds_credit_reference
    BEFORE INSERT OR UPDATE ON payment_refunds FOR EACH ROW EXECUTE FUNCTION verify_credit_refund_reference();

REVOKE INSERT, UPDATE ON invoices, credit_memos FROM gelyan_app;
GRANT INSERT (invoice_number, legal_entity_id, order_id, currency_code, seller_snapshot,
    buyer_snapshot, tax_breakdown_snapshot, subtotal_excl_tax, discount_amount, shipping_excl_tax,
    shipping_tax_amount, shipping_vat_group, tax_amount, rounding_amount, grand_total, notes)
    ON invoices TO gelyan_app;
GRANT INSERT (credit_memo_number, legal_entity_id, order_id, invoice_id, currency_code,
    seller_snapshot, buyer_snapshot, tax_breakdown_snapshot, subtotal_excl_tax, discount_amount,
    shipping_excl_tax, shipping_tax_amount, shipping_vat_group, adjustment_amount,
    adjustment_tax_amount, adjustment_tax_rate, adjustment_vat_category_code, adjustment_label,
    reason, tax_amount, grand_total)
    ON credit_memos TO gelyan_app;
GRANT UPDATE (buyer_snapshot, anonymized_at, pdf_storage_key, pdf_sha256, e_invoice_status,
    e_invoice_external_id) ON invoices, credit_memos TO gelyan_app;

CREATE FUNCTION order_has_only_untracked_shipments(p_order_id UUID) RETURNS BOOLEAN
LANGUAGE sql STABLE SET search_path = public, pg_temp AS $$
    SELECT EXISTS (
        SELECT 1 FROM shipments WHERE order_id = p_order_id AND status NOT IN ('canceled', 'created')
    ) AND NOT EXISTS (
        SELECT 1 FROM shipments s JOIN shipment_tracks st ON st.shipment_id = s.id
        WHERE s.order_id = p_order_id AND s.status <> 'canceled'
    ) AND NOT EXISTS (
        SELECT 1 FROM shipments WHERE order_id = p_order_id AND status = 'created'
    );
$$;

-- Recover even when P1.2a placeholder jobs have finished and been purged. The renderer
-- must seal one document idempotently and be active before this procedure is invoked.
CREATE FUNCTION enqueue_unsealed_facturx_documents() RETURNS BIGINT
LANGUAGE plpgsql SET search_path = public, pg_temp AS $$
DECLARE
    enqueued BIGINT;
BEGIN
    PERFORM pg_advisory_xact_lock(hashtextextended('gelyan:recover-facturx', 0));
    WITH unsealed AS (
        SELECT 'invoice' AS kind, id FROM invoices WHERE pdf_storage_key IS NULL
        UNION ALL
        SELECT 'credit_memo', id FROM credit_memos WHERE pdf_storage_key IS NULL
    )
    INSERT INTO async_jobs (queue, job_type, payload, max_attempts)
    SELECT 'default', 'accounting.render_facturx_pdf',
           jsonb_build_object('document_type', kind, 'document_id', id), 5
    FROM unsealed
    WHERE NOT EXISTS (
        SELECT 1 FROM async_jobs j
        WHERE j.job_type = 'accounting.render_facturx_pdf'
          AND j.status IN ('pending', 'processing')
          AND j.payload @> jsonb_build_object('document_type', kind, 'document_id', unsealed.id)
    );
    GET DIAGNOSTICS enqueued = ROW_COUNT;
    RETURN enqueued;
END;
$$;

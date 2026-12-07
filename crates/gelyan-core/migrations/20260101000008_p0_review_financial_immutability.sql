-- Gelyan P0 Review Hardening (Lot D) — Financial Immutability & Payment Follow-up
--
-- Scope (docs/04-data-model.md §8, "P0 review (Lot D)" row):
--   - M9:  cross-column CHECKs on `orders` settlement totals, BEFORE UPDATE guards freezing the
--          contractual/financial snapshot of `orders`, `order_items` and `order_payments` for EVERY
--          role (owner included), and column-scoped UPDATE grants (no DELETE / TRUNCATE) for
--          `gelyan_app` on those three tables, matching `payment_refunds`.
--   - m2:  one-way `payment_refunds.status` transitions (`pending -> succeeded | failed`,
--          `failed -> succeeded`), and an immutable `provider_refund_id` once recorded.
--   - m4:  a bank reference is unique per order (not install-wide); PSP transaction ids
--          (Stripe sessions) stay globally unique.
--   - m11: `payment_alerts` persists every `admin.alert_payment_anomaly` job so the Admin can see
--          and acknowledge it (the worker previously only logged it).
--
-- Zero P1 accounting/withdrawal tables (`invoices`, `credit_memos`, `shipments`, `withdrawal_requests`).

-- ============================================================================
-- M9 — `orders`: settlement totals stay within [0, grand_total]
-- ============================================================================

ALTER TABLE orders
    ADD CONSTRAINT chk_orders_total_paid_range
        CHECK (total_paid >= 0 AND total_paid <= grand_total),
    ADD CONSTRAINT chk_orders_total_refunded_range
        CHECK (total_refunded >= 0 AND total_refunded <= total_paid);

CREATE FUNCTION enforce_order_financial_immutability() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
AS $$
BEGIN
    IF NEW.order_number IS DISTINCT FROM OLD.order_number
       OR NEW.legal_entity_id IS DISTINCT FROM OLD.legal_entity_id
       OR NEW.channel_id IS DISTINCT FROM OLD.channel_id
       OR NEW.store_id IS DISTINCT FROM OLD.store_id
       OR NEW.currency_code IS DISTINCT FROM OLD.currency_code
       OR NEW.base_currency_code IS DISTINCT FROM OLD.base_currency_code
       OR NEW.currency_rate IS DISTINCT FROM OLD.currency_rate
       OR NEW.terms_accepted_at IS DISTINCT FROM OLD.terms_accepted_at
       OR NEW.terms_version IS DISTINCT FROM OLD.terms_version
       OR NEW.tax_breakdown_snapshot IS DISTINCT FROM OLD.tax_breakdown_snapshot
       OR NEW.subtotal_excl_tax IS DISTINCT FROM OLD.subtotal_excl_tax
       OR NEW.subtotal_incl_tax IS DISTINCT FROM OLD.subtotal_incl_tax
       OR NEW.discount_amount IS DISTINCT FROM OLD.discount_amount
       OR NEW.shipping_excl_tax IS DISTINCT FROM OLD.shipping_excl_tax
       OR NEW.shipping_incl_tax IS DISTINCT FROM OLD.shipping_incl_tax
       OR NEW.tax_amount IS DISTINCT FROM OLD.tax_amount
       OR NEW.grand_total IS DISTINCT FROM OLD.grand_total THEN
        RAISE EXCEPTION 'Order % financial snapshot (number, scope, currency, terms, totals, tax breakdown) is immutable', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;

    IF NEW.total_paid < OLD.total_paid OR NEW.total_refunded < OLD.total_refunded THEN
        RAISE EXCEPTION 'Order % settlement totals can only grow (refunds go through total_refunded)', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;

    IF OLD.payment_settled_at IS NOT NULL
       AND NEW.payment_settled_at IS DISTINCT FROM OLD.payment_settled_at THEN
        RAISE EXCEPTION 'Order % payment_settled_at is immutable once recorded', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;

    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_orders_financial_immutability
    BEFORE UPDATE ON orders
    FOR EACH ROW EXECUTE FUNCTION enforce_order_financial_immutability();

-- ============================================================================
-- M9 — `order_items`: the purchase-order line is frozen (L123-22 retention)
-- ============================================================================

CREATE FUNCTION enforce_order_item_immutability() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
AS $$
BEGIN
    IF NEW.order_id IS DISTINCT FROM OLD.order_id
       OR NEW.parent_item_id IS DISTINCT FROM OLD.parent_item_id
       OR NEW.product_type IS DISTINCT FROM OLD.product_type
       OR NEW.sku IS DISTINCT FROM OLD.sku
       OR NEW.product_name IS DISTINCT FROM OLD.product_name
       OR NEW.qty_ordered IS DISTINCT FROM OLD.qty_ordered
       OR NEW.unit_price_excl_tax IS DISTINCT FROM OLD.unit_price_excl_tax
       OR NEW.unit_price_incl_tax IS DISTINCT FROM OLD.unit_price_incl_tax
       OR NEW.tax_rate IS DISTINCT FROM OLD.tax_rate
       OR NEW.row_tax_amount IS DISTINCT FROM OLD.row_tax_amount
       OR NEW.row_discount_amount IS DISTINCT FROM OLD.row_discount_amount
       OR NEW.row_total_excl_tax IS DISTINCT FROM OLD.row_total_excl_tax
       OR NEW.row_total_incl_tax IS DISTINCT FROM OLD.row_total_incl_tax THEN
        RAISE EXCEPTION 'Order item % identity, quantity ordered and amounts are immutable', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;

    -- `products(id) ON DELETE SET NULL` may only detach the catalog link.
    IF NEW.product_id IS DISTINCT FROM OLD.product_id AND NEW.product_id IS NOT NULL THEN
        RAISE EXCEPTION 'Order item % product_id can only be detached (set to NULL)', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;

    -- The attribute snapshot can only be scrubbed by GDPR anonymization.
    IF NEW.attributes_snapshot IS DISTINCT FROM OLD.attributes_snapshot
       AND NEW.attributes_snapshot IS DISTINCT FROM '{}'::jsonb THEN
        RAISE EXCEPTION 'Order item % attributes_snapshot can only be scrubbed to {}', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;

    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_order_items_immutability
    BEFORE UPDATE ON order_items
    FOR EACH ROW EXECUTE FUNCTION enforce_order_item_immutability();

-- ============================================================================
-- M9 — `order_payments`: attempt identity frozen, settlement one-way
-- ============================================================================

ALTER TABLE order_payments
    ADD CONSTRAINT chk_order_payments_amounts_non_negative
        CHECK (amount_authorized >= 0 AND amount_captured >= 0 AND amount_refunded >= 0),
    ADD CONSTRAINT chk_order_payments_refunded_le_captured
        CHECK (amount_refunded <= amount_captured);

CREATE FUNCTION enforce_order_payment_immutability() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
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
       AND NEW.provider_transaction_id IS DISTINCT FROM OLD.provider_transaction_id THEN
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

CREATE TRIGGER trg_order_payments_immutability
    BEFORE UPDATE ON order_payments
    FOR EACH ROW EXECUTE FUNCTION enforce_order_payment_immutability();

-- ============================================================================
-- m2 — `payment_refunds`: one-way status transitions
-- ============================================================================

CREATE FUNCTION enforce_payment_refund_transitions() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
AS $$
BEGIN
    IF NEW.status IS DISTINCT FROM OLD.status
       AND NOT (
           (OLD.status = 'pending' AND NEW.status IN ('succeeded', 'failed'))
           OR (OLD.status = 'failed' AND NEW.status = 'succeeded')
       ) THEN
        RAISE EXCEPTION 'Payment refund % cannot transition from % to %', OLD.id, OLD.status, NEW.status
            USING ERRCODE = 'check_violation';
    END IF;

    IF OLD.provider_refund_id IS NOT NULL
       AND NEW.provider_refund_id IS DISTINCT FROM OLD.provider_refund_id THEN
        RAISE EXCEPTION 'Payment refund % provider_refund_id is immutable once recorded', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;

    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_payment_refunds_transitions
    BEFORE UPDATE ON payment_refunds
    FOR EACH ROW EXECUTE FUNCTION enforce_payment_refund_transitions();

-- ============================================================================
-- m4 — Bank references are unique per order, PSP transaction ids stay global
-- ============================================================================

DROP INDEX idx_order_payments_provider_tx;

CREATE UNIQUE INDEX idx_order_payments_provider_tx
    ON order_payments (provider_code, provider_transaction_id)
    WHERE provider_transaction_id IS NOT NULL AND provider_code <> 'bank_transfer';

CREATE UNIQUE INDEX idx_order_payments_bank_reference_per_order
    ON order_payments (order_id, provider_transaction_id)
    WHERE provider_transaction_id IS NOT NULL AND provider_code = 'bank_transfer';

-- ============================================================================
-- m11 — Persisted, acknowledgeable payment anomaly alerts
-- ============================================================================

CREATE TABLE payment_alerts (
    id                       UUID PRIMARY KEY DEFAULT uuidv7(),
    -- `async_jobs.id` of the `admin.alert_payment_anomaly` job: makes worker retries idempotent.
    -- No FK: housekeeping purges completed jobs while the alert must survive.
    source_job_id            UUID NOT NULL UNIQUE,
    order_id                 UUID NULL REFERENCES orders(id) ON DELETE RESTRICT,
    payment_refund_id        UUID NULL REFERENCES payment_refunds(id) ON DELETE RESTRICT,
    reason                   TEXT NOT NULL CHECK (reason ~ '^[a-z][a-z0-9_]{0,63}$'),
    details                  JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at               TIMESTAMPTZ NOT NULL DEFAULT now(),
    acknowledged_at          TIMESTAMPTZ NULL,
    acknowledged_by_admin_id UUID NULL REFERENCES admin_users(id) ON DELETE SET NULL,
    CHECK (acknowledged_by_admin_id IS NULL OR acknowledged_at IS NOT NULL)
);

CREATE INDEX idx_payment_alerts_open
    ON payment_alerts (created_at DESC)
    WHERE acknowledged_at IS NULL;
CREATE INDEX idx_payment_alerts_order ON payment_alerts (order_id);
CREATE INDEX idx_payment_alerts_refund ON payment_alerts (payment_refund_id);
CREATE INDEX idx_payment_alerts_admin ON payment_alerts (acknowledged_by_admin_id);

CREATE FUNCTION enforce_payment_alert_acknowledgement() RETURNS TRIGGER
LANGUAGE plpgsql
SET search_path = public, pg_temp
AS $$
BEGIN
    IF NEW.source_job_id IS DISTINCT FROM OLD.source_job_id
       OR NEW.order_id IS DISTINCT FROM OLD.order_id
       OR NEW.payment_refund_id IS DISTINCT FROM OLD.payment_refund_id
       OR NEW.reason IS DISTINCT FROM OLD.reason
       OR NEW.details IS DISTINCT FROM OLD.details
       OR NEW.created_at IS DISTINCT FROM OLD.created_at
       OR (OLD.acknowledged_at IS NOT NULL AND NEW.acknowledged_at IS DISTINCT FROM OLD.acknowledged_at) THEN
        RAISE EXCEPTION 'Payment alert % is append-only; only a first acknowledgement is allowed', OLD.id
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER trg_payment_alerts_acknowledgement
    BEFORE UPDATE ON payment_alerts
    FOR EACH ROW EXECUTE FUNCTION enforce_payment_alert_acknowledgement();

-- ============================================================================
-- Least-privilege runtime grants for `gelyan_app` (identical in prod & #[sqlx::test])
-- ============================================================================

DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_app') THEN
        REVOKE UPDATE, DELETE, TRUNCATE ON orders, order_items, order_payments FROM gelyan_app;

        -- Lifecycle axes, settlement, retention extension and the atomic GDPR anonymization set.
        GRANT UPDATE (
            order_status, payment_status, fulfillment_status, expires_at,
            total_paid, total_refunded, payment_settled_at, updated_at, retention_until,
            anonymized_at, contract_snapshot, customer_email, customer_first_name, customer_last_name,
            billing_address_snapshot, shipping_address_snapshot, pickup_point_snapshot,
            buyer_company_name, buyer_siren, buyer_vat_number, tracking_token_hash, extension_data
        ) ON orders TO gelyan_app;

        -- Quantity lifecycle (cancel, P1.2 invoices/shipments/credit memos) and GDPR scrubbing.
        GRANT UPDATE (
            qty_invoiced, qty_shipped, qty_refunded, qty_canceled, attributes_snapshot, extension_data
        ) ON order_items TO gelyan_app;

        -- Attempt lifecycle: PSP reference, settlement, status and diagnostics.
        GRANT UPDATE (
            provider_transaction_id, currency_code, amount_authorized, amount_captured,
            amount_refunded, status, metadata, updated_at
        ) ON order_payments TO gelyan_app;

        REVOKE UPDATE, DELETE, TRUNCATE ON payment_alerts FROM gelyan_app;
        GRANT SELECT, INSERT ON payment_alerts TO gelyan_app;
        GRANT UPDATE (acknowledged_at, acknowledged_by_admin_id) ON payment_alerts TO gelyan_app;
    END IF;
END $$;

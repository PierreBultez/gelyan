-- Gelyan P0 Review Hardening (Lot C) — VAT Territory & Sequences
--
-- Scope (docs/04-data-model.md §8, "P0 review (Lot C)" row):
--   - S1:  `orders.vat_destination_country` persists the effective EU VAT destination computed by
--          `resolve_vat_territory` at checkout (`MC` -> `FR`, `GB BT*` -> `XI`, NULL outside the EU
--          VAT territory). The EU OSS counter reads it instead of duplicating the territory rules in
--          SQL. Frozen with the rest of the financial snapshot (`trg_orders_financial_immutability`).
--   - M4 / m13: the one-time backfill below applies the corrected rules (FR + 97xxx/98xxx outside
--          Monaco, Campione d'Italia 22061, Åland typed as FI + 22xxx) to orders placed before it.
--   - S4:  `sequences.fiscal_year` is renamed `calendar_year`: order numbers restart every calendar
--          year in the legal entity's timezone, independently of its fiscal year-end.
--
-- Zero P1 accounting/withdrawal tables (`invoices`, `credit_memos`, `shipments`, `withdrawal_requests`).

-- ============================================================================
-- S1 — Persisted effective EU VAT destination
-- ============================================================================

ALTER TABLE orders
    ADD COLUMN vat_destination_country CHAR(2) NULL
        CHECK (vat_destination_country ~ '^[A-Z]{2}$');

-- One-time backfill (frozen historical logic; new orders get the value from Rust at checkout).
WITH addr AS (
    SELECT
        o.id,
        UPPER(BTRIM(COALESCE(
            o.shipping_address_snapshot->>'country_code',
            o.billing_address_snapshot->>'country_code',
            ''
        ))) AS cc,
        UPPER(REGEXP_REPLACE(
            COALESCE(o.shipping_address_snapshot->>'postcode', o.billing_address_snapshot->>'postcode', ''),
            '[\s-]+', '', 'g'
        )) AS pc
    FROM orders o
    WHERE o.anonymized_at IS NULL
)
UPDATE orders o
SET vat_destination_country = CASE
        WHEN a.cc = 'MC' THEN 'FR'
        WHEN a.cc = 'XI' OR (a.cc = 'GB' AND a.pc LIKE 'BT%') THEN 'XI'
        WHEN (a.cc = 'FR' AND (a.pc LIKE '97%' OR a.pc LIKE '98%') AND a.pc NOT LIKE '980%')
          OR (a.cc = 'ES' AND (a.pc LIKE '35%' OR a.pc LIKE '38%' OR a.pc LIKE '51%' OR a.pc LIKE '52%'))
          OR (a.cc = 'IT' AND a.pc IN ('23041', '22061'))
          OR (a.cc = 'DE' AND a.pc IN ('27498', '78266'))
          OR (a.cc = 'GR' AND a.pc = '63086')
          OR (a.cc = 'FI' AND (a.pc LIKE '22%' OR a.pc LIKE 'AX%'))
        THEN NULL
        WHEN c.is_eu_vat_territory THEN a.cc
        ELSE NULL
    END
FROM addr a
LEFT JOIN countries c ON c.code = a.cc
WHERE o.id = a.id;

CREATE OR REPLACE FUNCTION enforce_order_financial_immutability() RETURNS TRIGGER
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
       OR NEW.vat_destination_country IS DISTINCT FROM OLD.vat_destination_country
       OR NEW.subtotal_excl_tax IS DISTINCT FROM OLD.subtotal_excl_tax
       OR NEW.subtotal_incl_tax IS DISTINCT FROM OLD.subtotal_incl_tax
       OR NEW.discount_amount IS DISTINCT FROM OLD.discount_amount
       OR NEW.shipping_excl_tax IS DISTINCT FROM OLD.shipping_excl_tax
       OR NEW.shipping_incl_tax IS DISTINCT FROM OLD.shipping_incl_tax
       OR NEW.tax_amount IS DISTINCT FROM OLD.tax_amount
       OR NEW.grand_total IS DISTINCT FROM OLD.grand_total THEN
        RAISE EXCEPTION 'Order % financial snapshot (number, scope, currency, terms, totals, tax breakdown, VAT destination) is immutable', OLD.id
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

-- The OSS counter filters on the persisted destination; keep the partial index aligned with
-- `compute_oss_totals_tx` (confirmed / on_hold / completed, paid or partially refunded).
DROP INDEX idx_orders_oss_legal_entity_created_at;
CREATE INDEX idx_orders_oss_legal_entity_created_at
    ON orders (legal_entity_id, created_at)
    WHERE order_status IN ('confirmed', 'on_hold', 'completed')
      AND payment_status IN ('paid', 'partially_refunded')
      AND vat_destination_country IS NOT NULL;

-- ============================================================================
-- S4 — `sequences.fiscal_year` is a calendar year
-- ============================================================================

ALTER TABLE sequences RENAME COLUMN fiscal_year TO calendar_year;
ALTER TABLE sequences
    RENAME CONSTRAINT sequences_legal_entity_id_entity_type_fiscal_year_key
    TO sequences_legal_entity_id_entity_type_calendar_year_key;
COMMENT ON COLUMN sequences.calendar_year IS
    'Calendar year in legal_entities.timezone (jiff). Not the fiscal year: invoice series (P1.2) decide their own period.';

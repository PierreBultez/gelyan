-- Gelyan P0 Review Hardening (Lot E) — Cart GDPR Tier 1 & Cart Purge
--
-- Scope (docs/04-data-model.md §8, "P0 review (Lot E)" row):
--   - M6: a converted cart no longer keeps any personal data. `orders` is the single legal source
--         of truth (billing/shipping snapshots, e-mail, contract snapshot) and is anonymized after
--         its statutory `retention_until`; a cart copy of the same PII escaped that mechanism.
--         * one-time backfill scrubbing the PII columns, the extension data and the lines
--           (`cart_items.custom_options` may carry a personalisation such as a name) of every cart
--           already converted before this migration;
--         * `chk_carts_converted_no_pii` turns the rule into a database invariant;
--         * two partial indexes serve the hourly `purge_housekeeping` DELETE of aged
--           converted/abandoned carts and long-expired active carts.
--
-- `orders.cart_id REFERENCES carts(id) ON DELETE SET NULL` is executed by PostgreSQL's
-- referential-integrity trigger as the owner of `orders`, so `gelyan_app` needs no UPDATE grant
-- on `orders.cart_id`; `trg_orders_retention_guard` and `trg_orders_financial_immutability` do
-- not watch `cart_id`, including on anonymized orders (covered by `review_lot_e_gdpr_carts.rs`).
--
-- Zero P1 accounting/withdrawal tables (`invoices`, `credit_memos`, `shipments`, `withdrawal_requests`).

-- ============================================================================
-- M6 — One-time scrub of carts converted before this migration
-- ============================================================================

DELETE FROM cart_items
WHERE cart_id IN (SELECT id FROM carts WHERE status = 'converted');

UPDATE carts
SET customer_email = NULL,
    billing_address = NULL,
    shipping_address = NULL,
    pickup_point_snapshot = NULL,
    extension_data = '{}'::jsonb,
    updated_at = now()
WHERE status = 'converted'
  AND (
      customer_email IS NOT NULL
      OR billing_address IS NOT NULL
      OR shipping_address IS NOT NULL
      OR pickup_point_snapshot IS NOT NULL
      OR extension_data IS DISTINCT FROM '{}'::jsonb
  );

-- ============================================================================
-- M6 — Converted carts hold no personal data (database invariant)
-- ============================================================================

ALTER TABLE carts
    ADD CONSTRAINT chk_carts_converted_no_pii
        CHECK (
            status <> 'converted'
            OR (
                customer_email IS NULL
                AND billing_address IS NULL
                AND shipping_address IS NULL
                AND pickup_point_snapshot IS NULL
            )
        );

-- ============================================================================
-- M6 — Purge access paths for `purge_housekeeping`
-- ============================================================================

-- Converted / abandoned carts, purged once `updated_at` (conversion time) is older than the
-- housekeeping retention window.
CREATE INDEX idx_carts_closed_updated
    ON carts (updated_at)
    WHERE status IN ('converted', 'abandoned');

-- Active carts, purged once `expires_at` is older than the same window.
CREATE INDEX idx_carts_active_expires
    ON carts (expires_at)
    WHERE status = 'active';

-- Gelyan Sprint 4 Migration — EN 16931 Tax Categories, Webhook Idempotency & PSP Refund Ledger
--
-- Scope (strictly Sprint 4 per docs/04-data-model.md §8 & docs/specs/vat-and-rounding.md §2.3.1):
--   - `webhook_events`: incoming PSP webhook idempotency ledger (`UNIQUE (provider_code, external_event_id)`)
--   - `payment_refunds`: PSP refund ledger for Stripe late-webhook / overpayment guard & manual late-wire recovery
--     (`credit_memo_id` nullable without FK yet; FK to `credit_memos` is added in P1.2)
--   - `ALTER TABLE tax_classes`: EN 16931 `vat_category_code` (`S`, `Z`, `E`), `exemption_mention` (BT-120),
--     and `exemption_reason_code` (BT-121, CEF VATEX)
--
-- Zero P1 accounting/withdrawal tables (`invoices`, `invoice_items`, `credit_memos`, `credit_memo_items`,
-- `shipments`, `withdrawal_requests`, etc.).
-- Least-privilege runtime DML grants for `gelyan_app` are inherited from Migration 1's
-- `ALTER DEFAULT PRIVILEGES`, with `DELETE` and `TRUNCATE` explicitly revoked on the new ledgers.

-- ============================================================================
-- Domain B (Sprint 4) — EN 16931 Tax Class Category & Exemption Metadata
-- ============================================================================

ALTER TABLE tax_classes
    ADD COLUMN vat_category_code     CHAR(1) NULL
        CHECK (vat_category_code IN ('S', 'Z', 'E')),
    ADD COLUMN exemption_mention     TEXT NULL,   -- BT-120 (e.g. 'Exonération de TVA, art. 261 du CGI')
    ADD COLUMN exemption_reason_code TEXT NULL,   -- BT-121 (CEF VATEX code list, e.g. 'VATEX-EU-132')
    ADD CHECK (class_type = 'product' OR vat_category_code IS NULL),
    ADD CHECK (vat_category_code IS DISTINCT FROM 'E' OR NULLIF(BTRIM(exemption_mention), '') IS NOT NULL),
    ADD CHECK (exemption_reason_code IS NULL OR exemption_reason_code ~ '^VATEX-[A-Z]{2}-[A-Z0-9-]+$');

-- Backfill already-seeded standard product tax classes when migrating an existing database.
UPDATE tax_classes
   SET vat_category_code = 'S',
       exemption_mention = NULL,
       exemption_reason_code = NULL
 WHERE class_type = 'product'
   AND code IN (
       'product_standard',
       'product_reduced_10',
       'product_reduced_5_5',
       'product_super_reduced_2_1'
   )
   AND vat_category_code IS NULL;

UPDATE tax_classes
   SET vat_category_code = 'E',
       exemption_mention = 'Exonération de TVA, art. 261 du CGI',
       exemption_reason_code = 'VATEX-EU-132'
 WHERE class_type = 'product'
   AND code = 'product_exempt'
   AND vat_category_code IS NULL;

-- ============================================================================
-- Domain D (Sprint 4) — PSP Refund Ledger (`payment_refunds`)
-- ============================================================================

CREATE TABLE payment_refunds (
    id                 UUID PRIMARY KEY DEFAULT uuidv7(),
    order_payment_id   UUID NOT NULL REFERENCES order_payments(id) ON DELETE RESTRICT,
    credit_memo_id     UUID NULL,               -- FK -> credit_memos(id) added in P1.2
    provider_code      TEXT NOT NULL,
    provider_refund_id TEXT NULL,
    currency_code      CHAR(3) NOT NULL REFERENCES currencies(code) ON DELETE RESTRICT,
    amount             NUMERIC(19, 4) NOT NULL CHECK (amount > 0),
    status             TEXT NOT NULL CHECK (status IN ('pending', 'succeeded', 'failed')),
    metadata           JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at         TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX idx_payment_refunds_payment ON payment_refunds (order_payment_id);
CREATE INDEX idx_payment_refunds_credit_memo ON payment_refunds (credit_memo_id);
CREATE INDEX idx_payment_refunds_currency ON payment_refunds (currency_code);
CREATE UNIQUE INDEX idx_payment_refunds_provider_id
    ON payment_refunds (provider_code, provider_refund_id)
    WHERE provider_refund_id IS NOT NULL;

-- ============================================================================
-- Domain E (Sprint 4) — Incoming PSP Webhook Idempotency Ledger
-- ============================================================================

CREATE TABLE webhook_events (
    id                UUID PRIMARY KEY DEFAULT uuidv7(),
    provider_code     TEXT NOT NULL,
    external_event_id TEXT NOT NULL,
    event_type        TEXT NOT NULL,
    payload           JSONB NOT NULL,
    processed_at      TIMESTAMPTZ NULL,
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (provider_code, external_event_id)
);

-- Runtime role `gelyan_app` can SELECT / INSERT / UPDATE these ledgers, never DELETE or TRUNCATE them.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'gelyan_app') THEN
        REVOKE DELETE, TRUNCATE ON payment_refunds, webhook_events FROM gelyan_app;
    END IF;
END $$;

# Gelyan Specification — Immutable Factur-X Invoicing (PDF/A-3 + XMP), Credit Memos & Shipments (P1.2)

> **Status**: Normative Specification (Pre-P1.2 Gate — Clean Room)  
> **Target Crates & Apps**: `gelyan-types` · `gelyan-ext` · `gelyan-core` · `gelyan-api` · `gelyan-payment-stripe` · `gelyan-payment-bank-transfer` · `gelyan-cli` · `apps/admin`  
> **Cross-References**: [sources.md](../../sources.md) · [01-vision-and-scope.md](../01-vision-and-scope.md) · [02-feature-inventory-and-priorities.md](../02-feature-inventory-and-priorities.md) · [03-technical-architecture.md](../03-technical-architecture.md) · [04-data-model.md](../04-data-model.md) · [05-roadmap-and-sprints.md](../05-roadmap-and-sprints.md) · [vat-and-rounding.md](vat-and-rounding.md) · [checkout-and-payment-state-machine.md](checkout-and-payment-state-machine.md) · [configurable-products-and-swatches.md](configurable-products-and-swatches.md) · [gelyan-admin/README.md](../design/gelyan-admin/README.md)  
> **Public Standards & Functional References**: Adobe Commerce / Magento Open Source Public Functional Documentation (`experienceleague.adobe.com/en/docs/commerce`: Order Management, Invoices, Shipments, Credit Memos) · European Standard EN 16931-1 / UN/CEFACT CII D16B · FNFE-MPE Factur-X 1.07 (`EN 16931` / COMFORT profile, PDF/A-3b + XMP extension schema) · CEF VATEX Code List (`VATEX-FR-FRANCHISE`) · DGFiP External Specifications v3.2 · AFNOR XP Z12-013 · French Code de commerce Art. L123-22 · French Code de la consommation Art. L213-1 · French CGI Art. 289 & Art. 293 B · `krilla` PDF/A-3 documentation · WCAG 2.1 AA / RGAA · RFC 9457 · RFC 2119.

---

## 0. Purpose, Normative Conventions & Clean Room Notice

This specification defines the **normative data model, PostgreSQL 18+ immutability triggers, domain workflows, stock-deduction & restocking rules, EN 16931 Factur-X XML/PDF/A-3/XMP pipeline, `EInvoicingProvider` & online/offline refund contracts, Admin API endpoints, and Admin UX/accessibility rules** for **Phase P1.2 (Factur-X Invoicing, Credit Memos & Shipments)** in **Gelyan**.

- The keywords **MUST**, **MUST NOT**, **REQUIRED**, **SHALL**, **SHOULD**, and **MAY** are interpreted as described in RFC 2119.
- **Clean Room Notice**: This specification is authored strictly from approved public functional documentation and official European/French standards listed in [sources.md](../../sources.md) and Gelyan's locked architectural documents (`docs/01`–`05`). No `magento/magento2` PHP source code was consulted. Legacy Magento identifiers (`increment_id`, `holded`, `base_grand_total`, `sales_invoice`, `sales_creditmemo`, `sales_shipment`, `adjustment_positive`, `adjustment_negative`, etc.) MUST NEVER appear in Gelyan code, SQL, or APIs. Gelyan uses original domain names (`invoices`, `invoice_number`, `credit_memos`, `credit_memo_number`, `shipments`, `shipment_number`, `adjustment_amount`, `return_to_stock`).

### 0.1. Locked Owner Decisions (2026-12-09)

1. **Factur-X Profile (`EN 16931` / COMFORT)**: Every invoice (`TypeCode = 380`) and credit memo (`TypeCode = 381`) generated in P1.2 MUST target the **Factur-X 1.07 `EN 16931` (COMFORT)** profile (`urn:cen.eu:en16931:2017`) embedded in a **PDF/A-3b** container with a compliant **Factur-X XMP extension schema**.
2. **Automatic Invoicing on Payment (Configurable)**: By default (`core_sales_invoicing.auto_invoice_on_payment = true`, scope `Channel`), Gelyan automatically issues a full invoice in the same settlement flow when payment is confirmed (Stripe `checkout.session.completed` or Admin bank-transfer confirmation). Merchants who prefer manual or partial invoicing MAY disable this flag per channel.
3. **Asynchronous Factur-X PDF Sealing**: Accounting header/line insertion and gapless annual sequence allocation MUST happen synchronously in a single ACID SQL transaction, which enqueues an `async_jobs` task (`accounting.render_facturx_pdf`). The worker renders the EN 16931 XML + PDF/A-3b + XMP, writes the artifact to private `MediaStorage`, and performs the one-way `NULL → NOT NULL` seal of `pdf_storage_key` and `pdf_sha256`. Transient rendering failures retry cleanly without ever losing or renumbering an issued document.
4. **Credit Memo Shipping & Tax-Explicit Adjustments**: Credit memos MUST support full or partial shipping refunds plus optional positive (goodwill) or negative (retained fee) adjustments (`adjustment_amount`), always paired with an explicit tax class/rate (defaulting to the invoice's majority VAT rate, or `0%` exempt under Art. 293 B CGI) so every credit memo remains 100% EN 16931 / Schematron compliant.
5. **Three-Sprint Delivery Split**: P1.2 is delivered across three sequential sprints:
   - **Sprint P1.2a** — Backend Shipments, Invoices, Credit Memos, Refund Wiring & Hardened SQL Migrations.
   - **Sprint P1.2b** — Factur-X Engine (EN 16931 CII XML + `krilla` PDF/A-3b + XMP Post-Processor + CI Validator + `EInvoicingProvider`).
   - **Sprint P1.2c** — Admin Angular v22 Screens (Order Detail tabs/dialogs, PDF download, Dashboard `next_action`, E2E + axe WCAG 2.1 AA).

---

## 1. Domain Overview & Orthogonal Order Lifecycle Integration

Gelyan models every order on three orthogonal axes (`checkout-and-payment-state-machine.md §1`):
- `order_status`: `draft`, `pending`, `confirmed`, `completed`, `canceled`, `on_hold`
- `payment_status`: `unpaid`, `pending`, `authorized`, `paid`, `partially_refunded`, `refunded`, `failed`
- `fulfillment_status`: `unfulfilled`, `partially_shipped`, `shipped`, `delivered`, `returned`

P1.2 unlocks the full post-payment lifecycle without breaking any P0 invariant:

### 1.1. Post-Payment Document Relationships

```mermaid
flowchart LR
    Order["Order (confirmed + paid)"]
    Order -->|"1..N (physical items only)"| Shipment["Shipments + Items + Tracks"]
    Order -->|"1..N (gapless annual sequence)"| Invoice["Invoices + Items (Immutable)"]
    Invoice -->|"0..N (gapless annual sequence)"| CM["Credit Memos + Items (Immutable)"]
    CM -->|"1:1 when monetary refund > 0"| Refund["payment_refunds (Stripe online / Offline)"]
    Invoice -->|"async_jobs (one-way seal)"| FX1["Factur-X PDF/A-3 + XMP (Type 380)"]
    CM -->|"async_jobs (one-way seal)"| FX2["Factur-X PDF/A-3 + XMP (Type 381)"]
```

### 1.2. Virtual-Only vs Physical vs Mixed Orders

- **Physical item**: `order_items.product_type NOT IN ('virtual', 'downloadable')`. Requires fulfillment via `shipments`.
- **Virtual item**: `order_items.product_type = 'virtual'`. MUST NOT be included in any `shipment_items` row.
- **100% Virtual Order** (zero physical `order_items`):
  - When payment is confirmed (`payment_status = 'paid'`), `fulfillment_status` MUST automatically transition to `'delivered'` inside the payment-confirmation transaction (since no physical shipment exists).
  - If `auto_invoice_on_payment = true` (default) and the full order is invoiced, `order_status` MAY transition immediately to `'completed'` (or via the Admin « Terminer la commande » action if manual invoicing is enabled).
- **Mixed Order** (physical + virtual items):
  - `fulfillment_status` tracks **only physical `order_items`**.
  - Invoices and credit memos include **both** physical and virtual `order_items`.

### 1.3. Automatic `fulfillment_status` & `order_status = 'completed'` Rules

1. **Fulfillment Axis Synchronization** (recomputed inside every shipment creation / status-transition transaction):
   - Let $P$ be the set of physical `order_items` with `qty_ordered - qty_canceled > 0`.
   - If $P$ is empty → `fulfillment_status = 'delivered'` (100% virtual order).
   - Otherwise:
     - If all active (non-canceled) shipments covering 100% of $P$ are in `status = 'returned'` → `fulfillment_status = 'returned'`.
     - Else if 100% of $P$ has `qty_shipped == qty_ordered - qty_canceled` AND every non-canceled shipment of the order is in `status = 'delivered'` → `fulfillment_status = 'delivered'`.
     - Else if 100% of $P$ has `qty_shipped == qty_ordered - qty_canceled` → `fulfillment_status = 'shipped'`.
     - Else if any item in $P$ has `qty_shipped > 0` → `fulfillment_status = 'partially_shipped'`.
     - Else → `fulfillment_status = 'unfulfilled'`.
2. **Manual `fulfillment_status` Transition Gate**:
   - `POST /api/admin/v1/orders/{id}/transition` MUST continue rejecting direct manual overrides of `fulfillment_status` with `409 urn:gelyan:error:fulfillment_requires_shipments`; fulfillment state MUST only advance through the Shipment service.
3. **`completed` Gate (`order_status = 'completed'`)**:
   - Allowed when:
     - `order_status = 'confirmed'`, AND
     - `payment_status IN ('paid', 'partially_refunded', 'refunded')`, AND
     - `fulfillment_status IN ('delivered', 'returned')` (OR `fulfillment_status = 'shipped'` ONLY when an Admin explicitly triggers `complete` for an untracked shipment).
   - When the final physical shipment of a fully-invoiced `confirmed` + `paid` order is marked `delivered`, Gelyan MAY automatically transition `order_status` to `'completed'` (recording a system audit entry in `order_status_history`).

### 1.4. Updated Server-Computed `next_action` Precedence (Admin Dashboard & Queue)

Extending Sprint 5's shared `needs_action` predicate (`docs/design/gelyan-admin/README.md §10`):

| Priority | `next_action` | Condition |
| :---: | :--- | :--- |
| 1 | `review_refund` | Open unacknowledged `payment_alerts` OR a `payment_refunds` row in `status IN ('pending', 'failed')` (e.g., pending offline bank-transfer refund or failed Stripe refund). |
| 2 | `confirm_bank_transfer` | `order_status = 'pending'`, `payment_status = 'pending'`, active payment provider is `bank_transfer`. |
| 3 | `resume_on_hold` | `order_status = 'on_hold'`. |
| 4 | `issue_invoice` | `order_status = 'confirmed'`, `payment_status = 'paid'`, AND at least one `order_items` row has `qty_invoiced < qty_ordered - qty_canceled` (occurs when `auto_invoice_on_payment = false` or after partial invoicing). |
| 5 | `prepare_shipment` | `order_status = 'confirmed'`, `payment_status IN ('paid', 'partially_refunded')`, AND at least one physical `order_items` row has `qty_shipped < qty_ordered - qty_canceled`. |
| 6 | `complete` | `order_status = 'confirmed'`, `payment_status IN ('paid', 'partially_refunded', 'refunded')`, the completion gate in §1.3 accepts the current fulfillment state. Untracked shipments must have been dispatched. The action appears in the shared `needs_action` queue. |
| 7 | `none` | All other states (`completed`, `canceled`, Stripe `pending` awaiting shopper). |

---

## 2. Data Model, P1.2 Migration & SQL Immutability Invariants

P1.2a introduces the schema in migration 13 and strengthens issuance and refund invariants in forward migration 14 (strictly matching [04-data-model.md §6](../04-data-model.md#6-domain-d--carts-orders-shipments-hardened-invoicescredit-memos-refunds--withdrawals) with the additions explicitly noted below).

### 2.1. Shipments Tables (`shipments`, `shipment_items`, `shipment_tracks`)

- `shipments`:
  - `id UUID PRIMARY KEY DEFAULT uuidv7()`
  - `shipment_number TEXT NOT NULL` — annual sequence (`SHP-YYYY-NNNNNN`), `UNIQUE (legal_entity_id, shipment_number)`
  - `legal_entity_id UUID NOT NULL REFERENCES legal_entities(id) ON DELETE RESTRICT`
  - `order_id UUID NOT NULL REFERENCES orders(id) ON DELETE RESTRICT`
  - `source_code TEXT NOT NULL DEFAULT 'default'`
  - `carrier_code TEXT NOT NULL`, `method_code TEXT NOT NULL`
  - `pickup_point_snapshot JSONB NULL`, `shipping_address_snapshot JSONB NOT NULL`
  - `status TEXT NOT NULL DEFAULT 'created' CHECK (status IN ('created', 'shipped', 'in_transit', 'delivered', 'returned', 'canceled'))`
  - `shipped_at TIMESTAMPTZ NULL`, `delivered_at TIMESTAMPTZ NULL`
  - `created_at TIMESTAMPTZ NOT NULL DEFAULT now()`, `updated_at TIMESTAMPTZ NOT NULL DEFAULT now()`
  - Trigger `trg_shipments_extend_order_retention` (`AFTER INSERT OR UPDATE OF delivered_at`): extends `orders.retention_until = GREATEST(retention_until, (NEW.delivered_at AT TIME ZONE 'UTC' + interval '10 years') AT TIME ZONE 'UTC')` when `NEW.delivered_at IS NOT NULL AND anonymized_at IS NULL` (Art. L213-1 deferred delivery rule).
- `shipment_items`:
  - `id UUID PRIMARY KEY DEFAULT uuidv7()`
  - `shipment_id UUID NOT NULL REFERENCES shipments(id) ON DELETE RESTRICT`
  - `order_item_id UUID NOT NULL REFERENCES order_items(id) ON DELETE RESTRICT`
  - `qty NUMERIC(16, 4) NOT NULL CHECK (qty > 0)`
  - `UNIQUE (shipment_id, order_item_id)`
- `shipment_tracks`:
  - `id UUID PRIMARY KEY DEFAULT uuidv7()`
  - `shipment_id UUID NOT NULL REFERENCES shipments(id) ON DELETE CASCADE`
  - `carrier_code TEXT NOT NULL`, `tracking_number TEXT NOT NULL`, `tracking_url TEXT NULL`
  - `created_at TIMESTAMPTZ NOT NULL DEFAULT now()`
- **GDPR Anonymization Coupling**: When `orders.anonymized_at` is set after `retention_until`, `scrub_order_children_on_anonymization()` MUST also scrub `shipments.shipping_address_snapshot = '{"anonymized": true}'::jsonb` and `shipments.pickup_point_snapshot = NULL` for all shipments of that order.

### 2.2. Immutable Invoices & Credit Memos (`invoices`, `invoice_items`, `credit_memos`, `credit_memo_items`)

Exact blueprint from [04-data-model.md §6](../04-data-model.md#6-domain-d--carts-orders-shipments-hardened-invoicescredit-memos-refunds--withdrawals) with two explicit EN 16931 metadata columns on `credit_memos` and `invoices`:

1. **`invoices` & `invoice_items`**:
   - Columns per `04-data-model.md §6` (`invoice_number`, `legal_entity_id`, `order_id`, `currency_code`, `seller_snapshot`, `buyer_snapshot`, `tax_breakdown_snapshot`, `subtotal_excl_tax`, `discount_amount`, `shipping_excl_tax`, `shipping_tax_amount`, `tax_amount`, `grand_total`, `pdf_storage_key`, `pdf_sha256`, `e_invoice_status`, `e_invoice_external_id`, `created_xid`, `retention_until`, `anonymized_at`, `issued_at`) plus:
     - `rounding_amount NUMERIC(19, 4) NOT NULL DEFAULT 0` — EN 16931 `BT-114` (usually `0.0000`; bounded within `[-0.01, +0.01]` if a 20% gross-price reconciliation cent is ever needed; included in `verify_invoice_lines_and_totals()` so `grand_total = subtotal_excl_tax - discount_amount + shipping_excl_tax + tax_amount + rounding_amount`).
     - `notes TEXT NULL` — optional frozen legal/payment-terms note printed on the PDF and mapped to `BT-22`.
   - `invoice_items` additionally carries `vat_category_code TEXT NOT NULL DEFAULT 'S' CHECK (vat_category_code IN ('S', 'Z', 'E', 'AE', 'K', 'G', 'O'))` so XML generation never has to re-infer VAT categories from live catalog tables.
2. **`credit_memos` & `credit_memo_items`**:
   - Columns per `04-data-model.md §6` (`credit_memo_number`, `legal_entity_id`, `order_id`, `invoice_id`, `currency_code`, `seller_snapshot`, `buyer_snapshot`, `tax_breakdown_snapshot`, `subtotal_excl_tax`, `discount_amount`, `shipping_excl_tax`, `shipping_tax_amount`, `adjustment_amount`, `adjustment_tax_amount`, `tax_amount`, `grand_total`, `pdf_storage_key`, `pdf_sha256`, `e_invoice_status`, `e_invoice_external_id`, `created_xid`, `retention_until`, `anonymized_at`, `issued_at`) plus:
     - `adjustment_tax_rate NUMERIC(7, 4) NOT NULL DEFAULT 0 CHECK (adjustment_tax_rate >= 0)`
     - `adjustment_vat_category_code TEXT NOT NULL DEFAULT 'S' CHECK (adjustment_vat_category_code IN ('S', 'Z', 'E', 'AE', 'K', 'G', 'O'))`
     - `adjustment_label TEXT NULL` — frozen human-readable description for EN 16931 document-level allowance/charge reason (`BT-98` / `BT-105`), required when `adjustment_amount <> 0`.
     - `reason TEXT NULL` — frozen reason for the credit memo (mapped to `BT-22`).
     - `CHECK (adjustment_amount = 0 OR NULLIF(BTRIM(adjustment_label), '') IS NOT NULL)`.
   - `credit_memo_items` additionally carries:
     - `vat_category_code TEXT NOT NULL DEFAULT 'S' CHECK (vat_category_code IN ('S', 'Z', 'E', 'AE', 'K', 'G', 'O'))`
     - `returned_to_stock BOOLEAN NOT NULL DEFAULT FALSE` — frozen audit flag indicating whether physical stock was incremented on issuance.
3. **Wire `payment_refunds.credit_memo_id` Foreign Key**:
   ```sql
   ALTER TABLE payment_refunds
       ADD CONSTRAINT fk_payment_refunds_credit_memo
       FOREIGN KEY (credit_memo_id) REFERENCES credit_memos(id) ON DELETE RESTRICT;
   ```

### 2.3. Non-Negotiable Database-Level Immutability Guarantees

Every single safeguard below MUST be active for **all** database roles (triggers fire even for table owners) and verified by `#[sqlx::test]` under `gelyan_app`:

1. **Server-Authoritative Issuance Stamp (`BEFORE INSERT`)**:
   - Sets `created_xid := pg_current_xact_id()`, `issued_at := now()`, and `retention_until := compute_statutory_retention_until(legal_entity_id, issued_at)`.
   - The issue trigger computes and owns the issuance timestamp, XID and statutory retention. New headers start unsealed, unanonymized and with `e_invoice_status = 'not_submitted'`. The application role has column-scoped insert and update privileges.
   - Invoice headers must match their order's entity and currency. Credit headers must also match their invoice. An invoice line belongs to its order, and a credit line belongs to the credited invoice. Each credit memo can link to at most one refund, which must match the credit memo and payment's order, currency and amount.
2. **Same-Transaction & Post-Restore-Safe Line Lock (`BEFORE INSERT` on `invoice_items` & `credit_memo_items`)**:
   - Verifies **BOTH** `parent.created_xid = pg_current_xact_id()` **AND** `parent.issued_at = now()`.
   - Checking both prevents inserting lines into an already-issued document *and* prevents post-`pg_restore` XID-reset forgery.
3. **Deferred Consistency Verification (`CONSTRAINT TRIGGER ... DEFERRABLE INITIALLY DEFERRED` on `invoices` & `credit_memos`)**:
   - Fires at `COMMIT` to guarantee:
     - Invoices have `>= 1` `invoice_items` row; credit memos have `>= 1` `credit_memo_items` row OR `shipping_excl_tax > 0` OR `adjustment_amount <> 0`.
     - `SUM(row_total_excl_tax) == subtotal_excl_tax`.
     - `SUM(row_tax_amount) + shipping_tax_amount (+ adjustment_tax_amount) == tax_amount`.
     - `grand_total` equals the exact arithmetic sum of its header components.
4. **Strict JSONB Whitelist Header Trigger (`BEFORE UPDATE OR DELETE`)**:
   - Unconditionally blocks `DELETE`.
   - Only `e_invoice_status`, `e_invoice_external_id`, `pdf_storage_key`, `pdf_sha256`, `anonymized_at`, and `buyer_snapshot` MAY ever be updated; any future column added via `ALTER TABLE` is automatically immutable.
   - `pdf_storage_key` and `pdf_sha256` MUST transition together one-way from `NULL → NOT NULL` and are permanently immutable thereafter.
   - `anonymized_at` and `buyer_snapshot = '{"anonymized": true}'::jsonb` MUST transition together strictly after `now() >= retention_until`, and cannot be altered once anonymized.
5. **Unconditional Line Lock + No `TRUNCATE` + Least-Privilege Role Revocation**:
   - `BEFORE UPDATE OR DELETE` on `invoice_items` and `credit_memo_items` unconditionally raises an exception.
   - `BEFORE TRUNCATE` statement triggers on all 4 accounting tables unconditionally raise an exception.
   - `REVOKE DELETE, TRUNCATE ON invoices, invoice_items, credit_memos, credit_memo_items FROM gelyan_app;`
   - `REVOKE UPDATE ON invoice_items, credit_memo_items FROM gelyan_app;`

---

## 3. Annual Gapless Sequences & Numbering Rules

Gelyan reuses the `sequences` table (`docs/04-data-model.md §3`) with `entity_type IN ('order', 'invoice', 'shipment', 'credit_memo')`:

1. **Period Boundary**: `calendar_year: i16` MUST be computed in **`legal_entities.timezone`** using **`jiff`** (e.g., `Europe/Paris`), NEVER server UTC.
2. **Default Number Formats**. Channels configure the prefix at issuance. The legal entity, document type and calendar year share one counter, suffix and pad length. A channel prefix change applies to subsequent documents. Existing document numbers remain immutable:
   - Invoice: `INV-{YYYY}-{NNNNNN}` (e.g., `INV-2026-000001`)
   - Credit Memo: `CM-{YYYY}-{NNNNNN}` (e.g., `CM-2026-000001`)
   - Shipment: `SHP-{YYYY}-{NNNNNN}` (e.g., `SHP-2026-000001`)
3. **Gapless Guarantee for `invoice` and `credit_memo`**:
   - All domain validations, quantity checks, tax calculations, and snapshot assemblies MUST complete **before** executing the atomic `INSERT INTO sequences ... ON CONFLICT DO UPDATE SET current_value = sequences.current_value + 1 RETURNING ...`.
   - The `sequences` UPSERT runs inside the same SQL transaction as `INSERT INTO invoices` (or `credit_memos`) and its line items, immediately before `COMMIT`. If any constraint or deferred trigger fails, PostgreSQL rolls back the `sequences` increment, guaranteeing **zero gaps** in issued invoice and credit-memo series.
   - Concurrent issuances for the same `(legal_entity_id, entity_type, calendar_year)` serialize cleanly on the single `sequences` row lock (sub-millisecond lock hold).

---

## 4. Shipments Domain Rules & Stock Deduction

### 4.1. Creating a Shipment (`POST /api/admin/v1/orders/{order_id}/shipments`)

- **Preconditions**:
  - `order.order_status IN ('confirmed', 'completed')` (rejected with `409 urn:gelyan:error:order_not_shippable` if `pending`, `canceled`, `on_hold`, or `draft`).
  - `order.payment_status IN ('paid', 'partially_refunded')` (unpaid orders MUST NOT be shipped).
  - Request specifies one or more `{ order_item_id, qty }` lines (or omits `items` to ship all remaining shippable physical quantities).
  - Every targeted `order_item` MUST belong to `order_id`, MUST be physical (`product_type != 'virtual'`, else `422 urn:gelyan:error:virtual_item_not_shippable`), and MUST satisfy `0 < qty <= qty_ordered - qty_shipped - qty_canceled - qty_released_by_credit` (else `409 urn:gelyan:error:shipment_qty_exceeds_remaining`).
- **Atomic SQL Transaction**:
  1. Lock the `orders` row (`SELECT ... FOR UPDATE`) and its `order_items`.
  2. Verify that the selected source holds sufficient reservations for this order. A shipment uses a single source. For all targeted lines whose `product_id IS NOT NULL`, sort by **`(product_id ASC, source_code ASC)`** (mandatory global lock order per `checkout-and-payment-state-machine.md §3.1` mutation path 4):
     ```sql
     UPDATE inventory_items
     SET quantity = quantity - $1,
         reserved_qty = reserved_qty - $1,
         updated_at = now()
     WHERE product_id = $2 AND source_code = $3
       AND reserved_qty >= $1
     RETURNING id;
     ```
     *(If `manage_stock = FALSE` on `inventory_items`, `reserved_qty` was still incremented at `PlaceOrder` or skipped consistently — follow the exact `PlaceOrder` reservation invariant: if a reservation row was recorded at order placement, decrement both `quantity` and `reserved_qty`; if `product_id IS NULL` due to archived/deleted catalog reference, skip stock mutation.)*
  3. Acquire `shipment_number` via atomic `sequences` UPSERT (`entity_type = 'shipment'`).
  4. Insert `shipments` (copying `shipping_address_snapshot`, `pickup_point_snapshot`, `carrier_code`, `method_code` from order or request override), `shipment_items`, and optional initial `shipment_tracks`.
  5. Update `order_items.qty_shipped = qty_shipped + qty`.
  6. Insert append-only `inventory_reservations` rows (`qty_delta = -qty`, `reason = 'shipment_created'`).
  7. Recompute `orders.fulfillment_status` (§1.3) and append an audit entry to `order_status_history`.
  8. If `mark_as_shipped = true` in the request, set `shipments.status = 'shipped'` and `shipped_at = now()` immediately.

### 4.2. Shipment Lifecycle & Tracking Transitions

Allowed `shipments.status` transitions (`POST /api/admin/v1/shipments/{id}/transition`):
- `created` → `shipped` (stamps `shipped_at = now()`), `delivered` (stamps `shipped_at = COALESCE(shipped_at, now())` and `delivered_at = now()`), or `canceled`
- `shipped` → `in_transit`, `delivered` (stamps `delivered_at = now()`), or `returned`
- `in_transit` → `delivered` (stamps `delivered_at = now()`), or `returned`
- `delivered` → `returned`
- `returned` / `canceled` → terminal (no further transitions)

**Cancellation before dispatch (`created → canceled`)**:
- Allowed ONLY while `status = 'created'` (never after `shipped`).
- Restores `inventory_items` (`quantity = quantity + qty`, `reserved_qty = reserved_qty + qty`) in ascending `(product_id ASC, source_code ASC)` order, appends `inventory_reservations` (`qty_delta = +qty`, `reason = 'shipment_canceled'`), decrements `order_items.qty_shipped`, and recomputes `orders.fulfillment_status`.

**Tracking numbers**:
- `POST /api/admin/v1/shipments/{id}/tracks` adds a tracking number (`carrier_code`, `tracking_number`, optional `tracking_url`) while `status NOT IN ('delivered', 'returned', 'canceled')`.
- `DELETE /api/admin/v1/shipments/{id}/tracks/{track_id}` removes an erroneous tracking number while `status IN ('created', 'shipped', 'in_transit')`.

**Deferred Delivery Retention Extension**:
- Whenever `delivered_at` is set (either on transition to `delivered` or via an explicit `delivered_at` timestamp not in the future and `>= order.created_at`), `trg_shipments_extend_order_retention` automatically extends `orders.retention_until` to at least `delivered_at + 10 years` (Art. L213-1).

---

## 5. Invoices Domain Rules, Declarative Config & Pre-Invoice Amendments

### 5.1. Declarative Configuration (`core_sales_invoicing`)

Registered in `gelyan-core` (`ConfigSectionCategory::Sales`, scope `Channel`, full `fr-FR` `i18n` labels rendered automatically in Admin with zero custom settings code):

| Key | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `auto_invoice_on_payment` | `Boolean` | `true` | Automatically issue a full invoice when payment is confirmed (Stripe capture or Bank Transfer confirmation). |
| `invoice_prefix` | `Text` | `"INV-"` | Prefix for annual invoice sequence numbers (`INV-2026-000001`). |
| `credit_memo_prefix` | `Text` | `"CM-"` | Prefix for annual credit-memo sequence numbers (`CM-2026-000001`). |
| `shipment_prefix` | `Text` | `"SHP-"` | Prefix for annual shipment sequence numbers (`SHP-2026-000001`). |
| `invoice_payment_terms_text` | `Textarea` | `"Paiement comptant à la commande."` | Printed payment terms note (`BT-20` / `BT-22`). |
| `invoice_footer_legal_notice` | `Textarea` | `""` | Optional legal footer (RCS, capital social, pénalités de retard B2B, indemnité forfaitaire 40 €). |

### 5.2. Issuing an Invoice (`InvoiceService::issue_invoice`)

Triggered either automatically on payment settlement (when `auto_invoice_on_payment = true`) or manually via `POST /api/admin/v1/orders/{order_id}/invoices`:

- **Preconditions**:
  - `order.order_status IN ('confirmed', 'on_hold', 'completed')` and `order.payment_status IN ('paid', 'partially_refunded')`.
  - Every requested `{ order_item_id, qty }` satisfies `0 < qty <= qty_ordered - qty_invoiced - qty_canceled`.
  - At least 1 line item MUST be invoiced (shipping-only invoices are not supported; shipping defaults to the first invoice and is invoiced once. A partial invoice may defer it. The final invoice rejects explicit deferral when shipping remains outstanding).
- **Exact EN 16931 Line & Total Calculation**:
  - **Full single invoice** (the 99% case, including `auto_invoice_on_payment = true`): copies the exact frozen line amounts (`row_total_excl_tax`, `row_tax_amount`, `row_discount_amount`, `row_total_incl_tax`), `shipping_excl_tax`, `shipping_tax_amount`, `tax_breakdown_snapshot`, and `grand_total` from the order so `invoice.grand_total == order.grand_total` down to the exact cent.
  - **Partial invoice**: allocates `row_discount_amount`, `row_total_excl_tax`, and `row_tax_amount` against the rounded cumulative target using `round_currency` (`MidpointAwayFromZero`). Each slice takes the difference between that target and the posted allocations. The final slice uses the exact outstanding balance. Historical over-allocation requiring a negative final slice triggers `accounting_proration_requires_reconciliation`.
  - Recomputes `tax_breakdown_snapshot` from the frozen line and shipping VAT groups, including the category, rate and exemption reason. The canonical JSON keys are `rate`, `vat_amount`, and `gross_total`. Existing immutable snapshots remain readable, including the earlier partial-document key aliases. Historical records without per-component groups use the available fiscal information in the aggregate snapshot. Issuance rejects an ambiguous legacy group with `accounting_vat_requires_reconciliation`.
- **Frozen Snapshots**:
  - `seller_snapshot`: captured from `legal_entities` at issuance time (`legal_name`, `siren`, `siret`, `vat_number`, `legal_address`, `contact_email`, `is_vat_exempt`, `vat_exemption_mention`, issue timezone, `invoice_payment_terms_text`, `invoice_footer_legal_notice`).
  - `buyer_snapshot`: captured from `orders` (`customer_email`, `customer_first_name`, `customer_last_name`, `billing_address_snapshot`, `buyer_company_name`, `buyer_siren`, `buyer_vat_number`).
- **Atomic Transaction & Async PDF Job**:
  1. Lock `orders` row + `order_items`.
  2. Acquire `invoice_number` via atomic `sequences` UPSERT (`entity_type = 'invoice'`).
  3. `INSERT INTO invoices` (trigger stamps `created_xid`, `issued_at`, `retention_until`), then `INSERT INTO invoice_items`.
  4. Update `order_items.qty_invoiced = qty_invoiced + qty`.
  5. Enqueue `async_jobs` task `accounting.render_facturx_pdf` with `{ "document_type": "invoice", "document_id": invoice.id }`.
  6. Append audit entry to `order_status_history` → `COMMIT` (deferred trigger `trg_invoices_verify_lines` verifies all totals).

### 5.3. Pre-Invoice Order Cancellation & Partial Line Cancellation

- Full pre-invoice cancellation remains governed by `checkout-and-payment-state-machine.md §4` (`order_status = 'pending'`, `payment_status IN ('unpaid', 'pending', 'failed')`, zero invoices, zero shipments).
- **Pre-Invoice Partial Line Amendment (when `auto_invoice_on_payment = false` and no invoice covers those units yet)**:
  - `POST /api/admin/v1/orders/{order_id}/cancel-items` allows `admin` and `super_admin` to cancel quantities while the order is `confirmed` and automatic invoicing is disabled. The targeted lines must have `qty_invoiced = 0` and `qty_shipped = 0`, and at least one active unit must remain on the order.
  - Release the order's own reservations in ascending `(product_id, source_code)` order. The next invoice uses the remaining quantities and amounts. Preserve the capture and enqueue `paid_order_items_canceled` with the exact portion of captured funds to reconcile. The amendment has no associated credit memo because its units were never invoiced. Credited invoiced units follow §6.

---

## 6. Credit Memos, Return-to-Stock & Online/Offline Refunds

### 6.1. Creating a Credit Memo (`POST /api/admin/v1/orders/{order_id}/credit-memos`)

- **Preconditions**:
  - MUST reference an existing `invoice_id` belonging to `order_id`.
  - Every requested `{ order_item_id, qty, return_to_stock }` MUST satisfy:
    - `order_item_id` appears on `invoice_id`.
    - `0 < qty <= invoiced_on_this_invoice - already_credited_on_this_invoice` AND `qty <= order_item.qty_invoiced - order_item.qty_refunded`.
    - `return_to_stock = true` is ignored/rejected (`422`) for `virtual` items.
  - `shipping_refund_incl_tax` (or `shipping_refund_excl_tax`) MUST be `>= 0` and `<= remaining_unrefunded_shipping` on `invoice_id`.
  - Optional `adjustment`: `{ amount_excl_tax: Decimal, label: String, tax_class_id: Option<Uuid> }`:
    - Positive `amount_excl_tax` increases the credit memo (goodwill refund); negative `amount_excl_tax` decreases it (retained fee).
    - If `tax_class_id` is omitted, defaults to the majority VAT rate/category on `invoice_id` (or `0%` exempt `E` + `VATEX-FR-FRANCHISE` when `seller_snapshot.is_vat_exempt = true`).
    - An explicit product tax class uses the jurisdiction and customer tax class from the sale, the applicable region and postcode, and the rule valid at order creation. Sale-wide exemptions apply to adjustments.
    - `adjustment_tax_amount = round_currency(adjustment_amount * rate / 100, minor_units)`. The shipping portion retains its invoiced VAT group and allocates VAT against the rounded cumulative shipping credit.
  - Computed `grand_total` MUST be strictly `> 0`, MUST NOT exceed `invoice.grand_total - SUM(prior credit memos on invoice_id)`, and MUST NOT exceed `order.total_paid - order.total_refunded` (else `409 urn:gelyan:error:refund_exceeds_paid_amount`).
  - **Refund Mode (`refund_mode: 'online' | 'offline'`)**:
    - `online`: allowed ONLY if the order's captured `order_payments` provider supports online refunds (`PaymentProvider::supports_online_refund() == true`, i.e., Stripe). Otherwise rejected with `422 urn:gelyan:error:online_refund_not_supported`.
    - `offline`: allowed for any payment provider (e.g., Bank Transfer return wire, or manual fallback when a Stripe payment is older than Stripe's refund window).
- **Atomic SQL Transaction**:
  1. Lock the order before all child rows. Select the captured payment that funded the order, excluding anomaly payments, and reserve against its refundable balance. Settlement, retry and webhook reconciliation lock the order, payment and refund in that order.
  2. Compute exact prorated line amounts (residual on final credited unit so total credited == total invoiced with zero cent drift) and recompute `tax_breakdown_snapshot`.
  3. Acquire `credit_memo_number` via atomic `sequences` UPSERT (`entity_type = 'credit_memo'`).
  4. `INSERT INTO credit_memos` and `INSERT INTO credit_memo_items`.
  5. Update `order_items.qty_refunded = qty_refunded + qty`.
  6. For `return_to_stock = true`, allocate still-reserved units first and remove them from shippable quantities. Release their reservation with reason `credit_memo_reservation_release`. Physical returns increment the original dispatched source and record `credit_memo_shipment_return` with the shipment item. Cancel any applicable draft shipment before releasing its reservation. Lock stock rows in ascending `(product_id, source_code)` order.
  7. Insert `payment_refunds` row (`order_payment_id`, `credit_memo_id = cm.id`, `provider_code`, `currency_code`, `amount = cm.grand_total`, `status = 'pending'`, `metadata` with `{ "refund_mode": ..., "credit_memo_number": ... }`):
     - If `refund_mode = 'online'`: enqueue `async_jobs` task `payment.execute_refund` (`{ "payment_refund_id": refund.id }`). **NEVER call Stripe inside the SQL transaction!**
     - If `refund_mode = 'offline'` and `mark_offline_settled = true`: immediately set `payment_refunds.status = 'succeeded'` (with optional `bank_reference` in `metadata`) and update `order_payments.amount_refunded`, `orders.total_refunded`, and `orders.payment_status` (`partially_refunded` or `refunded`). Otherwise leave `payment_refunds.status = 'pending'` until Admin confirms the return wire via `POST /api/admin/v1/payment-refunds/{id}/confirm`.
  8. Enqueue `async_jobs` task `accounting.render_facturx_pdf` (`{ "document_type": "credit_memo", "document_id": cm.id }`).
  9. Append audit entry to `order_status_history` → `COMMIT`.

### 6.2. Online Refund Worker Execution (`payment.execute_refund`)

1. Reserve the refundable amount and enqueue one attempt within the same order transaction. The worker confirms the generation under the order lock, then releases the transaction before calling the PSP.
2. The first call uses `refund:{id}`. An authorized retry after a definitive failure increments the attempt and uses `refund:{id}:{attempt}`. Resends use the same key within Stripe's retention window. Stripe receives the refund and order IDs plus the attempt for subsequent requests, so signed events can attach before the PSP reference is recorded.
3. Worker results and webhooks share a settlement transaction with Admin confirmation. Success updates the refund, captured-payment balance and state, order balance and state, and settlement history exactly once. Anomaly refunds remain in their payment workflow.
4. `pending` and `requires_action` retain the reservation. `failed` and `canceled` release it, raise a payment alert and permit a balance-checked retry or offline fallback. A transport failure or exhausted idempotency window leaves the amount reserved and creates an unresolved-outcome alert. The confirmed PSP outcome is required before offline fallback.

### 6.3. OSS attribution

A qualifying sale contributes its VAT-exclusive amount in the entity's local calendar year of order creation. A credit reduces the qualifying amount in the local calendar year of its own `issued_at`. Checkout and the Admin OSS tracker use the same two annual totals.

---

## 7. Factur-X (`EN 16931` / COMFORT) XML, PDF/A-3b, XMP & CI Validation

When activating the P1.2b renderer, call `SELECT enqueue_unsealed_facturx_documents();` after replacing the P1.2a placeholder handler. The procedure reconstructs work from unsealed invoices and credit memos, including records whose completed placeholder jobs were purged. Repeated calls leave one active job per document. The renderer must treat an already-sealed document as complete.

### 7.1. UN/CEFACT CII XML Structure (`factur-x.xml`)

Every generated `factur-x.xml` MUST conform to **UN/CEFACT CrossIndustryInvoice D16B** (`urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100`) under **Factur-X 1.07 `EN 16931` (COMFORT)**:

- **`ExchangedDocumentContext`**:
  - `ram:GuidelineSpecifiedDocumentContextParameter/ram:ID`: `urn:cen.eu:en16931:2017`
- **`ExchangedDocument`**:
  - `ram:ID` (`BT-1`): `invoice_number` or `credit_memo_number`
  - `ram:TypeCode` (`BT-3`): **`380`** (Commercial Invoice) or **`381`** (Credit Note)
  - `ram:IssueDateTime` (`BT-2`): `issued_at` formatted in `legal_entities.timezone` (`jiff`) as `YYYYMMDD` (`format="102"`)
  - `ram:IncludedNote` (`BT-22`): `notes` / `reason` / legal footer notices
- **`ApplicableHeaderTradeAgreement`**:
  - `ram:BuyerReference` (`BT-10`): `order_number`
  - `ram:SellerTradeParty` (`BG-4`): `legal_name` (`BT-27`), SIREN (`ram:SpecifiedLegalOrganization/ram:ID` with `schemeID="0002"`, `BT-30`), SIRET (`ram:GlobalID` with `schemeID="0009"`, `BT-29`), postal address (`BG-5`), EU VAT number (`ram:SpecifiedTaxRegistration/ram:ID` `schemeID="VA"`, `BT-31`, omitted when `is_vat_exempt = true`). For the French franchise, the seller's tax identifier is the SIREN (`schemeID="FC"`, `BT-32`, BR-E-02).
  - `ram:BuyerTradeParty` (`BG-7`): `buyer_company_name` or `customer_first_name + customer_last_name` (`BT-44`), optional B2B `buyer_siren` (`schemeID="0002"`, `BT-47`), postal address (`BG-8`), optional `buyer_vat_number` (`schemeID="VA"`, `BT-48`)
  - `ram:BuyerOrderReferencedDocument/ram:IssuerAssignedID` (`BT-13`): `order_number`
- **`ApplicableHeaderTradeDelivery`**:
  - Delivery country / address snapshot (when physical order) and actual delivery date (`BT-72`) if a shipment is already delivered.
- **`ApplicableHeaderTradeSettlement`**:
  - `ram:InvoiceCurrencyCode` (`BT-5`): `currency_code` (e.g. `EUR`)
  - `ram:SpecifiedTradeSettlementPaymentMeans` (`BG-16`): UNCL4461 code (`48` for Stripe bank card, `30` for SEPA credit transfer / bank transfer)
  - `ram:ApplicableTradeTax` (`BG-23`): one entry per group in `tax_breakdown_snapshot`:
    - `ram:CalculatedAmount` (`BT-117`), `ram:TypeCode = "VAT"`, `ram:BasisAmount` (`BT-116`), `ram:CategoryCode` (`BT-118`), `ram:RateApplicablePercent` (`BT-119`, omitted for `O`)
    - When `vat_category_code IN ('E', 'G', 'K')`: `ram:ExemptionReason` (`BT-120`, e.g., `"TVA non applicable, art. 293 B du CGI"`) and `ram:ExemptionReasonCode` (`BT-121`, e.g., **`VATEX-FR-FRANCHISE`** for Art. 293 B CGI)
  - `ram:SpecifiedTradeAllowanceCharge` (`BG-20` / `BG-21`):
    - Shipping charge (`ChargeIndicator = true`, `ReasonCode = "FC"` / `"DL"`, `ActualAmount = shipping_excl_tax`, shipping VAT category & rate) when `shipping_excl_tax > 0`
    - Credit memo adjustment (`ChargeIndicator = true` when `adjustment_amount > 0`, `ChargeIndicator = false` when `adjustment_amount < 0`, `Reason = adjustment_label`, `ActualAmount = abs(adjustment_amount)`, `adjustment_vat_category_code`, `adjustment_tax_rate`) when `adjustment_amount != 0`
  - `ram:SpecifiedTradePaymentTerms/ram:Description` (`BT-20`): payment terms text
  - `ram:SpecifiedTradeSettlementHeaderMonetarySummation` (`BG-22`):
    - `LineTotalAmount` (`BT-106`) = `subtotal_excl_tax`
    - `ChargeTotalAmount` (`BT-108`) = sum of document-level charges (`shipping_excl_tax` + positive `adjustment_amount`)
    - `AllowanceTotalAmount` (`BT-107`) = sum of document-level allowances (`discount_amount` + `abs(negative adjustment_amount)`)
    - `TaxBasisTotalAmount` (`BT-109`) = `BT-106 - BT-107 + BT-108`
    - `TaxTotalAmount` (`BT-110`, with `currencyID`) = `tax_amount`
    - `RoundingAmount` (`BT-114`, emitted only when `rounding_amount != 0`) = `rounding_amount`
    - `GrandTotalAmount` (`BT-112`) = `grand_total - rounding_amount` (BR-CO-15). The adjustment is added in `DuePayableAmount` (BR-CO-16).
    - `TotalPrepaidAmount` (`BT-113`) = `grand_total` (on paid invoices) → `DuePayableAmount` (`BT-115`) = `0.00` (on paid invoices) or `grand_total` (on credit memos)
  - **Credit Note Reference (`TypeCode = 381` only)**:
    - `ram:InvoiceReferencedDocument` (`BG-3`): `ram:IssuerAssignedID` (`BT-25`) = parent `invoice_number`, `ram:FormattedIssueDateTime` (`BT-26`) = parent `issued_at` (`YYYYMMDD`, `format="102"`).
- **`IncludedSupplyChainTradeLineItem` (`BG-25`)**:
  - One line per `invoice_items` / `credit_memo_items` row: sequential `LineID` (`1`, `2`, …), `ram:SpecifiedTradeProduct` (`SellerAssignedID = sku`, `Name = product_name`), net unit price (`BT-146`), billed quantity (`unitCode="C62"`), `ApplicableTradeTax` (`TypeCode="VAT"`, `CategoryCode`, `RateApplicablePercent`), `LineTotalAmount` (`BT-131` = `row_total_excl_tax`).
  - **Line-level allowances (`BG-27`, P1.4e)**: whenever an invoice or credit-memo line carries a positive `row_discount_amount` and its VAT-exclusive allowance `round_currency(unit_price_excl_tax * qty, d) - row_total_excl_tax > 0`, `SpecifiedLineTradeSettlement` emits a `ram:SpecifiedTradeAllowanceCharge` with `ChargeIndicator = false`, `ActualAmount` = HT line allowance, `ReasonCode = "95"` (`BT-140`, UNTDID 5189 *Discount*), and `Reason` = customer-facing rule label from `applied_rules_snapshot` (`BT-139`). A line discounted by several rules carries **one allowance per rule** (P1.4e review `CR-05`): the HT allowance is split across the rules' frozen `line_shares` for that order item by the largest remainder, so each `Reason` is the label of the rule that discounted the line and the allowances add up to the line allowance to the cent. `scripts/check-facturx.sh` also validates the sealed PDFs of real discounted orders (invoice, partial and final credit memos, stacked rules) produced by the P4 PostgreSQL tests. Shipping discounts reduce the document-level shipping charge (`BG-21`, `shipping_excl_tax`) directly before VAT grouping.
- **Sign Convention on Credit Notes (`TypeCode = 381`)**:
  - Under EN 16931 / Factur-X, a Credit Note (`381`) represents positive credited quantities and positive monetary amounts (the `381` type code carries the credit sign). Negative quantities MUST NOT be emitted on standard `381` credit notes.

### 7.2. PDF/A-3b Rendering (`krilla`) & XMP Post-Processing

1. **Pure-Rust PDF/A-3b Generation**:
   - Uses **`krilla`** (MIT / Apache-2.0 — already compatible with `deny.toml`) configured for **PDF/A-3b** with an embedded sRGB ICC profile and embedded self-hosted **Inter** font (OFL-1.1, already tracked in `docs/third-party-assets.md`).
   - Renders a clean, accessible, French-formatted A4 commercial invoice / credit note layout displaying: seller legal identity (name, address, SIREN/SIRET, VAT or Art. 293 B mention), document title (« Facture » / « Avoir »), document number, issue date (`fr-FR`), order reference (and referenced invoice number on credit memos), buyer identity + optional B2B SIREN/VAT, line-item table with `*_display` amounts, VAT breakdown table, shipping/adjustments, grand total, payment method/terms, and legal footer.
   - Embeds `factur-x.xml` into `/Names/EmbeddedFiles` and `/AF` array on the PDF Catalog with MIME type `text/xml` and `/AFRelationship /Alternative` (per Factur-X 1.07).
2. **Factur-X XMP Extension Schema Post-Processing**:
   - Because `krilla` does not natively emit the Factur-X XMP extension schema, a dedicated post-processing step in `gelyan-core::accounting::facturx` injects both:
     1. The `pdfaExtension:schemas` declaration describing the `fx` namespace (`urn:factur-x:pdfa:CrossIndustryDocument:invoice:1p0#`) and its 4 properties (`DocumentFileName`, `DocumentType`, `Version`, `ConformanceLevel`) — mandatory for strict **PDF/A-3b** validation.
     2. The Factur-X `<rdf:Description>` block:
        ```xml
        <rdf:Description rdf:about="" xmlns:fx="urn:factur-x:pdfa:CrossIndustryDocument:invoice:1p0#">
          <fx:DocumentType>INVOICE</fx:DocumentType>
          <fx:DocumentFileName>factur-x.xml</fx:DocumentFileName>
          <fx:Version>1.0</fx:Version>
          <fx:ConformanceLevel>EN 16931</fx:ConformanceLevel>
        </rdf:Description>
        ```
        *(Note: per Factur-X 1.07, `fx:DocumentType` is `INVOICE` for both invoices and credit notes; `fx:Version` is `1.0` per the official XMP schema specification.)*
3. **Storage, Sealing & Private Access**:
   - Deterministic private storage keys (never served by the public catalog `/media/*` route):
     - `accounting/{legal_entity_id}/invoices/{calendar_year}/{invoice_number}.pdf`
     - `accounting/{legal_entity_id}/credit-memos/{calendar_year}/{credit_memo_number}.pdf`
   - Worker computes lowercase hex `sha256` of the final PDF/A-3b bytes, calls `MediaStorage::put(..., "application/pdf")`, and executes the one-way `UPDATE invoices SET pdf_storage_key = $1, pdf_sha256 = $2 WHERE id = $3 AND pdf_storage_key IS NULL`.
   - A PostgreSQL session advisory lock serializes writes for each document, including reclaimed jobs. If a job retries after storage succeeds and the seal fails, the replacement PDF is written before the seal. A job that finds an existing seal completes immediately.
   - Sealed documents stay private after issuance. Post-retention anonymization disables download and queues deletion of the binary in the same SQL transaction. The original key and digest stay on the immutable accounting row.

### 7.3. Automated CI Factur-X Validation Gate (Sprint P1.2b)

Before Sprint P1.2b merges, the test suite and CI workflow MUST validate generated Factur-X PDF/A-3b artifacts against **both**:
1. **PDF/A-3b + XMP Structural Validation** (e.g., `veraPDF` CLI in CI or native Rust XMP/PDF-A3 structural assertions + CI `veraPDF` job) confirming zero PDF/A-3b violations, valid `/AF` attachment `factur-x.xml`, and valid `fx:` XMP extension schema.
2. **EN 16931 / Factur-X Schematron Validation** (official `ConnectingEurope/eInvoicing-EN16931` CII Schematron / XSD ruleset) across the mandatory normative test fixtures (`./scripts/check-facturx.sh`):
   - `01-b2c-20`: Standard French B2C 20% VAT invoice (`380`)
   - `02-multi-rate-shipping`: Multi-rate 20% + 5.5% VAT invoice with shipping (`380`)
   - `03-franchise-293b`: Micro-enterprise Art. 293 B CGI exempt invoice (`category = E`, `BT-121 = VATEX-FR-FRANCHISE`, `380`)
   - `04-b2b-siren-vat`: French B2B invoice with buyer SIREN + EU VAT number (`380`)
   - `05-partial-credit-note`: Partial Credit Memo with shipping refund + adjustment (`381`, referencing parent invoice `BT-25`/`BT-26`)
   - `06-pickup-point-delivery`: B2C invoice with pick-up point delivery location (`BG-13`, P1.4b)
   - `07-coupon-discount`: Multi-rate 20% + 5.5% VAT invoice with coupon BG-27 line allowances (`BT-139` label, `BT-140 = 95`) and discounted shipping (`380`, P1.4e)

---

## 8. Extensibility Contracts (`gelyan-ext`, Zero Axum)

### 8.1. `EInvoicingProvider` Trait (Ready for 2027 PA / PDP Connector Crate)

Expanded in `crates/gelyan-ext/src/lib.rs` (zero Axum dependency):

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountingDocumentKind {
    Invoice,
    CreditMemo,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EInvoicingSubmissionRequest {
    pub legal_entity_id: Uuid,
    pub document_kind: AccountingDocumentKind,
    pub document_id: Uuid,
    pub document_number: String,
    pub facturx_xml: Vec<u8>,
    pub facturx_pdf: Vec<u8>,
    pub pdf_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EInvoicingSubmissionResult {
    pub external_id: String,
    pub status: String, // e.g. "submitted", "accepted", "rejected"
}

#[async_trait]
pub trait EInvoicingProvider: Send + Sync {
    fn code(&self) -> &'static str;
    async fn submit_document(
        &self,
        req: &EInvoicingSubmissionRequest,
    ) -> Result<EInvoicingSubmissionResult, GelyanError>;
    async fn fetch_status(
        &self,
        legal_entity_id: Uuid,
        external_id: &str,
    ) -> Result<String, GelyanError>;
}
```

### 8.2. `PaymentProvider` Online Refund Extension

Added with backwards-compatible defaults on `PaymentProvider` in `crates/gelyan-ext/src/lib.rs`:
- `fn supports_online_refund(&self) -> bool { false }` (`true` on `gelyan-payment-stripe`, `false` on `gelyan-payment-bank-transfer`)
- `async fn execute_refund(&self, ctx: &PaymentRefundContext) -> Result<PaymentRefundResult, GelyanError>` (implemented by `gelyan-payment-stripe` with `Idempotency-Key: refund:{payment_refund_id}`).

---

## 9. Admin REST API Contracts & Error Taxonomy (RFC 9457)

All endpoints live under `/api/admin/v1`, require an Admin session, emit `Cache-Control: no-store`, and are exported via `utoipa` 6 → Orval 8 (`sdk-core` + `sdk-angular`). Mutations require the `X-Gelyan-Client` CSRF header. `operator`, `admin` and `super_admin` can read documents and mutate shipments. Invoice issuance, pre-invoice cancellation and credit or refund mutations require `admin` or `super_admin`. The P1.2b PDF download operations use the same authentication and cache rules. Monetary fields always expose both exact decimal strings and server-formatted `*_display` strings.

Admin order items expose `qty_shippable` as a decimal string using the balance in §4.1 (zero for virtual items). Admin invoice items expose `qty_creditable` as a decimal string using both quantity limits in §6.1. Refund responses use the `PaymentRefundStatus` enum (`pending`, `succeeded`, `failed`).

### 9.1. Endpoints

| Method & Path | Purpose |
| :--- | :--- |
| `GET /api/admin/v1/orders/{order_id}/shipments` | List shipments (with items & tracking numbers) for an order. |
| `POST /api/admin/v1/orders/{order_id}/shipments` | Create full or partial shipment (deducts stock in ascending `product_id` order). |
| `POST /api/admin/v1/shipments/{id}/transition` | Transition shipment status (`shipped`, `in_transit`, `delivered`, `returned`, `canceled`). |
| `POST /api/admin/v1/shipments/{id}/tracks` | Add a tracking number to a shipment. |
| `DELETE /api/admin/v1/shipments/{id}/tracks/{track_id}` | Remove a tracking number before delivery. |
| `GET /api/admin/v1/invoices` | Paginated global list of invoices (filters: `q`, `legal_entity_id`, `issued_from`, `issued_to`, `pdf_ready`). |
| `GET /api/admin/v1/orders/{order_id}/invoices` | List invoices for an order. |
| `POST /api/admin/v1/orders/{order_id}/cancel-items` | Cancel specified uninvoiced and unshipped quantities while manual invoicing is enabled. |
| `POST /api/admin/v1/orders/{order_id}/invoices` | Issue full or partial immutable invoice (enqueues Factur-X PDF job). |
| `GET /api/admin/v1/invoices/{id}` | Detailed invoice view (items, tax breakdown, snapshots, PDF status). |
| `GET /api/admin/v1/invoices/{id}/pdf` | Download sealed Factur-X PDF/A-3b (`application/pdf`, `Cache-Control: no-store`, `ETag: "<pdf_sha256>"`); returns `409 urn:gelyan:error:pdf_not_ready` while worker is still rendering. |
| `GET /api/admin/v1/credit-memos` | Paginated global list of credit memos (filters: `q`, `legal_entity_id`, `issued_from`, `issued_to`). |
| `GET /api/admin/v1/orders/{order_id}/credit-memos` | List credit memos for an order. |
| `POST /api/admin/v1/orders/{order_id}/credit-memos` | Issue full or partial immutable credit memo (`online` or `offline` refund, optional `return_to_stock`, shipping & adjustment). |
| `GET /api/admin/v1/credit-memos/{id}` | Detailed credit memo view. |
| `GET /api/admin/v1/credit-memos/{id}/pdf` | Download sealed Factur-X Credit Note PDF/A-3b (`application/pdf`, `Cache-Control: no-store`). |
| `POST /api/admin/v1/payment-refunds/{id}/confirm` | Mark an offline (or failed-online fallback) `payment_refunds` row as `succeeded` with optional bank reference. |
| `POST /api/admin/v1/payment-refunds/{id}/retry` | Re-enqueue a failed online Stripe refund job (`payment.execute_refund`). |

### 9.2. RFC 9457 Error Codes (`urn:gelyan:error:<code>`)

| HTTP | Code | Meaning |
| :---: | :--- | :--- |
| `403` | `csrf_header_missing` | Missing or invalid `X-Gelyan-Client` header on a mutation. |
| `403` | `insufficient_role` | A financial mutation requires `admin` or `super_admin`. |
| `409` | `shipping_required_on_final_invoice` | The final invoice must include outstanding shipping. |
| `409` | `refund_in_progress_at_provider` | Offline confirmation requested while the online attempt is active or unresolved. |
| `409` | `accounting_proration_requires_reconciliation` | Historical allocations leave an inconsistent residual. |
| `409` | `accounting_vat_requires_reconciliation` | Historical data does not identify a unique VAT group for the line or shipping. |
| `409` | `order_not_shippable` | Order is not in `confirmed`/`completed` or not paid. |
| `422` | `virtual_item_not_shippable` | Attempted to ship or restock a `virtual` product. |
| `409` | `shipment_qty_exceeds_remaining` | Requested shipment qty exceeds `qty_ordered - qty_shipped - qty_canceled - qty_released_by_credit`. |
| `409` | `invalid_shipment_transition` | Disallowed shipment status transition (e.g., canceling an already-shipped parcel). |
| `409` | `order_not_invoiceable` | Order is not paid or has no remaining uninvoiced quantities. |
| `409` | `invoice_qty_exceeds_remaining` | Requested invoice qty exceeds `qty_ordered - qty_invoiced - qty_canceled`. |
| `409` | `shipping_already_invoiced` | Shipping was already invoiced on a prior invoice for this order. |
| `409` | `credit_memo_qty_exceeds_invoiced` | Requested credit qty exceeds remaining credited qty on the invoice. |
| `409` | `refund_exceeds_paid_amount` | Credit memo grand total exceeds remaining refundable paid balance. |
| `422` | `online_refund_not_supported` | Requested `refund_mode = 'online'` on an offline payment provider (e.g. Bank Transfer). |
| `422` | `credit_memo_empty_or_non_positive` | Credit memo has no items/shipping/adjustment or `grand_total <= 0`. |
| `422` | `adjustment_label_required` | Non-zero `adjustment_amount` provided without `adjustment_label`. |
| `409` | `pdf_not_ready` | Factur-X PDF/A-3b is still being rendered asynchronously by the worker. |
| `409` | `refund_not_confirmable` | Attempted to confirm a `payment_refunds` row already in `succeeded`. |

---

## 10. Admin Angular v22 UX & Accessibility Requirements

Built on the provisional **Gelyan Admin** theme ([docs/design/gelyan-admin/README.md](../design/gelyan-admin/README.md)), Angular v22 Standalone Components, Signals, Signal Forms, Angular Material + CDK v22, and `packages/sdk-angular`:

1. **Order Detail Page (`/orders/:id`) — Post-Payment Panels & Dialogs**:
   - **Action Banner** driven by server-computed `next_action` (« Émettre la facture », « Préparer l'expédition », « Marquer la commande terminée », « Examiner le remboursement »).
   - **Expéditions** section: list of shipments with status badges, tracking numbers (add/remove), « Nouvelle expédition » dialog (quantity inputs per physical item, virtual items clearly marked « Article virtuel — non expédié », optional initial tracking number + « Marquer comme expédiée »), and status action buttons (« Expédier », « Marquer livrée », « Annuler l'expédition »).
   - **Factures** section: list of issued invoices with number, date (`fr-FR`), `grand_total_display`, PDF readiness badge, and « Télécharger Factur-X (PDF) » button + « Émettre une facture » dialog when uninvoiced quantities remain.
   - **Avoirs & Remboursements** section: list of issued credit memos with number, parent invoice, `grand_total_display`, linked `payment_refunds` status badge (« Remboursé », « En attente », « Échec »), « Confirmer le remboursement » / « Réessayer » buttons, « Télécharger l'avoir (PDF) », and « Créer un avoir » dialog (select invoice, qty per line + « Remettre en stock » checkbox, shipping refund, optional positive/negative adjustment + VAT rate selector, refund mode, live summary). The dialog shows the selected invoice's remaining quantities. For a bank transfer, it defaults to offline refund and can record a previously completed return wire with an optional bank reference.
2. **Global Navigation Lists**:
   - Add « Factures » (`/invoices`) and « Avoirs » (`/credit-memos`) under the **Ventes** sidebar group (alongside « Commandes ») for quick accounting lookup, search by document number/order number/customer, date range filter, and one-click Factur-X PDF download.
3. **Copy & Accessibility**:
   - French business wording throughout; never display raw API enum strings, SQL table names, or raw ISO timestamps; render only server-provided `*_display` money strings.
   - Every new screen and open dialog MUST pass **axe WCAG 2.1 AA** and reflow checks at **375 px** and **1280 px**.

---

## 11. Verification & Test Matrix

| ID | Category | Test Scenario | Sprint |
| :---: | :--- | :--- | :---: |
| **T1** | `#[sqlx::test]` Immutability | Attempt `UPDATE` on accounting columns, `DELETE`, `TRUNCATE`, post-commit `INSERT` into `invoice_items`/`credit_memo_items`, empty invoice `COMMIT`, mismatched totals `COMMIT`, and second `pdf_storage_key` overwrite under `gelyan_app` → all rejected by PostgreSQL. | P1.2a |
| **T2** | `#[sqlx::test]` Retention & GDPR | Verify `invoices.retention_until` & `credit_memos.retention_until` compute fiscal year-end + 10y (`Europe/Paris`); verify `shipments.delivered_at` extends `orders.retention_until`; verify anonymization is blocked before `retention_until` and succeeds atomically after `retention_until` (including `shipments` address scrubbing). | P1.2a |
| **T3** | `#[sqlx::test]` Concurrency & Sequences | Concurrent invoice issuances on the same legal entity produce gapless `INV-YYYY-NNNNNN` numbers; rolled-back invalid issuance leaves zero gaps; Jan 1 `Europe/Paris` rollover starts `INV-2027-000001`; concurrent shipments on overlapping products lock in ascending `product_id` order with 0 deadlocks. | P1.2a |
| **T4** | `#[sqlx::test]` Shipments & Virtual Orders | Partial shipment + final shipment advances `unfulfilled → partially_shipped → shipped → delivered`; `created → canceled` restores `quantity` and `reserved_qty`; 100% virtual order auto-reaches `delivered` on payment without shipments; attempting to ship a virtual item returns `422`. | P1.2a |
| **T5** | `#[sqlx::test]` Credit Memos & Refunds | Full & partial credit memos with `return_to_stock`, shipping refund, and positive/negative adjustments; Stripe online refund executes outside SQL tx with `Idempotency-Key: refund:{id}`; offline bank-transfer refund confirms via Admin endpoint; refunding > `total_paid` rejected (`409`). | P1.2a |
| **T6** | `proptest` | Randomized multi-rate baskets split into partial invoices and partial credit memos always conserve exact line totals (`SUM(partial) == order_line`) and satisfy EN 16931 VAT sum equations. | P1.2a |
| **T7** | Factur-X CI Validator | Generated PDF/A-3b + `factur-x.xml` + XMP for all 5 fixtures (§7.3: B2C 20%, multi-rate 20%+5.5%, Art. 293 B `VATEX-FR-FRANCHISE`, B2B SIREN, Credit Note `381`) pass PDF/A-3b + EN 16931 Schematron validation with zero errors. | P1.2b |
| **T8** | Vitest + Playwright E2E + axe | Full Admin journey: paid order → auto-generated Factur-X invoice PDF download → create partial & final shipment + tracking + mark delivered → order `completed` → issue partial credit memo with `return_to_stock` + Stripe mock refund → download Credit Note PDF + axe WCAG 2.1 AA at 375 & 1280 px. | P1.2c |

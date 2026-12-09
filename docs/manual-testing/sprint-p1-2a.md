# Sprint P1.2a — Local Manual Test Walkthrough

> **Scope**: Backend Shipments, Immutable Invoices, Credit Memos, Online/Offline Refunds & Hardened SQL Migrations (`sprint/p1.2a-invoicing-shipments-backend`).
> Factur-X PDF/A-3b + XMP rendering arrives in P1.2b and Admin Angular screens in P1.2c.

---

## 1. Prerequisites & Automated Gate

Run the full Definition-of-Done check script against native PostgreSQL 18+ (skipping Playwright E2E if desired, since P1.2a is backend-only):

```bash
set -a && source .env && set +a
DATABASE_URL="${MIGRATOR_DATABASE_URL}" GELYAN_SKIP_E2E=1 ./scripts/check-all.sh
```

✅ All Rust boundaries, `fmt`, `clippy -D warnings`, `cargo deny`, PostgreSQL 18 `#[sqlx::test]` (including `p1_2a_invoicing_shipments` T1–T6), OpenAPI/Orval 8 SDK builds, npm license audit, Angular Vitest, production builds, and SSR smoke test pass.

---

## 2. Disposable Database & Automated T1–T6 Verification

Run the dedicated P1.2a verification matrix (`T1` immutability under `gelyan_app`, `T2` statutory retention & GDPR scrubbing, `T3` gapless concurrent sequences & Jan-1 rollover, `T4` shipments lifecycle & 100% virtual auto-delivery, `T5` credit memos with restock + online/offline refunds, `T6` EN 16931 `proptest`):

```bash
set -a && source .env && set +a
DATABASE_URL="${MIGRATOR_DATABASE_URL}" cargo test -p gelyan-core --test p1_2a_invoicing_shipments -- --nocapture
```

✅ `test result: ok. 6 passed; 0 failed`.

---

## 3. Start Local Dev Environment (Disposable `gelyan_dev`)

Start the API + worker on a fresh disposable database:

```bash
npm run dev -- --fresh
```

✅ API listening on `http://127.0.0.1:8090`, demo catalog & default admin account seeded.

---

## 4. Scenarios (Admin REST API)

### Scenario 1 — Authenticate Admin & Verify Declarative `core_sales_invoicing` Config

```bash
curl -sS -c /tmp/gelyan_p12a.cookies -X POST http://127.0.0.1:8090/api/admin/v1/auth/login \
  -H 'Content-Type: application/json' \
  -H 'X-Gelyan-Client: manual-test' \
  -d '{"email":"admin@gelyan.local","password":"ChangeMe123!"}' | jq '.admin.email'

curl -sS -b /tmp/gelyan_p12a.cookies http://127.0.0.1:8090/api/admin/v1/config/schema \
  | jq '.sections[] | select(.module_id == "core_sales_invoicing") | {module_id, category, scope_level, fields: [.fields[].path]}'
```

✅ Returns `core_sales_invoicing` with `category: "sales"`, `scope_level: "channel"`, and all 6 fields (`auto_invoice_on_payment`, `invoice_prefix`, `credit_memo_prefix`, `shipment_prefix`, `invoice_payment_terms_text`, `invoice_footer_legal_notice`).

### Scenario 2 — Verify New P1.2a Endpoints Exist in OpenAPI 3.1

```bash
jq '.paths | keys | map(select(contains("shipments") or contains("invoices") or contains("credit-memos") or contains("payment-refunds")))' openapi.json
```

✅ Lists all 15 P1.2a endpoints (`/orders/{order_id}/shipments`, `/shipments/{id}/transition`, `/shipments/{id}/tracks`, `/shipments/{id}/tracks/{track_id}`, `/invoices`, `/orders/{order_id}/invoices`, `/invoices/{id}`, `/credit-memos`, `/orders/{order_id}/credit-memos`, `/credit-memos/{id}`, `/payment-refunds/{id}/confirm`, `/payment-refunds/{id}/retry`).

### Scenario 3 — Global Invoices & Credit Memos Listing

```bash
curl -sS -b /tmp/gelyan_p12a.cookies "http://127.0.0.1:8090/api/admin/v1/invoices?page=1&per_page=10" | jq '{total, page, per_page}'
curl -sS -b /tmp/gelyan_p12a.cookies "http://127.0.0.1:8090/api/admin/v1/credit-memos?page=1&per_page=10" | jq '{total, page, per_page}'
```

✅ Both return `200 OK` with `Cache-Control: no-store` and paginated JSON envelopes.

---

## 5. Cleanup

Stop `npm run dev` (`Ctrl+C`) and remove the temporary cookie jar:

```bash
rm -f /tmp/gelyan_p12a.cookies
```

### Retest after fix

Use a disposable PostgreSQL 18 cluster. These runs used PostgreSQL 18.7 on local port 35446 and databases `gelyan_pr46_checks` and `gelyan_pr46_e2e`.

1. Run the full gate on the disposable databases.

   ```bash
   DATABASE_URL=postgresql://gelyan_migrator@127.0.0.1:35446/gelyan_pr46_checks \
     GELYAN_DEV_PG=127.0.0.1:35446 E2E_DB=gelyan_pr46_e2e ./scripts/check-all.sh
   ```

   Observed: the full Definition of Done passed, including 279 Rust tests, SQLx cache verification, regenerated and compiled SDKs, dependency and npm license checks, 277 Vitest tests, production builds, SSR hydration, and 62 Playwright scenarios with axe coverage at 375 px and 1280 px.

2. Run the impacted cases directly.

   ```bash
   DATABASE_URL=postgresql://gelyan_migrator@127.0.0.1:35446/gelyan_pr46_checks SQLX_OFFLINE=true \
     cargo test -p gelyan-api --test review_lot_d_http -p gelyan-core \
       --test p1_2a_invoicing_shipments --test sprint4_vat_oss --test sprint5a_admin_ux_api
   ```

   Observed: all 23 tests passed. The matrix exercises application-role issuance guards and exact retention, concurrent shipment transition and pickup-point scrubbing, gapless rollback and live SQL issuance around Paris midnight, two channel prefixes on the shared sequence, pre-invoice cancellation and the captured-balance alert, stock reservations and physical returns, Stripe and bank-transfer auto-invoicing, and concurrent credits, webhooks and refund retries. The HTTP cases verify session, role, CSRF and cache behavior for the existing invoicing operations and the new cancellation route.

3. Verify the migration on a disposable database already at version 13. The upgrade fixture used an issued invoice, a linked credit memo and a sent Stripe refund job plus a separate anomaly refund.

   ```bash
   (cd crates/gelyan-core && GELYAN_CORE_DATABASE_URL=postgresql://gelyan_migrator@127.0.0.1:35446/gelyan_pr46_upgrade sqlx migrate run)
   ```

   Observed: migration 14 applied. The accounting numbers and stored snapshots stayed intact. The linked PSP refund retained its original dispatch window and the separate anomaly refund remained unlinked. Factur-X recovery returned 2 on its first call and 0 on its second call for these two unsealed documents.

See [the review evidence matrix](pr-46-review.md) for the individual scenarios.

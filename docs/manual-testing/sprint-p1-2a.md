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

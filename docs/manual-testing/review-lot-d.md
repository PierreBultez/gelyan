# P0 Review Lot D — Local Manual Test Walkthrough (Financial Immutability)

Covers branch `fix/review-lot-d-financial-immutability`, which fixes the Phase 0 ultra-review
findings of Lot D:

- **M9** — Migration 8 freezes the financial record. `orders` gets `0 <= total_paid <= grand_total`
  and `0 <= total_refunded <= total_paid`; BEFORE UPDATE guards (every role, owner included) freeze
  the order number, scope, currency, terms, totals and tax breakdown, the order lines (identity,
  quantity ordered, amounts) and the payment attempts (identity, recorded PSP id, settled capture).
  `gelyan_app` loses UPDATE / DELETE / TRUNCATE on the three tables and keeps column-scoped
  lifecycle UPDATEs.
- **m2** — `payment_refunds.status` only moves `pending → succeeded | failed` and
  `failed → succeeded`; a recorded `provider_refund_id` is immutable.
- **m3** — `mark-succeeded` refuses a Stripe refund the worker is still executing
  (`409 refund_in_progress_at_provider`). Refund rows carry the server flag `can_mark_succeeded`;
  the Admin shows « Marquer remboursé » only when it is true, else « Remboursement en cours chez le
  prestataire de paiement ».
- **m4** — A late wire with more decimals than the currency allows (`12.345 EUR`) is rejected
  instead of rounded; one bank reference may be recorded on two different orders (still `409` when
  replayed on the same order).
- **m5** — A bank transfer value date in the future returns `422 received_at_in_future`.
- **m11** — Every `admin.alert_payment_anomaly` job becomes a `payment_alerts` row (idempotent on
  the job id); a permanently failed refund escalates an alert atomically. Open alerts show on the
  Admin orders list, on the order page and in `GET /api/admin/v1/dashboard`
  (`payment_alerts_open`), until « Marquer comme traitée ».

> Every command below is standalone and copy-pasteable from the repository root. Keep Terminal A
> running from step 2 to step 8, and run the other commands in Terminal B.

1. **Run the full automated Definition of Done gate on a disposable database** (Terminal B):
   ```bash
   git checkout fix/review-lot-d-financial-immutability && git pull --ff-only && psql 'postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -X -q -c 'DROP DATABASE IF EXISTS gelyan_lot_d_checks' -c 'CREATE DATABASE gelyan_lot_d_checks' && DATABASE_URL='postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_lot_d_checks' ./scripts/check-all.sh
   ```
   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` It includes the new suites
   `review_lot_d_financial_immutability` (6 tests: M9, m2, m3, m4, m5, m11),
   `review_lot_d_http` (alerts endpoints, CSRF, 409 on an in-flight Stripe refund),
   `fits_minor_units_rejects_extra_precision_but_accepts_trailing_zeros`, the payment alert reason
   unit tests, and the Admin Vitest specs (38 tests, including `PaymentAlertsPanelComponent`).

2. **Start the native stack on a fresh disposable `gelyan_dev` database** (Terminal A — keep open):
   ```bash
   npm run dev -- --fresh
   ```
   ✅ Prints the Storefront (`http://127.0.0.1:4200/`), Admin (`http://127.0.0.1:8090/admin/`)
   and the `owner@gelyan.local` / `ops@gelyan.local` accounts.

3. **Migration 8: guards and least-privilege grants are installed** (Terminal B):
   ```bash
   psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atc "SELECT version, description FROM _sqlx_migrations_core ORDER BY version DESC LIMIT 1" -c "SELECT tgname FROM pg_trigger WHERE tgname IN ('trg_orders_financial_immutability','trg_order_items_immutability','trg_order_payments_immutability','trg_payment_refunds_transitions','trg_payment_alerts_acknowledgement') ORDER BY 1" -c "SELECT has_column_privilege('gelyan_app','orders','grand_total','UPDATE'), has_column_privilege('gelyan_app','orders','order_status','UPDATE'), has_table_privilege('gelyan_app','order_items','DELETE')"
   ```
   ✅ `20260101000008|p0 review financial immutability`, the five trigger names, then `f|t|f`
   (no UPDATE on `grand_total`, UPDATE on `order_status`, no DELETE on order lines).

4. **m5 + M9 — Future value date refused; the confirmed order can no longer be rewritten** (Terminal B):
   ```bash
   curl -s -o /dev/null -w 'owner login: %{http_code}\n' -c /tmp/gelyan-lot-d-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' http://127.0.0.1:8090/api/admin/v1/auth/login
   ( set -e
     DB='postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev'
     PID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     ADDR='{"first_name":"Claire","last_name":"Moreau","street_line1":"8 Place Bellecour","city":"Lyon","postcode":"69002","country_code":"FR"}'
     T=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
     GT=$(curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d '{"carrier_code":"standard","method_code":"fr_colis_suivi"}' http://127.0.0.1:8090/api/store/v1/cart/shipping | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
     ORD=$(curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d "{\"customer_email\":\"lotd@example.test\",\"customer_first_name\":\"Claire\",\"customer_last_name\":\"Moreau\",\"billing_address\":${ADDR},\"shipping_address\":${ADDR},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"demo-v1.0-fr\",\"expected_grand_total\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"}}" http://127.0.0.1:8090/api/store/v1/checkout/place-order | python3 -c 'import sys,json; print(json.load(sys.stdin)["order_id"])')
     H=(-b /tmp/gelyan-lot-d-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test')
     curl -s "${H[@]}" -X POST -d "{\"received_amount\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"},\"bank_reference\":\"VIR-LOT-D-001\",\"received_at\":\"$(date -u -d tomorrow +%Y-%m-%dT10:00:00Z)\"}" "http://127.0.0.1:8090/api/admin/v1/orders/${ORD}/confirm-bank-transfer" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("future value date:", d["status"], d["type"], d.get("errors"))'
     curl -s "${H[@]}" -X POST -d "{\"received_amount\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"},\"bank_reference\":\"VIR-LOT-D-001\",\"received_at\":\"$(date -u -d yesterday +%Y-%m-%dT10:00:00Z)\"}" "http://127.0.0.1:8090/api/admin/v1/orders/${ORD}/confirm-bank-transfer" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("past value date:", d["order_status"], d["payment_status"])'
     psql "$DB" -Atqc "SET ROLE gelyan_app; UPDATE orders SET grand_total = 1 WHERE id = '${ORD}'" 2>&1 | sed -n 1p | sed 's/^/as gelyan_app: /'
     psql "$DB" -Atqc "UPDATE orders SET grand_total = 1 WHERE id = '${ORD}'" 2>&1 | sed -n 1p | sed 's/^/as owner: /'
     psql "$DB" -Atqc "SET ROLE gelyan_app; UPDATE order_payments SET status = 'pending' WHERE order_id = '${ORD}' AND status = 'captured'" 2>&1 | sed -n 1p | sed 's/^/reopen capture: /'
   )
   ```
   ✅ `owner login: 200`, then
   `future value date: 422 urn:gelyan:error:received_at_in_future {'received_at': ['must not be in the future']}`,
   `past value date: confirmed paid`,
   `as gelyan_app: ERROR:  permission denied for table orders`,
   `as owner: ERROR:  Order … financial snapshot (…) is immutable` and
   `reopen capture: ERROR:  Order payment … is settled (captured): its capture cannot be rewritten or reopened`.

5. **m4 — Late wires: no silent rounding, bank reference unique per order only** (Terminal B):
   ```bash
   ( set -e
     DB='postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev'
     PID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     ADDR='{"first_name":"Claire","last_name":"Moreau","street_line1":"8 Place Bellecour","city":"Lyon","postcode":"69002","country_code":"FR"}'
     H=(-b /tmp/gelyan-lot-d-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test')
     for N in A B; do
       T=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
       GT=$(curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d '{"carrier_code":"standard","method_code":"fr_colis_suivi"}' http://127.0.0.1:8090/api/store/v1/cart/shipping | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
       ORD=$(curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d "{\"customer_email\":\"late${N}@example.test\",\"customer_first_name\":\"Claire\",\"customer_last_name\":\"Moreau\",\"billing_address\":${ADDR},\"shipping_address\":${ADDR},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"demo-v1.0-fr\",\"expected_grand_total\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"}}" http://127.0.0.1:8090/api/store/v1/checkout/place-order | python3 -c 'import sys,json; print(json.load(sys.stdin)["order_id"])')
       curl -s "${H[@]}" -X POST -d '{"reason":"Expired"}' "http://127.0.0.1:8090/api/admin/v1/orders/${ORD}/cancel" | python3 -c 'import sys,json; print("cancel:", json.load(sys.stdin)["order_status"])'
       eval "ORD_$N=$ORD"
     done
     curl -s "${H[@]}" -X POST -d '{"received_amount":{"amount":"12.345","currency":"EUR"},"bank_reference":"VIR-SHARED-42"}' "http://127.0.0.1:8090/api/admin/v1/orders/${ORD_A}/late-wire-refund" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("12.345 EUR:", d["status"], d.get("errors"))'
     curl -s "${H[@]}" -X POST -d '{"received_amount":{"amount":"12.34","currency":"EUR"},"bank_reference":"VIR-SHARED-42"}' "http://127.0.0.1:8090/api/admin/v1/orders/${ORD_A}/late-wire-refund" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("order A:", [(r["amount_display"], r["status"], r["can_mark_succeeded"]) for r in d["refunds"]])'
     curl -s "${H[@]}" -X POST -d '{"received_amount":{"amount":"20.00","currency":"EUR"},"bank_reference":"VIR-SHARED-42"}' "http://127.0.0.1:8090/api/admin/v1/orders/${ORD_B}/late-wire-refund" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("order B, same reference:", [(r["amount_display"], r["status"]) for r in d["refunds"]])'
     curl -s "${H[@]}" -X POST -d '{"received_amount":{"amount":"12.34","currency":"EUR"},"bank_reference":"VIR-SHARED-42"}' "http://127.0.0.1:8090/api/admin/v1/orders/${ORD_A}/late-wire-refund" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("order A again:", d["status"], d["type"])'
     echo "order A: http://127.0.0.1:8090/admin/orders/${ORD_A}"
   )
   ```
   ✅ `cancel: canceled` twice, then
   `12.345 EUR: 422 {'received_amount': ['must be a positive amount in EUR with at most 2 decimal places']}`,
   `order A: [('12,34 €', 'pending', True)]`,
   `order B, same reference: [('20,00 €', 'pending')]`,
   `order A again: 409 urn:gelyan:error:late_wire_already_recorded`, and the Admin URL of order A
   (keep it for step 7).

6. **m3 + m11 + m2 — In-flight Stripe refund, persisted alert, one-way refund status** (Terminal B):
   ```bash
   ( set -e
     DB='postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev'
     ORD=$(psql "$DB" -Atqc "SELECT id FROM orders WHERE customer_email = 'lateA@example.test'")
     RF=$(psql "$DB" -Atq -c "WITH p AS (INSERT INTO order_payments (order_id, attempt_number, provider_code, method_title, provider_transaction_id, currency_code, amount_captured, status) VALUES ('${ORD}', 9, 'stripe', 'Carte bancaire', 'cs_test_lot_d', 'EUR', 95.80, 'captured') RETURNING id) INSERT INTO payment_refunds (order_payment_id, provider_code, currency_code, amount, status, metadata) SELECT id, 'stripe', 'EUR', 95.80, 'pending', '{\"reason\":\"late_webhook_after_expiry\"}' FROM p RETURNING id")
     psql "$DB" -Atq -c "INSERT INTO async_jobs (job_type, payload, max_attempts) VALUES ('admin.alert_payment_anomaly', jsonb_build_object('reason','late_webhook_after_expiry','order_id','${ORD}','payment_refund_id','${RF}'), 3)" >/dev/null
     H=(-b /tmp/gelyan-lot-d-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test')
     curl -s "${H[@]}" -X POST -d '{}' "http://127.0.0.1:8090/api/admin/v1/payment-refunds/${RF}/mark-succeeded" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("settle Stripe refund by hand:", d["status"], d["type"])'
     curl -s -b /tmp/gelyan-lot-d-owner.cookies "http://127.0.0.1:8090/api/admin/v1/orders/${ORD}" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("refunds:", [(r["provider_code"], r["status"], r["can_mark_succeeded"]) for r in d["refunds"]])'
     for i in $(seq 1 20); do [ "$(psql "$DB" -Atqc 'SELECT count(*) FROM payment_alerts')" = 1 ] && break; sleep 1; done
     psql "$DB" -Atqc "SELECT job_type, status, attempts FROM async_jobs WHERE job_type = 'admin.alert_payment_anomaly'"
     curl -s -b /tmp/gelyan-lot-d-owner.cookies http://127.0.0.1:8090/api/admin/v1/payment-alerts | python3 -c 'import sys,json; d=json.load(sys.stdin); print("open alerts:", d["open_total"], [(a["reason"], a.get("order_number"), a.get("amount_display")) for a in d["items"]])'
     curl -s -b /tmp/gelyan-lot-d-owner.cookies http://127.0.0.1:8090/api/admin/v1/dashboard | python3 -c 'import sys,json; print("dashboard payment_alerts_open:", json.load(sys.stdin)["payment_alerts_open"])'
     psql "$DB" -Atqc "SET ROLE gelyan_app; UPDATE payment_refunds SET status = 'failed' WHERE id = '${RF}'; UPDATE payment_refunds SET status = 'pending' WHERE id = '${RF}'" 2>&1 | sed -n 1p | sed 's/^/failed -> pending: /'
   )
   ```
   ✅ `settle Stripe refund by hand: 409 urn:gelyan:error:refund_in_progress_at_provider`,
   `refunds: [('bank_transfer', 'pending', True), ('stripe', 'pending', False)]`,
   `admin.alert_payment_anomaly|completed|1`,
   `open alerts: 1 [('late_webhook_after_expiry', 'ORD-<year>-000002', '95,80 €')]`,
   `dashboard payment_alerts_open: 1`, and
   `failed -> pending: ERROR:  Payment refund … cannot transition from failed to pending`
   (the whole statement is rolled back, so the Stripe refund stays `pending`).

7. **m3 + m11 in the Admin** (browser):
   - Open `http://127.0.0.1:8090/admin/`, sign in as `owner@gelyan.local` / `OwnerPassword!2026`,
     then open **Commandes**.
   - ✅ A red block « 1 alerte de paiement à traiter » lists « Paiement reçu après annulation ou
     expiration de la commande », the date, the order number link and `95,80 €`.
   - Open the order URL printed in step 5.
   - ✅ The same alert sits at the top of the page. In « Remboursements / anomalies (2) », the
     bank-transfer refund offers **Marquer remboursé**, the Stripe one shows « Remboursement en cours
     chez le prestataire de paiement » and no button.
   - Click **Marquer comme traitée**.
   - ✅ The alert disappears from the order page and from **Commandes**;
     `curl -s -b /tmp/gelyan-lot-d-owner.cookies 'http://127.0.0.1:8090/api/admin/v1/payment-alerts?status=all'`
     shows it with `acknowledged_by_display: "Admin Gelyan"` and `open_total: 0`.

8. **Escalation of a permanently failed refund (`refund_failed`)** — needs a Stripe failure, so it
   is covered by the automated test only (Terminal B):
   ```bash
   DATABASE_URL='postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_lot_d_checks' cargo test -p gelyan-core --test review_lot_d_financial_immutability m11
   ```
   ✅ `test result: ok. 1 passed`: marking a pending refund `failed` enqueues exactly one
   `refund_failed` alert job, the worker persists it once, replays are ignored, and the first
   acknowledgement is final.

9. **Cleanup**: stop Terminal A with `Ctrl+C`, then (Terminal B):
   ```bash
   rm -f /tmp/gelyan-lot-d-owner.cookies && psql 'postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -X -q -c 'DROP DATABASE IF EXISTS gelyan_lot_d_checks'
   ```
   ✅ The cookie file and the check database are removed. `gelyan_dev` is recreated by the next
   `npm run dev -- --fresh`.

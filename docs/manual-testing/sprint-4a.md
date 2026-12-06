# Sprint 4a — Local Manual Test Walkthrough (Lots A–F)

Covers PR 1 of Sprint 4 on branch `sprint/4a-vat-stripe-admin`:
- **Lot A**: Sprint 4 SQL migration (`webhook_events`, `payment_refunds` with nullable `credit_memo_id`, EN 16931 VAT category columns on `tax_classes`, zero P1 accounting/withdrawal tables).
- **Lot B**: Server-side locale-aware money display (`fr-FR` with U+202F narrow no-break space, unit prices, `en-*`) across all `*_display` fields and regenerated Orval 8 SDKs.
- **Lot C**: Full EN 16931 VAT engine (`tax_rules` Admin CRUD with `WITHOUT OVERLAPS` & `ON DELETE RESTRICT`, EU OSS €10,000 threshold tracker with 80%/100% alerts, Art. 293 B prospective toggle, `tax_breakdown_snapshot` per rate).
- **Lot D**: `crates/gelyan-shipping-standard` (flat rate, free-shipping threshold, EU country/weight/amount table rates, declarative config, outside-TX quoting).
- **Lot E**: `crates/gelyan-payment-stripe` (Checkout Sessions, drift-safe `expires_at` alignment, `Idempotency-Key: order:{id}:attempt:{n}`, prior-session expiration on retry, single-TX HMAC webhook extension `POST /api/webhooks/v1/stripe`, late-webhook/overpayment anomaly refund guard in `payment_refunds`, BOFiP March 2026 EMI notice, Demo Mode live-key guard, mocked-Stripe T8/T9/T10 suite).
- **Lot F**: Admin order management across all 3 orthogonal axes (`on_hold`/`unhold`, fulfillment & completion transitions, audit comments, pre-invoice cancel releasing stock in ascending `product_id` order, late-wire refund recovery) + Admin Taxes & OSS screen (`/taxes`).

> **Note**: Every command below is standalone and copy-pasteable from the repository root (no shell variables exported from earlier steps). Keep Terminal A running for steps 3–9, and run commands in Terminal B.

1. **Check out the branch and run the full automated Definition of Done gate** (Terminal B):
   ```bash
   git checkout sprint/4a-vat-stripe-admin && git pull --ff-only && DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan" ./scripts/check-all.sh
   ```
   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (verifies zero-Axum crate boundaries, raw precision format guard, `cargo fmt`, `clippy -D warnings`, `cargo deny check licenses advisories bans`, `sqlx prepare --check`, full PostgreSQL 18 `#[sqlx::test]` + `proptest` + mocked Stripe T8/T9/T10 suites, OpenAPI 3.1 / Orval 8 SDK sync & TypeScript `~6.0` builds, Vitest for Storefront & Admin, production builds, and SSR hydration + axe WCAG 2.1 AA smoke checks).

2. **Start the entire native stack on a fresh disposable `gelyan_dev` database** (Terminal A — keep open):
   ```bash
   npm run dev -- --fresh
   ```
   ✅ Starts `[search]` (Meilisearch CE on `127.0.0.1:7700`), applies Migrations 1–4 on `gelyan_dev`, installs demo fixtures, starts `[api]` (`127.0.0.1:8090`) and `[store]` (`127.0.0.1:4200`), and prints the Storefront, Admin (`owner@gelyan.local` / `ops@gelyan.local`), and Search URLs.

3. **Lot A — Verify Sprint 4 SQL migration tables, EN 16931 `tax_classes` metadata, and absence of P1 tables** (Terminal B):
   ```bash
   psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -c "SELECT table_name FROM information_schema.tables WHERE table_schema='public' AND table_name IN ('webhook_events','payment_refunds','invoices','credit_memos','withdrawal_requests') ORDER BY table_name"
   psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -c "SELECT code, vat_category_code, exemption_reason_code, exemption_mention FROM tax_classes ORDER BY code"
   ```
   ✅ First query returns **exactly 2 rows** (`payment_refunds`, `webhook_events`) — zero P1 accounting/withdrawal tables. Second query lists all 7 `tax_classes` with `product_exempt` carrying `E`, `VATEX-EU-132`, and `Exonération de TVA, art. 261 du CGI`.

4. **Lot B — Verify server-side locale-aware `fr-FR` money display (U+202F) across `/resolve`, unit prices, and `/search`** (Terminal B):
   ```bash
   curl -s 'http://127.0.0.1:4200/api/store/v1/resolve?path=chaussure-toile-ete-ecru' | python3 -c 'import sys,json; p=json.load(sys.stdin)["product"]; print(repr(p["price_display"]), repr(p["omnibus"]["reference_price_display"]), p["omnibus"]["show_discount_badge"])'
   curl -s 'http://127.0.0.1:4200/api/store/v1/resolve?path=lessive-delicate-bio-500ml' | python3 -c 'import sys,json; p=json.load(sys.stdin)["product"]; print(repr(p["price_display"]), repr(p["unit_price"]["unit_price_display"]))'
   curl -s 'http://127.0.0.1:4200/api/store/v1/search?q=KPG-HOODIE-001&limit=1' | python3 -c 'import sys,json; h=json.load(sys.stdin)["hits"][0]; print(h["sku"], repr(h["price_display"]))'
   ```
   ✅ Prints `'79,00\u202f€' '100,00\u202f€' True`, `'11,00\u202f€' '22,00\u202f€ / l'`, and `KPG-HOODIE-001 '89,90\u202f€'` (narrow no-break space `\u202f` before `€`, comma decimal separator, zero trailing ISO currency code).

5. **Lot C — Verify EU OSS €10,000 status, `tax_rules` `WITHOUT OVERLAPS` rejection, and Art. 293 B prospective toggle** (Terminal B):
   ```bash
   curl -s -o /dev/null -w 'owner login: %{http_code}\n' -c /tmp/gelyan-s4a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' http://127.0.0.1:8090/api/admin/v1/auth/login
   curl -s -b /tmp/gelyan-s4a-owner.cookies http://127.0.0.1:8090/api/admin/v1/tax/oss-status | python3 -c 'import sys,json; e=json.load(sys.stdin)["items"][0]; print(e["legal_entity_name"], e["current_year_total_display"], "/", e["threshold_display"], "alert:", e["alert_level"], "oss_active:", e["oss_active"], "vat_exempt:", e["is_vat_exempt"])'
   curl -s -w '\noverlap tax rule: HTTP %{http_code}\n' -b /tmp/gelyan-s4a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' \
     -d "$(psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atqc "SELECT json_build_object('name','Duplicate FR Standard','product_tax_class_id',(SELECT id FROM tax_classes WHERE code='product_standard'),'customer_tax_class_id',(SELECT id FROM tax_classes WHERE code='customer_retail'),'country_code','FR','rate','20.0000','valid_from','2026-01-01T00:00:00Z')")" \
     http://127.0.0.1:8090/api/admin/v1/tax-rules
   ( set -e
     LE_ID=$(psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atqc "SELECT id FROM legal_entities LIMIT 1")
     curl -s -o /dev/null -w "enable 293B: HTTP %{http_code}\n" -b /tmp/gelyan-s4a-owner.cookies -X PATCH -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' \
       -d '{"is_vat_exempt":true,"vat_exemption_mention":"TVA non applicable, art. 293 B du CGI"}' \
       "http://127.0.0.1:8090/api/admin/v1/legal-entities/${LE_ID}/tax-regime"
     PID=$(psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items | python3 -c 'import sys,json; c=json.load(sys.stdin)["cart"]; print("293B cart:", c["is_vat_exempt"], c["tax_amount"]["amount"], repr(c["grand_total_display"]), c["tax_breakdown"][0]["vat_category_code"], c["tax_breakdown"][0]["exemption_mention"])'
     curl -s -o /dev/null -w "restore VAT: HTTP %{http_code}\n" -b /tmp/gelyan-s4a-owner.cookies -X PATCH -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' \
       -d '{"is_vat_exempt":false,"vat_exemption_mention":null}' \
       "http://127.0.0.1:8090/api/admin/v1/legal-entities/${LE_ID}/tax-regime"
   )
   ```
   ✅ Returns `owner login: 200`, `Default Legal Entity 0,00 € / 10 000,00 € alert: none oss_active: False vat_exempt: False`, `overlap tax rule: HTTP 409` (`urn:gelyan:error:tax_rule_overlap`), `293B cart: True 0.00 '89,90\u202f€' E TVA non applicable, art. 293 B du CGI`, and `restore VAT: HTTP 200`.

6. **Lot D — Verify `gelyan-shipping-standard` (flat rate, €80 free-shipping threshold, weight & EU country table rates)** (Terminal B):
   ```bash
   ( set -e
     PID=$(psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atqc "SELECT id FROM products WHERE sku='KPG-BOOK-003'")
     RESP=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items)
     TOKEN=$(printf '%s' "$RESP" | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
     ITEM_ID=$(printf '%s' "$RESP" | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["items"][0]["id"])')
     curl -s -H "X-Cart-Token: ${TOKEN}" http://127.0.0.1:8090/api/store/v1/cart/shipping-rates | python3 -c 'import sys,json; print("qty=1 FR (18 EUR):", [(r["method_code"], r["amount_display"]) for r in json.load(sys.stdin)["rates"]])'
     curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${TOKEN}" -d '{"carrier_code":"standard","method_code":"flat_rate"}' http://127.0.0.1:8090/api/store/v1/cart/shipping | python3 -c 'import sys,json; c=json.load(sys.stdin)["cart"]; print("selected flat_rate:", c["shipping_method_code"], c["shipping_incl_tax_display"], "grand_total:", c["grand_total_display"])'
     curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${TOKEN}" -d '{"qty":"5"}' "http://127.0.0.1:8090/api/store/v1/cart/items/${ITEM_ID}" >/dev/null
     curl -s -H "X-Cart-Token: ${TOKEN}" http://127.0.0.1:8090/api/store/v1/cart/shipping-rates | python3 -c 'import sys,json; print("qty=5 FR (90 EUR):", [(r["method_code"], r["amount_display"]) for r in json.load(sys.stdin)["rates"]])'
     curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${TOKEN}" -d '{"country_code":"DE"}' http://127.0.0.1:8090/api/store/v1/cart/destination >/dev/null
     curl -s -H "X-Cart-Token: ${TOKEN}" http://127.0.0.1:8090/api/store/v1/cart/shipping-rates | python3 -c 'import sys,json; print("qty=5 DE:", [(r["method_code"], r["amount_display"]) for r in json.load(sys.stdin)["rates"]])'
   )
   ```
   ✅ `qty=1 FR (18 EUR)` offers `[('flat_rate', '6,90\u202f€'), ('eu_standard', '12,90\u202f€'), ('fr_colis_suivi', '5,90\u202f€')]` (below the 80 € free-shipping threshold); selecting `flat_rate` updates `grand_total` to `24,90 €`; `qty=5 FR (90 EUR)` unlocks `free_shipping` (`0,00 €`) and bumps weight-tier rates (`fr_colis_suivi` `11,90 €`, `eu_standard` `19,90 €`); switching destination to `DE` prints `qty=5 DE: [('eu_standard', '19,90\u202f€')]` — the FR-only `fr_colis_suivi` rate disappears and the domestic `flat_rate` / `free_shipping` methods are restricted to `FR`/`MC` (review fix `M14`).

7. **Lot E — Verify `gelyan-payment-stripe` BOFiP March 2026 EMI notice, forged HMAC webhook rejection, and mocked-Stripe T8/T9/T10 suite** (Terminal B):
   ```bash
   curl -s -b /tmp/gelyan-s4a-owner.cookies http://127.0.0.1:8090/api/admin/v1/config/schema | python3 -c 'import sys,json; s=[x for x in json.load(sys.stdin)["sections"] if x["module_id"]=="gelyan-payment-stripe"][0]; print(s["module_id"], "|", s["label"]); print(s["description"])'
   curl -s -w '\nforged stripe webhook: HTTP %{http_code}\n' -X POST -H 'Content-Type: application/json' -H 'Stripe-Signature: t=1750000000,v1=deadbeef' -d '{"id":"evt_forged","type":"checkout.session.completed","data":{"object":{"id":"cs_1"}}}' http://127.0.0.1:8090/api/webhooks/v1/stripe
   SQLX_OFFLINE=true DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan" cargo test -p gelyan-payment-stripe
   ```
   ✅ Schema description explicitly displays the `BOI-TVA-DECLA-30-10-30-20260325` EMI notice (never claiming cash-register exemption); forged webhook returns `HTTP 400` with `"type":"urn:gelyan:error:invalid_webhook_signature"`; `cargo test -p gelyan-payment-stripe` passes all 18 tests under the least-privilege `gelyan_app` role (8 unit tests incl. Demo Mode live-key guard, `Debug` secret redaction, save-time config validation, PII-minimized webhook payloads, HMAC constant-time verification; 10 mocked-Stripe tests incl. `c1`/`m1`/`m2_m3` review regressions, T8a 3× replay, T8b mid-TX rollback safety, T9a card decline + concurrent retry expiring prior session first, T9b 6-minute Phase-2 drift alignment & max reservation cap, T9c stale in-flight crash recovery, T10a late webhook after expiration auto-refund, T10b duplicate overpayment auto-refund).

8. **Lot F — Verify Admin 3-axis order lifecycle (`on_hold`, orthogonal fulfillment, audit comments, pre-invoice cancel releasing stock, late-wire refund recovery)** (Terminal B):
   ```bash
   ( set -e
     PID=$(psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     ADDR='{"first_name":"Claire","last_name":"Moreau","street_line1":"8 Place Bellecour","city":"Lyon","postcode":"69002","country_code":"FR"}'

     # Order 1: reject shipping while pending, hold/unhold unpaid -> pending, confirm wire -> confirmed/paid,
     # hold/unhold paid -> confirmed, ship -> deliver + complete, append audit comment.
     CART1=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items)
     T1=$(printf '%s' "$CART1" | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
     GT1=$(curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T1}" -d '{"carrier_code":"standard","method_code":"fr_colis_suivi"}' http://127.0.0.1:8090/api/store/v1/cart/shipping | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
     ORD1=$(curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T1}" \
       -d "{\"customer_email\":\"lotf1@example.test\",\"customer_first_name\":\"Claire\",\"customer_last_name\":\"Moreau\",\"billing_address\":${ADDR},\"shipping_address\":${ADDR},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"v1.0-fr\",\"expected_grand_total\":{\"amount\":\"${GT1}\",\"currency\":\"EUR\"}}" \
       http://127.0.0.1:8090/api/store/v1/checkout/place-order | python3 -c 'import sys,json; print(json.load(sys.stdin)["order_id"])')
     curl -s -w '\nillegal ship pending: HTTP %{http_code}\n' -b /tmp/gelyan-s4a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"fulfillment_status":"shipped"}' "http://127.0.0.1:8090/api/admin/v1/orders/${ORD1}/transition"
     curl -s -b /tmp/gelyan-s4a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"reason":"Check"}' "http://127.0.0.1:8090/api/admin/v1/orders/${ORD1}/hold" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("after hold unpaid:", d["order_status"], d["payment_status"])'
     curl -s -b /tmp/gelyan-s4a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"reason":"OK"}' "http://127.0.0.1:8090/api/admin/v1/orders/${ORD1}/unhold" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("after unhold unpaid:", d["order_status"], d["payment_status"])'
     curl -s -b /tmp/gelyan-s4a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d "{\"received_amount\":{\"amount\":\"${GT1}\",\"currency\":\"EUR\"},\"bank_reference\":\"VIR-S4A-001\"}" "http://127.0.0.1:8090/api/admin/v1/orders/${ORD1}/confirm-bank-transfer" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("after confirm wire:", d["order_status"], d["payment_status"])'
     curl -s -b /tmp/gelyan-s4a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"reason":"Address check"}' "http://127.0.0.1:8090/api/admin/v1/orders/${ORD1}/hold" >/dev/null
     curl -s -b /tmp/gelyan-s4a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{}' "http://127.0.0.1:8090/api/admin/v1/orders/${ORD1}/unhold" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("after unhold paid:", d["order_status"], d["payment_status"])'
     curl -s -b /tmp/gelyan-s4a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"fulfillment_status":"shipped","comment":"Dispatched"}' "http://127.0.0.1:8090/api/admin/v1/orders/${ORD1}/transition" >/dev/null
     curl -s -b /tmp/gelyan-s4a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"order_status":"completed","fulfillment_status":"delivered","comment":"Delivered"}' "http://127.0.0.1:8090/api/admin/v1/orders/${ORD1}/transition" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("after complete:", d["order_status"], d["payment_status"], d["fulfillment_status"])'
     curl -s -b /tmp/gelyan-s4a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"comment":"Verified by Ops"}' "http://127.0.0.1:8090/api/admin/v1/orders/${ORD1}/comments" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("last comment:", d["history"][-1]["comment"], "by_admin:", bool(d["history"][-1]["created_by_admin_id"]))'

     # Order 2: hold unpaid, cancel pre-invoice (releases reserved stock), record late wire -> payment_refunds, mark succeeded.
     CART2=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"2\"}" http://127.0.0.1:8090/api/store/v1/cart/items)
     T2=$(printf '%s' "$CART2" | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
     GT2=$(curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T2}" -d '{"carrier_code":"standard","method_code":"fr_colis_suivi"}' http://127.0.0.1:8090/api/store/v1/cart/shipping | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
     ORD2=$(curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T2}" \
       -d "{\"customer_email\":\"lotf2@example.test\",\"customer_first_name\":\"Lucas\",\"customer_last_name\":\"Bernard\",\"billing_address\":${ADDR},\"shipping_address\":${ADDR},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"v1.0-fr\",\"expected_grand_total\":{\"amount\":\"${GT2}\",\"currency\":\"EUR\"}}" \
       http://127.0.0.1:8090/api/store/v1/checkout/place-order | python3 -c 'import sys,json; print(json.load(sys.stdin)["order_id"])')
     echo "reserved before cancel: $(psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atqc "SELECT reserved_qty FROM inventory_items WHERE product_id='${PID}' AND source_code='default'")"
     curl -s -b /tmp/gelyan-s4a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"reason":"Hold before cancel"}' "http://127.0.0.1:8090/api/admin/v1/orders/${ORD2}/hold" >/dev/null
     curl -s -b /tmp/gelyan-s4a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"reason":"Canceled while on hold"}' "http://127.0.0.1:8090/api/admin/v1/orders/${ORD2}/cancel" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("after cancel on_hold:", d["order_status"])'
     echo "reserved after cancel: $(psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atqc "SELECT reserved_qty FROM inventory_items WHERE product_id='${PID}' AND source_code='default'")"
     RF_ID=$(curl -s -b /tmp/gelyan-s4a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d "{\"received_amount\":{\"amount\":\"${GT2}\",\"currency\":\"EUR\"},\"bank_reference\":\"VIR-LATE-002\"}" "http://127.0.0.1:8090/api/admin/v1/orders/${ORD2}/late-wire-refund" | python3 -c 'import sys,json; d=json.load(sys.stdin); print(d["refunds"][0]["id"])')
     curl -s -b /tmp/gelyan-s4a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"provider_refund_id":"SEPA-RET-002"}' "http://127.0.0.1:8090/api/admin/v1/payment-refunds/${RF_ID}/mark-succeeded" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("refund settled:", d["order_status"], d["has_payment_anomaly"], d["refunds"][0]["status"], d["refunds"][0]["provider_refund_id"], d["refunds"][0]["amount_display"])'
   )
   ```
   ✅ Prints `illegal ship pending: HTTP 409` (`urn:gelyan:error:invalid_order_transition`), `after hold unpaid: on_hold pending`, `after unhold unpaid: pending pending`, `after confirm wire: confirmed paid`, `after unhold paid: confirmed paid`, `after complete: completed paid delivered`, `last comment: Verified by Ops by_admin: True`, `reserved before cancel: 3.0000`, `after cancel on_hold: canceled`, `reserved after cancel: 1.0000` (Order 2's 2 units released cleanly), and `refund settled: canceled True succeeded SEPA-RET-002 185,70 €` (179,80 € of goods + 5,90 € shipping — a shipping method is now mandatory for physical goods, review fix `C3`).

9. **Visual verification in the Angular v22 Admin Back-Office** (browser):
   - Open `http://127.0.0.1:8090/admin/` and log in as `owner@gelyan.local` / `OwnerPassword!2026`.
   - Visit **Commandes** (`/orders`): test the 3-axis filter dropdowns (`order_status`, `payment_status`, `fulfillment_status`) and verify Order 2 shows the amber **Anomalie / Remboursement** badge.
   - Open Order 1 and Order 2 (`/orders/:id`): verify the EN 16931 VAT breakdown, **Transitions 3 axes** card, **Paiements & registre des remboursements** ledger (`SEPA-RET-002` `succeeded`), and internal audit comment form.
   - Visit **TVA & OSS** (`/taxes`): verify the EU OSS €10,000 tracker, Art. 293 B prospective toggle, and `tax_rules` creation/deletion table.
   - Visit **Paramètres** (`/settings`): verify the **Stripe Checkout (EMI — see French fiscal notice)** section displays the `BOI-TVA-DECLA-30-10-30-20260325` notice and **Standard Shipping** declarative settings.

10. **Stop the stack and clean up temporary files**:
    - Press `Ctrl+C` in Terminal A (stops `[store]`, `[api]`, and `[search]` Meilisearch CE cleanly), then run:
    ```bash
    rm -f /tmp/gelyan-s4a-owner.cookies
    ```
    ✅ All local processes exit cleanly (ports `4200`, `8090`, `7700` released) and the temporary cookie file is removed.

## Retest after fix — PR #18 review (round 1)

Covers only the scenarios impacted by the review fixes (`C1`–`C4`, `M1`–`M17`, `m1`–`m23`). Scenarios 6, 7 and 8 above were also updated (mandatory shipping, domestic-only flat rate, 18 Stripe tests).

> **Migration 4 was amended** (new partial indexes, `purge_expired_webhook_events`, column-level grants on `payment_refunds`): any database migrated from the previous PR revision has a checksum mismatch. Run the gate against a **disposable** database and restart the dev stack with `--fresh`.

R1. **Run the full Definition-of-Done gate on a disposable database** (Terminal B):
   ```bash
   psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -c 'DROP DATABASE IF EXISTS gelyan_s4a_retest' -c 'CREATE DATABASE gelyan_s4a_retest' && DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_s4a_retest" ./scripts/check-all.sh
   ```
   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` — every Sprint 4 business test (`sprint4_*`, Stripe `t8`–`t10`, `c1_async_processing…`, `m1_cancel_during_inflight…`, `m2_m3_retry_rejects…`) now runs through a `SET ROLE gelyan_app` pool (`M16`).

R2. **Restart the stack on a fresh database** (Terminal A — stop the previous one with `Ctrl+C` first):
   ```bash
   npm run dev -- --fresh
   ```
   ✅ Same banner as step 2 (API `127.0.0.1:8090`, storefront `127.0.0.1:4200`).

R3. **`C3` / `M14` — shipping is mandatory for physical goods, domestic rates stay domestic** (Terminal B):
   ```bash
   ( set -e
     PID=$(psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     ADDR='{"first_name":"Claire","last_name":"Moreau","street_line1":"8 Place Bellecour","city":"Lyon","postcode":"69002","country_code":"FR"}'
     CART=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items)
     T=$(printf '%s' "$CART" | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
     GT=$(printf '%s' "$CART" | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
     curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" \
       -d "{\"customer_email\":\"retest1@example.test\",\"customer_first_name\":\"Claire\",\"customer_last_name\":\"Moreau\",\"billing_address\":${ADDR},\"shipping_address\":${ADDR},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"v1.0-fr\",\"expected_grand_total\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"}}" \
       http://127.0.0.1:8090/api/store/v1/checkout/place-order | python3 -c 'import sys,json; d=json.load(sys.stdin); print("place-order without shipping:", d["type"], d["status"])'
     curl -s -H "X-Cart-Token: ${T}" http://127.0.0.1:8090/api/store/v1/cart/shipping-rates | python3 -c 'import sys,json; print("FR rates:", sorted(r["method_code"] for r in json.load(sys.stdin)["rates"]))'
     for C in US GP DE; do
       curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d "{\"country_code\":\"${C}\"}" http://127.0.0.1:8090/api/store/v1/cart/destination >/dev/null
       curl -s -H "X-Cart-Token: ${T}" http://127.0.0.1:8090/api/store/v1/cart/shipping-rates | python3 -c "import sys,json; print('${C} rates:', [(r['method_code'], r['amount_display']) for r in json.load(sys.stdin)['rates']])"
     done
   )
   ```
   ✅ Prints `place-order without shipping: urn:gelyan:error:shipping_method_required 422`, `FR rates: ['eu_standard', 'flat_rate', 'fr_colis_suivi', 'free_shipping']`, `US rates: [('international_standard', '24,90\u202f€')]`, `GP rates: [('dom_outremer', '16,90\u202f€')]` (all DOM share one rate instead of the EU tariff) and `DE rates: [('eu_standard', '12,90\u202f€')]`.

R4. **`C4` / `M3` / `M11` / `M12` / `m17` — late wire idempotency, operator RBAC, single refund settlement, cross-provider retry, localized Admin amounts** (Terminal B):
   ```bash
   ( set -e
     DB='postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev'
     API=http://127.0.0.1:8090
     curl -s -o /dev/null -w 'owner login: %{http_code}\n' -c /tmp/gelyan-s4a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' $API/api/admin/v1/auth/login
     curl -s -o /dev/null -w 'ops login: %{http_code}\n' -c /tmp/gelyan-s4a-ops.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"email":"ops@gelyan.local","password":"OperatorPassword!2026"}' $API/api/admin/v1/auth/login
     PID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     ADDR='{"first_name":"Lucas","last_name":"Bernard","street_line1":"8 Place Bellecour","city":"Lyon","postcode":"69002","country_code":"FR"}'
     T=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"2\"}" $API/api/store/v1/cart/items | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
     GT=$(curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d '{"carrier_code":"standard","method_code":"fr_colis_suivi"}' $API/api/store/v1/cart/shipping | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
     PLACED=$(curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" \
       -d "{\"customer_email\":\"retest2@example.test\",\"customer_first_name\":\"Lucas\",\"customer_last_name\":\"Bernard\",\"billing_address\":${ADDR},\"shipping_address\":${ADDR},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"v1.0-fr\",\"expected_grand_total\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"}}" \
       $API/api/store/v1/checkout/place-order)
     ORD=$(printf '%s' "$PLACED" | python3 -c 'import sys,json; print(json.load(sys.stdin)["order_id"])')
     TRK=$(printf '%s' "$PLACED" | python3 -c 'import sys,json; print(json.load(sys.stdin)["tracking_token"])')
     echo "order placed with shipping, grand_total=${GT}"
     curl -s -X POST -H 'Content-Type: application/json' -d "{\"tracking_token\":\"${TRK}\",\"payment_provider_code\":\"stripe\"}" $API/api/store/v1/orders/${ORD}/payment-attempts | python3 -c 'import sys,json; print("stripe retry on bank order:", json.load(sys.stdin)["type"])'
     curl -s -b /tmp/gelyan-s4a-owner.cookies $API/api/admin/v1/orders/${ORD} | python3 -c 'import sys,json; d=json.load(sys.stdin); print("admin display:", repr(d["subtotal_excl_tax_display"]), repr(d["shipping_incl_tax_display"]), repr(d["tax_amount_display"]), repr(d["items"][0]["row_total_incl_tax_display"]), repr(d["payments"][0]["amount_captured_display"]))'
     curl -s -b /tmp/gelyan-s4a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"reason":"Retest cancel"}' $API/api/admin/v1/orders/${ORD}/cancel | python3 -c 'import sys,json; print("after cancel:", json.load(sys.stdin)["order_status"])'
     curl -s -b /tmp/gelyan-s4a-ops.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d "{\"received_amount\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"},\"bank_reference\":\"VIR-RETEST-1\"}" $API/api/admin/v1/orders/${ORD}/late-wire-refund | python3 -c 'import sys,json; print("operator late wire:", json.load(sys.stdin)["type"])'
     curl -s -b /tmp/gelyan-s4a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d "{\"received_amount\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"},\"bank_reference\":\"  \"}" $API/api/admin/v1/orders/${ORD}/late-wire-refund | python3 -c 'import sys,json; print("late wire blank ref:", json.load(sys.stdin)["status"])'
     RF=$(curl -s -b /tmp/gelyan-s4a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d "{\"received_amount\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"},\"bank_reference\":\"VIR-RETEST-1\"}" $API/api/admin/v1/orders/${ORD}/late-wire-refund | python3 -c 'import sys,json; print(json.load(sys.stdin)["refunds"][0]["id"])')
     echo "late wire recorded"
     curl -s -b /tmp/gelyan-s4a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d "{\"received_amount\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"},\"bank_reference\":\"VIR-RETEST-1\"}" $API/api/admin/v1/orders/${ORD}/late-wire-refund | python3 -c 'import sys,json; d=json.load(sys.stdin); print("late wire replay:", d["type"], d["status"])'
     curl -s -b /tmp/gelyan-s4a-ops.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{}' $API/api/admin/v1/payment-refunds/${RF}/mark-succeeded | python3 -c 'import sys,json; print("operator mark-succeeded:", json.load(sys.stdin)["type"])'
     for i in 1 2; do curl -s -b /tmp/gelyan-s4a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"provider_refund_id":"SEPA-RETEST-1","comment":"Retour SEPA"}' $API/api/admin/v1/payment-refunds/${RF}/mark-succeeded | python3 -c "import sys,json; d=json.load(sys.stdin); print('owner mark-succeeded #${i}:', d['refunds'][0]['status'], d['refunds'][0]['amount_display'])"; done
     echo "settlement history rows: $(psql "$DB" -Atqc "SELECT COUNT(*) FROM order_status_history WHERE order_id='${ORD}' AND comment='Retour SEPA'")"
     echo "refund rows: $(psql "$DB" -Atqc "SELECT COUNT(*) FROM payment_refunds pr JOIN order_payments op ON op.id=pr.order_payment_id WHERE op.order_id='${ORD}'")"
   )
   ```
   ✅ Prints `owner login: 200`, `ops login: 200`, `order placed with shipping, grand_total=185.70`, `stripe retry on bank order: urn:gelyan:error:payment_provider_mismatch`, `admin display: '149,83\u202f€' '5,90\u202f€' '30,95\u202f€' '179,80\u202f€' '0,00\u202f€'`, `after cancel: canceled`, `operator late wire: urn:gelyan:error:insufficient_role`, `late wire blank ref: 422`, `late wire recorded`, `late wire replay: urn:gelyan:error:late_wire_already_recorded 409`, `operator mark-succeeded: urn:gelyan:error:insufficient_role`, `owner mark-succeeded #1: succeeded 185,70 €`, `owner mark-succeeded #2: succeeded 185,70 €`, `settlement history rows: 1` and `refund rows: 1`.

R5. **`M13` — invalid or forbidden configuration is rejected at save time, nothing is stored** (Terminal B, reuses the owner cookie from R4):
   ```bash
   for BODY in '{"scope_type":"global","updates":[{"module_id":"gelyan-payment-stripe","path":"publishable_key","value":"pk_live_forbidden"}]}' '{"scope_type":"global","updates":[{"module_id":"gelyan-payment-stripe","path":"session_expiry_minutes","value":500}]}' '{"scope_type":"global","updates":[{"module_id":"shipping_standard","path":"flat_rate.allowed_countries","value":"FR,XYZ"}]}'; do curl -s -b /tmp/gelyan-s4a-owner.cookies -X PUT -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d "$BODY" http://127.0.0.1:8090/api/admin/v1/config/values | python3 -c 'import sys,json; d=json.load(sys.stdin); print(d["type"], d["status"], sorted(d["errors"].keys()))'; done
   psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atqc "SELECT COUNT(*) FROM config_values WHERE module_id IN ('gelyan-payment-stripe','shipping_standard')"
   ```
   ✅ Prints `urn:gelyan:error:stripe_live_key_in_demo_mode 422 ['publishable_key']`, `urn:gelyan:error:invalid_config_value 422 ['session_expiry_minutes']`, `urn:gelyan:error:invalid_shipping_config 422 ['flat_rate.allowed_countries']`, then `0`.

R6. **`m17`–`m20` — Admin UI confirmations, localized amounts and operator read-only mode** (browser):
   - Log in at `http://127.0.0.1:8090/admin/` as `owner@gelyan.local` / `OwnerPassword!2026`, open the canceled order from R4: every amount (lines, subtotal, shipping, VAT, collected, payments) is shown as `179,80 €` style — never `179.80 EUR`; the late-wire form now requires **Référence bancaire \***.
   - On **TVA & OSS** (`/taxes`), click **Activer franchise art. 293 B**: a confirmation dialog shows the editable statutory mention — click **Annuler** (nothing changes). The rules table shows a **Validité** column, **Clôturer** and **Supprimer** both ask for confirmation.
   - Log out, log in as `ops@gelyan.local` / `OperatorPassword!2026`: the order page hides **Marquer remboursé** and the late-wire card; `/taxes` shows the **Lecture seule** banner with disabled write buttons.

R7. **Clean up**:
   ```bash
   rm -f /tmp/gelyan-s4a-owner.cookies /tmp/gelyan-s4a-ops.cookies && psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -c 'DROP DATABASE IF EXISTS gelyan_s4a_retest'
   ```
   ✅ Temporary cookies and the disposable database are removed.


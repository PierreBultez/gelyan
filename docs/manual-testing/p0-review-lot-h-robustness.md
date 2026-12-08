# P0 Review Lot H — Local Manual Test Walkthrough (Robustness)

Covers branch `fix/p0-review-lot-h-robustness`, which fixes the Phase 0 ultra-review findings of
Lot H:

- **m6** — Cart abuse. `POST /api/store/v1/cart/items` only accepts empty `custom_options`
  (`{}` or `null`) in P0 (`422 validation_failed` otherwise), and the merged quantity of a cart
  line is capped at `MAX_CART_ITEM_QTY = 10000` inside the atomic `ON CONFLICT … DO UPDATE …
  WHERE` upsert (sequential and concurrent double-clicks), as well as on `PATCH`.
- **m7** — Single tax destination. VAT and shipping read `(country, region, postcode)` from ONE
  address (shipping address, else billing address; in carts the explicit destination as a whole,
  else the saved one) — a Spanish shipping address without region never inherits the French
  billing region.
- **m10** — `POST /api/store/v1/orders/{id}/payment-attempts` is reserved to hosted-session
  providers (`PaymentProvider::supports_hosted_session_retry`, `true` for Stripe only); bank
  transfer answers `422 payment_provider_not_retryable` and no attempt row is created.
- **m12** — `payments.rs` measures the in-flight window, the order expiry and the settlement
  `settled_at` on the PostgreSQL clock (`now()`), never `OffsetDateTime::now_utc()`; the test clock
  override still wins.
- **m17** — An `active` physical product requires `weight_grams > 0` (Admin API + Admin form);
  drafts, archived, `virtual` and `downloadable` products may omit it. A legacy weightless line
  makes shipping quotes fail with `409 product_weight_missing` instead of weighing 0 g.
- **m18** — Omnibus (`compute_omnibus_reference`, `compute_lowest_price_30d_display`, Admin list
  batch) converts prices / promotions / history recorded on the opposite HT/TTC basis with the
  product's VAT rate instead of ignoring them.
- **m20** — Image decoding is bounded by a static semaphore (`cpus.clamp(2, 4)` permits) held for
  the whole `spawn_blocking` decode / resize / WebP encode.
- **m27** — Outside demo mode the bank-transfer IBAN must pass ISO 13616 (country length +
  `mod 97`), at startup, when saving settings and when resolving them; the synthetic demo IBAN is
  only accepted in demo mode.

> Every command below is standalone and copy-pasteable from the repository root. Keep Terminal A
> running from step 2 to the end, and run the other commands in Terminal B.

1. **Run the full automated Definition of Done gate on a disposable database** (Terminal B):
   ```bash
   git checkout fix/p0-review-lot-h-robustness && git pull --ff-only && psql 'postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -X -q -c 'DROP DATABASE IF EXISTS gelyan_lot_h_checks' -c 'CREATE DATABASE gelyan_lot_h_checks' && DATABASE_URL='postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_lot_h_checks' ./scripts/check-all.sh
   ```
   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` It includes the new suites
   `review_lot_h_robustness` (9 `#[sqlx::test]` under `gelyan_app`: m6 ×2, m7, m10 ×2, m12,
   m17 ×2, m18) and `review_lot_h_http` (m6 + m10 HTTP contract), the new unit tests
   (`m6_*`, `m7_*` in `cart.rs` / `orders.rs`, `m18_convert_tax_basis_*`, `m20_*`, `m27_*`), the
   admin Vitest spec « requires a positive weight… » and the Playwright admin product creation
   (now filling the weight).

2. **Start the native stack on a fresh disposable `gelyan_dev` database** (Terminal A — keep open):
   ```bash
   npm run dev -- --fresh
   ```
   ✅ Prints the Storefront (`http://127.0.0.1:4200/`), Admin (`http://127.0.0.1:8090/admin/`)
   and the `owner@gelyan.local` / `OwnerPassword!2026` account.

3. **m6 — Non-empty `custom_options` rejected, `{}` / `null` accepted, line capped at 10 000** (Terminal B):
   ```bash
   ( set -e
     PID=$(psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\",\"custom_options\":{\"gift\":\"hi\"}}" http://127.0.0.1:8090/api/store/v1/cart/items | python3 -c 'import sys,json; d=json.load(sys.stdin); print("gift:", d["status"], d["type"], d["errors"])'
     for O in '{}' 'null'; do curl -s -o /dev/null -w "custom_options $O: %{http_code}\n" -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\",\"custom_options\":$O}" http://127.0.0.1:8090/api/store/v1/cart/items; done
     T=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"6000\"}" http://127.0.0.1:8090/api/store/v1/cart/items | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
     curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d "{\"product_id\":\"${PID}\",\"qty\":\"5000\"}" http://127.0.0.1:8090/api/store/v1/cart/items | python3 -c 'import sys,json; d=json.load(sys.stdin); print("6000 + 5000:", d["status"], d["type"], d["errors"])'
     curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d "{\"product_id\":\"${PID}\",\"qty\":\"4000\"}" http://127.0.0.1:8090/api/store/v1/cart/items | python3 -c 'import sys,json; d=json.load(sys.stdin); print("6000 + 4000: line qty", [i["qty"] for i in d["cart"]["items"]])'
   )
   ```
   ✅
   ```text
   gift: 422 urn:gelyan:error:validation_failed {'custom_options': ['must be an empty JSON object']}
   custom_options {}: 200
   custom_options null: 200
   6000 + 5000: 422 urn:gelyan:error:validation_failed {'qty': ['cumulative quantity for this line must be at most 10000']}
   6000 + 4000: line qty ['10000']
   ```
   (The concurrent double-click case — two simultaneous 6000-unit adds, exactly one wins — is
   covered by `m6_caps_the_merged_line_quantity_sequentially_concurrently_and_on_update`.)

4. **m7 + m10 — Billed in Île-de-France, shipped to Madrid without region; then try to retry the
   bank transfer** (Terminal B). The step opts into OSS (destination taxation) and adds an `ES`
   21 % rule plus a decoy `(ES, IDF)` 50 % rule that only the old field mixing could match.
   ```bash
   ( set -e
     DB='postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev'
     psql "$DB" -Atqc "INSERT INTO config_values (scope_type, module_id, path, value_json) VALUES ('global', 'core', 'tax.oss_opted_in', 'true'::jsonb)"
     psql "$DB" -Atqc "INSERT INTO tax_rules (product_tax_class_id, customer_tax_class_id, country_code, region_code, postcode_pattern, rate, name, priority, valid_period) SELECT ptc.id, ctc.id, 'ES', r.region, '', r.rate, r.name, r.prio, tstzrange('2020-01-01', NULL, '[)') FROM tax_classes ptc, tax_classes ctc, (VALUES ('', 21.0, 'IVA ES 21%', 0), ('IDF', 50.0, 'Decoy IDF 50%', 10)) AS r(region, rate, name, prio) WHERE ptc.code = 'product_standard' AND ctc.code = 'customer_retail'"
     PID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     T=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
     curl -s -o /dev/null -w 'destination ES: %{http_code}\n' -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d '{"country_code":"ES","postcode":"28001"}' http://127.0.0.1:8090/api/store/v1/cart/destination
     GT=$(curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d '{"carrier_code":"standard","method_code":"eu_standard"}' http://127.0.0.1:8090/api/store/v1/cart/shipping | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
     BILL='{"first_name":"Claire","last_name":"Moreau","street_line1":"8 rue de Rivoli","city":"Paris","region":"IDF","postcode":"75001","country_code":"FR"}'
     SHIP='{"first_name":"Claire","last_name":"Moreau","street_line1":"Calle de Alcala 1","city":"Madrid","postcode":"28001","country_code":"ES"}'
     curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d "{\"customer_email\":\"loth@example.test\",\"customer_first_name\":\"Claire\",\"customer_last_name\":\"Moreau\",\"billing_address\":${BILL},\"shipping_address\":${SHIP},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"demo-v1.0-fr\",\"expected_grand_total\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"}}" http://127.0.0.1:8090/api/store/v1/checkout/place-order > /tmp/gelyan-lot-h-order.json
     python3 -c 'import json; d=json.load(open("/tmp/gelyan-lot-h-order.json")); print("order:", d["order_number"], d["grand_total_display"])'
     psql "$DB" -Atqc "SELECT 'VAT destination: ' || o.vat_destination_country || ', line rate: ' || i.tax_rate FROM orders o JOIN order_items i ON i.order_id = o.id WHERE o.customer_email = 'loth@example.test'"
     OID=$(python3 -c 'import json; print(json.load(open("/tmp/gelyan-lot-h-order.json"))["order_id"])')
     TT=$(python3 -c 'import json; print(json.load(open("/tmp/gelyan-lot-h-order.json"))["tracking_token"])')
     curl -s -X POST -H 'Content-Type: application/json' -d "{\"tracking_token\":\"${TT}\",\"payment_provider_code\":\"bank_transfer\"}" "http://127.0.0.1:8090/api/store/v1/orders/${OID}/payment-attempts" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("retry:", d["status"], d["type"])'
     psql "$DB" -Atqc "SELECT 'attempts: ' || count(*) FROM order_payments p JOIN orders o ON o.id = p.order_id WHERE o.customer_email = 'loth@example.test'"
   )
   ```
   ✅
   ```text
   destination ES: 200
   order: ORD-2026-000001 102,80 €
   VAT destination: ES, line rate: 21.0000
   retry: 422 urn:gelyan:error:payment_provider_not_retryable
   attempts: 1
   ```
   (`21.0000`, never the `50.0000` decoy: `(ES, None)` is resolved, not `(ES, IDF)`.)

5. **m17 — Admin API: an active physical product needs a weight > 0** (Terminal B):
   ```bash
   ( set -e
     DB='postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev'
     curl -s -o /dev/null -w 'owner login: %{http_code}\n' -c /tmp/gelyan-lot-h-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' http://127.0.0.1:8090/api/admin/v1/auth/login
     read -r SET TC CH ST <<< "$(psql "$DB" -AtqF ' ' -c "SELECT (SELECT id FROM attribute_sets ORDER BY code LIMIT 1), (SELECT id FROM tax_classes WHERE code = 'product_standard'), (SELECT id FROM channels ORDER BY created_at LIMIT 1), (SELECT id FROM stores ORDER BY created_at LIMIT 1)")"
     for W in null 0 180; do
       curl -s -o /tmp/gelyan-lot-h-product.json -w "active product, weight_grams=$W: %{http_code} " -b /tmp/gelyan-lot-h-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d "{\"sku\":\"LOTH-W-$W\",\"attribute_set_id\":\"$SET\",\"tax_class_id\":\"$TC\",\"status\":\"active\",\"weight_grams\":$W,\"channels\":[{\"channel_id\":\"$CH\",\"is_enabled\":true}],\"translations\":[{\"store_id\":\"$ST\",\"name\":\"Lot H $W\",\"slug\":\"lot-h-weight-$W\"}]}" http://127.0.0.1:8090/api/admin/v1/products
       python3 -c 'import json; d=json.load(open("/tmp/gelyan-lot-h-product.json")); print(d.get("errors") or (d["status"], d["weight_grams"]))'
     done
     curl -s -o /dev/null -w 'draft without weight: %{http_code}\n' -b /tmp/gelyan-lot-h-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d "{\"sku\":\"LOTH-DRAFT\",\"attribute_set_id\":\"$SET\",\"tax_class_id\":\"$TC\",\"status\":\"draft\",\"channels\":[{\"channel_id\":\"$CH\",\"is_enabled\":true}],\"translations\":[{\"store_id\":\"$ST\",\"name\":\"Lot H brouillon\",\"slug\":\"lot-h-brouillon\"}]}" http://127.0.0.1:8090/api/admin/v1/products
   )
   ```
   ✅
   ```text
   owner login: 200
   active product, weight_grams=null: 422 {'weight_grams': ['required and must be > 0 for an active physical product']}
   active product, weight_grams=0: 422 {'weight_grams': ['required and must be > 0 for an active physical product']}
   active product, weight_grams=180: 201 ('active', 180)
   draft without weight: 201
   ```
   (Virtual products active without weight and draft → active transitions are covered by
   `m17_active_physical_products_require_a_positive_weight`.)

6. **m17 — A legacy weightless physical line is never quoted as 0 g** (Terminal B):
   ```bash
   ( set -e
     DB='postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev'
     PID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     T=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
     curl -s -H "X-Cart-Token: ${T}" 'http://127.0.0.1:8090/api/store/v1/cart/shipping-rates?country_code=FR&postcode=75001' | python3 -c 'import sys,json; d=json.load(sys.stdin); print("with weight:", [r["method_code"] for r in (d if isinstance(d,list) else d.get("rates", d.get("items", [])))])'
     psql "$DB" -Atqc "UPDATE products SET weight_grams = NULL WHERE id = '${PID}'"
     curl -s -H "X-Cart-Token: ${T}" 'http://127.0.0.1:8090/api/store/v1/cart/shipping-rates?country_code=FR&postcode=75001' | python3 -c 'import sys,json; d=json.load(sys.stdin); print("legacy weightless:", d["status"], d["type"])'
     psql "$DB" -Atqc "UPDATE products SET weight_grams = 580 WHERE id = '${PID}'"
   )
   ```
   ✅
   ```text
   with weight: ['free_shipping', 'flat_rate', 'eu_standard', 'fr_colis_suivi']
   legacy weightless: 409 urn:gelyan:error:product_weight_missing
   ```
   (The demo weight, 580 g, is restored at the end.)

7. **m17 — Admin form** (browser): open `http://127.0.0.1:8090/admin/products/new` (log in as
   `owner@gelyan.local` / `OwnerPassword!2026` if asked), fill **Nom** `Bonnet Lot H`, **SKU**
   `LOTH-UI-001`, **Adresse de page** `bonnet-lot-h`, set **Statut** to **En ligne** and leave
   **Poids** empty.
   ✅ The save bar reads « Renseignez un poids supérieur à 0 g pour un produit physique en
   ligne. » and **Enregistrer** is disabled; typing `180` in **Poids** removes the message.
   Click **Annuler** (nothing is created).

8. **m18 — Omnibus converts a price recorded in HT** (Terminal B): 10 days ago the hoodie sold at
   50,00 € HT (= 60,00 € TTC at 20 %); a 70,00 € TTC promotion starts now.
   ```bash
   ( set -e
     DB='postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev'
     read -r PID CH ST SLUG <<< "$(psql "$DB" -AtqF ' ' -c "SELECT p.id, pc.channel_id, t.store_id, t.slug FROM products p JOIN product_channels pc ON pc.product_id = p.id JOIN product_translations t ON t.product_id = p.id WHERE p.sku = 'KPG-HOODIE-001' LIMIT 1")"
     psql "$DB" -Atqc "INSERT INTO price_history (product_id, channel_id, currency_code, tax_included, effective_price, recorded_at) VALUES ('$PID', '$CH', 'EUR', FALSE, 50.00, now() - interval '10 days')"
     psql "$DB" -Atqc "INSERT INTO product_promotions (product_id, channel_id, currency_code, tax_included, promotional_price, valid_period) VALUES ('$PID', '$CH', 'EUR', TRUE, 70.00, tstzrange(now(), now() + interval '5 days', '[)'))"
     curl -s "http://127.0.0.1:8090/api/store/v1/resolve?path=$SLUG" | python3 -c 'import sys,json; o=json.load(sys.stdin)["product"]["omnibus"]; print("storefront TTC:", o["current_price_display"], "| 30-day reference:", o["reference_price_display"], "| badge:", o["show_discount_badge"])'
     curl -s -b /tmp/gelyan-lot-h-owner.cookies -H 'X-Gelyan-Client: manual-test' "http://127.0.0.1:8090/api/admin/v1/products/$PID?store_id=$ST" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("admin lowest 30 days:", d["lowest_price_30d_display"])'
   )
   ```
   ✅
   ```text
   storefront TTC: 70,00 € | 30-day reference: 60,00 € | badge: False
   admin lowest 30 days: 60,00 €
   ```
   (Before the fix the HT row was ignored: reference 89,90 € and a misleading « -22 % » badge.
   The reverse direction — channel switched to HT, TTC rows converted, `70,00 € → 58,33 €` — is
   covered by `m18_omnibus_converts_ht_and_ttc_rows_into_the_channel_basis`.)

9. **m12, m18, m20 — Focused automated checks** (Terminal B; `gelyan_lot_h_checks` from step 1):
   ```bash
   DATABASE_URL='postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_lot_h_checks' cargo test -q -p gelyan-core --test review_lot_h_robustness -- m12_ m18_ 2>&1 | grep 'test result'; cargo test -q -p gelyan-core --lib -- m20 m18_convert 2>&1 | grep 'test result'
   ```
   ✅ `test result: ok. 2 passed; …` twice — m12: an in-flight
   attempt stamped 30 s ago by PostgreSQL answers `409 payment_attempt_in_progress`, after the
   threshold the SAME attempt is replayed and its claim is stamped with the database clock, and the
   test clock override still yields `order_expired`; m20: decoding waits for a free permit and
   gives it back after a corrupt PNG.

10. **m27 — A live store refuses an invalid IBAN at startup** (Terminal B):
    ```bash
    for IBAN in 'FR76 3000 1007 9412 3456 7890 186' 'FR76 3000 1007 9412 3456 7890 18' 'FR0000000000000000000000000'; do env GELYAN_BANK_TRANSFER_IBAN="$IBAN" GELYAN_BANK_TRANSFER_ACCOUNT_HOLDER='Boutique Test SAS' GELYAN_BANK_TRANSFER_BIC='BNPAFRPPXXX' GELYAN_ALLOW_UNIMPLEMENTED_WITHDRAWAL=true GELYAN_DEMO_MODE=false GELYAN_WORKER_ENABLED=false GELYAN_BIND_ADDR=127.0.0.1:8091 GELYAN_MASTER_KEY=00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff DATABASE_URL='postgres://gelyan_app:gelyan_app_dev@127.0.0.1:5432/gelyan_dev' GELYAN_LOG_FORMAT=pretty timeout 20 target/debug/gelyan-server 2>&1 | grep -o 'validation error: .*'; echo "exit: ${PIPESTATUS[0]}"; done
    ```
    ✅
    ```text
    validation error: invalid IBAN: check digits do not match (ISO 13616 mod 97); please re-check the IBAN
    exit: 1
    validation error: invalid IBAN: a FR IBAN must be exactly 27 characters long
    exit: 1
    validation error: invalid IBAN: check digits do not match (ISO 13616 mod 97); please re-check the IBAN
    exit: 1
    ```
    (one mistyped digit, one missing digit, and the synthetic demo IBAN outside demo mode).

11. **m27 — A valid IBAN typed with spaces and lower case is normalized** (Terminal B): starts a
    live server on 8091 against `gelyan_dev`, places a bank-transfer order and prints the IBAN
    shown to the customer.
    ```bash
    ( env GELYAN_BANK_TRANSFER_IBAN='fr76 3000 1007 9412 3456 7890 185' GELYAN_BANK_TRANSFER_ACCOUNT_HOLDER='Boutique Test SAS' GELYAN_BANK_TRANSFER_BIC='BNPAFRPPXXX' GELYAN_ALLOW_UNIMPLEMENTED_WITHDRAWAL=true GELYAN_DEMO_MODE=false GELYAN_WORKER_ENABLED=false GELYAN_BIND_ADDR=127.0.0.1:8091 GELYAN_MASTER_KEY=00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff DATABASE_URL='postgres://gelyan_app:gelyan_app_dev@127.0.0.1:5432/gelyan_dev' GELYAN_LOG_FORMAT=pretty target/debug/gelyan-server > /tmp/gelyan-lot-h-iban.log 2>&1 & echo $! > /tmp/gelyan-lot-h-iban.pid ); for i in $(seq 30); do curl -sf -o /dev/null http://127.0.0.1:8091/health && break; sleep 0.5; done; curl -s -o /dev/null -w 'health: %{http_code}\n' http://127.0.0.1:8091/health; ( set -e
      PID=$(psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atqc "SELECT id FROM products WHERE sku='KPG-CARE-004'")
      T=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8091/api/store/v1/cart/items | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
      curl -s -o /dev/null -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d '{"country_code":"FR","postcode":"75001"}' http://127.0.0.1:8091/api/store/v1/cart/destination
      GT=$(curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d '{"carrier_code":"standard","method_code":"fr_colis_suivi"}' http://127.0.0.1:8091/api/store/v1/cart/shipping | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
      ADDR='{"first_name":"Claire","last_name":"Moreau","street_line1":"8 rue de Rivoli","city":"Paris","postcode":"75001","country_code":"FR"}'
      curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d "{\"customer_email\":\"loth-iban@example.test\",\"customer_first_name\":\"Claire\",\"customer_last_name\":\"Moreau\",\"billing_address\":${ADDR},\"shipping_address\":${ADDR},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"demo-v1.0-fr\",\"expected_grand_total\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"}}" http://127.0.0.1:8091/api/store/v1/checkout/place-order | python3 -c 'import sys,json; d=json.load(sys.stdin); print("wire IBAN:", d["bank_transfer_instructions"]["iban"])'
    ); kill "$(cat /tmp/gelyan-lot-h-iban.pid)"
    ```
    ✅ `health: 200` then `wire IBAN: FR7630001007941234567890185`. (Saved overrides with a typo
    are refused with `422 invalid_iban`: `m27_demo_iban_is_only_accepted_in_demo_mode`.)

12. **Cleanup** (Terminal A: **Ctrl+C**, then Terminal B):
    ```bash
    rm -f /tmp/gelyan-lot-h-order.json /tmp/gelyan-lot-h-product.json /tmp/gelyan-lot-h-owner.cookies /tmp/gelyan-lot-h-iban.log /tmp/gelyan-lot-h-iban.pid && psql 'postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -X -q -c 'DROP DATABASE IF EXISTS gelyan_lot_h_checks'
    ```
    ✅ No output. `gelyan_dev` is re-created by the next `npm run dev -- --fresh`.

# Sprint 5a — Local Manual Test Walkthrough (Lots A–B)

Run from the repository root on the PR branch after installing the native development
prerequisites. PostgreSQL must have the local `gelyan_migrator` and `gelyan_app` roles.
The stack uses PostgreSQL at `127.0.0.1:5432` by default and dedicated ports for the API
(`8290`), storefront (`4400`) and Meilisearch (`7890`). Keep Terminal A running through the retests.

1. **Run the automated gate on a disposable database** (Terminal B):
   ```bash
   ( set -e
     DB_ROOT="postgresql://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}"
     psql "$DB_ROOT/postgres" -X -v ON_ERROR_STOP=1 <<'SQL'
   SELECT 'CREATE DATABASE gelyan_s5a_checks'
   WHERE NOT EXISTS (SELECT 1 FROM pg_database WHERE datname = 'gelyan_s5a_checks')
   \gexec
   SQL
     DATABASE_URL="$DB_ROOT/gelyan_s5a_checks" ./scripts/check-all.sh
   )
   ```
   ✅ The script prints `ALL DEFINITION-OF-DONE CHECKS PASSED.`. The E2E suite uses its own disposable database.

2. **Start the demo on a separate disposable database** (Terminal A — keep open):
   ```bash
   GELYAN_DEV_DB=gelyan_s5a_manual GELYAN_DEV_STATE_DIR=/tmp/gelyan-s5a-manual-state \
     GELYAN_DEV_API_PORT=8290 GELYAN_DEV_STORE_PORT=4400 GELYAN_DEV_SEARCH_PORT=7890 \
     npm run dev -- --fresh
   ```
   ✅ Meilisearch, the API, and SSR start. Only `gelyan_s5a_manual` is refreshed.

3. **Log in as `owner@gelyan.local` and place two demo orders (one unpaid B2B wire with punctuation in the company name, one confirmed wire)** (Terminal B):
   ```bash
   curl -s -o /dev/null -w 'owner login: %{http_code}\n' -c /tmp/gelyan-s5a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' http://127.0.0.1:8290/api/admin/v1/auth/login
   ( set -e
     PID=$(psql "postgresql://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_s5a_manual" -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     ADDR='{"first_name":"Camille","last_name":"Laurent","street_line1":"12 Rue de la Paix","city":"Paris","postcode":"75002","country_code":"FR"}'

     CART1=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8290/api/store/v1/cart/items)
     T1=$(printf '%s' "$CART1" | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
     GT1=$(curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T1}" -d '{"carrier_code":"standard","method_code":"fr_colis_suivi"}' http://127.0.0.1:8290/api/store/v1/cart/shipping | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
     curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T1}" \
       -d "{\"customer_email\":\"camille@atelier-nord.fr\",\"customer_first_name\":\"Camille\",\"customer_last_name\":\"Laurent\",\"buyer_company_name\":\"Atelier_100%_Nord\",\"buyer_siren\":\"892345678\",\"billing_address\":${ADDR},\"shipping_address\":${ADDR},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"demo-v1.0-fr\",\"expected_grand_total\":{\"amount\":\"${GT1}\",\"currency\":\"EUR\"}}" \
       http://127.0.0.1:8290/api/store/v1/checkout/place-order | python3 -c 'import sys,json; d=json.load(sys.stdin); print("Order 1:", d["order_number"], d["grand_total_display"])'

     CART2=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"2\"}" http://127.0.0.1:8290/api/store/v1/cart/items)
     T2=$(printf '%s' "$CART2" | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
     GT2=$(curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T2}" -d '{"carrier_code":"standard","method_code":"fr_colis_suivi"}' http://127.0.0.1:8290/api/store/v1/cart/shipping | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
     ORD2=$(curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T2}" \
       -d "{\"customer_email\":\"lucas@exemple.fr\",\"customer_first_name\":\"Lucas\",\"customer_last_name\":\"Bernard\",\"billing_address\":${ADDR},\"shipping_address\":${ADDR},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"demo-v1.0-fr\",\"expected_grand_total\":{\"amount\":\"${GT2}\",\"currency\":\"EUR\"}}" \
       http://127.0.0.1:8290/api/store/v1/checkout/place-order | python3 -c 'import sys,json; print(json.load(sys.stdin)["order_id"])')
     curl -s -b /tmp/gelyan-s5a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' \
       -d "{\"received_amount\":{\"amount\":\"${GT2}\",\"currency\":\"EUR\"},\"bank_reference\":\"VIR-S5A-002\"}" \
       "http://127.0.0.1:8290/api/admin/v1/orders/${ORD2}/confirm-bank-transfer" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("Order 2 confirmed:", d["order_number"], "next_action:", d["next_action"], "store:", d["store_name"], "history:", [(h.get("comment"), h["actor_display"]) for h in d["history"]])'
   )
   ```
   ✅ Prints `owner login: 200`, `Order 1: ORD-<year>-000001 95,80 €`, and `Order 2 confirmed: ORD-<year>-000002 next_action: prepare_shipment store: Boutique France history: [('Order placed', 'Boutique'), ('Bank transfer confirmed (ref: VIR-S5A-002)', 'Admin Gelyan')]`.

4. **Lot A.1 & A.2 — Verify `GET /api/admin/v1/dashboard` and single-predicate `needs_action` consistency with `/orders/view-counts`** (Terminal B):
   ```bash
   curl -s -b /tmp/gelyan-s5a-owner.cookies http://127.0.0.1:8290/api/admin/v1/dashboard | python3 -c 'import sys,json; d=json.load(sys.stdin); print("demo_mode:", d["demo_mode"], "todo_total:", d["todo_total"], "actions:", [t["next_action"] for t in d["todo"]], "7d:", d["activity_7d"]["orders_count"], d["activity_7d"]["by_currency"], "worker:", d["services"]["worker"]["status"], "search:", d["services"]["search"]["status"], "stripe:", d["services"]["stripe_mode"])'
   curl -s -b /tmp/gelyan-s5a-owner.cookies http://127.0.0.1:8290/api/admin/v1/orders/view-counts | python3 -c 'import sys,json; print("view-counts:", json.load(sys.stdin))'
   ```
   ✅ `demo_mode` is true. Both orders are in `todo` and `needs_action` is 2. Only the settled
   order is counted in `activity_7d.orders_count` and in `by_currency`, with EUR revenue and
   basket `185,70 €`. The current bank transfer backlog is 1. In the default demo, search and
   worker become `ok` and Stripe is `disabled`.

5. **Lot A.3 — Verify order search `q` (SIREN + escaped `%`/`_` wildcards) and streamed CSV export** (Terminal B):
   ```bash
   curl -s -b /tmp/gelyan-s5a-owner.cookies 'http://127.0.0.1:8290/api/admin/v1/orders?q=892345678' | python3 -c 'import sys,json; d=json.load(sys.stdin); o=d["items"][0]; print("by SIREN:", d["total"], o["order_number"], o["payment_method_title"], o["next_action"])'
   curl -s -b /tmp/gelyan-s5a-owner.cookies --get --data-urlencode 'q=100%' http://127.0.0.1:8290/api/admin/v1/orders | python3 -c 'import sys,json; print("literal 100%:", json.load(sys.stdin)["total"])'
   curl -s -b /tmp/gelyan-s5a-owner.cookies --get --data-urlencode 'q=%%%' http://127.0.0.1:8290/api/admin/v1/orders | python3 -c 'import sys,json; print("wildcard %%%:", json.load(sys.stdin)["total"])'
   curl -s -D /tmp/gelyan-s5a-csv.headers -b /tmp/gelyan-s5a-owner.cookies 'http://127.0.0.1:8290/api/admin/v1/orders/export.csv?view=needs_action' -o /tmp/gelyan-s5a.csv
   grep -iE '^(content-type|content-disposition|cache-control):' /tmp/gelyan-s5a-csv.headers
   python3 -c 'b=open("/tmp/gelyan-s5a.csv","rb").read(); print("BOM:", b[:3]==b"\xef\xbb\xbf"); print(b[3:].decode("utf-8").strip())'
   ```
   ✅ SIREN and literal `100%` each match one order. The wildcard-only search matches none.
   The CSV has the UTF-8 BOM, semicolon separators, an attachment filename, `no-store`,
   and both order totals. An explicit empty selection produces only the header.

   ```bash
   curl -fsS -b /tmp/gelyan-s5a-owner.cookies 'http://127.0.0.1:8290/api/admin/v1/orders/export.csv?ids=' | python3 -c 'import sys; s=sys.stdin.buffer.read(); assert s.startswith(bytes([239,187,191])); assert len(s.splitlines()) == 1'
   curl -fsS -b /tmp/gelyan-s5a-owner.cookies 'http://127.0.0.1:8290/api/admin/v1/orders?sort=total_desc' | python3 -c 'import json,sys; from decimal import Decimal; rows=json.load(sys.stdin)["items"]; amounts=[Decimal(row["grand_total"]["amount"]) for row in rows]; assert len(amounts)==2 and amounts==sorted(amounts,reverse=True)'
   ```
   ✅ The empty-selection and descending-total assertions pass.

   ```bash
   curl -fsS -b /tmp/gelyan-s5a-owner.cookies --get --data-urlencode 'created_to=2020-01-01T00:00:00+01:00' http://127.0.0.1:8290/api/admin/v1/orders | python3 -c 'import json,sys; assert json.load(sys.stdin)["total"] == 0'
   ```
   ✅ The upper bound excludes both orders.

6. **Lot A.6 — Verify product list filters (`on_sale`, `view-counts`, `completeness_issues`) and `lowest_price_30d_display`** (Terminal B):
   ```bash
   curl -s -b /tmp/gelyan-s5a-owner.cookies http://127.0.0.1:8290/api/admin/v1/products/view-counts | python3 -c 'import sys,json; print("product view-counts:", json.load(sys.stdin))'
   curl -s -b /tmp/gelyan-s5a-owner.cookies 'http://127.0.0.1:8290/api/admin/v1/products?on_sale=true' | python3 -c 'import sys,json; d=json.load(sys.stdin); print("on_sale:", [(p["sku"], p["price_display"], p.get("active_promotion"), p["completeness_issues"]) for p in d["items"]])'
   ( set -e
     PID=$(psql "postgresql://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_s5a_manual" -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     curl -s -b /tmp/gelyan-s5a-owner.cookies "http://127.0.0.1:8290/api/admin/v1/products/${PID}" | python3 -c 'import sys,json; p=json.load(sys.stdin); print("detail:", p["sku"], "lowest_30d:", repr(p.get("lowest_price_30d_display")), "completeness:", p["completeness_issues"])'
   )
   ```
   ✅ `product view-counts` prints `{'all': 4, 'active': 4, 'draft': 0, 'archived': 0, 'needs_completion': 4}`; `on_sale=true` lists `KPG-CARE-004` (`11,00 €` vs `12,00 €`) and `KPG-SHOE-002` (`79,00 €` vs `100,00 €`) with `['missing_image']`; `KPG-HOODIE-001` detail returns `lowest_30d: '89,90\u202f€'` even outside any active promotion.

   ```bash
   ( set -e
     PID=$(psql "postgresql://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_s5a_manual" -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     CHANNEL=$(curl -fsS -b /tmp/gelyan-s5a-owner.cookies http://127.0.0.1:8290/api/admin/v1/scopes | python3 -c 'import json,sys; print(json.load(sys.stdin)["channels"][0]["id"])')
     START=$(date -u -d tomorrow +%Y-%m-%dT00:00:00Z)
     TIER=$(curl -fsS -b /tmp/gelyan-s5a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' \
       -d "{\"channel_id\":\"${CHANNEL}\",\"min_qty\":\"10\",\"price\":\"80\",\"currency_code\":\"EUR\",\"valid_from\":\"${START}\"}" \
       "http://127.0.0.1:8290/api/admin/v1/products/${PID}/prices")
     curl -fsS -b /tmp/gelyan-s5a-owner.cookies "http://127.0.0.1:8290/api/admin/v1/products/${PID}" | \
       python3 -c 'import json,sys; tier=json.loads(sys.argv[1]); detail=json.load(sys.stdin); price=next(p for p in detail["prices"] if p["id"]==tier["id"]); assert tier["discount_display"] == price["discount_display"] == "-11\u202f%"' "$TIER"
   )
   ```
   ✅ Creating the future tier and reading it back both return an `11 %` discount.

7. **Lots A.4 & A.8 — Verify config schema `category`, `order`, `fr-FR` i18n, and `base_url` on `/scopes`** (Terminal B):
   ```bash
   curl -s -b /tmp/gelyan-s5a-owner.cookies http://127.0.0.1:8290/api/admin/v1/config/schema | python3 -c 'import sys,json; secs=json.load(sys.stdin)["sections"]; print([(s["module_id"], s["category"], s["order"], s["i18n"]["fr-FR"]["label"]) for s in secs])'
   curl -s -b /tmp/gelyan-s5a-owner.cookies http://127.0.0.1:8290/api/admin/v1/scopes | python3 -c 'import sys,json; st=json.load(sys.stdin)["channels"][0]["stores"][0]; print(st["code"], st["name"], st["base_url"])'
   ```
   ✅ Lists all 6 first-party sections with their `category`, `order`, and French `i18n["fr-FR"].label` (`Guichet unique TVA (OSS UE)`, `Prix affichés aux clients des autres pays de l'UE`, `Virement bancaire`, `Carte bancaire via Stripe`, `Livraison standard`, `Moteur de recherche Meilisearch`), and `/scopes` prints `default_fr Boutique France http://127.0.0.1:4400`.

   ```bash
   curl -fsS -b /tmp/gelyan-s5a-owner.cookies http://127.0.0.1:8290/api/admin/v1/config/schema | python3 -c '
   import json, sys
   sections = json.load(sys.stdin)["sections"]
   fields = [field for section in sections for field in section["fields"]]
   for section in sections:
       assert section["category"] and isinstance(section["order"], int)
       assert section["i18n"]["fr-FR"]["label"]
   for field in fields:
       assert isinstance(field["advanced"], bool)
       assert field["i18n"]["fr-FR"]["label"]
       if field.get("description"):
           assert field["i18n"]["fr-FR"]["description"]
   assert any(field["advanced"] for field in fields)
   assert any(field.get("unit") == "g" for field in fields)
   stripe = next(section for section in sections if section["module_id"] == "gelyan-payment-stripe")
   notice = stripe["i18n"]["fr-FR"]["description"]
   assert "BOI-TVA-DECLA-30-10-30" in notice and "établissement de monnaie électronique" in notice
   '
   ```
   ✅ The schema includes French help and the Stripe fiscal notice, plus advanced fields and units.

   ```bash
   (
     read -r STORE ROOT < <(curl -fsS -b /tmp/gelyan-s5a-owner.cookies http://127.0.0.1:8290/api/admin/v1/scopes | python3 -c 'import json,sys; store=json.load(sys.stdin)["channels"][0]["stores"][0]; print(store["id"],store["root_category_id"])')
     curl -fsS -w '%{http_code}\n' -b /tmp/gelyan-s5a-owner.cookies -X PUT -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d "{\"root_category_id\":\"${ROOT}\"}" "http://127.0.0.1:8290/api/admin/v1/stores/${STORE}/root-category"
   )
   ```
   ✅ Reassigning the same root from `/scopes` returns 204.

8. **Lot A.5 — Verify `rate_display` and atomic `POST /api/admin/v1/tax-rules/{id}/schedule-rate-change` (Europe/Paris midnight, past-date 422, overlap 409)** (Terminal B):
   ```bash
   ( set -e
     YEAR=$(date -u +%Y)
     NEXT_YEAR=$((YEAR + 2))
     RULE_ID=$(curl -s -b /tmp/gelyan-s5a-owner.cookies 'http://127.0.0.1:8290/api/admin/v1/tax-rules?country_code=FR&active_only=true' | python3 -c 'import sys,json; r=[x for x in json.load(sys.stdin)["items"] if x["product_tax_class_code"]=="product_reduced_5_5"][0]; print("current:", repr(r["rate_display"]), "products:", r["product_count"], file=sys.stderr); print(r["id"])')
     curl -s -o /dev/null -w 'past date: HTTP %{http_code}\n' -b /tmp/gelyan-s5a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"new_rate":"7.0000","effective_from":"2020-01-01"}' "http://127.0.0.1:8290/api/admin/v1/tax-rules/${RULE_ID}/schedule-rate-change"
     curl -s -w '\nscheduled: HTTP %{http_code}\n' -b /tmp/gelyan-s5a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d "{\"new_rate\":\"7.0000\",\"effective_from\":\"${NEXT_YEAR}-01-01\"}" "http://127.0.0.1:8290/api/admin/v1/tax-rules/${RULE_ID}/schedule-rate-change" | python3 -c 'import sys,json; raw=sys.stdin.read().strip().splitlines(); d=json.loads(raw[0]); print("closed valid_to:", d["closed_rule"]["valid_to"], "scheduled valid_from:", d["scheduled_rule"]["valid_from"], "rate_display:", repr(d["scheduled_rule"]["rate_display"]), "|", raw[-1])'
     curl -s -o /dev/null -w 'overlap: HTTP %{http_code}\n' -b /tmp/gelyan-s5a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d "{\"new_rate\":\"8.0000\",\"effective_from\":\"${NEXT_YEAR}-06-01\"}" "http://127.0.0.1:8290/api/admin/v1/tax-rules/${RULE_ID}/schedule-rate-change"
   )
   ```
   ✅ The original rate displays `5,5 %`. The past request returns 422. Scheduling returns
   201 with `rate_display = 7 %` and the same UTC instant for closure and successor start,
   23:00 UTC on the preceding day. Rescheduling the closed rule returns 409.

9. **Lot B — Verify `@gelyan/admin-sdk` non-breaking `group` & `icon` extension test** (Terminal B):
   ```bash
   npx ng test admin --watch=false --include apps/admin/src/app/core/admin-sdk.spec.ts
   ```
   ✅ Passes with legacy `ADMIN_NAV_ROUTES` entries defaulting to `DEFAULT_ADMIN_NAV_GROUP` (`'extensions'`) and grouped entries preserving `group: 'customers'` and `icon: 'users'`.

## Retest after fix

Run these checks while the manual stack is still running.

- **Settlement, catalog scope, history and VAT regression tests**
  ```bash
  DATABASE_URL="postgresql://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_s5a_checks" SQLX_OFFLINE=true cargo test -p gelyan-core --test sprint5a_admin_ux_api
  cargo test -p gelyan-payment-bank-transfer demo_rejects_non_demo_iban_in_startup_settings_and_live_overrides
  DATABASE_URL="postgresql://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_s5a_checks" SQLX_OFFLINE=true cargo test -p gelyan-server demo_startup_checks_persisted_ibans_at_every_scope
  ```
  ✅ The scenarios pass, including grouped receipts, action order, promotion reference, tier prices,
  actor provenance, strict tax dates, concurrent scheduling, and startup rejection of stored non-demo IBANs.

- **Generated CSV download contract**
  ```bash
  node --input-type=module <<'JS'
  import assert from 'node:assert/strict';
  import { readFileSync } from 'node:fs';
  import { exportAdminOrdersCsv } from './packages/sdk-core/dist/generated/endpoints.js';
  const jar = readFileSync('/tmp/gelyan-s5a-owner.cookies', 'utf8');
  const cookie = jar.split('\n').find((line) => line.includes('gelyan_admin_session')).split('\t').slice(-2).join('=');
  const fetchRelative = globalThis.fetch;
  globalThis.fetch = (url, init) => fetchRelative(new URL(url, 'http://127.0.0.1:8290'), init);
  const result = await exportAdminOrdersCsv({ view: 'needs_action' }, { headers: { Cookie: cookie } });
  assert.equal(result.status, 200);
  assert.ok(result.data instanceof Blob);
  assert.deepEqual([...new Uint8Array(await result.data.arrayBuffer()).slice(0, 3)], [239, 187, 191]);
  await assert.rejects(
    exportAdminOrdersCsv({ q: 'a'.repeat(101) }, { headers: { Cookie: cookie } }),
    (error) => error.status === 422 && error.info?.type === 'urn:gelyan:error:validation_failed',
  );
  JS
  ```
  ✅ The generated Fetch client returns a Blob with its BOM intact and preserves Problem Details.

### Cleanup

Stop Terminal A with `Ctrl+C`. Remove the files from the local test:

```bash
rm -f /tmp/gelyan-s5a-owner.cookies /tmp/gelyan-s5a-csv.headers /tmp/gelyan-s5a.csv
```
✅ The API, SSR, and Meilisearch ports are free and the temporary files are gone.

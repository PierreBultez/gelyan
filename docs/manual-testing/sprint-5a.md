# Sprint 5a — Local Manual Test Walkthrough (Lots A–B)

Covers PR 1 of Sprint 5 on branch `sprint/5a-admin-ux-api` (additive Admin UX backend contracts + `@gelyan/admin-sdk`):
- **Lot A.1 & A.2**: `GET /api/admin/v1/dashboard` (`AdminDashboardDto`) and server-computed `next_action` with a single shared `needs_action` SQL predicate across dashboard, order list, and view counts.
- **Lot A.3 & A.7**: Order list search `q` (with `ILIKE` `%`/`_` escaping), date-range filtering, named `view` tabs, `sort`, `GET /api/admin/v1/orders/view-counts`, streamed `GET /api/admin/v1/orders/export.csv` (UTF-8 BOM, `;` delimiter, formula-injection guard, server-formatted `*_display` amounts), `actor_display` on order history, and `base_url` on `GET /api/admin/v1/scopes`.
- **Lot A.4**: Product list filters (`stock_state`, `on_sale`, `needs_completion`, `view`), `completeness_issues`, `GET /api/admin/v1/products/view-counts`, `lowest_price_30d_display`, and tier `discount_display`.
- **Lot A.5**: Config schema metadata (`category`, `order`, `advanced`, `unit`, `i18n`) with mandatory `fr-FR` labels across all first-party modules.
- **Lot A.6**: Tax `rate_display` (`fr-FR`) and atomic `POST /api/admin/v1/tax-rules/{id}/schedule-rate-change` (DST-safe `Europe/Paris` midnight switchover via `jiff`, past-date and overlap guards).
- **Lot A.8**: Regenerated `openapi.json` (with `fr-FR` examples), `@gelyan/sdk-core`, and `@gelyan/sdk-angular`.
- **Lot B**: Non-breaking optional `group` (`sales | catalog | customers | settings | extensions`, default `extensions`) and `icon` fields on `AdminNavRouteExtension` in `@gelyan/admin-sdk`.

> **Note**: Every command below is standalone and copy-pasteable from the repository root (no shell variables exported from earlier steps). Keep Terminal A running for steps 3–9, and run commands in Terminal B. If port `8090` is already occupied, override `GELYAN_DEV_API_PORT`, `GELYAN_DEV_STORE_PORT`, and `GELYAN_DEV_SEARCH_PORT` as shown in `scripts/dev.sh`.

1. **Check out the branch and run the full automated Definition of Done gate** (Terminal B):
   ```bash
   git checkout sprint/5a-admin-ux-api && git pull --ff-only && DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan" ./scripts/check-all.sh
   ```
   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (includes `sprint5a_admin_ux_api`, `sprint5a_http`, `every_first_party_config_section_ships_fr_fr_labels_and_category`, `sqlx prepare --check`, OpenAPI/Orval SDK sync, `@gelyan/admin-sdk` Vitest, SSR hydration smoke, and 18/18 Playwright E2E + axe WCAG 2.1 AA tests).

2. **Start the entire native stack on a fresh disposable `gelyan_dev` database** (Terminal A — keep open):
   ```bash
   npm run dev -- --fresh
   ```
   ✅ Starts Meilisearch CE (`127.0.0.1:7700`), applies all migrations on `gelyan_dev`, installs demo fixtures, starts `gelyan-server` (`127.0.0.1:8090`) with the live async worker heartbeat, and starts the SSR storefront (`127.0.0.1:4200`).

3. **Log in as `owner@gelyan.local` and place two demo orders (one unpaid B2B wire with formula-like company name, one confirmed wire)** (Terminal B):
   ```bash
   curl -s -o /dev/null -w 'owner login: %{http_code}\n' -c /tmp/gelyan-s5a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' http://127.0.0.1:8090/api/admin/v1/auth/login
   ( set -e
     PID=$(psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     ADDR='{"first_name":"Camille","last_name":"Laurent","street_line1":"12 Rue de la Paix","city":"Paris","postcode":"75002","country_code":"FR"}'

     CART1=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items)
     T1=$(printf '%s' "$CART1" | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
     GT1=$(curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T1}" -d '{"carrier_code":"standard","method_code":"fr_colis_suivi"}' http://127.0.0.1:8090/api/store/v1/cart/shipping | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
     curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T1}" \
       -d "{\"customer_email\":\"camille@atelier-nord.fr\",\"customer_first_name\":\"Camille\",\"customer_last_name\":\"Laurent\",\"buyer_company_name\":\"=SUM(A1:A2) Atelier_100%_Nord\",\"buyer_siren\":\"892345678\",\"billing_address\":${ADDR},\"shipping_address\":${ADDR},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"demo-v1.0-fr\",\"expected_grand_total\":{\"amount\":\"${GT1}\",\"currency\":\"EUR\"}}" \
       http://127.0.0.1:8090/api/store/v1/checkout/place-order | python3 -c 'import sys,json; d=json.load(sys.stdin); print("Order 1:", d["order_number"], d["grand_total_display"])'

     CART2=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"2\"}" http://127.0.0.1:8090/api/store/v1/cart/items)
     T2=$(printf '%s' "$CART2" | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
     GT2=$(curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T2}" -d '{"carrier_code":"standard","method_code":"fr_colis_suivi"}' http://127.0.0.1:8090/api/store/v1/cart/shipping | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
     ORD2=$(curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T2}" \
       -d "{\"customer_email\":\"lucas@exemple.fr\",\"customer_first_name\":\"Lucas\",\"customer_last_name\":\"Bernard\",\"billing_address\":${ADDR},\"shipping_address\":${ADDR},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"demo-v1.0-fr\",\"expected_grand_total\":{\"amount\":\"${GT2}\",\"currency\":\"EUR\"}}" \
       http://127.0.0.1:8090/api/store/v1/checkout/place-order | python3 -c 'import sys,json; print(json.load(sys.stdin)["order_id"])')
     curl -s -b /tmp/gelyan-s5a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' \
       -d "{\"received_amount\":{\"amount\":\"${GT2}\",\"currency\":\"EUR\"},\"bank_reference\":\"VIR-S5A-002\"}" \
       "http://127.0.0.1:8090/api/admin/v1/orders/${ORD2}/confirm-bank-transfer" | python3 -c 'import sys,json; d=json.load(sys.stdin); print("Order 2 confirmed:", d["order_number"], "next_action:", d["next_action"], "store:", d["store_name"], "history:", [(h.get("comment"), h["actor_display"]) for h in d["history"]])'
   )
   ```
   ✅ Prints `owner login: 200`, `Order 1: ORD-2026-000001 95,80 €`, and `Order 2 confirmed: ORD-2026-000002 next_action: prepare_shipment store: Boutique France history: [('Order placed', 'Boutique'), ('Bank transfer confirmed (ref: VIR-S5A-002)', 'Admin Gelyan')]`.

4. **Lot A.1 & A.2 — Verify `GET /api/admin/v1/dashboard` and single-predicate `needs_action` consistency with `/orders/view-counts`** (Terminal B):
   ```bash
   curl -s -b /tmp/gelyan-s5a-owner.cookies http://127.0.0.1:8090/api/admin/v1/dashboard | python3 -c 'import sys,json; d=json.load(sys.stdin); print("demo_mode:", d["demo_mode"], "todo_total:", d["todo_total"], "actions:", [t["next_action"] for t in d["todo"]], "7d:", d["activity_7d"]["orders_count"], repr(d["activity_7d"]["revenue_display"]), "worker:", d["services"]["worker"]["status"], "search:", d["services"]["search"]["status"], "stripe:", d["services"]["stripe_mode"])'
   curl -s -b /tmp/gelyan-s5a-owner.cookies http://127.0.0.1:8090/api/admin/v1/orders/view-counts | python3 -c 'import sys,json; print("view-counts:", json.load(sys.stdin))'
   ```
   ✅ Prints `demo_mode: True todo_total: 2 actions: ['confirm_bank_transfer', 'prepare_shipment'] 7d: 2 '281,50\u202f€' worker: ok search: ok stripe: disabled` and `view-counts: {'all': 2, 'needs_action': 2, 'awaiting_payment': 1, 'to_ship': 1, 'on_hold': 0, 'canceled': 0}` (`todo_total === view-counts.needs_action === 2`).

5. **Lot A.3 — Verify order search `q` (SIREN + escaped `%`/`_` wildcards) and streamed CSV export with formula-injection guard** (Terminal B):
   ```bash
   curl -s -b /tmp/gelyan-s5a-owner.cookies 'http://127.0.0.1:8090/api/admin/v1/orders?q=892345678' | python3 -c 'import sys,json; d=json.load(sys.stdin); o=d["items"][0]; print("by SIREN:", d["total"], o["order_number"], o["payment_method_title"], o["next_action"])'
   curl -s -b /tmp/gelyan-s5a-owner.cookies --get --data-urlencode 'q=100%' http://127.0.0.1:8090/api/admin/v1/orders | python3 -c 'import sys,json; print("literal 100%:", json.load(sys.stdin)["total"])'
   curl -s -b /tmp/gelyan-s5a-owner.cookies --get --data-urlencode 'q=%%%' http://127.0.0.1:8090/api/admin/v1/orders | python3 -c 'import sys,json; print("wildcard %%%:", json.load(sys.stdin)["total"])'
   curl -s -D /tmp/gelyan-s5a-csv.headers -b /tmp/gelyan-s5a-owner.cookies 'http://127.0.0.1:8090/api/admin/v1/orders/export.csv?view=needs_action' -o /tmp/gelyan-s5a.csv
   grep -iE '^(content-type|content-disposition|cache-control):' /tmp/gelyan-s5a-csv.headers
   python3 -c 'b=open("/tmp/gelyan-s5a.csv","rb").read(); print("BOM:", b[:3]==b"\xef\xbb\xbf"); print(b[3:].decode("utf-8").strip())'
   ```
   ✅ `by SIREN` returns `1 ORD-2026-000001 Virement bancaire (Démo) confirm_bank_transfer`; `literal 100%` returns `1` while `wildcard %%%` returns `0`; CSV headers show `text/csv; charset=utf-8`, `attachment; filename="commandes-gelyan.csv"`, and `cache-control: no-store`; body starts with UTF-8 BOM (`BOM: True`), uses `;` delimiters, prefixes `'=SUM(A1:A2) Atelier_100%_Nord` with `'`, and outputs server-formatted `95,80 €` / `185,70 €` display strings.

6. **Lot A.4 — Verify product list filters (`on_sale`, `view-counts`, `completeness_issues`) and `lowest_price_30d_display`** (Terminal B):
   ```bash
   curl -s -b /tmp/gelyan-s5a-owner.cookies http://127.0.0.1:8090/api/admin/v1/products/view-counts | python3 -c 'import sys,json; print("product view-counts:", json.load(sys.stdin))'
   curl -s -b /tmp/gelyan-s5a-owner.cookies 'http://127.0.0.1:8090/api/admin/v1/products?on_sale=true' | python3 -c 'import sys,json; d=json.load(sys.stdin); print("on_sale:", [(p["sku"], p["price_display"], p.get("active_promotion"), p["completeness_issues"]) for p in d["items"]])'
   ( set -e
     PID=$(psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     curl -s -b /tmp/gelyan-s5a-owner.cookies "http://127.0.0.1:8090/api/admin/v1/products/${PID}" | python3 -c 'import sys,json; p=json.load(sys.stdin); print("detail:", p["sku"], "lowest_30d:", repr(p.get("lowest_price_30d_display")), "completeness:", p["completeness_issues"])'
   )
   ```
   ✅ `product view-counts` prints `{'all': 4, 'active': 4, 'draft': 0, 'archived': 0, 'needs_completion': 4}`; `on_sale=true` lists `KPG-CARE-004` (`11,00 €` vs `12,00 €`) and `KPG-SHOE-002` (`79,00 €` vs `100,00 €`) with `['missing_image']`; `KPG-HOODIE-001` detail returns `lowest_30d: '89,90\u202f€'` even outside any active promotion.

7. **Lot A.5 & A.7 — Verify config schema `category`, `order`, `fr-FR` i18n, and `base_url` on `/scopes`** (Terminal B):
   ```bash
   curl -s -b /tmp/gelyan-s5a-owner.cookies http://127.0.0.1:8090/api/admin/v1/config/schema | python3 -c 'import sys,json; secs=json.load(sys.stdin)["sections"]; print([(s["module_id"], s["category"], s["order"], s["i18n"]["fr-FR"]["label"]) for s in secs])'
   curl -s -b /tmp/gelyan-s5a-owner.cookies http://127.0.0.1:8090/api/admin/v1/scopes | python3 -c 'import sys,json; st=json.load(sys.stdin)["channels"][0]["stores"][0]; print(st["code"], st["name"], st["base_url"])'
   ```
   ✅ Lists all 6 first-party sections with their `category`, `order`, and French `i18n["fr-FR"].label` (`Guichet unique TVA (OSS UE)`, `Prix affichés aux clients des autres pays de l'UE`, `Virement bancaire`, `Carte bancaire via Stripe`, `Livraison standard`, `Moteur de recherche Meilisearch`), and `/scopes` prints `default_fr Boutique France http://127.0.0.1:4200`.

8. **Lot A.6 — Verify `rate_display` and atomic `POST /api/admin/v1/tax-rules/{id}/schedule-rate-change` (Europe/Paris midnight, past-date 422, overlap 409)** (Terminal B):
   ```bash
   ( set -e
     RULE_ID=$(curl -s -b /tmp/gelyan-s5a-owner.cookies 'http://127.0.0.1:8090/api/admin/v1/tax-rules?country_code=FR&active_only=true' | python3 -c 'import sys,json; r=[x for x in json.load(sys.stdin)["items"] if x["product_tax_class_code"]=="product_reduced_5_5"][0]; print("current:", repr(r["rate_display"]), "products:", r["product_count"], file=sys.stderr); print(r["id"])')
     curl -s -o /dev/null -w 'past date: HTTP %{http_code}\n' -b /tmp/gelyan-s5a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"new_rate":"7.0000","effective_from":"2020-01-01"}' "http://127.0.0.1:8090/api/admin/v1/tax-rules/${RULE_ID}/schedule-rate-change"
     curl -s -w '\nscheduled: HTTP %{http_code}\n' -b /tmp/gelyan-s5a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"new_rate":"7.0000","effective_from":"2028-01-01"}' "http://127.0.0.1:8090/api/admin/v1/tax-rules/${RULE_ID}/schedule-rate-change" | python3 -c 'import sys,json; raw=sys.stdin.read().strip().splitlines(); d=json.loads(raw[0]); print("closed valid_to:", d["closed_rule"]["valid_to"], "scheduled valid_from:", d["scheduled_rule"]["valid_from"], "rate_display:", repr(d["scheduled_rule"]["rate_display"]), "|", raw[-1])'
     curl -s -o /dev/null -w 'overlap: HTTP %{http_code}\n' -b /tmp/gelyan-s5a-owner.cookies -X POST -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"new_rate":"8.0000","effective_from":"2028-06-01"}' "http://127.0.0.1:8090/api/admin/v1/tax-rules/${RULE_ID}/schedule-rate-change"
   )
   ```
   ✅ Prints `current: '5,5\u202f%' products: 1`, `past date: HTTP 422`, `closed valid_to: 2027-12-31T23:00:00Z scheduled valid_from: 2027-12-31T23:00:00Z rate_display: '7\u202f%' | scheduled: HTTP 201` (exact `2028-01-01 00:00:00 Europe/Paris` CET switchover with zero gap), and `overlap: HTTP 409`.

9. **Lot B — Verify `@gelyan/admin-sdk` non-breaking `group` & `icon` extension test** (Terminal B):
   ```bash
   npx ng test admin --watch=false --include apps/admin/src/app/core/admin-sdk.spec.ts
   ```
   ✅ Passes with legacy `ADMIN_NAV_ROUTES` entries defaulting to `DEFAULT_ADMIN_NAV_GROUP` (`'extensions'`) and grouped entries preserving `group: 'customers'` and `icon: 'users'`.

10. **Stop the stack and clean up temporary files**:
    - Press `Ctrl+C` in Terminal A (stops `[store]`, `[api]`, and `[search]` cleanly), then run:
    ```bash
    rm -f /tmp/gelyan-s5a-owner.cookies /tmp/gelyan-s5a-csv.headers /tmp/gelyan-s5a.csv
    ```
    ✅ Local processes exit cleanly (ports `4200`, `8090`, `7700` released) and temporary files are removed.

# P0 Review Lot E — Local Manual Test Walkthrough (GDPR & Legal Compliance)

Covers branch `fix/p0-review-lot-e-gdpr-legal`, which fixes the Phase 0 ultra-review findings of
Lot E:

- **M6** — GDPR Tier 1 on carts. `PlaceOrder` no longer copies the e-mail and addresses onto the
  cart: the converted cart keeps NO personal data (`customer_email`, `billing_address`,
  `shipping_address`, `pickup_point_snapshot` set to NULL, `extension_data` emptied, `cart_items`
  deleted — personalised `custom_options` live on in `order_items.attributes_snapshot`).
  Migration 10 scrubs carts converted earlier, adds `chk_carts_converted_no_pii` and two partial
  purge indexes. `purge_housekeeping` (hourly, and on the worker's first tick) deletes converted /
  abandoned carts 7 days after conversion and active carts 7 days after `expires_at`; the
  `orders.cart_id ON DELETE SET NULL` detaches pending, completed and anonymized orders without
  tripping the order guards or `gelyan_app` privileges. A replayed checkout answers
  `409 cart_already_converted` until the purge.
- **m25** — Art. D221-5 du Code de la consommation. Outside `GELYAN_DEMO_MODE=true`,
  `gelyan-server` refuses to start until the P1.3 withdrawal flow ships, unless
  `GELYAN_WITHDRAWAL_URL=https://…` (strictly validated, exposed by `/bootstrap` as
  `withdrawal_url`) or `GELYAN_ALLOW_UNIMPLEMENTED_WITHDRAWAL=true` (pre-production / B2B only,
  not compliant for B2C France) is set. The footer « Renoncer au contrat ici » link opens the
  external page in a new tab when configured, else `/retractation`, which now explains the P1.3
  rollout (demo: no real sale; pre-production: Art. L221-21 written statement).

> Every command below is standalone and copy-pasteable from the repository root. Keep Terminal A
> running from step 2 to the end, and run the other commands in Terminal B.

1. **Run the full automated Definition of Done gate on a disposable database** (Terminal B):
   ```bash
   git checkout fix/p0-review-lot-e-gdpr-legal && git pull --ff-only && psql 'postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -X -q -c 'DROP DATABASE IF EXISTS gelyan_lot_e_checks' -c 'CREATE DATABASE gelyan_lot_e_checks' && DATABASE_URL='postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_lot_e_checks' ./scripts/check-all.sh
   ```
   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` It includes the new suite
   `review_lot_e_gdpr_carts` (2 tests: PII-free conversion + replay `409` + CHECK; purge of
   aged carts detaching pending / completed / anonymized orders, all under `gelyan_app`), the
   4 new `gelyan-server` startup tests (`*withdrawal*`), the storefront Vitest spec
   `withdrawal-page.spec.ts` (5 tests) and the axe scan of `/retractation` at 375 and 1280 px.

2. **Start the native stack on a fresh disposable `gelyan_dev` database** (Terminal A — keep open):
   ```bash
   npm run dev -- --fresh
   ```
   ✅ Prints the Storefront (`http://127.0.0.1:4200/`), Admin (`http://127.0.0.1:8090/admin/`)
   and the `owner@gelyan.local` / `ops@gelyan.local` accounts.

3. **Migration 10: invariant, purge indexes and `gelyan_app` DELETE right on carts** (Terminal B):
   ```bash
   psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atc "SELECT version, description FROM _sqlx_migrations_core ORDER BY version DESC LIMIT 1" -c "SELECT conname FROM pg_constraint WHERE conname = 'chk_carts_converted_no_pii'" -c "SELECT indexname FROM pg_indexes WHERE indexname IN ('idx_carts_closed_updated','idx_carts_active_expires') ORDER BY 1" -c "SELECT has_table_privilege('gelyan_app','carts','DELETE'), has_column_privilege('gelyan_app','orders','cart_id','UPDATE')"
   ```
   ✅ `20260101000010|p0 review cart gdpr purge`, `chk_carts_converted_no_pii`,
   `idx_carts_active_expires`, `idx_carts_closed_updated`, then `t|f` (the runtime role may delete
   carts but has no UPDATE right on `orders.cart_id`: the `ON DELETE SET NULL` runs as the owner).

4. **M6 — Checkout leaves no personal data on the cart; a replay is still refused** (Terminal B):
   Uses a standard public cart (`custom_options` is rejected with `422` on the public endpoint
   since PR #33), then injects a historical `custom_options` SQL fixture on the disposable DB to
   also verify that legacy personalisations survive on `order_items.attributes_snapshot` while
   `cart_items` are deleted on conversion.
   ```bash
   ( set -e
     DB='postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev'
     PID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     ADDR='{"first_name":"Claire","last_name":"Moreau","street_line1":"8 Place Bellecour","city":"Lyon","postcode":"69002","country_code":"FR"}'
     T=$(curl -sf -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
     psql "$DB" -Atqc "UPDATE cart_items SET custom_options = '{\"engraving\":\"Pour Claire Moreau\"}'::jsonb WHERE cart_id = (SELECT id FROM carts ORDER BY created_at DESC LIMIT 1)"
     curl -sf -o /dev/null -w 'destination: %{http_code}\n' -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d '{"country_code":"FR","postcode":"69002"}' http://127.0.0.1:8090/api/store/v1/cart/destination
     psql "$DB" -Atqc "SELECT 'before checkout: ' || status || ' shipping_address=' || shipping_address::text || ' lines=' || (SELECT count(*) FROM cart_items i WHERE i.cart_id = c.id) FROM carts c ORDER BY created_at DESC LIMIT 1"
     GT=$(curl -sf -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d '{"carrier_code":"standard","method_code":"fr_colis_suivi"}' http://127.0.0.1:8090/api/store/v1/cart/shipping | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
     BODY="{\"customer_email\":\"lote@example.test\",\"customer_first_name\":\"Claire\",\"customer_last_name\":\"Moreau\",\"billing_address\":${ADDR},\"shipping_address\":${ADDR},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"demo-v1.0-fr\",\"expected_grand_total\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"}}"
     curl -sf -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d "$BODY" http://127.0.0.1:8090/api/store/v1/checkout/place-order | python3 -c 'import sys,json; d=json.load(sys.stdin); print("order:", d["order_number"])'
     psql "$DB" -Atqc "SELECT 'after checkout: ' || c.status || ' email=' || coalesce(c.customer_email,'NULL') || ' billing=' || coalesce(c.billing_address::text,'NULL') || ' shipping=' || coalesce(c.shipping_address::text,'NULL') || ' pickup=' || coalesce(c.pickup_point_snapshot::text,'NULL') || ' ext=' || c.extension_data::text || ' lines=' || (SELECT count(*) FROM cart_items i WHERE i.cart_id = c.id) || ' token_kept=' || (c.guest_token_hash IS NOT NULL) FROM carts c ORDER BY created_at DESC LIMIT 1"
     psql "$DB" -Atqc "SELECT 'order keeps: ' || o.customer_email || ' / ' || (o.billing_address_snapshot->>'street_line1') || ' / ' || i.attributes_snapshot::text FROM orders o JOIN order_items i ON i.order_id = o.id WHERE o.customer_email = 'lote@example.test'"
     curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d "$BODY" http://127.0.0.1:8090/api/store/v1/checkout/place-order | python3 -c 'import sys,json; d=json.load(sys.stdin); print("replay:", d["status"], d["type"])'
     psql "$DB" -Atqc "SET ROLE gelyan_app; UPDATE carts SET customer_email = 'x@example.test' WHERE status = 'converted'" 2>&1 | sed -n 1p | sed 's/^/write PII back: /'
   )
   ```
   ✅ `destination: 200`, then
   `before checkout: active shipping_address={"postcode": "69002", "country_code": "FR"} lines=1`,
   `order: ORD-2026-000001`,
   `after checkout: converted email=NULL billing=NULL shipping=NULL pickup=NULL ext={} lines=0 token_kept=true`,
   `order keeps: lote@example.test / 8 Place Bellecour / {"engraving": "Pour Claire Moreau"}`,
   `replay: 409 urn:gelyan:error:cart_already_converted` and
   `write PII back: ERROR:  new row for relation "carts" violates check constraint "chk_carts_converted_no_pii"`.

5. **M6 — Age carts past the 7-day window** (Terminal B): one converted cart (pending order),
   an active cart expired 8 days ago (`stale`, to purge) and an active cart expired 1 hour ago
   (`grace`, kept within the 7-day window).
   ```bash
   ( set -e
     DB='postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev'
     PID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
     curl -sf -o /dev/null -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items
     STALE_ID=$(psql "$DB" -Atqc "SELECT id FROM carts WHERE status = 'active' ORDER BY created_at DESC LIMIT 1")
     psql "$DB" -Atqc "UPDATE carts SET expires_at = now() - interval '8 days' WHERE id = '${STALE_ID}'"
     curl -sf -o /dev/null -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items
     GRACE_ID=$(psql "$DB" -Atqc "SELECT id FROM carts WHERE status = 'active' AND id <> '${STALE_ID}' ORDER BY created_at DESC LIMIT 1")
     psql "$DB" -Atqc "UPDATE carts SET expires_at = now() - interval '1 hour' WHERE id = '${GRACE_ID}'"
     psql "$DB" -Atqc "UPDATE carts SET updated_at = now() - interval '8 days' WHERE id = (SELECT cart_id FROM orders WHERE customer_email = 'lote@example.test')"
     psql "$DB" -Atqc "SELECT 'carts: ' || count(*) FILTER (WHERE status = 'converted') || ' converted, ' || count(*) FILTER (WHERE status = 'active') || ' active; to purge: ' || count(*) FILTER (WHERE (status = 'converted' AND updated_at < now() - interval '7 days') OR (status = 'active' AND expires_at < now() - interval '7 days')) FROM carts"
   )
   ```
   ✅ `carts: 1 converted, 2 active; to purge: 2` (the converted cart of `lote@example.test` and the
   `stale` active cart; the `grace` cart expired 1 hour ago stays within the 7-day window).

6. **M6 — Run the housekeeping purge** (Terminal A): stop the stack with **Ctrl+C**, then restart
   it WITHOUT `--fresh` (the worker runs `purge_housekeeping` on its very first tick):
   ```bash
   npm run dev -- --no-build
   ```
   ✅ Among the `[api]` lines: `async_jobs / sessions / carts housekeeping done report=HousekeepingReport { …, purged_carts: 2 }`.

7. **M6 — The purge detached the order and kept the rest** (Terminal B):
   ```bash
   psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atc "SELECT 'order kept, cart_id=' || coalesce(cart_id::text,'NULL') || ', status=' || order_status FROM orders WHERE customer_email = 'lote@example.test'" -c "SELECT 'expired >7d carts left: ' || count(*) FROM carts WHERE expires_at < now() - interval '7 days'" -c "SELECT 'grace active cart kept: ' || count(*) FROM carts WHERE status = 'active' AND expires_at >= now() - interval '7 days'"
   ```
   ✅ `order kept, cart_id=NULL, status=pending`, `expired >7d carts left: 0`,
   `grace active cart kept: 1`.

8. **m25 — A real store refuses to start without a withdrawal function** (Terminal B):
   ```bash
   env -u GELYAN_WITHDRAWAL_URL -u GELYAN_ALLOW_UNIMPLEMENTED_WITHDRAWAL GELYAN_DEMO_MODE=false GELYAN_WORKER_ENABLED=false GELYAN_BIND_ADDR=127.0.0.1:8091 GELYAN_MASTER_KEY=00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff DATABASE_URL='postgres://gelyan_app:gelyan_app_dev@127.0.0.1:5432/gelyan_dev' GELYAN_LOG_FORMAT=pretty target/debug/gelyan-server 2>&1 | grep -o 'validation error: .*' ; echo "exit: ${PIPESTATUS[0]}"
   ```
   ✅ `validation error: Art. D221-5 du Code de la consommation requires a permanent « Renoncer au contrat ici » online withdrawal function; Gelyan's built-in 2-step flow ships in P1.3. Outside GELYAN_DEMO_MODE=true, either set GELYAN_WITHDRAWAL_URL=https://… to a compliant external withdrawal page, or set GELYAN_ALLOW_UNIMPLEMENTED_WITHDRAWAL=true for a pre-production / B2B-only instance (NOT compliant for B2C sales in France)`
   (API error code `missing_withdrawal_function`), then `exit: 1`.

9. **m25 — Non-HTTPS or credential-bearing URLs are rejected** (Terminal B):
   ```bash
   for U in 'http://boutique.example.fr/retractation' 'https://user:pass@boutique.example.fr/retractation'; do env GELYAN_WITHDRAWAL_URL="$U" GELYAN_DEMO_MODE=false GELYAN_WORKER_ENABLED=false GELYAN_BIND_ADDR=127.0.0.1:8091 GELYAN_MASTER_KEY=00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff DATABASE_URL='postgres://gelyan_app:gelyan_app_dev@127.0.0.1:5432/gelyan_dev' GELYAN_LOG_FORMAT=pretty target/debug/gelyan-server 2>&1 | grep -o 'validation error: .*'; done
   ```
   ✅ `validation error: GELYAN_WITHDRAWAL_URL must be an absolute https:// URL: the scheme must be https://`
   then `validation error: GELYAN_WITHDRAWAL_URL must be an absolute https:// URL: credentials (user:password@) are not allowed`
   (code `invalid_withdrawal_url`).

10. **m25 — The pre-production opt-in starts the server** (Terminal B): the bank transfer module is
    disabled here only to isolate the withdrawal guard.
    ```bash
    ( env -u GELYAN_WITHDRAWAL_URL GELYAN_ALLOW_UNIMPLEMENTED_WITHDRAWAL=true GELYAN_BANK_TRANSFER_ENABLED=false GELYAN_DEMO_MODE=false GELYAN_WORKER_ENABLED=false GELYAN_BIND_ADDR=127.0.0.1:8091 GELYAN_MASTER_KEY=00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff DATABASE_URL='postgres://gelyan_app:gelyan_app_dev@127.0.0.1:5432/gelyan_dev' GELYAN_LOG_FORMAT=pretty target/debug/gelyan-server > /tmp/gelyan-lot-e-preprod.log 2>&1 & echo $! > /tmp/gelyan-lot-e-preprod.pid ); for i in $(seq 30); do curl -sf -o /dev/null http://127.0.0.1:8091/health && break; sleep 0.5; done; curl -s http://127.0.0.1:8091/api/store/v1/bootstrap | python3 -c 'import sys,json; d=json.load(sys.stdin); print("demo_mode:", d["demo_mode"], "withdrawal_url:", d.get("withdrawal_url"))'; grep -o 'GELYAN_ALLOW_UNIMPLEMENTED_WITHDRAWAL=true: no online withdrawal function' /tmp/gelyan-lot-e-preprod.log; kill "$(cat /tmp/gelyan-lot-e-preprod.pid)"
    ```
    ✅ `demo_mode: False withdrawal_url: None`, then the startup warning
    `GELYAN_ALLOW_UNIMPLEMENTED_WITHDRAWAL=true: no online withdrawal function`.

11. **m25 — A valid HTTPS URL starts the server and is exposed by `/bootstrap`** (Terminal B):
    ```bash
    ( env -u GELYAN_ALLOW_UNIMPLEMENTED_WITHDRAWAL GELYAN_WITHDRAWAL_URL='https://boutique.example.fr/retractation-en-ligne' GELYAN_BANK_TRANSFER_ENABLED=false GELYAN_DEMO_MODE=false GELYAN_WORKER_ENABLED=false GELYAN_BIND_ADDR=127.0.0.1:8091 GELYAN_MASTER_KEY=00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff DATABASE_URL='postgres://gelyan_app:gelyan_app_dev@127.0.0.1:5432/gelyan_dev' GELYAN_LOG_FORMAT=pretty target/debug/gelyan-server > /tmp/gelyan-lot-e-url.log 2>&1 & echo $! > /tmp/gelyan-lot-e-url.pid ); for i in $(seq 30); do curl -sf -o /dev/null http://127.0.0.1:8091/health && break; sleep 0.5; done; curl -s http://127.0.0.1:8091/api/store/v1/bootstrap | python3 -c 'import sys,json; d=json.load(sys.stdin); print("demo_mode:", d["demo_mode"], "withdrawal_url:", d.get("withdrawal_url"))'; kill "$(cat /tmp/gelyan-lot-e-url.pid)"
    ```
    ✅ `demo_mode: False withdrawal_url: https://boutique.example.fr/retractation-en-ligne`.

12. **m25 — Storefront in demo mode: the footer link stays on `/retractation`** (browser): open
    `http://127.0.0.1:4200/`, scroll to the footer and click **Renoncer au contrat ici**.
    ✅ Same tab, URL `http://127.0.0.1:4200/retractation`, title « Renoncer au contrat », an
    information notice « Rétractation en ligne en cours de déploiement » citing l’article D221-5
    and P1.3, and the line « Cette boutique est une démonstration : aucune vente réelle n’y est
    conclue… ». Check it at 375 px too (DevTools device toolbar): nothing overflows.

13. **m25 — Storefront with an external withdrawal page** (Terminal A, then browser): stop the
    stack with **Ctrl+C** and restart it with the URL (demo mode still validates and exposes it):
    ```bash
    GELYAN_WITHDRAWAL_URL='https://boutique.example.fr/retractation-en-ligne' npm run dev -- --no-build
    ```
    Then open `http://127.0.0.1:4200/?lot-e=1` and inspect the footer link **Renoncer au contrat
    ici**. (The `?lot-e=1` query — or Ctrl+Maj+R — bypasses the browser copy of the page from
    step 12: SSR HTML is served with `Cache-Control: public, max-age=300` and `/bootstrap` with
    `max-age=60`, so a merchant's change reaches an already-open browser within 5 minutes.)
    ✅ It points to `https://boutique.example.fr/retractation-en-ligne` with `target="_blank"` and
    `rel="noopener noreferrer"`; a screen reader announces « Renoncer au contrat ici (nouvel
    onglet) » while « (nouvel onglet) » stays visually hidden.
    `http://127.0.0.1:4200/retractation?lot-e=1` now shows « Vous disposez de 14 jours pour changer
    d’avis… » and a **Renoncer au contrat ici** button to that page instead of the notice.

14. **Cleanup** (Terminal A: **Ctrl+C**, then Terminal B):
    ```bash
    rm -f /tmp/gelyan-lot-e-preprod.log /tmp/gelyan-lot-e-preprod.pid /tmp/gelyan-lot-e-url.log /tmp/gelyan-lot-e-url.pid && psql 'postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -X -q -c 'DROP DATABASE IF EXISTS gelyan_lot_e_checks'
    ```
    ✅ No output. `gelyan_dev` is re-created by the next `npm run dev -- --fresh`.

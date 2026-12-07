# Sprint 4b — Local Manual Test Walkthrough (Lots G–H, closes Sprint 4 / P0 `v0.3`)

Covers PR 2 of Sprint 4 on branch `sprint/4b-storefront-kopang-e2e`, and the whole Sprint 4 seen from the storefront:
- **Lot G**: Kopang « Granite » storefront — self-hosted woff2 fonts (OFL-1.1), favicons + manifest, Tailwind v4 tokens + Angular Material v22 theme, shared components, P0 pages (category, product, cart, checkout, confirmation, 404), static 503 page, SSR `Cache-Control` / `ETag`, Vitest.
- **Lot H**: Playwright + `@axe-core/playwright` E2E suite (disposable `gelyan_e2e` DB, Meilisearch CE, local Stripe mock), wired into `scripts/check-all.sh` and CI.
- Small API addition: `CartDto.requires_shipping` and, per line, `is_withdrawal_excluded`, `withdrawal_exclusion_reason`, `requires_shipping`, `image_url` (OpenAPI + SDKs regenerated).

> **Note**: every command is standalone and copy-pasteable from the repository root. Keep Terminal A running for steps 3–11, run commands in Terminal B. Open the storefront on **`http://127.0.0.1:4200`** (not `localhost`: Stripe return URLs and the tab-scoped order snapshot use that origin).

1. **Check out the branch and run the full Definition-of-Done gate on a disposable database** (Terminal B):
   ```bash
   git fetch origin && git checkout sprint/4b-storefront-kopang-e2e && git pull --ff-only && npm ci && psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -c 'DROP DATABASE IF EXISTS gelyan_s4b_gate' -c 'CREATE DATABASE gelyan_s4b_gate' && DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_s4b_gate" ./scripts/check-all.sh
   ```
   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` Step 10 runs 65 storefront Vitest tests, step 12 the SSR hydration + axe smoke test, and the new **step 13** the Playwright suite: `15 passed`.

2. **Start the native stack with the local Stripe mock** (Terminal A — keep open):
   ```bash
   npm run dev -- --fresh --stripe-mock
   ```
   ✅ Same banner as before plus `Stripe mock  http://127.0.0.1:12111 (local fake Checkout page, signed webhooks, sk_test_ only)`; services `[search]`, `[stripe]`, `[api]` (`8090`) and `[store]` (`4200`) are running.

3. **Lot G.1–G.2 — Self-hosted fonts, favicons, no third-party font request** (Terminal B):
   ```bash
   ls -l apps/storefront-angular/public/fonts/*.woff2 apps/storefront-angular/public/fonts/*/OFL.txt && find apps/storefront-angular/public/fonts -name static | wc -l
   curl -s http://127.0.0.1:4200/ | grep -cE 'fonts\.googleapis|fonts\.gstatic|fontsource'
   curl -s http://127.0.0.1:4200/ | grep -oE '<link rel="(preload|icon|apple-touch-icon|manifest)"[^>]*>'
   for f in fonts/inter-latin-wght-400-600.woff2 favicon.svg favicon.ico apple-touch-icon.png manifest.webmanifest 503.html; do curl -s -o /dev/null -w "%{http_code} %{content_type} /$f\n" "http://127.0.0.1:4200/$f"; done
   ```
   ✅ Two woff2 files (`43900` + `19776` bytes, ≈ 64 KB) and both `OFL.txt`; `0` `static/` folder; `0` reference to Google Fonts / `@fontsource`; the preload of Inter plus the icon, apple-touch-icon and manifest links; every asset answers `200` (`font/woff2`, `image/svg+xml`, `image/x-icon`, `image/png`, `application/manifest+json`, `text/html` for `503.html`).

4. **Lot G.7 — SSR HTML cache headers, weak `ETag` / `304`, cookieless `/resolve`** (Terminal B):
   ```bash
   for u in / /c/vetements /p/chaussure-toile-ete-ecru /cart /page-inexistante; do printf '%-30s ' "$u"; curl -s -o /dev/null -D - -H 'Accept: text/html' "http://127.0.0.1:4200$u" | grep -iE '^HTTP|^cache-control|^etag' | tr -d '\r' | tr '\n' ' '; echo; done
   ETAG=$(curl -s -o /dev/null -D - http://127.0.0.1:4200/c/vetements | grep -i '^etag' | cut -d' ' -f2- | tr -d '\r'); curl -s -o /dev/null -w "revalidation: %{http_code}\n" -H "If-None-Match: $ETAG" http://127.0.0.1:4200/c/vetements
   curl -s -o /dev/null -D - 'http://127.0.0.1:4200/api/store/v1/resolve?path=vetements' | grep -iE '^HTTP|^cache-control|^set-cookie' | tr -d '\r'
   ```
   ✅ `/`, `/c/vetements`, `/p/…` → `200` + `cache-control: public, max-age=60, s-maxage=300, stale-while-revalidate=600` + `etag: W/"…"`; `/cart` → `no-cache` + ETag; `/page-inexistante` → `404` + `public, max-age=60`; `revalidation: 304`; `/resolve` → `200`, `cache-control: public, max-age=60`, **no** `set-cookie`.

5. **Lot G.5 — Product page server-side: JSON-LD `Product` + `BreadcrumbList`, Omnibus, unit price** (Terminal B):
   ```bash
   curl -s http://127.0.0.1:4200/p/lessive-delicate-bio-500ml | python3 -c 'import sys,re,json; h=sys.stdin.read(); p=json.loads(re.search(r"<script id=\"ld-product\" type=\"application/ld\+json\">(.*?)</script>",h).group(1)); b=json.loads(re.search(r"<script id=\"ld-breadcrumb\" type=\"application/ld\+json\">(.*?)</script>",h).group(1)); print(p["@type"], p["offers"]["price"], p["offers"]["priceCurrency"], p["offers"]["availability"]); print(b["@type"], [i["name"] for i in b["itemListElement"]]); print("omnibus:", "Prix antérieur (30 j.)" in h, "| unit:", "soit 22,00 € / l" in h, "| L221-28:", "art. L221-28" in h)'
   ```
   ✅ Prints `Product 11.00 EUR https://schema.org/InStock`, `BreadcrumbList ['Accueil', 'Lessive Délicate Bio 500 ml']` and `omnibus: True | unit: True | L221-28: True` (the demo detergent is an Art. L221-28 excluded item).

6. **Lot G.3–G.5 — Visual check of the catalog pages against the mockups** (browser, `http://127.0.0.1:4200/`):
   - Home: demo banner « Kopang est une marque fictive… », header (wordmark, nav, search, cart), CNIL notice at the bottom right (« J’ai compris » hides it, it does not come back on reload).
   - Click **Vêtements**: square 2 px ruled grid, 4 columns at 1280 px / 2 columns at 375 px (DevTools device toolbar), the shoe card shows the orange `−21 %` corner badge, `79,00 € TTC` in the sale colour and « Prix antérieur (30 j.) : ~~100,00 €~~ ».
   - Type `chausure` in the search: the suggestion « Chaussure Toile d’Été — Écru » appears (typo-tolerant Meilisearch CE through the API), ↓ then Entrée opens the product.
   - Product page: price block « TTC · TVA 20 % incluse », stock « ✓ En stock », quantity selector, « Ajouter au panier », « Garantie légale de conformité : 2 ans. », **Sécurité produit** accordion open (Fabricant / Responsable UE / Consignes).
   - `http://127.0.0.1:4200/p/lessive-delicate-bio-500ml`: « soit 22,00 € / l » and the neutral **Article personnalisé : pas de droit de rétractation** notice (no « 14 jours pour changer d’avis » line).
   - `http://127.0.0.1:4200/page-inexistante`: big « 404 » page with department links.
   - Keyboard: Tab from the top shows « Aller au contenu » first; every focus has the 3 px ink ring.

7. **Lot G.5 — Cart and bank-transfer checkout** (browser):
   - Add « Hoodie Essentiel Kopang — Noir » to the cart: the cart shows « Livraison — Choix à l’étape suivante », « Total TTC 89,90 € » and « dont TVA 20 % 14,98 € ».
   - **Passer la commande**: the header is reduced to the logo + « Paiement sécurisé », 4 numbered fieldsets.
   - Click **Commande avec obligation de paiement** with an empty form: an error summary « Corrigez les champs signalés » takes the focus, each field shows its message (« Code postal requis : 5 chiffres. », « Acceptez les conditions générales de vente pour commander. »…).
   - Fill e-mail, prénom (`Erik`), nom, adresse, `35000`, `Rennes`, tick the CGV, submit again: « Choisissez un mode de livraison pour commander. » (no order created — shipping is mandatory for physical goods).
   - Tick **J’achète pour une entreprise**: Raison sociale (required), SIREN and N° TVA (« (facultatif) ») appear; untick it.
   - Choose **Colis suivi France métropolitaine** (5,90 €): the summary shows the method and `95,80 €`. Switch **Pays** to Allemagne: rates are reloaded (EU rate only) and « Le mode de livraison choisi n’est plus proposé… » asks for a new choice; switch back to France and choose Colis suivi again.
   - Keep **Virement bancaire** and submit: confirmation « Merci, Erik », order `ORD-2026-000001`, badge « En attente de votre virement », IBAN / BIC / référence with **Copier** buttons (click one: toast « IBAN copié »), warning « Indiquez la référence … Sans virement reçu le <date + 7 jours>, la commande sera annulée. », 3 tracking steps and the order summary.

8. **Lot G.5 — Stripe checkout through the local mock: cancel, retry, pay** (browser):
   - Add « Chaussure Toile d’Été — Écru », checkout, fill the form, choose Colis suivi, **Carte bancaire**, CGV, submit: the local page « Mock Stripe local — Payer 84,90 EUR » opens on `127.0.0.1:12111`.
   - Click **Annuler**: back on `/checkout?retry_order=…&payment=stripe_canceled` with « Paiement non finalisé », the reserved-until time and the order summary.
   - Click **Reprendre le paiement par carte**: a new mock session opens (`cs_test_mock_2_…`). Click **Payer**: back on `/order-confirmation?order=ORD-2026-000002&payment=stripe_success` with « Paiement en cours de confirmation » and « Paiement transmis ».
   Then (Terminal B):
   ```bash
   psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atc "SELECT o.order_number, o.order_status, o.payment_status, string_agg(p.attempt_number || ':' || p.status, ' ' ORDER BY p.attempt_number) FROM orders o JOIN order_payments p ON p.order_id = o.id WHERE o.order_number = 'ORD-2026-000002' GROUP BY 1,2,3" -c "SELECT event_type, processed_at IS NOT NULL FROM webhook_events"
   ```
   ✅ `ORD-2026-000002|confirmed|paid|1:voided 2:captured` (the first session was expired before attempt 2) and `checkout.session.completed|t` (signed webhook processed once).

9. **Art. 293 B — the cart and checkout show the statutory mention and no « dont TVA » line** (Terminal B, then browser):
   ```bash
   curl -s -o /dev/null -w 'owner login: %{http_code}\n' -c /tmp/gelyan-s4b-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' http://127.0.0.1:8090/api/admin/v1/auth/login
   LE_ID=$(psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atqc "SELECT id FROM legal_entities LIMIT 1"); curl -s -o /dev/null -w "enable 293 B: HTTP %{http_code}\n" -b /tmp/gelyan-s4b-owner.cookies -X PATCH -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"is_vat_exempt":true,"vat_exemption_mention":"TVA non applicable, art. 293 B du CGI"}' "http://127.0.0.1:8090/api/admin/v1/legal-entities/${LE_ID}/tax-regime"
   ```
   ✅ `owner login: 200`, `enable 293 B: HTTP 200`. In the browser, add a product and open the cart then the checkout: « Total » (not « Total TTC »), the line « TVA non applicable, art. 293 B du CGI » and **no** « dont TVA » line; the product page tax line and the footer show the mention too. Restore VAT:
   ```bash
   LE_ID=$(psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atqc "SELECT id FROM legal_entities LIMIT 1"); curl -s -o /dev/null -w "restore VAT: HTTP %{http_code}\n" -b /tmp/gelyan-s4b-owner.cookies -X PATCH -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"is_vat_exempt":false,"vat_exemption_mention":null}' "http://127.0.0.1:8090/api/admin/v1/legal-entities/${LE_ID}/tax-regime"
   ```
   ✅ `restore VAT: HTTP 200`.

10. **New cart fields + RFC 9457 errors used by the checkout** (Terminal B):
    ```bash
    ( set -e
      PID=$(psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev' -Atqc "SELECT id FROM products WHERE sku='KPG-CARE-004'")
      CART=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items)
      printf '%s' "$CART" | python3 -c 'import sys,json; c=json.load(sys.stdin)["cart"]; i=c["items"][0]; print("requires_shipping:", c["requires_shipping"], "| line:", i["requires_shipping"], i["is_withdrawal_excluded"], i["withdrawal_exclusion_reason"] is not None, i["image_url"])'
      T=$(printf '%s' "$CART" | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
      ADDR='{"first_name":"Erik","last_name":"Lund","street_line1":"12 rue des Fjords","city":"Rennes","postcode":"35000","country_code":"FR"}'
      BODY="{\"customer_email\":\"s4b@example.test\",\"customer_first_name\":\"Erik\",\"customer_last_name\":\"Lund\",\"billing_address\":${ADDR},\"shipping_address\":${ADDR},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"v1.0-fr\",\"expected_grand_total\":{\"amount\":\"1.00\",\"currency\":\"EUR\"}}"
      curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d "$BODY" http://127.0.0.1:8090/api/store/v1/checkout/place-order | python3 -c 'import sys,json; d=json.load(sys.stdin); print("without shipping:", d["status"], d["type"])'
      curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d '{"carrier_code":"standard","method_code":"fr_colis_suivi"}' http://127.0.0.1:8090/api/store/v1/cart/shipping >/dev/null
      curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d "$BODY" http://127.0.0.1:8090/api/store/v1/checkout/place-order | python3 -c 'import sys,json; d=json.load(sys.stdin); print("stale total:", d["status"], d["type"])'
    )
    ```
    ✅ `requires_shipping: True | line: True True True None` (the detergent is an L221-28 excluded line, no image in the demo), `without shipping: 422 urn:gelyan:error:shipping_method_required`, `stale total: 409 urn:gelyan:error:price_changed` — the two errors the checkout turns into « Choisissez un mode de livraison » and « Le montant de votre commande a changé… » (both covered by Vitest).

11. **Lot G.6 — Static 503 page when the API is down** (Terminal C, then Terminal B):
    ```bash
    PORT=4399 GELYAN_API_INTERNAL_URL=http://127.0.0.1:9 node dist/storefront-angular/server/server.mjs
    ```
    ```bash
    curl -s -o /dev/null -D - -H 'Accept: text/html' http://127.0.0.1:4399/c/vetements | grep -iE '^HTTP|^retry-after|^cache-control' | tr -d '\r'; curl -s http://127.0.0.1:4399/api/store/v1/bootstrap; echo
    ```
    ✅ `HTTP/1.1 503 Service Unavailable`, `cache-control: no-store`, `retry-after: 120`, and `{"type":"urn:gelyan:error:service_unavailable",…,"status":503,…}`. Open `http://127.0.0.1:4399/` in the browser: « 503 — La boutique revient vite », demo banner, « Réessayer » button; the DevTools Network tab shows a single request (inline CSS + SVG, no font, no JS). Stop Terminal C with `Ctrl+C`.

12. **Lot H — Run the Playwright E2E + axe suite on its own** (Terminal B; it uses its own ports and the disposable `gelyan_e2e` database, so Terminal A can keep running):
    ```bash
    npm run test:e2e
    ```
    ✅ `15 passed`: Admin product creation, SSR + Meilisearch search, mandatory shipping + bank transfer checkout, Admin 3 axes, Stripe cancel → retry → pay via the signed mock webhook, slug rename + category move 301, static 503 page (no request, axe), axe WCAG 2.1 AA with zero violation on home / category / product / 404 / cart / checkout (with errors) / confirmation at 375 and 1280 px.

13. **Stop and clean up**: press `Ctrl+C` in Terminal A, then:
    ```bash
    rm -f /tmp/gelyan-s4b-owner.cookies && rm -rf .gelyan-e2e && psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -c 'DROP DATABASE IF EXISTS gelyan_e2e' -c 'DROP DATABASE IF EXISTS gelyan_s4b_gate'
    ```
    ✅ Ports `4200`, `8090`, `7700`, `12111` are free; the cookie file, the E2E state and both disposable databases are removed.

## Retest after fix — roadmap poster (21/35) and flaky Stripe concurrency test

- **Roadmap poster**: it saved **every** checkbox in `localStorage` (`gelyan-poster-v1`), so a state saved before Sprint 4 kept `s4-1…s4-5 = false` and hid the boxes checked in the file. It now stores only the boxes changed by hand (`gelyan-poster-v2`) and discards the legacy key.
- **`t9a_card_declined_concurrent_retries_expire_prior_and_succeed`** (Sprint 4a test, found while rerunning the gate): the two « concurrent » retries only overlapped thanks to a 50 ms mock delay; on a loaded machine the second one could start after the first had finished and then legitimately open attempt 3 (sequential retries, still a single open session), failing `exactly one concurrent retry must win`. The mock now holds the winner inside Stripe session creation until the loser has received `409 payment_attempt_in_progress`, so the overlap is deterministic. No production code changed.

R1. **Run the gate again on a disposable database** (Terminal B):
   ```bash
   psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -c 'DROP DATABASE IF EXISTS gelyan_s4b_gate' -c 'CREATE DATABASE gelyan_s4b_gate' && DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_s4b_gate" ./scripts/check-all.sh
   ```
   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (Playwright `15 passed`).

R1b. **Repeat the Stripe concurrency suite** (Terminal B, the gate database from R1 still exists):
   ```bash
   for i in 1 2 3 4 5; do DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_s4b_gate SQLX_OFFLINE=true cargo test -q -p gelyan-payment-stripe --test stripe_t8_t9_t10 2>&1 | grep 'test result'; done
   ```
   ✅ Five times `test result: ok. 10 passed; 0 failed`.

R2. **Check the file defaults** (Terminal B):
   ```bash
   grep -c 'data-id="[^"]*" checked' docs/roadmap-poster.html && grep -o 'data-id="s4-[0-9]" checked' docs/roadmap-poster.html
   ```
   ✅ `26`, then `s4-1` … `s4-5` all `checked`.

R3. **Open `docs/roadmap-poster.html` in the browser where it showed `21/35`** (browser, without clicking « Réinitialiser »):
   - ✅ « Avancement : 26/35 (74%) » and the five Sprint 4 tasks are checked and struck through.
   - Tick any P1 task and reload: ✅ `27/35`, the tick is kept. Click **Réinitialiser**: ✅ back to `26/35`.

R4. **Clean up**:
   ```bash
   psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -c 'DROP DATABASE IF EXISTS gelyan_s4b_gate'
   ```
   ✅ The disposable gate database is removed.

## Retest after fix — code review round 2 (C1–C3, M1–M13, m1–m23, S1–S8)

Fixes pushed after the second in-depth review of PR #19:
- **API**: `CartDto.requires_shipping` now follows the exact `place-order` rule (physical goods AND an enabled carrier); cart lines carry the product's Omnibus reference; `/bootstrap` exposes `base_url`, the enabled `payment_methods` and the published CGV `terms_version` (`GELYAN_TERMS_VERSION`, `demo-v1.0-fr` in demo mode; `422 terms_version_mismatch` otherwise); `/resolve` returns category / product `breadcrumbs`, and category `total_products`, `page`, `page_size` (`?page=N`, 404 past the last page).
- **Checkout**: no destination overwrite when the cart is already in memory (C1); a pending Stripe order of the tab is resumed after « Précédent » or a missing / non-Stripe `redirect_url` (C3); payment methods and CGV version from `/bootstrap` (M2, M3); billing address (M10); `aria-invalid` (M6); shipping in the error summary; pending postcode sync flushed before submitting; out-of-order cart responses ignored.
- **Legal**: the Art. L221-28 notice never says « personnalisé » — it shows the merchant's ground (C2); demo-only texts gated on demo mode.
- **A11y / UI**: search focus ring, combobox (focus-out, Esc, options out of the Tab order), quantity buttons never `disabled` (focus kept), cart options + Omnibus per line, breadcrumbs with ancestors, category pagination, absolute canonical / JSON-LD URLs on `base_url`, decorative card images, no « TTC » on cards under Art. 293 B.
- **Server / assets / tooling**: `*.html` never served as static `200`; 503 page without demo banner; Space Grotesk gets U+202F and its real family name; `dev.sh` only rewrites a loopback `base_url` and finds `~/.local/bin/meilisearch`; CI pins the Meilisearch SHA-256; `E2E_DB` must end in `_e2e`; E2E files are self-contained, never retried, and cover the retry screen, the « Précédent » case, the webhook re-delivery and more axe states (18 tests).

RR1. **Run the full gate on a disposable database** (Terminal B):
   ```bash
   psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -c 'DROP DATABASE IF EXISTS gelyan_s4b_gate' -c 'CREATE DATABASE gelyan_s4b_gate' && DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_s4b_gate" ./scripts/check-all.sh
   ```
   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.`: storefront Vitest `94 passed`, Rust suite including `sprint4b_storefront` (`3 passed`), Playwright `18 passed`.

RR2. **Start the native stack with the local Stripe mock** (Terminal A — keep open):
   ```bash
   npm run dev -- --fresh --stripe-mock
   ```
   ✅ The banner lists `Storefront   http://127.0.0.1:4200/` and `Stripe mock  http://127.0.0.1:12111 (…)`.

RR3. **`/bootstrap`, breadcrumbs and category pagination** (Terminal B):
   ```bash
   curl -s http://127.0.0.1:4200/api/store/v1/bootstrap | python3 -c 'import sys,json; b=json.load(sys.stdin); print("base_url:", b["base_url"], "| terms:", b.get("terms_version"), "| payment:", [m["code"] for m in b["payment_methods"]])'
   curl -s 'http://127.0.0.1:4200/api/store/v1/resolve?path=chaussure-toile-ete-ecru' | python3 -c 'import sys,json; p=json.load(sys.stdin)["product"]; print("product trail:", [b["path"] for b in p["breadcrumbs"]])'
   curl -s 'http://127.0.0.1:4200/api/store/v1/resolve?path=vetements' | python3 -c 'import sys,json; c=json.load(sys.stdin)["category"]; print("category:", c["name"], "| trail:", [b["path"] for b in c["breadcrumbs"]], "| total:", c["total_products"], "| page:", c["page"], "/", c["page_size"], "| on page:", len(c["products"]))'
   curl -s -o /dev/null -w 'page 2: HTTP %{http_code}\n' 'http://127.0.0.1:4200/api/store/v1/resolve?path=vetements&page=2'
   ```
   ✅ `base_url: http://127.0.0.1:4200 | terms: demo-v1.0-fr | payment: ['bank_transfer', 'stripe']`, `product trail: ['vetements', 'vetements/chaussures']`, `category: Vêtements | trail: [] | total: 2 | page: 1 / 48 | on page: 2`, `page 2: HTTP 404`.

RR4. **Cart line Omnibus and the published CGV version guard** (Terminal B):
   ```bash
   ( set -e
     PID=$(curl -s 'http://127.0.0.1:8090/api/store/v1/resolve?path=chaussure-toile-ete-ecru' | python3 -c 'import sys,json; print(json.load(sys.stdin)["product"]["id"])')
     CART=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items)
     printf '%s' "$CART" | python3 -c 'import sys,json; c=json.load(sys.stdin)["cart"]; i=c["items"][0]; o=i["omnibus"]; print("requires_shipping:", c["requires_shipping"], "| line omnibus badge:", o["show_discount_badge"], o["discount_percent"], o["reference_price_display"])'
     T=$(printf '%s' "$CART" | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
     ADDR='{"first_name":"Erik","last_name":"Lund","street_line1":"12 rue des Fjords","city":"Rennes","postcode":"35000","country_code":"FR"}'
     BODY="{\"customer_email\":\"s4b@example.test\",\"customer_first_name\":\"Erik\",\"customer_last_name\":\"Lund\",\"billing_address\":${ADDR},\"shipping_address\":${ADDR},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"v1.0-fr\",\"expected_grand_total\":{\"amount\":\"1.00\",\"currency\":\"EUR\"}}"
     curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${T}" -d "$BODY" http://127.0.0.1:8090/api/store/v1/checkout/place-order | python3 -c 'import sys,json; d=json.load(sys.stdin); print("unpublished CGV version:", d["status"], d["type"])'
   )
   ```
   ✅ `requires_shipping: True | line omnibus badge: True 21 100,00 €` and `unpublished CGV version: 422 urn:gelyan:error:terms_version_mismatch` (the checkout sends `demo-v1.0-fr` from `/bootstrap`). Step 10 above still sends `v1.0-fr`: it now answers this `422` before the shipping / price checks.

RR5. **SSR: absolute URLs on `base_url`, no raw HTML files, L221-28 ground** (Terminal B):
   ```bash
   curl -s http://127.0.0.1:4200/p/chaussure-toile-ete-ecru | python3 -c 'import sys,re,json; h=sys.stdin.read(); p=json.loads(re.search(r"<script id=\"ld-product\" type=\"application/ld\+json\">(.*?)</script>",h).group(1)); b=json.loads(re.search(r"<script id=\"ld-breadcrumb\" type=\"application/ld\+json\">(.*?)</script>",h).group(1)); c=re.search(r"<link rel=\"canonical\" href=\"([^\"]+)\"",h).group(1); print("offer:", p["offers"]["url"], "| brand:", "brand" in p); print("crumbs:", [i["name"] for i in b["itemListElement"]]); print("canonical:", c)'
   curl -s -H 'Host: localhost:4200' http://127.0.0.1:4200/p/chaussure-toile-ete-ecru | grep -o '"url":"[^"]*"' | head -1
   for f in 503.html index.csr.html; do curl -s -o /dev/null -w "/$f: HTTP %{http_code}\n" "http://127.0.0.1:4200/$f"; done
   curl -s http://127.0.0.1:4200/p/lessive-delicate-bio-500ml | grep -oE 'Pas de droit de rétractation pour cet article|Article personnalisé|Motif : [^<]{0,40}' | sort -u
   ```
   ✅ `offer: http://127.0.0.1:4200/p/chaussure-toile-ete-ecru | brand: False`, `crumbs: ['Accueil', 'Vêtements', 'Chaussures', "Chaussure Toile d'Été — Écru"]`, `canonical: http://127.0.0.1:4200/p/…` (absolute); with `Host: localhost:4200` the JSON-LD URL is still `http://127.0.0.1:4200/…` (store `base_url`, never the request host); `/503.html: HTTP 404`, `/index.csr.html: HTTP 404`; the detergent shows `Pas de droit de rétractation pour cet article` and `Motif : Bien scellé ne pouvant être renvoyé pour…`, and **no** « Article personnalisé ».

RR6. **Font fix** (Terminal B):
   ```bash
   python3 -I -c 'from fontTools.ttLib import TTFont; t=TTFont("apps/storefront-angular/public/fonts/space-grotesk-latin-wght-500-700.woff2"); print("U+202F:", t.getBestCmap().get(0x202F), "| family:", t["name"].getDebugName(1))'
   ```
   ✅ `U+202F: uni2009 | family: Space Grotesk` (needs `pip install fonttools brotli`).

RR7. **Checkout destination kept after a detour through the cart (C1) and per-rate VAT mention** (browser, `http://127.0.0.1:4200/`):
   - Add « Hoodie Essentiel Kopang — Noir », **Passer la commande**, set **Pays** to Guadeloupe and the postcode to `97110`: ✅ the only shipping option is « Livraison Outre-mer (DOM) 16,90 € », the summary shows `Total TTC 74,92 €` and the mention « Exonération de TVA, art. 262 I / 294 du CGI » under the « dont TVA » line.
   - Click **Retour au panier**, then **Passer la commande** again: ✅ Pays is still Guadeloupe, the postcode `97110`, the total `74,92 €`; DevTools › Network shows **no** new `PATCH /api/store/v1/cart/destination` (before the fix the cart silently went back to France).
   - Untick **Adresse de facturation identique**: ✅ a second address block (« Adresse de facturation ») appears; submit with it empty: ✅ the error summary lists its fields and « Choisissez un mode de livraison. ».

RR8. **Cart, keyboard and search** (browser):
   - Add « Lessive Délicate Bio 500 ml » then « Chaussure Toile d’Été — Écru »: ✅ the detergent line shows « Pas de droit de rétractation pour cet article … Motif : Bien scellé … », the shoe line shows the `−21 %` badge and « Prix antérieur (30 j.) : ~~100,00 €~~ ».
   - Tab to a « + » button and press Entrée twice: ✅ the focus stays on « + » (it is never `disabled`) and the quantity reaches 3.
   - Tab into the header search field: ✅ its frame shows the 3 px ring; type `chausure`, then press Tab: ✅ the suggestions close and the focus goes to the next control (not into the list).

RR9. **Stripe: browser « Précédent » from the payment page (C3)** (browser):
   - Checkout with « Chaussure Toile d’Été — Écru », Colis suivi, **Carte bancaire**, CGV, submit: the local mock page opens. Press the browser **Précédent** button: ✅ « Paiement non finalisé — Le paiement par carte n’a pas été finalisé », the order summary and **Reprendre le paiement par carte** (not « Votre panier est vide »). Click it, then **Payer**: ✅ `/order-confirmation?order=ORD-…&payment=stripe_success` with « Paiement en cours de confirmation » and step 2 « Paiement confirmé » still to do (only the webhook confirms the payment).

RR10. **Run the E2E suite on its own** (Terminal B, own ports and `gelyan_e2e` database):
   ```bash
   npm run test:e2e
   ```
   ✅ `18 passed` (new: « Précédent » from Stripe, webhook re-delivery, axe on the retry screen, Stripe return, « en préparation », « Aucune commande récente », open search, open mobile menu, cart with an L221-28 line, search focus ring).

RR11. **Stop and clean up**: press `Ctrl+C` in Terminal A, then:
   ```bash
   rm -rf .gelyan-e2e && psql 'postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -c 'DROP DATABASE IF EXISTS gelyan_e2e' -c 'DROP DATABASE IF EXISTS gelyan_s4b_gate'
   ```
   ✅ The E2E state and both disposable databases are removed.

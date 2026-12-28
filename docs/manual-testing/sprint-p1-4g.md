# Sprint P1.4g — Legal CMS, seller information, sitemap, robots.txt and contact

This walkthrough uses a disposable database (`gelyan_p14g_manual`), native PostgreSQL 18, Meilisearch CE, the Admin on `http://127.0.0.1:8090/admin/` and the Kopang storefront on `http://127.0.0.1:4200/`. Port `8080` is not used. Every command runs from the repository root and touches only the disposable database dropped at the end.

The default `npm run dev -- --fresh` stack runs in demo mode and registers the synthetic `demo-v2.0-fr` terms. A live start now refuses those synthetic terms. The walkthrough therefore registers real terms with `GELYAN_TERMS_VERSION` first, then removes the variable and exercises the Admin-managed path from the last registered version.

1. **Automated gate (terminal 1).**

   ```bash
   ./scripts/check-all.sh
   ```

   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` If another local `#[sqlx::test]` suite is already running and PostgreSQL reports `max_locks_per_transaction`, use `RUST_TEST_THREADS=8 ./scripts/check-all.sh`: it runs the same complete gate with bounded test concurrency.

2. **Start the disposable demo stack (terminal 1).** Keep the terminal open until step 9.

   ```bash
   GELYAN_DEV_DB=gelyan_p14g_manual GELYAN_DEV_LOG_FILE=.gelyan-dev/p14g.log RUST_LOG=info npm run dev -- --fresh
   ```

   ✅ The summary lists `http://127.0.0.1:4200/`, `http://127.0.0.1:8090/admin/` and `Search http://127.0.0.1:7700 (Meilisearch CE, indexed)`.

3. **Migration 36 and the seven system pages (terminal 2).**

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14g_manual" -Atc "SELECT p.page_key || '|' || r.path FROM cms_pages p JOIN route_aliases r ON r.target_id = p.id AND r.target_type = 'cms_page' WHERE p.store_id = (SELECT id FROM stores ORDER BY is_default DESC, id LIMIT 1) ORDER BY p.page_key;"
   ```

   ✅ Prints exactly the seven system pages: `contact|aide/contact`, `cookies|legal/cookies`, `delivery_returns|aide/livraison-retours`, `legal_guarantees|aide/garanties-legales`, `legal_notice|legal/mentions-legales`, `privacy_policy|legal/donnees-personnelles`, `terms_of_sale|legal/cgv`.

4. **Generated P1.3d blocks survive the CMS wrapper (terminal 2).**

   ```bash
   python3 - <<'PY'
   import urllib.request
   pages = {
       '/legal/mentions-legales': ['SIREN · 000000000', 'Direction de la publication'],
       '/legal/cgv': ['Version demo-v2.0-fr', 'Conditions générales de vente — boutique de démonstration'],
       '/legal/donnees-personnelles': ['Responsable du traitement', 'Comptes clients et sessions', 'Messages de contact'],
       '/legal/cookies': ['Cookie de session client'],
       '/aide/livraison-retours': ['14 jours', 'Déclarer une rétractation'],
       '/aide/garanties-legales': ['Garantie légale de conformité', 'Les vendeurs sont responsables'],
       '/aide/contact': ['Formulaire de contact', 'Médiation'],
   }
   for path, texts in pages.items():
       html = urllib.request.urlopen('http://127.0.0.1:4200' + path).read().decode()
       missing = [text for text in texts if text not in html]
       assert not missing, (path, missing)
       print('OK', path)
   PY
   ```

   ✅ Prints `OK` for all seven paths: every generated block is still rendered and the footer pages resolve through the CMS.

5. **Publish merchant text and rename a free page with a 301 (browser + terminal 2).** In the browser open `http://127.0.0.1:8090/admin/` and sign in as `owner@gelyan.local` / `OwnerPassword!2026`.

   - **Contenu › Pages**: open *Données personnelles*, add `Texte marchand P1.4g` in the editor, **Enregistrer le brouillon**, then **Publier**. The generated block stays visible above the editor and is never editable.
   - **Contenu › Pages › Nouvelle page**: title `Notre histoire`, slug `notre-histoire`, body `Texte marchand libre`, create then publish. On the same page, change the slug to `notre-histoire-modifiee`, tick *Marquer cette page comme non indexable*, and click **Enregistrer l’adresse et l’indexation**.

   ```bash
   curl -s -o /dev/null -w '%{http_code} %{redirect_url}\n' -H 'Accept: text/html' http://127.0.0.1:4200/notre-histoire
   python3 - <<'PY'
   import urllib.request
   html = urllib.request.urlopen('http://127.0.0.1:4200/legal/donnees-personnelles').read().decode()
   for text in ['Responsable du traitement', 'Comptes clients et sessions', 'Texte marchand P1.4g']:
       assert text in html, text
   print('OK generated block + merchant text')
   PY
   ```

   ✅ Prints `301 http://127.0.0.1:4200/notre-histoire-modifiee` and `OK generated block + merchant text`. A draft page is not reachable (404) and `/sitemap.xml` never lists it.

6. **Contact form and Admin messages (browser + terminal 2).** In the storefront open `http://127.0.0.1:4200/aide/contact`, fill name, a real-format test address, subject *Un produit*, message `Bonjour, une question manuelle P1.4g.`, wait at least three seconds and send. The form shows the confirmation and no second acknowledgement is sent to the shopper.

   Open **Ventes › Messages**, search the address, check the subject, message and order reference, then **Marquer comme traité**.

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14g_manual" -Atc "SELECT name || '|' || email || '|' || subject || '|' || (handled_at IS NOT NULL) FROM contact_messages ORDER BY created_at DESC LIMIT 1;"
   ```

   ✅ Prints the sender, address, `product` and `true`. The merchant email is queued with the shopper address as Reply-To; the housekeeping worker deletes messages after the store retention deadline. The API/core tests cover the honeypot, the sixth message, the rate limits, masking without the customer-data permission, the P1.3c export (`contact_messages`, format `2.4`) and erasure and journal replay.

7. **Demo robots.txt and no sitemap (terminal 2).**

   ```bash
   curl -s http://127.0.0.1:4200/robots.txt
   curl -s -o /dev/null -w 'sitemap.xml %{http_code}\n' http://127.0.0.1:4200/sitemap.xml
   ```

   ✅ Prints `User-agent: *` / `Disallow:` (empty since P1.5d: the pages carry `noindex`), then `sitemap.xml 404`. A root child such as `/sitemap-<run>-1.xml`, the old `/sitemaps/<file>` path and `/media/sitemaps/...` also answer 404; demo mode neither schedules nor serves sitemap files.

8. **Complete the seller record before live mode (browser).** In **Configuration › Informations légales**, replace the demo placeholders so the live start-up guard accepts the seller:

   - Raison sociale: `Atelier Nord SAS`
   - SIREN: `123456789`
   - SIRET: `12345678900011`
   - Adresse e-mail de contact: `contact@atelier-nord.fr`

   Save. The validation summary is empty. (The other seller fields already carry valid demo values; in a real shop verify the full table from the [consumer runbook](../consumer-operations.md).) A live start without `GELYAN_TERMS_VERSION` at this point is refused with `demo_terms_not_valid_live`: the demo terms are synthetic and cannot open B2C checkout.

9. **Start the live stack with `GELYAN_TERMS_VERSION` and check the deployment-managed path (terminal 1).** Press `Ctrl+C` in terminal 1 until the three services have stopped. Create the real terms file, start the API with the deployment version, then start the storefront in terminal 2.

   ```bash
   printf 'Conditions générales de vente déployées P1.4g.\n' > /tmp/gelyan-cgv-p14g.txt
   ```

   ```bash
   env -u GELYAN_PREPRODUCTION DATABASE_URL='postgres://gelyan_app:gelyan_app_dev@127.0.0.1:5432/gelyan_p14g_manual' GELYAN_PRIVACY_DATABASE_URL='postgres://gelyan_privacy:gelyan_privacy_dev@127.0.0.1:5432/gelyan_p14g_manual' GELYAN_MASTER_KEY='00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff' GELYAN_DEMO_MODE=false GELYAN_BANK_TRANSFER_ENABLED=false GELYAN_COOKIE_SECURE=false GELYAN_BIND_ADDR=127.0.0.1:8090 GELYAN_STOREFRONT_ORIGINS='http://127.0.0.1:4200,http://localhost:4200' GELYAN_ADMIN_STATIC_DIR=dist/admin/browser GELYAN_MEDIA_DIR=.gelyan-dev/media GELYAN_CATALOG_IMPORT_DIR=.gelyan-dev/catalog-imports GELYAN_WITHDRAWAL_URL='https://boutique.example.test/retractation-en-ligne' GELYAN_TERMS_VERSION='cgv-deploy-v1' GELYAN_TERMS_FILE='/tmp/gelyan-cgv-p14g.txt' GELYAN_EXPIRY_SWEEP_SECS=5 GELYAN_LOG_FORMAT=pretty GELYAN_MEDIATOR_NAME='Médiateur de la consommation Exemple' GELYAN_MEDIATOR_CONTACT='1 rue Exemple, 75001 Paris — mediation@example.org' GELYAN_MEDIATOR_URL='https://mediation.example.org/' target/debug/gelyan-server
   ```

   ```bash
   GELYAN_API_INTERNAL_URL='http://127.0.0.1:8090' GELYAN_PUBLIC_ORIGIN='http://127.0.0.1:4200' PORT=4200 node dist/storefront-angular/server/server.mjs
   ```

   ```bash
   curl -s http://127.0.0.1:4200/api/store/v1/bootstrap | jq -r '.terms_version'
   ```

   ✅ Prints `cgv-deploy-v1`. In **Contenu › Conditions générales de vente**, the screen says the terms are managed by the server configuration, shows `cgv-deploy-v1` and has no publish button; a direct Admin publication answers `409 terms_managed_by_deployment` (covered by the HTTP test). `GELYAN_WITHDRAWAL_URL` is only a local placeholder for this live start; in production configure the real withdrawal destination.

10. **Remove `GELYAN_TERMS_VERSION`: the Admin takes over from the last registered version (terminal 1 + browser).** Stop the API and storefront, then start the same live API without the deployment terms variables and start the storefront again with the same command as step 9.

    ```bash
    env -u GELYAN_TERMS_VERSION -u GELYAN_PREPRODUCTION -u GELYAN_TERMS_FILE DATABASE_URL='postgres://gelyan_app:gelyan_app_dev@127.0.0.1:5432/gelyan_p14g_manual' GELYAN_PRIVACY_DATABASE_URL='postgres://gelyan_privacy:gelyan_privacy_dev@127.0.0.1:5432/gelyan_p14g_manual' GELYAN_MASTER_KEY='00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff' GELYAN_DEMO_MODE=false GELYAN_BANK_TRANSFER_ENABLED=false GELYAN_COOKIE_SECURE=false GELYAN_BIND_ADDR=127.0.0.1:8090 GELYAN_STOREFRONT_ORIGINS='http://127.0.0.1:4200,http://localhost:4200' GELYAN_ADMIN_STATIC_DIR=dist/admin/browser GELYAN_MEDIA_DIR=.gelyan-dev/media GELYAN_CATALOG_IMPORT_DIR=.gelyan-dev/catalog-imports GELYAN_WITHDRAWAL_URL='https://boutique.example.test/retractation-en-ligne' GELYAN_EXPIRY_SWEEP_SECS=5 GELYAN_LOG_FORMAT=pretty GELYAN_MEDIATOR_NAME='Médiateur de la consommation Exemple' GELYAN_MEDIATOR_CONTACT='1 rue Exemple, 75001 Paris — mediation@example.org' GELYAN_MEDIATOR_URL='https://mediation.example.org/' target/debug/gelyan-server
    ```

    ```bash
    GELYAN_API_INTERNAL_URL='http://127.0.0.1:8090' GELYAN_PUBLIC_ORIGIN='http://127.0.0.1:4200' PORT=4200 node dist/storefront-angular/server/server.mjs
    ```

    ```bash
    curl -s http://127.0.0.1:4200/api/store/v1/bootstrap | jq -r '.terms_version'
    ```

    ✅ Prints `cgv-deploy-v1` (the last registered database version). The Admin screen is now editable. Open **Contenu › Conditions générales de vente**, set version `cgv-manuelle-v2` and text `Conditions générales de vente manuelles P1.4g.`, publish, then check without restarting:

    ```bash
    curl -s http://127.0.0.1:4200/api/store/v1/bootstrap | jq -r '.terms_version'
    curl -s http://127.0.0.1:4200/api/store/v1/terms | head -c 220; echo
    psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14g_manual" -Atc "SELECT version || '|' || kind FROM contract_documents ORDER BY created_at DESC LIMIT 1;"
    ```

    ✅ Now prints `cgv-manuelle-v2`, `/terms` returns the new text followed by the Gelyan mediation block, and the newest `contract_documents` row is `cgv-manuelle-v2|terms`. Copies of the old version stay immutable; a checkout carrying the old version is refused with `terms_version_mismatch` and orders already placed keep their frozen version (covered by `cargo test -p gelyan-api --test p1_4g_legal_cms_http admin_terms_publication`).

11. **Seller information and dashboard alert in live mode (browser).** In **Configuration › Informations légales**, clear *Directeur de la publication* and save, then open the dashboard: an alert names the missing field. The public legal page must still show the previous complete record: the incomplete edition is a draft in live mode. Fill it with `Léa Martin` and save again; the alert disappears and the public record is updated. Each change is logged with the actor and field names, never the values.

12. **Real-store robots.txt and sitemap (terminal 2).**

    ```bash
    curl -s http://127.0.0.1:4200/robots.txt
    curl -s -o /dev/null -w 'sitemap.xml %{http_code}\n' http://127.0.0.1:4200/sitemap.xml
    curl -s http://127.0.0.1:4200/sitemap.xml
    ```

    ✅ `robots.txt` keeps the real-store `Disallow:` block and ends with `Sitemap: http://127.0.0.1:4200/sitemap.xml`; `sitemap.xml` is `200` and is a sitemap index. Its children are served at the root (`/sitemap-<run>-1.xml`), not under `/sitemaps/`; open one and check the published legal pages and products are present while drafts are absent. `curl -I` on a child returns `200` and `Content-Length` but no body. The worker’s `cms.sitemap_build` job splits at 45,000 URLs / 50 MiB, writes children before the index, keeps the previous children for one hour and runs at most once every 15 minutes per store; a publication inside that window schedules a delayed build (API/core tests cover failed runs, noindex, schedule lastmod, public price eligibility and path traversal).

13. **Cleanup.** Stop the API and storefront, then drop the disposable database and remove the temporary terms file.

    ```bash
    psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -v ON_ERROR_STOP=1 -c 'DROP DATABASE IF EXISTS gelyan_p14g_manual'
    rm -f /tmp/gelyan-cgv-p14g.txt
    ```

    ✅ The database is gone; no service remains on ports `4200` or `8090`. The repository's working database was never touched.

## Retest after fix

The independent review fixes were replayed on a disposable database after commit `ff8f13b`:

- **Automated gate.** `./scripts/check-all.sh` (final local run with `RUST_TEST_THREADS=8` to avoid PostgreSQL lock-table contention between concurrent sqlx suites) ends with `ALL DEFINITION-OF-DONE CHECKS PASSED`; the full Playwright suite includes the Admin page-settings/publish and seller-information UI scenarios.
- **Admin page settings and publication.** On a free page, the slug, the noindex checkbox and **Enregistrer l’adresse et l’indexation** are now present; the old URL answers 301, the page stays reachable, and publishing a loaded draft adds no duplicate draft.
- **CGV switch.** With `GELYAN_TERMS_VERSION`, the Admin terms screen is read-only and publication answers `409 terms_managed_by_deployment`. After removing the variable, the same database starts from the last registered version (`cgv-deploy-v1`), and publishing `cgv-manuelle-v2` changes `/bootstrap` and `/terms` without a restart. A live start with only the synthetic demo terms is refused with `demo_terms_not_valid_live`.
- **Live guard and seller data.** The live start accepts the completed seller record; clearing *Directeur de la publication* shows the dashboard alert and restoring it clears the alert.
- **Privacy and contact.** Contact-message deletion is journaled as `contact_message_deleted`; a simulated restore followed by journal replay deletes the messages again. The contact token/submission share the `store` selector, a 5,000-character Unicode message is accepted, and an order link is only shown for the same store and address.
- **Sitemap and robots.** In demo mode `/sitemap.xml`, a root child, `/sitemaps/<file>` and `/media/sitemaps/...` answer 404 and no new sitemap is scheduled. In live mode `/robots.txt` and `/sitemap.xml` are served; root children include the legal pages, exclude the noindex free page, and update `lastmod` after a seller change.
- **Migration and SQL invariants.** Migration 36 seeds seven pages and aliases on a populated database, fails with a diagnostic on a conflicting `legal/cgv` route, and the runtime role cannot publish a terms draft without a contract document or move a draft across the body-column families.

### Second fix pass (low-severity review findings)

- **Privacy ACL.** `gelyan_privacy` and `gelyan_app` no longer have direct `DELETE` on `contact_messages`; the privacy acceptance test asserts a direct deletion and the unjournaled housekeeping purge are denied to the privacy role, while erasure inside `privacy_execute_erasure` (scoped to the request store) and housekeeping as the application role still work.
- **Scoped sitemap dates.** Updating an unrelated `core_mail` setting no longer changes legal-page `lastmod`; a terms publication changes the terms page only; the core sitemap test covers those cases.
- **Admin save race.** The save snapshot is captured before the request and compared against the submitted values, so a subsequent publish cannot silently publish unsaved text.
- **Unicode limits.** Contact name, message and order-reference limits count Unicode scalar values in the Storefront, matching the API; the component test submits 5,000 emoji.
- **Labels.** The dashboard link, spec preview requirement, manual step title and Admin component comment now say **Configuration › Informations légales** and match the Admin theme.

### Second independent review (R2) — retest after fix

The second review's 52 findings were replayed against the same disposable databases after the fix set on this branch. The targeted commands below are the ones that were executed:

- **Automated gate.** The `RUST_TEST_THREADS=8 ./scripts/check-all.sh` run at product head `db256df` ended with `ALL DEFINITION-OF-DONE CHECKS PASSED`; no check was disabled. The later E2E-only stabilization (deterministic Admin login and hydration waits) is covered by the then-14-case P1.4g spec and by CI, with no product code change.

```bash
export DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_r2_base"

SQLX_OFFLINE=true cargo test -p gelyan-core --test p1_4g_legal_cms
# 24 passed
SQLX_OFFLINE=true cargo test -p gelyan-core --test p1_3a_transactional_emails \
  p1_4g_contact_messages_are_exported_and_erased_by_address
# 1 passed
SQLX_OFFLINE=true cargo test -p gelyan-api --test p1_4g_legal_cms_http
# 11 passed

npm run test:storefront
# 284 passed
npm run test:admin
# 336 passed
npx playwright test -c e2e/playwright.config.ts e2e/tests/25-p1-4g-legal-cms.spec.ts
# 14 passed, including the raw-SSR demo noindex, local-title-save, latest-draft,
# guarantee-fields and operator-label cases
```

- **Privacy and contact.** The erasure test keeps the same address's message in a second store, keeps a message whose reply address was not verified, asserts that the parametrised helper no longer exists and that the direct purge still raises for the privacy role; the export context states the store's retention durations. The contact tests cover the rolling limiter, the invalid-token renewal in the Storefront, the shared e-mail subset and both `instance` paths for a missing store.
- **Terms and seller.** Core/API tests cover v1 → v2 → v1 with valid orders frozen under both versions, an inactive store that cannot replace the active store's binding, deployment start-up syncing its source and binding, the mediator guard, pre-production priority, the reserved demo label and the cache generation race. The seller test runs two stale-form saves concurrently and requires the serialized audit to report the field overwritten by the second form; the live draft keeps the public record on the last complete seller.
- **CMS and Admin.** The core/API tests reject an empty free-page body, an unpublished free page without a current version and a merchant version on the guarantee page, protect historical system aliases, keep a draft rename private and prove that history carries only the current and latest-draft bodies. The Admin E2E run edited a title then saved only the page settings, published the latest draft without restoring an older one, and opened the guarantee page without editable merchant fields.
- **Sitemap and robots.** Core/API tests cover the root child index, old private `/sitemaps/` paths returning 404, HEAD from metadata with no body, public-price and scheduled-promotion eligibility, group-promotion exclusion, the one-hour child grace period, a failed index leaving the previous index and cleaning its own children, a delayed dedupe job, effective host ports, and refusal of reserved-prefix or wildcard `Allow:` rules. The API test also checks the demo `Disallow: /`, the absence of sitemap files and `noindex` in raw SSR and DOM (Playwright); `/bootstrap` and `/terms` are revalidated with `no-cache`.
- **API contract.** The OpenAPI export and both Orval SDK packages were regenerated from the final API and compiled by the gate.

### Third independent review (R3) — retest after fix

The third review's 10 findings were replayed against a disposable migrator database
(`gelyan_r3_base`; recreate it if replaying). The final `RUST_TEST_THREADS=8 ./scripts/check-all.sh`
run on this head ends with `ALL DEFINITION-OF-DONE CHECKS PASSED`; no check was disabled.

```bash
export DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_r3_base"

SQLX_OFFLINE=true cargo test -p gelyan-core --test p1_4g_legal_cms
# 28 passed
SQLX_OFFLINE=true cargo test -p gelyan-api --test p1_4g_legal_cms_http
# 12 passed
SQLX_OFFLINE=true cargo test -p gelyan-server --bin gelyan-server
# 20 passed
npm run test:storefront
# 286 passed
npm run test:admin
# 340 passed
npx playwright test -c e2e/playwright.config.ts e2e/tests/25-p1-4g-legal-cms.spec.ts
# 15 passed
RUST_TEST_THREADS=8 ./scripts/check-all.sh
# ALL DEFINITION-OF-DONE CHECKS PASSED
```

- **Terms selection and startup.** The HTTP test creates two active stores of one channel, publishes
  different CGV versions, checks `/bootstrap?store=` and `/terms?store=` for both, checks the
  implicit default, and places a valid order on the second store whose frozen version and store are
  kept. Core tests require terms on every selling store, refuse a stale mediator on the second
  store, adopt the deployment document for both stores, prove a demo start does not replace a
  merchant binding (fresh and populated), refuse the reserved label outside demo, and keep each
  store's sitemap terms date stable across another store's publication and an identical deployment
  restart. The live deployment start still syncs every store.
- **Admin editor.** The selection helper covers current publication versus older draft, a newer
  draft, the explicit post-publish choice and an unpublished page. The Playwright case reloads the
  page after publication, restores the current publication rather than the older draft, then
  creates a newer draft, saves page settings and reloads without losing that draft. A separate
  Playwright case renames a draft and checks that no public 301 is announced and the old path stays
  private.
- **Sitemap proxy.** The Node test drives a synthetic 50 MiB upstream body into a blocked consumer
  and asserts the read-ahead and output queue stay bounded; after release every byte is delivered.
  Existing API tests still cover HEAD from metadata and streamed GET.
- **Indications and deployment safety.** The Admin 301 hint/message, `terms.rs` module documentation
  and `.env.example` now describe per-store selection, the demo isolation and the reserved label.
  The disposable R3 database is removed after the run.

### Fourth independent review (R4) — retest after fix

The fourth review's 4 findings were replayed against a disposable migrator database
(`gelyan_r4_base`; recreate it if replaying). The final `RUST_TEST_THREADS=8 ./scripts/check-all.sh`
run on this head ends with `ALL DEFINITION-OF-DONE CHECKS PASSED`; no check was disabled.

```bash
export DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_r4_base"

SQLX_OFFLINE=true cargo test -p gelyan-core --test p1_4g_legal_cms
# 30 passed
SQLX_OFFLINE=true cargo test -p gelyan-api --test p1_4g_legal_cms_http
# 13 passed
npm run test:storefront
# 288 passed
npm run test:admin
# 344 passed
npx playwright test -c e2e/playwright.config.ts e2e/tests/25-p1-4g-legal-cms.spec.ts
# 15 passed
RUST_TEST_THREADS=8 ./scripts/check-all.sh
# ALL DEFINITION-OF-DONE CHECKS PASSED
```

- **Concurrent adoption (R4-001).** The HTTP test pauses the legacy adoption between its read and
  its binding insert, publishes `new-admin` from a second connection, releases the adoption and
  requires the Admin publication to stay active in `store_terms_current`, the CMS terms page,
  `/bootstrap`, `/terms`, the startup guard and a valid checkout. Core tests also adopt first and
  publish afterwards, proving the explicit publication still updates the reference.
- **Demo document (R4-002).** Adoption with both a merchant legacy document and a newer synthetic
  demo document selects the merchant one; with demo only it adopts nothing, leaves no binding and
  the guard reports `missing_terms_version`. An already-bound store and an explicit Admin
  publication are never replaced by adoption.
- **SDK compatibility (R4-003).** [SDK migration notes](../sdk-migration-notes.md) document the
  `params?, options?` shift for the generated `getStorefrontTerms` APIs. The storefront Node test
  checks no-selector and `store=beta` calls, keeps headers and the abort `signal` on the fetch
  request and only the selector in the URL; the legal-page test checks the Angular resource's
  `store` query.
- **Effective visibility (R4-004).** The Admin visibility helper treats a system page as live even
  without merchant text, a free draft as private and a free published current version as live.
  The Playwright guarantee page shows the 301 hint, the published free page announces the redirect
  and the draft rename case still announces none; the core slug test keeps the backend 301 for a
  system page.

## Retest after fix — terms cache on a busy CI runner

With `DATABASE_URL` pointing to a disposable PostgreSQL 18 database as the migrator, run

```bash
SQLX_OFFLINE=true cargo test --locked -p gelyan-core --test p1_4g_legal_cms \
  terms_cache_converges_within_its_ttl_and_invalidates_locally -- --exact
```

Expect one passing test. The long-lived cache loads v1 and keeps returning it after
v2 is published. The short-lived cache loads v2, then returns v3 after publication
and expiry. After v4 is published, the long-lived cache still returns v1 until local
invalidation makes it read v4. No publication has to finish within the short TTL.
The production cache configuration is unchanged.

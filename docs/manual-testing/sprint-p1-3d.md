# Sprint P1.3d — Consumer notices and storefront verification

1. **Start the disposable demo.** From the repository root with dependencies installed, native PostgreSQL 18 provisioned with the development migrator, app and privacy roles, Meilisearch CE and system Chrome, run the following command and keep that terminal open. It resets `gelyan_dev`. Use the default development database names and leave external withdrawal and tracker settings unset.

   ```bash
   npm run dev -- --fresh
   ```

   ✅ Open [Kopang](http://127.0.0.1:4200/) and [Admin](http://127.0.0.1:8090/admin/). Port 8080 stays available for Magento. The demo uses only synthetic data and captures mail. Use a second terminal at the repository root for the remaining commands.

2. **Check the full guarantee before purchase (browser).** In a private window, press Tab and Enter on **J’ai compris**. Open the [detergent](http://127.0.0.1:4200/p/lessive-delicate-bio-500ml). Read the withdrawal exclusion and use the keyboard to open **Garantie légale de conformité**. Follow the accessible text link, then open the artwork at full size. Repeat at 375 and 1280 px.

   ✅ A single action opens the complete French colour notice. The text link focuses the heading in place. The transcript precedes the artwork on phones, reflows and includes the remedies, proof of purchase and Your Europe link. The example commercial label makes no promise about this item. Dismissing the essential notice grants no optional consent.

3. **Check the mediator and unresolved complaints (browser and terminal).** Follow the footer links to [the terms](http://127.0.0.1:4200/legal/cgv), [seller details](http://127.0.0.1:4200/legal/mentions-legales), [personal data](http://127.0.0.1:4200/legal/donnees-personnelles), [cookies](http://127.0.0.1:4200/legal/cookies), [delivery and returns](http://127.0.0.1:4200/aide/livraison-retours) and [contact](http://127.0.0.1:4200/aide/contact). Download the contact sheet for an unresolved complaint. Compare it with the published text.

   ```bash
   curl -fsS http://127.0.0.1:8090/api/store/v1/terms | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["version"], d["text"])'
   ```

   ✅ The version is `demo-v2.0-fr`. The footer, CGV and `mediation.txt` identify the fictional Médiation Kopang, its postal address and `mediation@example.invalid`. The Ministry link provides public information. The seller is clearly marked as a demo. Check the single `contact@example.invalid` link in the publisher details. The privacy notice distinguishes the address copy used for delivery from the case file and shows the shorter privacy-mail deadlines.

4. **Place one order and inspect the frozen proof (browser and terminal).** Open the [black hoodie](http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir), add one item and proceed to checkout. Enter `lea@example.invalid`, Léa Martin, 3 rue des Lilas, 69003 Lyon, France. Choose **Colis suivi France** and **Virement bancaire**. Open the guarantee and terms before accepting. Verify the mediator, accept the CGV and activate **Commande avec obligation de paiement**. Inspect the latest order in the disposable database.

   ```bash
   psql "postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" -Atc "WITH last_sale AS (SELECT contract_snapshot FROM orders ORDER BY created_at DESC LIMIT 1) SELECT k, d.version, d.content_sha256 = ref->>'sha256' FROM last_sale CROSS JOIN LATERAL jsonb_each(contract_snapshot->'contract_documents') x(k,ref) JOIN contract_documents d ON d.id=(ref->>'id')::uuid ORDER BY k"
   ```

   ✅ Four matching digests end in `t`. The versions are `informations-contrat-l221-13-biens-v3`, `ue-2025-1960-fr-v1`, `demo-v2.0-fr` and `formulaire-retractation-r221-1-v1`. Sign into [the mail queue](http://127.0.0.1:8090/admin/mail) with `owner@gelyan.local` and `OwnerPassword!2026`. The order confirmation reads **Simulation**. Capture keeps no message body. To inspect the attachment bytes and change the publication between sale and delivery, run the isolated test.

   ```bash
   DATABASE_URL="postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" cargo test -p gelyan-core --test p1_3a_transactional_emails t2_order_confirmation_delivers_frozen_contract_documents
   ```

   ✅ The test passes. The first order still carries the original terms, accessible information and colour PDF after the new terms are published.

5. **Verify the price and the perishable exclusion (browser and terminal).** Open [Hauts et hoodies](http://127.0.0.1:4200/c/vetements/hauts-hoodies), then [Hoodie Essentiel Kopang](http://127.0.0.1:4200/p/hoodie-essentiel-kopang). Select **Noir profond** and **M** with the keyboard. In [Admin](http://127.0.0.1:8090/admin/), open **Catalogue → Produits**, find `KPG-HOODIE-CFG-NOIR-M` and check the separate perishability and withdrawal controls under **Conformité**. Enable **Bien périssable menacé d’une altération rapide** and save. Reload the product, check the selected variant, then turn the switch off and save again.

   ```bash
   DATABASE_URL="postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" cargo test -p gelyan-core --test sprint3_catalog_omnibus_categories l1_price_proof_stays_with_its_channel_and_variant
   ```

   ✅ The genuine reduction shows 69,90 € against 79,90 € and −12 %. The switch removes the announcement while leaving the price and withdrawal setting intact. Turning it off restores the badge. The SQL test isolates variants and channels, ignores an unbacked promotion, and covers the perishable exclusions.

6. **Rehearse consent and all price states (terminal, automated Chrome).** The following test rebuilds a separate `gelyan_e2e` database and uses an additional local SSR origin on port 4301 with the fixed production workers and synthetic collectors.

   ```bash
   npm run test:e2e -- 17-p1-3d
   ```

   ✅ Five tests pass. They check keyboard access, axe WCAG 2.1 AA and reflow at both widths. The loopback server receives no tracker request during SSR, hydration or refusal. Checkout, guest filing and privacy intake still succeed. Audience-only consent starts only that worker. Accepting both starts catalogue measurement too. Revocation clears the controlled cookies, local markers, caches and IndexedDB stores and stops new requests after reload. A previous 60 € promotion or missing evidence removes the badge and crossed-out price from list, detail and selected variant.

7. **File as a guest (browser).** In the footer, activate [Renoncer au contrat ici](http://127.0.0.1:4200/retractation). Enter Léa Martin, `CONTRAT-TEST` and `lea@example.invalid`. Choose **Relire ma déclaration**, then **Confirmer la rétractation**. Compare the receipt with **Ventes → Rétractations** and **Ventes → E-mails** in Admin.

   ✅ An unknown reference still produces a dated case and a simulated priority receipt. The original declaration and filing time agree. No account is needed.

8. **Prove the live guard, outage and recovery (terminal).** Keep the demo binaries built in step 1. This script uses standard Python 3, a separate random database, a temporary working directory and loopback SMTP. It deletes the database on exit.

   ```bash
   python3 scripts/check-consumer-rollout.py
   ```

   ✅ Missing permissions, worker, sender or mediator and a malformed external URL block startup. Live mode rejects a seed identity, a reserved mailbox and multiple active sellers. The old bypass logs a warning. Closed staging rejects a fabricated checkout with `409 checkout_closed`. An explicit HTTPS destination wins. Reusing the terms version with changed mediation fails. Two guest filings each survive eight SMTP 451 responses. Only the scheduled retry times are brought forward. The eight delays total 7,410 seconds per receipt. Two alerts per receipt cover the first delay and the seventh failure. After recovery, both original declarations, timestamps and Message-IDs match. Demo capture adds zero SMTP connections.

9. **Run the release gate and clean up.** Stop the demo with Ctrl+C. Leave PostgreSQL running. From the repository root, run the complete gate against the disposable database.

   ```bash
   RUST_TEST_THREADS=6 DATABASE_URL="postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" ./scripts/check-all.sh
   ```

   ✅ The final line is `ALL DEFINITION-OF-DONE CHECKS PASSED.` The shared browser IP can reach the privacy rate limit after the P1.3c cases. The next filing honours the server’s retry delay. The suite covers the Rust and PostgreSQL invariants, privacy sweep and rollback, licences, SDK generation, strict builds, Vitest, SSR, checkout, guest withdrawal, privacy, the consumer tests, loopback recovery and five Factur-X documents. Test servers stop automatically. Close the private browser window and discard the synthetic contact sheet. The next fresh start resets the demo.

## Retest after fix

### Channel availability and seller notices

1. **Start a disposable demo.** From the repository root with the three development roles provisioned, run the following command. It resets `gelyan_dev`. Keep that terminal open.

   ```bash
   npm run dev -- --fresh
   ```

   ✅ At [seller details](http://127.0.0.1:4200/legal/mentions-legales), check the single email link next to the publisher address. At [personal data](http://127.0.0.1:4200/legal/donnees-personnelles), check the address-copy retention periods of 30 and 90 days and the shorter privacy-mail periods of one and seven days.

2. **Check the test cluster and price evidence.** In another terminal at the repository root, run the following commands.

   ```bash
   psql "postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" -XAtc "SHOW max_locks_per_transaction;"
   DATABASE_URL="postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" cargo test -p gelyan-core --test sprint3_catalog_omnibus_categories l1_
   ```

   ✅ The first command reports the running lock setting. The full parallel rehearsal used 256. If PostgreSQL reports shared lock exhaustion with the default of 64, prefix the test command with `RUST_TEST_THREADS=6`. See `docs/development-setup.md` for the separate test-cluster option. All three price tests pass. Closing one of two stores retains the offer. Moving the last store closes the old channel, and opening the new one cannot turn a previously hidden price into a comparison. The tests also check channel deactivation and reopening.

3. **Check the public pages in Chrome.** Run the browser tests against the separate disposable `gelyan_e2e` database.

   ```bash
   npm run test:e2e -- 17-p1-3d
   ```

   ✅ Five tests pass, including the direct email link and retention text with axe at 375 and 1280 px. Stop the demo with Ctrl+C.

### Initial review fixes

1. **Start a fresh demo.** Use a disposable PostgreSQL 18 instance with all three development roles. From the repository root, run the following command. It resets `gelyan_dev`. Keep this terminal open.

   ```bash
   npm run dev -- --fresh
   ```

   ✅ At [seller details](http://127.0.0.1:4200/legal/mentions-legales), check the fictional company, France and the host. Open [personal data](http://127.0.0.1:4200/legal/donnees-personnelles) for recipients, case durations and the CNIL link. On the [guarantee page](http://127.0.0.1:4200/aide/garanties-legales), activate **Lire la notice en texte accessible** with Enter. Focus stays on the text heading at `#texte-garantie`. At 375 px the transcript comes first.

2. **Check publication, delivery and privacy evidence.** From a second terminal at the repository root, run the following command.

   ```bash
   RUST_TEST_THREADS=6 DATABASE_URL="postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" cargo test -p gelyan-core --test p1_3a_transactional_emails --test sprint3_catalog_omnibus_categories --test sprint5a_admin_ux_api --test sprint4b_storefront
   ```

   ✅ All four suites pass. Draft prices and publication gaps provide no proof. The cart retains a proven offer. The frozen documents, receipt age, ten transient failures and Factur-X purge cooldown are covered.

3. **Check the browser interactions.** Use the separate disposable `gelyan_e2e` with system Chrome.

   ```bash
   npm run test:e2e -- 17-p1-3d
   ```

   ✅ Five tests pass at 375 and 1280 px. They cover keyboard focus, consent disclosures and revocation, and price evidence. At equal minima only the selected qualifying variant shows a comparison. The test restores the pricing fixtures.

4. **Rehearse the deployment and outage.** Keep the binaries from step 1.

   ```bash
   python3 scripts/check-consumer-rollout.py --full-retry-window
   ```

   ✅ Invalid sellers and multiple active sellers block startup. Closed staging returns `409 checkout_closed`. Two priority receipts each survive 79 SMTP 451 responses. Accelerating the job clock checks 263,010 seconds of scheduled backoff and recovery on attempt 80. The original times, declarations and Message-IDs match after delivery. Demo makes no SMTP connection. Stop the demo with Ctrl+C.

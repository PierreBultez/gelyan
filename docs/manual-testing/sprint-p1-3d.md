# Sprint P1.3d — Consumer notices and storefront verification

1. **Start the disposable demo.** From the repository root with dependencies installed, native PostgreSQL 18 provisioned with the development migrator, app and privacy roles, Meilisearch CE and system Chrome, run the following command and keep that terminal open. It resets `gelyan_dev`. Use the default development database names and leave external withdrawal and tracker settings unset.

   ```bash
   npm run dev -- --fresh
   ```

   ✅ Open [Kopang](http://127.0.0.1:4200/) and [Admin](http://127.0.0.1:8090/admin/). Port 8080 stays available for Magento. The demo uses only synthetic data and captures mail. Use a second terminal at the repository root for the remaining commands.

2. **Check the full guarantee before purchase (browser).** In a private window, press Tab and Enter on **J’ai compris**. Open the [detergent](http://127.0.0.1:4200/p/lessive-delicate-bio-500ml). Read the withdrawal exclusion and use the keyboard to open **Garantie légale de conformité**. Follow the accessible text link, then open the artwork at full size. Repeat at 375 and 1280 px.

   ✅ A single action opens the complete French colour notice. The text reflows and includes the remedies, proof of purchase and Your Europe link. The example commercial label makes no promise about this item. Dismissing the essential notice grants no optional consent.

3. **Check the mediator and unresolved complaints (browser and terminal).** Follow the footer links to [the terms](http://127.0.0.1:4200/legal/cgv), [seller details](http://127.0.0.1:4200/legal/mentions-legales), [personal data](http://127.0.0.1:4200/legal/donnees-personnelles), [cookies](http://127.0.0.1:4200/legal/cookies), [delivery and returns](http://127.0.0.1:4200/aide/livraison-retours) and [contact](http://127.0.0.1:4200/aide/contact). Download the contact sheet for an unresolved complaint. Compare it with the published text.

   ```bash
   curl -fsS http://127.0.0.1:8090/api/store/v1/terms | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["version"], d["text"])'
   ```

   ✅ The version is `demo-v2.0-fr`. The footer, CGV and `mediation.txt` identify the fictional Médiation Kopang, its postal address and `mediation@example.invalid`. The Ministry link provides public information. Every page has content and the seller is clearly marked as a demo.

4. **Place one order and inspect the frozen proof (browser and terminal).** Open the [black hoodie](http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir), add one item and proceed to checkout. Enter `lea@example.invalid`, Léa Martin, 3 rue des Lilas, 69003 Lyon, France. Choose **Colis suivi France** and **Virement bancaire**. Open the guarantee and terms before accepting. Verify the mediator, accept the CGV and activate **Commande avec obligation de paiement**. Inspect the latest order in the disposable database.

   ```bash
   psql "postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" -Atc "WITH last_sale AS (SELECT contract_snapshot FROM orders ORDER BY created_at DESC LIMIT 1) SELECT k, d.version, d.content_sha256 = ref->>'sha256' FROM last_sale CROSS JOIN LATERAL jsonb_each(contract_snapshot->'contract_documents') x(k,ref) JOIN contract_documents d ON d.id=(ref->>'id')::uuid ORDER BY k"
   ```

   ✅ Four matching digests end in `t`. The versions are `informations-contrat-l221-13-biens-v2`, `ue-2025-1960-fr-v1`, `demo-v2.0-fr` and `formulaire-retractation-r221-1-v1`. Sign into [the mail queue](http://127.0.0.1:8090/admin/mail) with `owner@gelyan.local` and `OwnerPassword!2026`. The order confirmation reads **Simulation**. Capture keeps no message body. To inspect the attachment bytes and change the publication between sale and delivery, run the isolated test.

   ```bash
   DATABASE_URL="postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" cargo test -p gelyan-core --test p1_3a_transactional_emails t2_order_confirmation_delivers_frozen_contract_documents
   ```

   ✅ The test passes. The first order still carries the original terms, accessible information and colour PDF after the new terms are published.

5. **Verify the price and the perishable exclusion (browser and terminal).** Open [Hauts et hoodies](http://127.0.0.1:4200/c/vetements/hauts-hoodies), then [Hoodie Essentiel Kopang](http://127.0.0.1:4200/p/hoodie-essentiel-kopang). Select **Noir profond** and **M** with the keyboard. In [Admin](http://127.0.0.1:8090/admin/), open **Catalogue → Produits**, find `KPG-HOODIE-CFG-NOIR-M` and check the separate perishability and withdrawal controls under **Conformité**. Enable **Bien périssable menacé d’une altération rapide** and save. Reload the product, check the selected variant, then turn the switch off and save again.

   ```bash
   DATABASE_URL="postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" cargo test -p gelyan-core --test sprint3_catalog_omnibus_categories l1_price_proof_stays_with_its_channel_and_variant
   ```

   ✅ The genuine reduction shows 69,90 € against 79,90 € and −12 %. The switch removes the announcement while leaving the price and withdrawal setting intact. Turning it off restores the badge. The SQL test isolates variants and channels, ignores an unbacked promotion, and covers the perishable exclusions.

6. **Rehearse consent and all price states (terminal, automated Chrome).** The following test rebuilds a separate `gelyan_e2e` database and uses an additional local SSR origin on port 4301 with synthetic workers.

   ```bash
   npm run test:e2e -- 17-p1-3d
   ```

   ✅ Five tests pass. They check keyboard access, axe WCAG 2.1 AA and reflow at both widths. The loopback server receives no tracker request during SSR, hydration or refusal. Checkout, guest filing and privacy intake still succeed. Audience-only consent starts only that worker. Accepting both starts catalogue measurement too. Revocation clears the controlled cookies and markers and stops new requests after reload. A previous 60 € promotion or missing evidence removes the badge and crossed-out price from list, detail and selected variant.

7. **File as a guest (browser).** In the footer, activate [Renoncer au contrat ici](http://127.0.0.1:4200/retractation). Enter Léa Martin, `CONTRAT-TEST` and `lea@example.invalid`. Choose **Relire ma déclaration**, then **Confirmer la rétractation**. Compare the receipt with **Ventes → Rétractations** and **Ventes → E-mails** in Admin.

   ✅ An unknown reference still produces a dated case and a simulated priority receipt. The original declaration and filing time agree. No account is needed.

8. **Prove the live guard, outage and recovery (terminal).** Keep the demo binaries built in step 1. This script uses standard Python 3, a separate random database, a temporary working directory and loopback SMTP. It deletes the database on exit.

   ```bash
   python3 scripts/check-consumer-rollout.py
   ```

   ✅ Missing permissions, worker, sender or mediator and a malformed external URL block startup. Closed staging rejects a fabricated checkout. An explicit HTTPS destination wins. Reusing the terms version with changed mediation fails. Two guest filings during SMTP 451 produce two pending priority receipts and an alert. After the normal retry delay, both original declarations, timestamps and Message-IDs match. Demo capture adds zero SMTP connections.

9. **Run the release gate and clean up.** Stop the demo with Ctrl+C. Leave PostgreSQL running. From the repository root, run the complete gate against the disposable database.

   ```bash
   DATABASE_URL="postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" ./scripts/check-all.sh
   ```

   ✅ The final line is `ALL DEFINITION-OF-DONE CHECKS PASSED.` The shared browser IP can reach the privacy rate limit after the P1.3c cases. The next filing honours the server’s retry delay. The suite covers the Rust and PostgreSQL invariants, privacy sweep and rollback, licences, SDK generation, strict builds, Vitest, SSR, checkout, guest withdrawal, privacy, the consumer tests, loopback recovery and five Factur-X documents. Test servers stop automatically. Close the private browser window and discard the synthetic contact sheet. The next fresh start resets the demo.

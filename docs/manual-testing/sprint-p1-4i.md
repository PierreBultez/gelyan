# Sprint P1.4i — Announced cart reductions

This list runs locally with a disposable database (`gelyan_p14i`), native PostgreSQL 18, Meilisearch CE, the Admin on `http://127.0.0.1:8090/admin/` and the Kopang storefront on `http://127.0.0.1:4200/`. Port `8080` is not used.

You need PostgreSQL 18 with the development roles (`gelyan_migrator`, `gelyan_app`, `gelyan_privacy`), Meilisearch CE (`~/.local/bin/meilisearch` or on `PATH`), Rust/Cargo and the npm packages installed. Every command runs from the repository root and touches only the disposable database dropped at the end.

**Thirty days without waiting.** An announced reduction needs 30 complete local days of recorded prices. Step 3 moves the history clock of this disposable database forward by replacing `cart_offer_clock()` as its schema owner (`gelyan_migrator`). The application role cannot replace it, and no setting, header or API changes it, so a real shop cannot do the same. Moving the clock rewrites nothing: it only decides which instant the next writes and passes see.

1. **Start the disposable stack (terminal 1).** Keep this terminal open until the cleanup step.

   ```bash
   GELYAN_DEV_DB=gelyan_p14i GELYAN_DEV_LOG_FILE=.gelyan-dev/p14i.log RUST_LOG=info npm run dev -- --fresh
   ```

   ✅ The startup summary lists the storefront at `http://127.0.0.1:4200/` and the Admin at `http://127.0.0.1:8090/admin/`. The log contains `price history projector started`.

2. **A public −20 % code is an announced reduction, refused while the history is incomplete (browser).** Sign in at `http://127.0.0.1:8090/admin/login` with `owner@gelyan.local` / `OwnerPassword!2026`, open `http://127.0.0.1:8090/admin/marketing/sales-rules/new` and fill in: name `Noël -20 %`, customer label `Noël -20 %`, priority `100`, *Pourcentage* `20`, *Code promo unique* `NOEL20`. Click **Créer la règle**, then **Publier la réduction** in the dialog.

   ✅
   - Before saving, the callout under the action reads *Réduction annoncée : prix de référence sur 30 jours* and shows the progressive steps section.
   - The dialog is titled *Publier une réduction annoncée ?*.
   - The start date shows *Historique incomplet : 30 jours complets de prix enregistrés doivent précéder le lancement. Choisissez un début à partir du …* with a date about 31 days ahead, under the field without covering the priority field. The focus moves to that field and the page stays on `/new`.
   - Clicking **Créer la règle** again asks the server again (same refusal here, since the history is still incomplete).
   - Choose action **Montant fixe sur le panier**: the callout changes to *Calcul sur le prix courant* and the start date error disappears. Leave the page without saving.

3. **Move the history clock 32 days ahead (terminal 2).**

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -v ON_ERROR_STOP=1 -c "CREATE OR REPLACE FUNCTION cart_offer_clock() RETURNS TIMESTAMPTZ LANGUAGE sql VOLATILE SET search_path = pg_catalog, pg_temp AS \$\$ SELECT clock_timestamp() + interval '32 days' \$\$;"
   ```

   ✅ Prints `CREATE FUNCTION`.

4. **Publish the campaign and read its 30-day references (browser).** Open `http://127.0.0.1:8090/admin/marketing/sales-rules/new` again and fill in the same rule as in step 2 (`Noël -20 %`, priority `100`, *Pourcentage* `20`, code `NOEL20`). Click **Créer la règle**, then **Publier la réduction**. Open the **Prix de référence** tab and type `KPG-HOODIE-001` in the search field (a name works too: `Hoodie Essentiel Kopang — Noir` also lists the *Noir profond* variants).

   ✅
   - *Règle panier créée.* The header shows the badges *Active* and *Réduction annoncée*, and the publication box *Prix de référence en préparation*. Within a few seconds, without reloading, it becomes *Partiellement prête* with *30 produit(s) avec un prix de référence figé sur 37 concerné(s)* and the reason *Panier impossible à commander* (seed products that cannot be ordered).
   - The tab lists the hoodie (`KPG-HOODIE-001`) with the state *Prix de référence figé*, reference `89,90 €` and offered price `71,92 €` for France, Monaco and the EU, and `74,92 €` → `59,94 €` (VAT-free price) for the overseas departments and non-EU destinations. Each row names its customer group and its local dates (*22 janvier 2027 à …*, *Période observée depuis le 23 décembre 2026 à …*). No raw identifiers, codes, table names or ISO dates are visible.

5. **The cart waits for the postcode; the checkout shows the reference (browser).** Open `http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir`, click **Ajouter au panier**, open `http://127.0.0.1:4200/cart`, enter `NOEL20` in **Code promo** and click **Appliquer**. Then click **Passer la commande**, enter `recette-p14i@example.test`, first name `Camille`, last name `Recette`, address `5 rue de la Monnaie`, postcode `35000`, city `Rennes`, country France. Choose **Livraison standard** and **Virement bancaire**, tick the terms of sale and click **Commande avec obligation de paiement**.

   ✅
   - The product page shows no crossed-out price.
   - The cart still totals `89,90 €` and shows *Code NOEL20 en attente : renseignez votre pays de livraison à l’étape suivante pour vérifier son application.* (France includes overseas departments with other prices).
   - Once the postcode is filled in, the checkout recap shows *Noël -20 %* `−17,98 €`, *Prix de référence (30 jours) par article* `89,90 €` and *Montant de la ligne après cette remise* `71,92 €`.
   - The confirmation page for order `ORD-2026-000001` shows the same block under the hoodie line, then *Noël -20 % (NOEL20)* `−17,98 €` and *Total TTC* `78,82 €` (with `6,90 €` shipping).

6. **The next campaign starts from the price the first one made public (browser).** In the Admin, open the `Noël -20 %` rule, click **Désactiver la règle** and confirm **Désactiver** in the dialog at once; wait for the badge *Inactive*. Then create a new rule: name and label `Hiver -10 %`, priority `110`, *Pourcentage* `10`, code `HIVER10`, then **Créer la règle** and **Publier la réduction**. In the storefront (the previous cart became the order), add the hoodie to a new cart, apply `HIVER10` and go to the checkout with another e-mail (`recette-p14i-2@example.test`) and the same Rennes address. You do not need to place this order.

   ✅
   - The **Prix de référence** tab of `Hiver -10 %` lists the hoodie for France at reference `71,92 €` and offered price `64,73 €`: `71,92 €` is the lowest price consumers could pay in the last 30 days, even though nobody else bought at it.
   - The checkout recap shows *Hiver -10 %* `−25,17 €`, *Prix de référence (30 jours) par article* `71,92 €` and *Montant de la ligne après cette remise* `64,73 €`. The 10 % applies to `71,92 €`, never to `89,90 €`, and the line shows the full reduction from today's `89,90 €`.

7. **Orders keep their frozen reduction (browser).** In the Admin, open **Ventes › Commandes**, then `ORD-2026-000001`.

   ✅ The order line still shows *Noël -20 % · Prix de référence (30 jours) par article : 89,90 € · −17,98 € (71,92 €)*, although the rule is inactive.

8. **The evidence holds no personal data and cannot be forged (terminal 2).**

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -Atc "SELECT count(*) FROM cart_offer_launches; SELECT count(*) FROM (SELECT row_to_json(l)::text AS j FROM cart_offer_launches l UNION ALL SELECT row_to_json(i)::text FROM cart_offer_intervals i) e WHERE j ILIKE '%recette-p14i%' OR j ILIKE '%NOEL20%' OR j ILIKE '%HIVER10%';"
   ```

   ```bash
   psql "postgres://gelyan_app:gelyan_app_dev@127.0.0.1:5432/gelyan_p14i" -c "UPDATE cart_offer_launches SET reference_amount = 1;"
   ```

   ```bash
   psql "postgres://gelyan_app:gelyan_app_dev@127.0.0.1:5432/gelyan_p14i" -v ON_ERROR_STOP=1 -c "BEGIN; SELECT id FROM products WHERE sku = 'KPG-HOODIE-001' FOR UPDATE; UPDATE product_prices SET price = price WHERE product_id = (SELECT id FROM products WHERE sku = 'KPG-HOODIE-001'); COMMIT;"
   ```

   ✅
   - The first command prints a positive number of launches (one per product, customer group and destination zone, here `1440`), then `0`: no e-mail and no raw code in the evidence.
   - The second prints `ERROR:  permission denied for table cart_offer_launches`.
   - The third prints the hoodie id, then `ERROR:  cart_offer_unguarded_write: product_prices needs the channel guard first`: a write to a price input after a row lock, without the channel guard, is refused.

9. **Automated gate (terminal 2).** Stop the stack first (`Ctrl+C` in terminal 1) so the checks have the machine to themselves.

   ```bash
   ./scripts/check-all.sh
   ```

   ✅ Ends with every check passed. It runs the `announced_reductions` suite (A1–A28 on native PostgreSQL) and the P1.4i HTTP test.

10. **Clean up (terminal 2).**

    ```bash
    rm -f .gelyan-dev/p14i.log
    psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE IF EXISTS gelyan_p14i WITH (FORCE);"
    ```

    ✅ Prints `DROP DATABASE`.

## Retest after fix

**Fix:** a cart writer quotes shipping outside its transaction. If the cart changes in between (for example, a delivery method is chosen while the address is being saved), the writer now takes the quote again instead of writing the stale one. CI saw that stale write as a checkout stuck on « Choisissez un mode de livraison » with « Livraison À choisir » in the summary. Only the delivery choice at checkout is affected. Run these from the repository root.

1. **The race itself, made deterministic (terminal).**

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "CREATE DATABASE gelyan_p14i_retest;"
   ```

   ```bash
   DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test -p gelyan-core --test announced_reductions -- destination_change_keeps_a_method_chosen_meanwhile
   ```

   ✅ `test result: ok. 1 passed`. The test holds a method choice on the cart row, changes the destination meanwhile, then checks that the method is still selected, both in the response and in the database.

2. **Checkout keeps the chosen delivery (browser).** Start the disposable stack as in step 1 of the walkthrough. Open `http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir` and click **Ajouter au panier**. In the cart, click **+** once (quantity 2), then **Passer la commande**. Choose **Colis suivi France métropolitaine** *before* typing the address. Then fill in `retest-p14i@example.test`, `Camille`, `Recette`, `5 rue de la Monnaie`, `35000`, `Rennes`, choose **Virement bancaire**, tick the terms of sale and click **Commande avec obligation de paiement**.

   ✅
   - Once the postcode is entered, the summary still shows `Colis suivi France métropolitaine (≤ 2 kg) 5,90 €` and `Total TTC 185,70 €`, not « À choisir ».
   - The order is placed: the page opens `/order-confirmation?order=ORD-2026-000001` with « Merci, Camille ».

3. **Automated gate (terminal).** Stop the stack first.

   ```bash
   ./scripts/check-all.sh
   ```

   ✅ Ends with every check passed, including the Playwright spec `13-admin-p1-2-invoicing-shipments` that failed in CI.

4. **Clean up (terminal).** As in step 10 of the walkthrough, then drop the test database of step 1.

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE IF EXISTS gelyan_p14i_retest WITH (FORCE);"
   ```

   ✅ Prints `DROP DATABASE`.

## Retest after the independent review

**Fix:** the 37 findings of the independent review (P14I-001 to P14I-037), lots 1 to 9. Migration 38 itself was changed (it is not merged yet), so start from a fresh database. Impacted here: the scope confirmation before a save, the publication and references tab, the catalogue comparison in public caches, the checkout reductions (discounted units, announcement, refused revision), and the projector's load. Run everything from the repository root.

1. **Announced reductions suite on a fresh database (terminal 2).**

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "CREATE DATABASE gelyan_p14i_retest;"
   ```

   ```bash
   DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test -p gelyan-core --test announced_reductions
   ```

   ✅ `test result: ok. 80 passed; 0 failed; 5 ignored`. The new tests are in `orderable.rs` (orderable carts only), `freshness.rs` (late or blocked history, sliced passes), `cart.rs` (`a5_catalogue_*`: batched and bounded comparison reads), `concurrency.rs` (`a14_the_barrier_waits_for_its_own_requester`) and `thresholds.rs` (`a24_publication_preview_decides_the_confirmation`).

2. **Start the disposable stack and move the clock (terminals 1 and 2).** Run step 1 of the walkthrough, then step 3 (clock 32 days ahead).

   ✅ As in those steps: the log contains `price history projector started`, then `CREATE FUNCTION`.

3. **The catalogue comparison is revalidated by public caches (terminal 2).**

   ```bash
   curl -s -o /dev/null -D - http://127.0.0.1:4200/p/hoodie-essentiel-kopang | grep -i '^cache-control'
   ```

   ```bash
   curl -s -o /dev/null -D - http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir | grep -i '^cache-control'
   ```

   ```bash
   curl -s -o /dev/null -D - "http://127.0.0.1:8090/api/store/v1/resolve?path=hoodie-essentiel-kopang" | grep -i '^cache-control'
   ```

   ✅ The configurable hoodie (its *Noir / M* variant shows a prior price) answers `cache-control: public, no-cache` on both the page and the API. The plain *Noir* hoodie, with no comparison, keeps `cache-control: public, max-age=60, s-maxage=300, stale-while-revalidate=600`. Both carry an `ETag`.

4. **The server decides the scope before anything is saved (browser).** Sign in to the Admin as in step 2 of the walkthrough, open `http://127.0.0.1:8090/admin/marketing/sales-rules/new` and fill in name and label `Noël -20 %`, priority `100`, *Pourcentage* `20`, code `NOEL20`. Click **Créer la règle**. Read the dialog, click **Annuler**, then click **Créer la règle** again and **Publier la réduction**.

   ✅
   - The dialog *Publier une réduction annoncée ?* reads *Portée : 30 produits concernés, 7 produits exclus.* and lists the 7 SKUs (`KPG-HOODIE-CFG-NOIR-XL`, the four `KPG-HOODIE-CFG-SABLE-*`, `KP-PULL-EPAIS-NOIR`, `KP-PULL-MARIN-GRISGRANIT-L`), each *(indisponible à la commande pour l’instant)*.
   - After **Annuler**, the page stays on `/new` and no `Noël -20 %` rule exists yet in **Règles panier**.
   - After **Publier la réduction**, the rule page shows *Partiellement prête*, *30 produit(s) avec un prix de référence figé sur 37 concerné(s)* and *Panier impossible à commander*, without reloading. Its **Prix de référence** tab lists 25 rows on the first page with frozen references; it reads its rows again by itself whenever the publication moves on, keeping the search.

5. **Checkout: discounted units and a polite announcement (browser).** Add `http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir` to the cart, apply `NOEL20` in the cart, open **Passer la commande** and type `35000` in **Code postal**.

   ✅
   - Under the hoodie line: *Noël -20 %* `−17,98 €`, **Articles remisés** `1 sur 1`, *Prix de référence (30 jours) par article* `89,90 €`, *Montant de la ligne après cette remise* `71,92 €`.
   - The focus stays in the postcode field. A screen reader hears once *Remises appliquées : Noël -20 % −17,98 €. Nouveau total : 71,92 €.* (to check without one, run `document.querySelector('[data-testid=checkout-reduction-announcement]').textContent` in the browser console).

6. **Behaviours the seed cannot show, checked by their unit tests (terminal 2).** A virtual cart refused with `cart_changed`, a reduction that stops applying, the references tab reloading on a publication change, and the SSR cache rule.

   ```bash
   npx ng test storefront-angular --watch=false --include apps/storefront-angular/src/app/pages/checkout-announced.spec.ts --include apps/storefront-angular/src/app/ui/cart-reductions.spec.ts --include apps/storefront-angular/src/ssr-cache.spec.ts
   ```

   ```bash
   npx ng test admin --watch=false --include apps/admin/src/app/pages/marketing/sales-rules.spec.ts
   ```

   ✅ `13 passed` then `23 passed`.

7. **Projector under load (terminal 2, optional, about one minute).** Stop the stack first.

   ```bash
   DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test --release -p gelyan-core --test announced_reductions bench::bench_a26 -- --ignored --nocapture --test-threads=1
   ```

   ✅ `BENCH a26 replay … holds_over_50ms=0`, `BENCH a26 maintenance … due_orders=12 expired=12 … reserved_left=0` with an expiry delay under one second, both series with `orders=60` and `effective_edits=40`, and `test result: ok. 1 passed`.

8. **Automated gate (terminal 2).** With the migrator `DATABASE_URL` set, as in [Development setup](../development-setup.md#parallel-sqlx-tests-and-postgresql-lock-capacity). On a PostgreSQL with the default `max_locks_per_transaction = 64`, six test threads keep the parallel migrations within the shared lock table.

   ```bash
   RUST_TEST_THREADS=6 ./scripts/check-all.sh
   ```

   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (Rust 1,145 passed, 0 failed, 14 ignored benchmarks; Vitest storefront 298, Admin 465; Playwright + axe 152; Factur-X all PASS).

9. **Clean up (terminal 2).** As in step 10 of the walkthrough, then drop the test database.

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE IF EXISTS gelyan_p14i_retest WITH (FORCE);"
   ```

   ✅ Prints `DROP DATABASE`.

## Retest after the counter-review

**Fix:** the 13 findings of the counter-review (P14I-038 to P14I-045, and the rest of P14I-012, 023, 024, 025 and 026), lots 1 to 5. Migration 38 was changed again (it is not merged yet), so start from a fresh database. Impacted here: startup defaults replayed at their instant, which shelf prices count, free units and their companions, thresholds under a scheduled tax rate, the scope confirmation (wider audience, edited drafts), the references tab while a key waits, large products, and the load measurements. Run everything from the repository root.

1. **Announced reductions suite on a fresh database (terminal 2).**

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "CREATE DATABASE gelyan_p14i_retest;"
   ```

   ```bash
   DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test -p gelyan-core --test announced_reductions
   ```

   ✅ `test result: ok. 97 passed; 0 failed; 5 ignored`. The new tests: `history::a13_restart_*` (038), `orderable::a7_a_price_nobody_could_pay_is_no_reference` and `a7_another_payment_method_keeps_the_dip` (041), `orderable::a18_products_priced_later_never_hide_the_companion`, `a18_companion_first_in_key_order`, `a18_a_later_code_never_erases_a_free_unit` and `a18_free_unit_projected_on_its_day` (012, 039), `thresholds::a21_a_rate_*` (040), `thresholds::a24_publication_preview_decides_the_confirmation` (042), `freshness::a26_every_reader_waits_for_a_passed_step` (044), `freshness::a26_a_product_with_many_keys_is_published_in_bounded_batches` (023), `concurrency::a14_the_barrier_waits_for_its_own_requester` (026) and `bench::a26_the_end_delay_includes_the_wait_for_the_guard` (045).

2. **The Admin checks the draft it writes (terminal 2).** A draft edited while the server checks it, or while the dialog is open, is checked again, and the write carries the confirmed draft (043).

   ```bash
   npx ng test admin --watch=false --include apps/admin/src/app/pages/marketing/sales-rules.spec.ts
   ```

   ✅ `Tests  26 passed (26)`.

3. **Start the disposable stack and move the clock (terminals 1 and 2).** Run step 1 of the walkthrough, then step 3 (clock 32 days ahead).

   ✅ As in those steps: the log contains `price history projector started`, then `CREATE FUNCTION`.

4. **Create a rule for two customer groups (browser).** Sign in to the Admin as in step 2 of the walkthrough and open `http://127.0.0.1:8090/admin/marketing/sales-rules/new`. Fill in name and label `Noël -20 %`, priority `100`, *Pourcentage* `20`, code `NOEL20`. In **Groupes de clients éligibles**, untick *Clients professionnels* and *VIP*. Click **Créer la règle**, then **Publier la réduction**.

   ✅ The dialog reads *Portée : 30 produits concernés, 7 produits exclus.*, with no line about new groups. The rule page then shows *Partiellement prête*, *30 produit(s) avec un prix de référence figé sur 37 concerné(s)*.

5. **A wider audience asks again (browser, then terminal 2).** On the rule page, tick *VIP* in **Groupes de clients éligibles** and click **Enregistrer les modifications**. Click **Annuler** in the dialog, then run:

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -Atc "SELECT string_agg(g.code, ',' ORDER BY g.code) FROM sales_rules r JOIN sales_rule_customer_groups rg ON rg.rule_id = r.id JOIN customer_groups g ON g.id = rg.customer_group_id WHERE r.name = 'Noël -20 %'"
   ```

   Click **Enregistrer les modifications** again, then **Publier la réduction**, and run the same query.

   ✅
   - The dialog *Publier une réduction annoncée ?* reads *Nouveaux groupes de clients : VIP. La réduction leur est annoncée avec leur propre prix de référence.* (042).
   - After **Annuler** the query prints `general,guest`: nothing was written.
   - After **Publier la réduction** it prints `general,guest,vip`.

6. **Ordinary load, to compare with the versions before P1.4i (terminal 2, optional).** Stop the stack first (Ctrl+C in terminal 1).

   ```bash
   BENCH_LABEL=p1.4i DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test --release -p gelyan-core --test common_load -- --ignored --nocapture --test-threads=1
   ```

   ✅ Three lines `BENCH common_load version=p1.4i round=N … orders=60 order_attempts=60 … effective_edits=40` (here 134–170 tx/s mixed, p95 68–100 ms; the figures vary with the machine) and `test result: ok. 1 passed`. The comparison figures in the [implementation notes §6](../specs/cart-announced-reductions-implementation.md#6-measurements-a20-a26) come from the same file, its `P1.4i only` line removed, run on `master` before P1.4i (`ac50639`) and on the merge of P1.4e (`70af8de`) (025, 074).

7. **Due work beside replays (terminal 2, optional, about one minute).**

   ```bash
   DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test --release -p gelyan-core --test announced_reductions bench::bench_a26 -- --ignored --nocapture --test-threads=1
   ```

   ✅
   - `BENCH a26 maintenance without_replay …` and `… with_replay …`: `due_orders=12 expired=12`, `reserved_left=0`, every `expiry_end_delay_*` under 1 000 ms (here at most 97.4 ms).
   - `BENCH a26 exports without_replay …` and `… with_replay …`: `due_exports=12 deleted=12`, every `export_end_delay_*` under 1 000 ms (here at most 64.8 ms).
   - `BENCH a26 replays_during_due_work … holds_over_50ms=0` and `BENCH a26 replay_adds …` well under 1 000 ms.
   - Both series with `orders=60` and `effective_edits=40`; `order_attempts` may exceed 60 under the replay (a checkout quoted before its product was replayed is refused once with `cart_changed`, then succeeds).
   - `test result: ok. 1 passed`.

8. **Automated gate (terminal 2).** As in step 8 of the previous retest.

   ```bash
   RUST_TEST_THREADS=6 ./scripts/check-all.sh
   ```

   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (Rust 1,163 passed, 0 failed, 15 ignored: 6 benches and 9 tests that call the real Chronopost and Mondial Relay services; Vitest storefront 298, Admin 468; Playwright + axe 152; Factur-X all PASS).

9. **Clean up (terminal 2).** As in step 10 of the walkthrough, then drop the test database.

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE IF EXISTS gelyan_p14i_retest WITH (FORCE);"
   ```

   ✅ Prints `DROP DATABASE`.

## Retest after the second counter-review

**Fix:** the 8 new findings of the second counter-review (P14I-046 to P14I-053) and the rest of P14I-023, 025 and 026. Migration 38 was changed again (it is not merged yet), so start from a fresh database. Impacted here:
- thresholds classified for the customer groups the offer reaches;
- shelf prices a module cannot confirm;
- free lines and their companions;
- a publication that changes between the preview and the write;
- fields made invalid during a save;
- country names in the Admin;
- large market families, lock barriers and the dated measurements.

Run everything from the repository root.

1. **Announced reductions suite and HTTP contract on a fresh database (terminal 2).** Six test threads, as in the [development setup](../development-setup.md#parallel-sqlx-tests-and-postgresql-lock-capacity): with 20 threads the suite can reach the 100 connection slots of a stock PostgreSQL.

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "CREATE DATABASE gelyan_p14i_retest;"
   ```

   ```bash
   RUST_TEST_THREADS=6 DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test -p gelyan-core --test announced_reductions
   ```

   ```bash
   DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test -p gelyan-api --test p1_4i_announced_http
   ```

   ✅ `test result: ok. 112 passed; 0 failed; 5 ignored`, then `test result: ok. 1 passed`. The new tests, by finding:
   - 046: `thresholds::a21_a_class_without_group_keeps_it_conditional` (192 €, never 96 €), `a21_a_group_left_out_keeps_it_conditional`, `a21_a_group_reached_makes_it_announced`, `a21_a_group_added_apart_from_the_service_is_refused`.
   - 047: `orderable::a7_an_unconfirmed_dip_suspends_the_reference` (no 8 € reference), `a7_a_confirmed_route_proves_the_dip`, `a7_a_certain_refusal_leaves_the_dip_out`.
   - 048 and 049: `orderable::a18_the_end_of_a_companion_rule_wakes_the_free_line`, `a18_the_start_of_a_companion_rule_ends_the_free_line`, `a18_another_code_never_hides_the_companion`, `a18_an_automatic_free_companion_still_proves_nothing`.
   - 050: `thresholds::a21_a_catalogue_change_after_the_preview_needs_a_new_confirmation`, `a21_a_revision_outside_the_confirmed_scope_keeps_the_confirmation`, `a21_a_wider_scope_after_the_confirmation_is_refused`. The HTTP test also refuses a stale token with `409 sales_rule_publication_changed`.
   - 023: `freshness::a26_a_family_above_the_bound_is_published_whole` (two families of 114 keys, one transaction each).
   - 026: every barrier of `concurrency::*` now waits for the PIDs of the requester's own pool, including `a14_the_barrier_waits_for_its_own_requester` with two decoys that carry the requester's name.

2. **The Admin writes only what was confirmed and names every country (terminal 2).**

   ```bash
   npx ng test admin --watch=false --include apps/admin/src/app/pages/marketing/sales-rules.spec.ts --include apps/admin/src/app/core/admin-countries.spec.ts
   ```

   ✅ `Tests  33 passed (33)`. These cover:
   - the write carries the token of the confirmed preview (050);
   - a changed publication is previewed and confirmed again, and the editor stops after three changes (050);
   - a field made invalid during the preview or during the dialog writes nothing, and the field is signalled (051);
   - *Belgique, Allemagne, Irlande du Nord* appear in the dialog and in the references tab, never `XI` (053).

3. **Start the disposable stack and move the clock (terminals 1 and 2).** Run step 1 of the walkthrough, then step 3 (clock 32 days ahead).

   ✅ As in those steps: the log contains `price history projector started`, then `CREATE FUNCTION`.

4. **A publication that changes behind the dialog is confirmed again (browser, then terminal 2).** Sign in to the Admin as in step 2 of the walkthrough and open `http://127.0.0.1:8090/admin/marketing/sales-rules/new`. Fill in:
   - name and label: `Noël -20 %`;
   - priority: `100`;
   - *Pourcentage*: `20`;
   - code: `NOEL20`.

   Click **Créer la règle**. Leave the dialog *Publier une réduction annoncée ?* open and run:

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -c "UPDATE products SET status = 'draft' WHERE sku = 'KPG-BOOK-003'"
   ```

   Click **Publier la réduction**, then run:

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -Atc "SELECT count(*) FROM sales_rules WHERE name = 'Noël -20 %'"
   ```

   Click **Publier la réduction** in the dialog that comes back.

   ✅
   - The first dialog reads *Portée : 30 produits concernés, 7 produits exclus.*
   - `UPDATE 1`.
   - After the first click, the dialog comes back with *Portée : 29 produits concernés, 7 produits exclus.* (050). In the browser's network panel the write `POST …/marketing/sales-rules` answers `409 Conflict`, followed by a new `POST …/publication-preview`.
   - The query prints `0`: nothing was written.
   - After the second click, the rule page shows *Active*, *Réduction annoncée*, *Partiellement prête* and *29 produit(s) avec un prix de référence figé*.

5. **Dated measurements (terminal 2, optional, about two minutes after the release build).** Stop the stack first (Ctrl+C in terminal 1).

   ```bash
   RUST_TEST_THREADS=1 DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test --release -p gelyan-core --test announced_reductions bench::bench_a26 -- --ignored --nocapture --test-threads=1
   ```

   ✅
   - The two throughput series are named after what they call: `BENCH a26 services_catch_up_control …` and `BENCH a26 services_catch_up_during_replay …` (052). Each has `orders=60` and `effective_edits=40`; here 91–96 tx/s.
   - `holds_over_50ms=0`.
   - `due_orders=12 expired=12`, `due_exports=12 deleted=12`, every end delay under 1 000 ms.
   - `test result: ok. 1 passed`.

   The dated series of the [implementation notes §6](../specs/cart-announced-reductions-implementation.md#6-measurements-a20-a26) give the commit, date, data, level, orders and edits of each figure (025, 052).

6. **Automated gate (terminal 2).**

   ```bash
   RUST_TEST_THREADS=6 ./scripts/check-all.sh
   ```

   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (Rust 1,179 passed, 0 failed, 15 ignored: 6 benches and 9 tests that call the real Chronopost and Mondial Relay services; Vitest storefront 298, Admin 475; Playwright + axe 152; Factur-X all PASS). A database that applied an earlier version of migration 38 stops it at step 6 with `migration 20260101000038 was previously applied but has been modified`: recreate that database first.

7. **Clean up (terminal 2).** As in step 10 of the walkthrough, then drop the test database.

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE IF EXISTS gelyan_p14i_retest WITH (FORCE);"
   ```

   ✅ Prints `DROP DATABASE`.

## Retest after the third counter-review

**Fix:** the 12 findings of the third counter-review (P14I-054 to P14I-065). Migration 38 was changed again (it is not merged yet), so start from a fresh database. Impacted here:
- thresholds that only products the offer can reduce may reach;
- startup defaults, recorded before anything is published;
- free lines and what their companion really costs;
- the date of the next check, around clock changes included;
- publications interrupted between two transactions;
- the publication dialog: verified references and named products;
- the operations query on the lag of the price history.

Run everything from the repository root.

1. **Announced reductions suite and HTTP contract on a fresh database (terminal 2).** Six test threads, as in the [development setup](../development-setup.md#parallel-sqlx-tests-and-postgresql-lock-capacity).

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "CREATE DATABASE gelyan_p14i_retest;"
   ```

   ```bash
   RUST_TEST_THREADS=6 DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test -p gelyan-core --test announced_reductions
   ```

   ```bash
   DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test -p gelyan-api --test p1_4i_announced_http
   ```

   ```bash
   cargo test -p gelyan-core --lib offers::
   ```

   ✅ `test result: ok. 147 passed; 0 failed; 6 ignored`, then `test result: ok. 1 passed`, then `test result: ok. 9 passed`. The new tests, by finding:
   - 054: `thresholds::a21_a_product_the_code_excludes_on_sale_keeps_it_conditional`, `a21_an_archived_product_keeps_it_conditional`.
   - 055: `history::a13_defaults_refused_once_are_recorded_before_projecting`, `a13_defaults_switched_on_after_a_refusal_count`, `a13_nothing_is_published_before_the_defaults_are_recorded`, `a13_a_quiet_refusal_keeps_the_coverage`, `a13_an_uncertain_period_keeps_a_block`.
   - 056, 057, 058 and 065: `orderable::a18_*`.
   - 059: `orderable::a7_the_end_of_an_unconfirmed_dip_wakes_the_code`, `a7_the_end_of_an_unconfirmed_dip_projected_late` (relaunched on day 69 without any write).
   - 060: `freshness::a26_an_interrupted_product_of_118_keys_is_completed`, `a26_an_interrupted_product_of_two_large_families_is_completed`, `a26_a_sliced_pass_completes_a_half_published_product`.
   - 061: unit test `a_window_clears_at_the_first_real_instant` (28 March and 31 October 2027 in Paris).
   - 062: `orderable::a21_the_preview_tells_an_uncertain_minimum`, `a21_an_uncertain_minimum_can_be_published_knowingly`, `a21_the_preview_tells_a_partly_verified_product`.
   - 063: `orderable::a21_a_renamed_excluded_product_needs_a_new_confirmation`; the HTTP test also refuses the token after a rename.
   - 064: `sql::a27_the_documented_lag_query_works` reads the query from the operations guide.

2. **Start the disposable stack and move the clock (terminals 1 and 2).** Run step 1 of the walkthrough, then step 3 (clock 32 days ahead).

   ✅ As in those steps: the log contains `price history projector started`, then `CREATE FUNCTION`.

3. **Give one product a free day (terminal 2).** A free unit cannot be reduced again for 30 days. Wait about ten seconds between the two commands.

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -c "UPDATE product_prices SET price = 0 WHERE product_id = (SELECT id FROM products WHERE sku = 'KPG-BOOK-003')"
   ```

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -c "UPDATE product_prices SET price = 18 WHERE product_id = (SELECT id FROM products WHERE sku = 'KPG-BOOK-003')"
   ```

   ✅ `UPDATE 1` twice.

4. **The dialog tells which references are verified, and names the products left out (browser, then terminal 2).** Sign in to the Admin as in step 2 of the walkthrough and open `http://127.0.0.1:8090/admin/marketing/sales-rules/new`. Fill in name and label `Noël -20 %`, priority `100`, *Pourcentage* `20`, code `NOEL20`, then click **Créer la règle**. Leave the dialog open and run:

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -c "UPDATE products SET sku = 'KP-PULL-EPAIS-NOIR-BIS' WHERE sku = 'KP-PULL-EPAIS-NOIR'"
   ```

   Click **Publier la réduction**, read the dialog that comes back, then click **Publier la réduction** again.

   ✅
   - The first dialog reads *Portée : 30 produits concernés, 7 produits exclus.*, then *Prix de référence vérifié pour 29 produits sur 30. Sans prix de référence vérifié, un produit reste vendu à son prix courant : KPG-BOOK-003 (vérifiable à partir du 22 février 2027 à …)* (062). The date is 30 days after the second command of step 3, on the history clock.
   - `UPDATE 1`.
   - After the first click, the dialog comes back and names `KP-PULL-EPAIS-NOIR-BIS` among the products left out (063). In the browser's network panel the write `POST …/marketing/sales-rules` answers `409 Conflict`, followed by a new `POST …/publication-preview`.
   - After the second click, the rule page shows *Active*, *Réduction annoncée*, *Partiellement prête*, *29 produit(s) avec un prix de référence figé sur 37 concerné(s)* and *Prochaine vérification :* with the date of the dialog.

5. **The lag query of the operations guide (terminal 2).** Copy the query of [*If something looks wrong*, item 3](../consumer-operations.md#4-if-something-looks-wrong), or extract and run it:

   ```bash
   sed -n '/-- price-history-lag/,/^ *SQL$/p' docs/consumer-operations.md | sed '$d' | PGOPTIONS='-c default_transaction_read_only=on' psql "postgres://gelyan_app:gelyan_app_dev@127.0.0.1:5432/gelyan_p14i"
   ```

   ✅ One row: channel `default`, health `ready`, `0` in the four counters and `needs_attention` `f` (064). The log may hold one *price history late or broken* message: moving the clock 32 days ahead makes every scheduled date fall due at once, and the next pass clears it.

6. **Automated gate (terminal 2).** Stop the stack first (`Ctrl+C` in terminal 1).

   ```bash
   RUST_TEST_THREADS=6 ./scripts/check-all.sh
   ```

   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (Rust 1,215 passed, 0 failed, 16 ignored: 7 benches and 9 tests that call the real Chronopost and Mondial Relay services; Vitest storefront 298, Admin 476; Playwright + axe 152; Factur-X all PASS). A database that applied an earlier version of migration 38 stops it at step 6 with `migration 20260101000038 was previously applied but has been modified`: recreate that database first.

7. **Clean up (terminal 2).** As in step 10 of the walkthrough, then drop the test database.

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE IF EXISTS gelyan_p14i_retest WITH (FORCE);"
   ```

   ✅ Prints `DROP DATABASE`.

## Retest after the fourth counter-review

**Fix:** the 10 findings of the fourth counter-review (P14I-066 to P14I-075). Migration 38 was changed again (it is not merged yet), so start from a fresh database. Impacted here:
- thresholds judged at the price of each destination, from the moment the offer can be used;
- catalogue promotions recorded on another tax basis than the price;
- the companions tried for a free line;
- the 30 local days of the preview, and the startup defaults;
- the restore of a backup;
- the measurements and the versions they are compared with.

Run everything from the repository root.

1. **Start the disposable stack (terminal 1).** Keep this terminal open until step 7.

   ```bash
   GELYAN_DEV_DB=gelyan_p14i GELYAN_DEV_LOG_FILE=.gelyan-dev/p14i.log RUST_LOG=info npm run dev -- --fresh
   ```

   ✅ The log contains `price history projector started`.

2. **Give Belgium its own price (terminal 2).** Belgian VAT at 21 %, the OSS option, and the same price before tax everywhere in the EU. Run this before step 3, so that the 30 days recorded hold the Belgian price.

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -v ON_ERROR_STOP=1 -c "INSERT INTO tax_rules (product_tax_class_id, customer_tax_class_id, country_code, rate, name, valid_period) SELECT p.id, c.id, 'BE', 21, 'TVA Belgique 21 % (recette)', tstzrange('2020-01-01', NULL) FROM tax_classes p, tax_classes c WHERE p.code = 'product_standard' AND c.code = 'customer_retail'" -c "INSERT INTO config_values (scope_type, module_id, path, value_json) VALUES ('global', 'core', 'tax.oss_opted_in', 'true'), ('global', 'core', 'tax.eu_cross_border_pricing_policy', '\"fixed_net\"')"
   ```

   ✅ `INSERT 0 1`, then `INSERT 0 2`.

3. **Move the history clock 32 days ahead (terminal 2).** Wait about ten seconds after step 2.

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -v ON_ERROR_STOP=1 -c "CREATE OR REPLACE FUNCTION cart_offer_clock() RETURNS TIMESTAMPTZ LANGUAGE sql VOLATILE SET search_path = pg_catalog, pg_temp AS \$\$ SELECT clock_timestamp() + interval '32 days' \$\$;"
   ```

   ✅ Prints `CREATE FUNCTION`.

4. **A minimum reached only in Belgium makes the code announced (browser, 066).** Sign in at `http://127.0.0.1:8090/admin/login` with `owner@gelyan.local` / `OwnerPassword!2026` and open `http://127.0.0.1:8090/admin/marketing/sales-rules/new`. Fill in name and label `Belgique -20 %`, priority `100`, *Sous-total minimum éligible* `90`, *Pays de destination* `BE`, *SKU inclus* `KPG-HOODIE-001`, *Pourcentage* `20`, code `BELGE20`. Click **Créer la règle**, then **Publier la réduction**, and open the **Prix de référence** tab.

   ✅
   - The hoodie costs `89,90 €` in France, under the minimum, and `90,65 €` in Belgium, above it. The dialog *Publier une réduction annoncée ?* comes up with *Portée : 1 produit concerné.* and *Prix de référence vérifié pour tous les produits concernés.* Before the fix the rule was saved at once, without a reference.
   - The rule page shows *Active* and *Réduction annoncée*, then *1 produit(s) avec un prix de référence figé sur 1 concerné(s)*.
   - The tab lists the hoodie for Belgium at reference `90,65 €` and offered price `72,52 €`.

5. **Cart, checkout and order agree with the Admin (browser).** Open `http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir`, click **Ajouter au panier**, open `http://127.0.0.1:4200/cart`, enter `BELGE20` and click **Appliquer**. Click **Passer la commande** and fill in `recette-p14i@example.test`, `Camille`, `Recette`, `5 rue Neuve`, postcode `1000`, city `Bruxelles`, country **Belgique**. Choose **Livraison Union européenne (≤ 2 kg)** and **Virement bancaire**, tick the terms of sale and click **Commande avec obligation de paiement**. Then open the order in the Admin, **Ventes › Commandes**.

   ✅
   - The cart, still priced for France, says *Code BELGE20 non applicable : il manque 0,10 € d’articles éligibles.*
   - Once Belgium is chosen, the recap shows *Belgique -20 %* `−18,13 €`, *Prix de référence (30 jours) par article* `90,65 €` and *Montant de la ligne après cette remise* `72,52 €`.
   - Order `ORD-2026-000001` totals `85,53 €` with `13,01 €` shipping, VAT 21 % `14,84 €`.
   - The Admin shows *Belgique -20 % · Prix de référence (30 jours) par article : 90,65 € · −18,13 € (72,52 €)*.

6. **A real backup can be restored (terminal 2, 075).**

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "CREATE DATABASE gelyan_p14i_restore;"
   ```

   ```bash
   pg_dump -Fc "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" | pg_restore --exit-on-error -d "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_restore"
   ```

   ```bash
   for db in gelyan_p14i gelyan_p14i_restore; do psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/$db" -Atc "SELECT current_database(), (SELECT count(*) FROM cart_offer_intervals), (SELECT count(*) FROM cart_offer_launches)"; done
   ```

   ✅ `CREATE DATABASE`; the restore prints nothing (before the fix it stopped on `operator does not exist: public.ltree = public.ltree`); the last command prints the same two counts for both databases (here `12615|3`).

7. **Announced reductions suite and HTTP contract on a fresh database (terminal 2).** Stop the stack first (`Ctrl+C` in terminal 1). The suite needs `pg_dump` and `pg_restore` 18.

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "CREATE DATABASE gelyan_p14i_retest;"
   ```

   ```bash
   RUST_TEST_THREADS=6 DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test -p gelyan-core --test announced_reductions
   ```

   ```bash
   DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test -p gelyan-api --test p1_4i_announced_http
   ```

   ```bash
   DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test -p gelyan-core --lib sql_unit_amount
   ```

   ✅ `test result: ok. 179 passed; 0 failed; 6 ignored`, then `ok. 1 passed` twice. The new tests, by finding:
   - 066: `thresholds::a21_a_price_abroad_reaching_the_threshold_makes_it_announced`, `a21_the_exact_price_abroad_makes_it_announced`, `a21_only_reachable_destinations_count`, `a21_an_uncertain_rate_never_proves_a_condition`, `a21_a_rate_for_some_postcodes_counts`, `a21_a_new_tax_policy_reaching_the_threshold_suspends_the_offer`; `tax::sql_unit_amount_matches_the_cart` (4,008 prices, database and cart).
   - 067: `thresholds::a21_a_start_in_the_past_never_reaches_back`, `a21_a_start_at_the_creation_gives_the_same_price`, `a21_a_sale_ending_during_the_code_makes_it_announced`, `a21_a_draft_is_judged_from_its_activation`, `a21_a_running_campaign_keeps_its_class_when_renamed`.
   - 068: `orderable::a23_a_promotion_*`.
   - 069: `orderable::a10_*`.
   - 070: `orderable::a23_the_preview_*` (sessions in UTC and in Paris).
   - 071: `orderable::a18_a_line_too_small_to_ship_alone_is_free_in_a_pair` and its controls.
   - 072: `history::a13_a_prepared_output_waits_for_the_defaults`.
   - 073: `bench::a26_the_publication_hold_leaves_out_its_own_wait`.
   - 075: `sql::a25_every_trigger_can_be_restored`, `a25_a_restored_backup_keeps_the_history_going`, `a25_moving_a_category_is_captured`.

8. **Service time and guard hold of a publication (terminal 2, optional, about one minute).**

   ```bash
   DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test --release -p gelyan-core --test announced_reductions bench_publication -- --ignored --nocapture --test-threads=1
   ```

   ✅ Five `BENCH PUBLICATION 1000 products` lines. The *service* and the *guard hold* are apart (073): here the hold is 7–9 ms at the median without a token and 106–152 ms with one. The figures vary with the machine; the dated series and the versions compared, `70af8de` (P1.4e) and `ac50639` (master before P1.4i), are in the [implementation notes §6](../specs/cart-announced-reductions-implementation.md#6-measurements-a20-a26) (074).

9. **Automated gate (terminal 2).**

   ```bash
   RUST_TEST_THREADS=6 ./scripts/check-all.sh
   ```

   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (Rust 1,248 passed, 0 failed, 16 ignored: 7 benches and 9 tests that call the real Chronopost and Mondial Relay services; Vitest storefront 298, Admin 476; Playwright + axe 152; Factur-X all PASS). A database that applied an earlier version of migration 38 stops it at step 6 with `migration 20260101000038 was previously applied but has been modified`: recreate that database first.

10. **Clean up (terminal 2).** As in step 10 of the walkthrough, then drop the two other databases.

    ```bash
    psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE IF EXISTS gelyan_p14i_retest WITH (FORCE);" -c "DROP DATABASE IF EXISTS gelyan_p14i_restore WITH (FORCE);"
    ```

    ✅ Prints `DROP DATABASE` twice.

## Retest after the fifth counter-review

**Fix:** the 12 findings of the fifth counter-review (P14I-076 to P14I-087). The cart, the class of an offer and the price history now share one tax resolution. Migration 38 was changed again (it is not merged yet), so start from a fresh database. Impacted here:
- a price that depends on the postcode, the store or the tax rates of a country;
- a campaign that ended and starts again;
- the companions tried for a free line, when several stores exist;
- the preview, the startup defaults and the preparation of a publication;
- the count of ignored tests in the earlier sections (085).

Run everything from the repository root.

1. **Start the disposable stack (terminal 1).** Keep this terminal open until step 8.

   ```bash
   GELYAN_DEV_DB=gelyan_p14i GELYAN_DEV_LOG_FILE=.gelyan-dev/p14i.log RUST_LOG=info npm run dev -- --fresh
   ```

   ✅ The log contains `price history projector started`.

2. **Give the postcodes 75xxx a price of their own (terminal 2).** The price before tax is kept, with a test rate of 8 % in that zone.

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -v ON_ERROR_STOP=1 -c "INSERT INTO config_values (scope_type, module_id, path, value_json) VALUES ('global', 'core', 'tax.oss_opted_in', 'true'), ('global', 'core', 'tax.eu_cross_border_pricing_policy', '\"fixed_net\"')" -c "INSERT INTO tax_rules (product_tax_class_id, customer_tax_class_id, country_code, postcode_pattern, rate, name, priority, valid_period) SELECT p.id, c.id, 'FR', '75*', 8, 'Zone de recette', 2, tstzrange('2020-01-01', NULL) FROM tax_classes p, tax_classes c WHERE p.code = 'product_standard' AND c.code = 'customer_retail'"
   ```

   ✅ `INSERT 0 2`, then `INSERT 0 1`. Wait about ten seconds.

3. **Twelve days later, remove that rate (terminal 2).**

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -v ON_ERROR_STOP=1 -c "CREATE OR REPLACE FUNCTION cart_offer_clock() RETURNS TIMESTAMPTZ LANGUAGE sql VOLATILE SET search_path = pg_catalog, pg_temp AS \$\$ SELECT clock_timestamp() + interval '12 days' \$\$;" -c "DELETE FROM tax_rules WHERE name = 'Zone de recette'"
   ```

   ✅ `CREATE FUNCTION`, then `DELETE 1`. Wait about ten seconds.

4. **Move to day 32 (terminal 2).**

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -v ON_ERROR_STOP=1 -c "CREATE OR REPLACE FUNCTION cart_offer_clock() RETURNS TIMESTAMPTZ LANGUAGE sql VOLATILE SET search_path = pg_catalog, pg_temp AS \$\$ SELECT clock_timestamp() + interval '32 days' \$\$;"
   ```

   ✅ `CREATE FUNCTION`.

5. **The price of the zone is the reference (browser, 078 and 083).** Sign in at `http://127.0.0.1:8090/admin/login` with `owner@gelyan.local` / `OwnerPassword!2026` and open `http://127.0.0.1:8090/admin/marketing/sales-rules/new`. Fill in name and label `Hiver -20 %`, *Fin de validité* 38 days from today at 00:00, priority `100`, *Pays de destination* `FR`, *SKU inclus* `KPG-HOODIE-001`, *Pourcentage* `20`, code `HIVER20`. Click **Créer la règle**, then **Publier la réduction**. The end must fall between day 32 and day 45 of the moved clock.

   ✅
   - The dialog says *Portée : 1 produit concerné.* and *Prix de référence vérifié pour tous les produits concernés.*
   - The rule page shows *1 produit(s) avec un prix de référence figé sur 1 concerné(s)*.
   - With *Pays de destination* left empty, the dialog says instead *vérifié pour 0 produit sur 1 […] pour une partie des clients*: the OSS option is on and the other EU countries have no rate, so nobody can order there.

6. **Checkout and order agree (browser).** Open `http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir`, click **Ajouter au panier**, open `http://127.0.0.1:4200/cart`, enter `HIVER20` and click **Appliquer**. Click **Passer la commande** and fill in `recette-p14i@example.test`, `Camille`, `Recette`, `1 rue de Test`, `75001`, `Paris`, France. Choose **Livraison standard** and **Virement bancaire**, tick the terms of sale and click **Commande avec obligation de paiement**.

   ✅
   - The cart says that code `HIVER20` waits for the delivery country.
   - The recap shows *Hiver -20 %* `−25,17 €`, *Prix de référence (30 jours) par article* `80,91 €` (the price of the zone, not `89,90 €`) and *Montant de la ligne après cette remise* `64,73 €`.
   - Order `ORD-2026-000001` totals `71,63 €` with `6,90 €` shipping, VAT 20 % `11,94 €`.

7. **A campaign that ended needs a confirmation to start again (082).** Move to day 45 (terminal 2):

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -v ON_ERROR_STOP=1 -c "CREATE OR REPLACE FUNCTION cart_offer_clock() RETURNS TIMESTAMPTZ LANGUAGE sql VOLATILE SET search_path = pg_catalog, pg_temp AS \$\$ SELECT clock_timestamp() + interval '45 days' \$\$;"
   ```

   Wait about ten seconds and reload the rule page: it shows *Expirée* and *Terminée*. Set *Fin de validité* to 68 days from today and click **Enregistrer les modifications**, then **Publier la réduction**. Then read the references (terminal 2):

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -Atc "SELECT DISTINCT l.ordinal, l.reference_amount FROM cart_offer_launches l JOIN cart_offer_market_members m USING (market_id, customer_group_id) WHERE m.destination = 'FR' ORDER BY 1"
   ```

   ✅ The dialog *Publier une réduction annoncée ?* comes up again; before the fix the rule was saved at once. The command prints `1|80.9100` and `2|64.7300`: the second launch starts from the price of the first campaign, and the hoodie is offered at `51,78 €`.

8. **Announced reductions suite, HTTP contract and SQL comparisons on a fresh database (terminal 2).** Stop the stack first (`Ctrl+C` in terminal 1).

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "CREATE DATABASE gelyan_p14i_retest;"
   ```

   ```bash
   RUST_TEST_THREADS=6 DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test -p gelyan-core --test announced_reductions
   ```

   ```bash
   DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test -p gelyan-api --test p1_4i_announced_http
   ```

   ```bash
   DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test -p gelyan-core --lib sql_
   ```

   ✅ `210 passed; 0 failed; 6 ignored`, then `1 passed`, then `3 passed`. The new tests, by finding:
   - 076, 078 to 081, 083: `fiscal::*`, with a comparison of the cart, the history and the class on 40 random settings; `tax::sql_effective_rates_match_the_cart`.
   - 077: `thresholds::a21_an_expired_campaign_is_judged_again`, `a21_a_campaign_created_again_gives_the_same_price`, `a21_a_campaign_is_continuous_until_its_end`.
   - 082: `history::a28_a_relaunch_after_the_end_needs_a_confirmation`.
   - 084: `orderable::a18_a_pair_*`.
   - 086, 087: `history::a13_an_explicit_recovery_*`, `a13_an_implicit_recovery_*`, `a14_a_preparation_*`.

9. **Automated gate (terminal 2).**

   ```bash
   RUST_TEST_THREADS=6 DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest ./scripts/check-all.sh
   ```

   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (Rust 1,280 passed, 0 failed, 16 ignored: 7 benches and 9 tests that call the real Chronopost and Mondial Relay services; Vitest storefront 298, Admin 476; Playwright + axe 152; Factur-X all PASS). Two tests can fail by chance and stopped two earlier runs: the Chronopost log leak check of `crates/gelyan-api/tests/p1_4c_chronopost_http.rs` (six random digits equal to the test password, fixed by [PR 78](https://github.com/PierreBultez/gelyan/pull/78)), and `21-p1-4c-chronopost.spec.ts` (a search clicked while the change of carrier is still being saved goes to the previous carrier, an older defect of the pick-up choice). Run the gate again if one of them stops it. A database that applied an earlier version of migration 38 stops it with `migration 20260101000038 was previously applied but has been modified`: recreate that database first.

10. **Clean up (terminal 2).** As in step 10 of the walkthrough, then drop the test database.

    ```bash
    psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE IF EXISTS gelyan_p14i_retest WITH (FORCE);"
    ```

    ✅ Prints `DROP DATABASE`.

## Retest after the sixth counter-review

**Fix:** the 4 findings of the sixth counter-review (P14I-088 to P14I-091). One function now says whether a campaign is in force; the class of an offer, the preview and the confirmation all ask it. A threshold is judged store by store. Migration 38 was changed again (it is not merged yet), so start from a fresh database. Impacted here:
- a code whose last use is paid, then given a higher limit or a new batch (088, 090);
- a scheduled campaign brought forward to now (091);
- a channel with several stores (089, by the tests of step 9).

Run everything from the repository root.

1. **Start the disposable stack (terminal 1).** Keep this terminal open until step 9.

   ```bash
   GELYAN_DEV_DB=gelyan_p14i GELYAN_DEV_LOG_FILE=.gelyan-dev/p14i.log RUST_LOG=info npm run dev -- --fresh
   ```

   ✅ The log contains `price history projector started`.

2. **Move to day 32 (terminal 2).**

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -v ON_ERROR_STOP=1 -c "CREATE OR REPLACE FUNCTION cart_offer_clock() RETURNS TIMESTAMPTZ LANGUAGE sql VOLATILE SET search_path = pg_catalog, pg_temp AS \$\$ SELECT clock_timestamp() + interval '32 days' \$\$;"
   ```

   ✅ `CREATE FUNCTION`.

3. **A code that can be used once (browser).** Sign in at `http://127.0.0.1:8090/admin/login` with `owner@gelyan.local` / `OwnerPassword!2026` and open `http://127.0.0.1:8090/admin/marketing/sales-rules/new`. Fill in name and label `Hiver -20 %`, priority `100`, *Pays de destination* `FR`, *SKU inclus* `KPG-HOODIE-001`, *Pourcentage* `20`, code `HIVER20`, and `1` in *Nombre total d’utilisations du code*. Click **Créer la règle**, then **Publier la réduction**.

   ✅ The rule page shows *1 produit(s) avec un prix de référence figé sur 1 concerné(s)*.

4. **Use it and pay (browser).** Open `http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir`, click **Ajouter au panier**, open `http://127.0.0.1:4200/cart`, enter `HIVER20` and click **Appliquer**. Click **Passer la commande** and fill in `recette-p14i@example.test`, `Camille`, `Recette`, `1 rue de Test`, `75001`, `Paris`, France. Choose **Livraison standard** and **Virement bancaire**, tick the terms of sale and click **Commande avec obligation de paiement**. In the Admin, open the order and confirm the bank transfer for its full amount.

   ✅ Order `ORD-2026-000001` totals `78,82 €`: `71,92 €` and `6,90 €` shipping. Once it is paid, the rule page reads *Épuisée* and *Codes ou stock épuisés*.

5. **Four days later, a name asks nothing and a higher limit asks for a confirmation (090).** Terminal 2:

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -v ON_ERROR_STOP=1 -c "CREATE OR REPLACE FUNCTION cart_offer_clock() RETURNS TIMESTAMPTZ LANGUAGE sql VOLATILE SET search_path = pg_catalog, pg_temp AS \$\$ SELECT clock_timestamp() + interval '36 days' \$\$;"
   ```

   Wait about ten seconds and reload the rule page. Change the name to `Hiver` and click **Enregistrer les modifications**. Then set *Nombre total d’utilisations du code* to `100` and save again.

   ✅ The first save asks nothing. The second one opens *Publier une réduction annoncée ?*; before the fix it was saved at once. Click **Publier la réduction**.

6. **Read both launches (terminal 2).**

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -Atc "SELECT DISTINCT l.ordinal, l.reference_amount FROM cart_offer_launches l JOIN sales_rules r ON r.id = l.rule_id JOIN cart_offer_market_members m USING (market_id, customer_group_id) WHERE m.destination = 'FR' AND r.name = 'Hiver' ORDER BY 1"
   ```

   ✅ `1|89.9000`, then `2|71.9200`: the second launch starts from the price of the first campaign.

7. **A scheduled campaign brought forward asks again (091, browser).** Create a rule: name and label `Printemps`, *Début de validité* 50 days from today at 00:00, priority `110`, *SKU inclus* `KP-PULL-LEGER-SABLE`, *Pourcentage* `10`, code `PRINTEMPS10`. Publish it. Then set *Début de validité* to today at 00:00 and click **Enregistrer les modifications**.

   ✅ The first dialog says *Les prix de référence seront vérifiés au lancement de l’offre.* The second one comes up at the change of date and says *Prix de référence vérifié pour tous les produits concernés.* Click **Annuler**: nothing is saved.

8. **The first codes start a campaign, the next ones do not (088, 090, browser).** Create a rule: name and label `Lot`, priority `120`, *Pourcentage* `10`, *Codes générés*. Publish it, open the **Codes** tab, enter `2` as the quantity and click **Générer le lot**, then **Générer et lancer**. When the batch shows *Terminé*, click **Générer le lot** again.

   ✅ The first batch opens *Lancer la réduction annoncée ?* with *Ces codes lancent la campagne.* The second one starts at once.

9. **Announced reductions suite and HTTP contract on a fresh database (terminal 2).** Stop the stack first (`Ctrl+C` in terminal 1).

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "CREATE DATABASE gelyan_p14i_retest;"
   ```

   ```bash
   RUST_TEST_THREADS=6 DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test -p gelyan-core --test announced_reductions
   ```

   ```bash
   DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test -p gelyan-api --test p1_4i_announced_http
   ```

   ✅ ``221 passed; 0 failed; 6 ignored``, then `1 passed`. The new tests are `relaunch::*`:
   - 088: `a21_a_used_up_campaign_is_judged_again`, `a21_a_new_batch_is_judged_like_a_new_campaign` (165 €, never 85 €), `a16_a_campaign_with_a_use_left_or_reserved_goes_on`.
   - 089: `a21_a_store_that_does_not_sell_the_product_never_counts` (160 €, never 80 €), `a21_a_product_of_*_agrees_with_its_carts` (random settings of two stores).
   - 090: `a28_a_higher_limit_after_the_last_use_needs_a_confirmation`, `a28_a_batch_after_the_last_use_needs_a_confirmation`.
   - 091: `a28_a_start_brought_forward_needs_a_confirmation`, `a28_a_campaign_put_off_then_taken_up_is_confirmed_twice`.

10. **Automated gate (terminal 2).**

    ```bash
    RUST_TEST_THREADS=6 DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest ./scripts/check-all.sh
    ```

    ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (Rust 1,288 passed, 0 failed, 16 ignored (7 benches, 9 live carrier tests); Vitest storefront 298, Admin 479; Playwright + axe 153; Factur-X all PASS). Two tests can still fail by chance until their fixes are merged: the Chronopost log leak check ([PR 78](https://github.com/PierreBultez/gelyan/pull/78)) and the change of carrier in `21-p1-4c-chronopost.spec.ts` ([PR 79](https://github.com/PierreBultez/gelyan/pull/79)).

11. **Clean up (terminal 2).**

    ```bash
    rm -f .gelyan-dev/p14i.log
    psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE IF EXISTS gelyan_p14i WITH (FORCE);" -c "DROP DATABASE IF EXISTS gelyan_p14i_retest WITH (FORCE);"
    ```

    ✅ Prints `DROP DATABASE` twice.

## Retest after the seventh counter-review

**Fix:** findings P14I-092 to P14I-095. A used-up campaign that is put off and given codes asks for a confirmation. A scheduled campaign launches with the class of that day. Migration 38 was changed again (it is not merged yet), so start from a fresh database. Impacted here:
- a used-up code whose start is put off, then given a higher limit or a new batch (092);
- a scheduled campaign with a minimum subtotal, when a price changes before its start (093);
- a relaunch without 30 days of recorded prices (094) and a batch written after the last use (095), by the tests of step 9.

Run everything from the repository root.

1. **Start the disposable stack (terminal 1).** Keep this terminal open until step 9.

   ```bash
   GELYAN_DEV_DB=gelyan_p14i GELYAN_DEV_LOG_FILE=.gelyan-dev/p14i.log RUST_LOG=info npm run dev -- --fresh
   ```

   ✅ The log contains `price history projector started`.

2. **Move to day 32 (terminal 2).**

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -v ON_ERROR_STOP=1 -c "CREATE OR REPLACE FUNCTION cart_offer_clock() RETURNS TIMESTAMPTZ LANGUAGE sql VOLATILE SET search_path = pg_catalog, pg_temp AS \$\$ SELECT clock_timestamp() + interval '32 days' \$\$;"
   ```

   ✅ `CREATE FUNCTION`.

3. **A code that can be used once (browser).** Sign in at `http://127.0.0.1:8090/admin/login` with `owner@gelyan.local` / `OwnerPassword!2026` and open `http://127.0.0.1:8090/admin/marketing/sales-rules/new`. Fill in name and label `Hiver -20 %`, priority `100`, *Pays de destination* `FR`, *SKU inclus* `KPG-HOODIE-001`, *Pourcentage* `20`, code `HIVER20`, and `1` in *Nombre total d’utilisations du code*. Click **Créer la règle**, then **Publier la réduction**.

   ✅ The rule page shows *1 produit(s) avec un prix de référence figé sur 1 concerné(s)*.

4. **Use it and pay (browser).** Open `http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir`, click **Ajouter au panier**, open `http://127.0.0.1:4200/cart`, enter `HIVER20` and click **Appliquer**. Click **Passer la commande** and fill in `recette-p14i@example.test`, `Camille`, `Recette`, `1 rue de Test`, `75001`, `Paris`, France. Choose **Livraison standard** and **Virement bancaire**, tick the terms of sale and click **Commande avec obligation de paiement**. In the Admin, open the order and confirm the bank transfer for its full amount.

   ✅ Order `ORD-2026-000001` totals `78,82 €`: `71,92 €` and `6,90 €` shipping. Once it is paid, the rule page reads *Épuisée* and *Codes ou stock épuisés*.

5. **Four days later, put the used-up campaign off (browser).** Terminal 2:

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -v ON_ERROR_STOP=1 -c "CREATE OR REPLACE FUNCTION cart_offer_clock() RETURNS TIMESTAMPTZ LANGUAGE sql VOLATILE SET search_path = pg_catalog, pg_temp AS \$\$ SELECT clock_timestamp() + interval '36 days' \$\$;"
   ```

   Wait about ten seconds and reload the rule page. Set *Début de validité* 38 days from today at 00:00 and click **Enregistrer les modifications**.

   ✅ Saved without a dialog: the campaign has no code left, so nothing starts.

6. **Give it uses again (092, browser).** Set *Nombre total d’utilisations du code* to `100` and save.

   ✅ *Publier une réduction annoncée ?* opens, with *Les prix de référence seront vérifiés au lancement de l’offre.* Before the fix it was saved at once. Click **Publier la réduction**.

7. **A scheduled campaign with a minimum (browser).** Create a rule: name and label `Printemps`, *Début de validité* 50 days from today at 00:00, priority `110`, *Pays de destination* `FR`, *Sous-total minimum éligible* `40`, *SKU inclus* `KP-PULL-LEGER-SABLE`, *Pourcentage* `10`, code `PRINTEMPS10`. Publish it.

   ✅ The badge reads *Réduction annoncée*: one sweater at 49 € reaches 40 €.

8. **A price change before the start judges it again (093, terminal 2).**

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -v ON_ERROR_STOP=1 -c "UPDATE product_prices SET price = 30 WHERE product_id = (SELECT id FROM products WHERE sku = 'KP-PULL-LEGER-SABLE')"
   ```

   ✅ `UPDATE 1`. Reload the rule page: the badge reads *Offre conditionnelle*. Before the fix it stayed *Réduction annoncée*.

   Now the other way round:

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i" -v ON_ERROR_STOP=1 -c "UPDATE product_prices SET price = 49 WHERE product_id = (SELECT id FROM products WHERE sku = 'KP-PULL-LEGER-SABLE')"
   ```

   ✅ `UPDATE 1`. Reload the page: *Règle suspendue*, *Suspendue pour vérification : le montant minimum ne s’applique plus comme prévu…* Nobody confirmed that announcement, so it waits for you.

9. **Announced reductions suite on a fresh database (terminal 2).** Stop the stack first (`Ctrl+C` in terminal 1).

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "CREATE DATABASE gelyan_p14i_retest;"
   ```

   ```bash
   RUST_TEST_THREADS=6 DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest cargo test -p gelyan-core --test announced_reductions
   ```

   ✅ ``231 passed; 0 failed; 6 ignored``. The new tests are in `relaunch::*`:
   - 092: `a28_a_used_up_code_put_off_needs_a_confirmation`, `a28_a_batch_for_a_used_up_campaign_put_off_needs_a_confirmation`, `a28_a_higher_limit_with_a_later_start_needs_a_confirmation`, `a28_the_codes_of_a_campaign_to_come_need_no_confirmation`.
   - 093: `a21_a_scheduled_code_is_judged_at_its_launch`, `a21_scheduled_generated_codes_are_judged_at_their_launch` (165 €, never 85 €), `a21_only_what_holds_at_the_launch_counts`, `a21_a_scheduled_campaign_nobody_confirmed_waits_for_a_review`.
   - 094: `a13_a_relaunch_needs_the_history_of_any_start`.
   - 095: `a28_a_batch_written_after_the_last_use_launches_nothing`.

10. **Automated gate (terminal 2).**

    ```bash
    RUST_TEST_THREADS=6 DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14i_retest ./scripts/check-all.sh
    ```

    ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (Rust 1,298 passed, 0 failed, 16 ignored (7 benches, 9 live carrier tests); Vitest storefront 298, Admin 479; Playwright + axe 153; Factur-X all PASS). Two tests can still fail by chance until their fixes are merged: the Chronopost log leak check ([PR 78](https://github.com/PierreBultez/gelyan/pull/78)) and the change of carrier in `21-p1-4c-chronopost.spec.ts` ([PR 79](https://github.com/PierreBultez/gelyan/pull/79)).

11. **Clean up (terminal 2).**

    ```bash
    rm -f .gelyan-dev/p14i.log
    psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE IF EXISTS gelyan_p14i WITH (FORCE);" -c "DROP DATABASE IF EXISTS gelyan_p14i_retest WITH (FORCE);"
    ```

    ✅ Prints `DROP DATABASE` twice.

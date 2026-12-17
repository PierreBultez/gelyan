# Sprint P1.4e — Cart price rules and coupon codes

This list runs locally with a disposable database (`gelyan_p14e`), native PostgreSQL 18, Meilisearch CE, Admin on `http://127.0.0.1:8090/admin/` and the Kopang storefront on `http://127.0.0.1:4200/`. Port `8080` is not used.

You need PostgreSQL 18 with the development roles (`gelyan_migrator`, `gelyan_app`, `gelyan_privacy`), Meilisearch CE (`~/.local/bin/meilisearch` or on `PATH`), Rust/Cargo, `pdfdetach` (from `poppler-utils`) and the npm packages installed. Every command below runs from the repository root and uses only the disposable database dropped at the end.

1. **Start the disposable stack (terminal 1).** Keep this terminal open until the cleanup step.

   ```bash
   GELYAN_DEV_DB=gelyan_p14e GELYAN_DEV_LOG_FILE=.gelyan-dev/p14e.log RUST_LOG=info npm run dev -- --fresh
   ```

   ✅ The startup summary lists the storefront at `http://127.0.0.1:4200/`, the Admin at `http://127.0.0.1:8090/admin/`, and Meilisearch on port `7700`.

2. **Check Admin role restriction (browser or terminal 2).** Open `http://127.0.0.1:8090/admin/login` and sign in with `ops@gelyan.local` / `OperatorPassword!2026`.

   ✅ **Marketing › Règles panier** is hidden from the sidebar for `operator`, and opening `http://127.0.0.1:8090/admin/marketing/sales-rules` directly shows « Accès réservé » (`GET /api/admin/v1/marketing/sales-rules` returns HTTP `403 insufficient_role`). Sign out and sign in with `owner@gelyan.local` / `OwnerPassword!2026`.

3. **Create one rule per action in the Admin (browser).** Open **Marketing › Règles panier** (`http://127.0.0.1:8090/admin/marketing/sales-rules`) and click **Nouvelle règle** to create these four active rules on `Default Channel` (all customer groups selected, start time now, no end date):
   - **Pourcentage** (`percent`): internal name `Bienvenue -10 %`, customer label `Remise bienvenue -10 %`, priority `10`, scope **Personnelle**, value `10`, tick **Appliquer aussi ce pourcentage aux frais de livraison**, mode **Code unique**, code `BIENVENUE10`.
   - **Montant fixe par article** (`fixed_per_item`): internal name `-5 € par article`, customer label `-5 € par article (max 2)`, priority `20`, scope **Personnelle**, value `5.00`, max discounted units `2`, mode **Code unique**, code `ARTICLE5`.
   - **Montant fixe sur le panier** (`fixed_cart`): internal name `-20 € dès 150 €`, customer label `-20 € dès 150 €`, priority `30`, scope **Publique**, minimum subtotal `150.00`, value `20.00`, mode **Code unique**, code `SEUIL150`.
   - **Livraison offerte** (`free_shipping`): internal name `Livraison offerte`, customer label `Livraison offerte`, priority `40`, scope **Publique**, mode **Code unique**, code `FRANCO`.

   ✅ Each rule saves with « Règle panier créée. ». In **Marketing › Règles panier**, the list displays French statuses (**Active**), `fr-FR` periods (never raw ISO), and server-formatted values (`10 %`, `5,00 €`, `20,00 €`, `Livraison offerte`). Trying to save a second active rule with priority `10` displays an inline error directly under the priority field (`409 sales_rule_priority_conflict`).

4. **Simulate a multi-rate basket without writing to the database (browser).** Open the `Bienvenue -10 %` rule and switch to the **Simulation** tab. Add **Hoodie Essentiel Kopang — Noir** (`KPG-HOODIE-001`, `89,90 €`, 20 % VAT, qty `1`) and **Lookbook Printemps-Été — Édition Imprimée** (`KPG-BOOK-003`, `18,00 €`, 5,5 % VAT, qty `1`), set destination `FR`, coupon `BIENVENUE10`, shipping `6.90`, and click **Simuler le calcul**.

   ✅ The simulation table shows server-formatted amounts matching the single calculation engine: discounted subtotal `97,11 €` (`−10,79 €`), discounted shipping `6,21 €`, VAT `15,36 €`, grand total `103,32 €`, and applied rule `Remise bienvenue -10 % (BIENVENUE10)`.

5. **Apply, replace, trigger `not_applicable`, and remove a coupon in the storefront (browser).** Open `http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir` and click **Ajouter au panier**, then open `http://127.0.0.1:4200/cart`.
   - Enter `BIENVENUE10` in the **Code promo** field and press `Enter` (or click **Appliquer**).
   - Replace it with `SEUIL150` and click **Appliquer**.
   - Increase quantity from `1` to `2`.
   - Click **Retirer** next to the coupon.

   ✅
   - With `BIENVENUE10`, the discount line displays `Remise bienvenue -10 %` and `−8,99 €` (total `80,91 €`), and the polite `aria-live` status announces the applied code.
   - Replacing with `SEUIL150` keeps the code attached as non-applicable with the French reason showing the missing amount (`60,10 €` missing to reach `150,00 €`).
   - Raising quantity to `2` (`179,80 €`) automatically activates `SEUIL150` (`−20,00 €`, total `159,80 €`) without re-entering the code.
   - Clicking **Retirer** removes the code and restores the undiscounted total (`179,80 €`), returning focus cleanly.

6. **An announced public reduction is refused; a conditional one applies (browser).** Announced cart reductions are deferred to P1.4i (spec §4, §11 decision 44). Open `http://127.0.0.1:8090/admin/marketing/sales-rules/new`: name and label `Offre publique -20 %`, priority `50`, *Pourcentage* `20`, *Code promo unique* `NOEL20`, then **Créer la règle**. Change name and label to `-20 % dès 2 articles`, priority `60`, *Quantité minimum éligible* `2`, code `LOT20`, then **Créer la règle** again. Add two `KPG-HOODIE-001` to the storefront cart and apply `lot20`.

   ✅
   - The first attempt shows *Réduction annoncée : pas encore disponible* under the action and *Les réductions annoncées au public (pourcentage ou montant par article, sans seuil) ne sont pas encore disponibles…* at the top; the page stays on `/new`.
   - With the minimum quantity, the notice reads *Calcul sur le prix courant* and the rule saves with *Règle panier créée.*
   - The cart shows *-20 % dès 2 articles (LOT20) −35,96 €* and total **`143,84 €`**, with no *Prix de référence*. The product page shows no crossed-out price.

7. **Verify coupon usage exhaustion (browser).** In Admin, create a `fixed_cart` rule (`10.00`, priority `70`, label `Bon unique -10 €`, scope **Personnelle**, single code `UNIQUE10`, **Nombre total d’utilisations du code** `1`).
   - In browser window A (storefront `http://127.0.0.1:4200/`), add `1 × KPG-HOODIE-001` (`89,90 €`) and `1 × KPG-BOOK-003` (`18,00 €`), apply `UNIQUE10`, go to `/checkout`, enter `recette-p14e-exp@example.test`, French address (`10 rue de Rivoli, 75001 Paris`), choose **Livraison standard** (`6,90 €`) and **Virement bancaire**, accept terms, and click **Commande avec obligation de paiement**.
   - In a private/incognito window B, add the Hoodie to a new cart and try to apply `UNIQUE10`.

   ✅ Order 1 (`ORD-2026-000001`) succeeds at `104,80 €` (`89,90 + 18,00 + 6,90 − 10,00`) and shows `Bon unique -10 €`. Window B receives the French exhausted error (`422 coupon_usage_exhausted`).

8. **Verify exactly-once usage release after unpaid order expiration (terminal 2).** Backdate `expires_at` on `ORD-2026-000001` and wait up to 10 seconds for the 5-second expiration sweep:

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14e" -c \
     "UPDATE orders SET expires_at = now() - interval '1 minute' WHERE order_number = 'ORD-2026-000001';"
   sleep 7
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14e" -Atc \
     "SELECT o.order_status || '|' || u.status || '|' || c.times_used FROM sales_rule_usages u JOIN sales_rule_coupons c ON c.id = u.coupon_id JOIN orders o ON o.id = u.order_id WHERE o.order_number = 'ORD-2026-000001';"
   ```

   ✅ Prints `canceled|released|0`.

9. **Reuse the released code, confirm payment, inspect Factur-X BG-27, and issue partial then final credit memos (browser + terminal 2).**
   - In window B, add `1 × KPG-BOOK-003` alongside the Hoodie, apply `UNIQUE10` (now accepted again!), and place Order 2 (`ORD-2026-000002`, `104,80 €`, e-mail `recette-p14e-paid@example.test`) by bank transfer.
   - In Admin **Ventes › Commandes**, open `ORD-2026-000002`, verify `Bon unique -10 € (−10,00 €)` appears on the order detail, confirm the bank transfer (`104.80`, ref `VIR-P14E-001`), wait a few seconds for the Factur-X invoice PDF, and download it as `/tmp/p14e-invoice.pdf`.
   - Extract the embedded CII XML and check the `BG-27` line allowances and the captured confirmation e-mail:

   ```bash
   pdfdetach -savefile factur-x.xml -o /tmp/p14e-invoice.xml /tmp/p14e-invoice.pdf
   grep -n "ReasonCode>95\|Bon unique -10" /tmp/p14e-invoice.xml
   grep -rn "Bon unique -10" .gelyan-dev/mail/
   ```

   - In Admin on `ORD-2026-000002`, create a **partial offline credit memo** for `1 × KPG-HOODIE-001` (`81,57 €`, marked settled), then create a **second (final) offline credit memo** for `1 × KPG-BOOK-003` + shipping refund (`16,33 € + 6,90 € = 23,23 €`, marked settled). Check the coupon counter and try to open the `UNIQUE10` rule in **Marketing › Règles panier**:

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14e" -Atc \
     "SELECT u.status || '|' || c.times_used FROM sales_rule_usages u JOIN sales_rule_coupons c ON c.id = u.coupon_id JOIN orders o ON o.id = u.order_id WHERE o.order_number = 'ORD-2026-000002';"
   ```

   ✅
   - `/tmp/p14e-invoice.xml` contains `<ram:ReasonCode>95</ram:ReasonCode>` and `<ram:Reason>Bon unique -10 €</ram:Reason>` on discounted lines, and `.gelyan-dev/mail/` shows `Remise déjà déduite (Bon unique -10 €) : -10,00 €`.
   - The two credit memos sum to `81,57 € + 23,23 € = 104,80 €` (exact match to the invoice, zero cent drift).
   - The SQL check prints `consumed|1` (refunds do **not** release coupon usage).
   - Opening the `UNIQUE10` rule in Admin offers only **Désactiver la règle** (never **Supprimer**).

10. **Generate a batch of unique codes and export CSV (browser).** In Admin **Marketing › Règles panier**, create a rule with priority `80`, action **Montant fixe sur le panier** `5.00`, mode **Codes générés** (note the announcement defaults to **Personnelle**), and save. Open the **Codes** tab, enter quantity `5`, length `12`, format **Lettres et chiffres**, prefix `VIP-`, dash every `4`, usage limit `1`, and click **Générer le lot**. Wait 2–3 seconds until the batch badge shows **Terminé (`5 / 5`)**, then click **Exporter CSV**.

    ✅ The downloaded CSV starts with `code;usage_limit;times_used;created_at` followed by 5 unique `VIP-XXXX-XXXX-XXXX` rows containing none of the ambiguous characters `0`, `O`, `1`, `I`, `L`. Delete the downloaded CSV file after inspection (never commit code lists).

11. **Run the automated Factur-X validation gate including fixture `07-coupon-discount` (terminal 2).**

    ```bash
    DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14e" ./scripts/check-facturx.sh
    ```

    ✅ All seven fixtures (`01-b2c-20` through `07-coupon-discount`) print `PASS (PDF/A-3b, XSD and EN 16931 Schematron)`.

12. **Verify brute-force throttling — destructive last step (browser).** In a fresh incognito window on `http://127.0.0.1:4200/`, add the Hoodie to the cart and open `/cart`. Submit 10 distinct nonexistent codes (`FAUX-CODE-01` through `FAUX-CODE-10`). On the 11th submission, enter a valid code (`BIENVENUE10`).

    ✅ Attempts 1–10 each show the same generic French invalid-code error (no enumeration). Attempt 11 is blocked with HTTP `429 too_many_attempts` (`Retry-After` gives the seconds left in the hour that began with the first attempt, so at most `3600`) and displays the French « Trop de tentatives » message.

13. **Verify zero leaked secrets or personal data in logs (terminal 2).**

    ```bash
    grep -E "FAUX-CODE-01|BIENVENUE10|UNIQUE10|recette-p14e-exp@example\.test" .gelyan-dev/p14e.log || echo "OK: zero leaked codes or emails"
    ```

    ✅ Prints `OK: zero leaked codes or emails`.

14. **Clean up (terminal 1, then terminal 2).** Press `Ctrl+C` in terminal 1 to stop the stack, then remove temporary files and drop the disposable database:

    ```bash
    rm -f /tmp/p14e-invoice.pdf /tmp/p14e-invoice.xml .gelyan-dev/p14e.log
    psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE IF EXISTS gelyan_p14e WITH (FORCE);"
    ```

    ✅ Both commands succeed and no disposable database remains.

## Retest after fix

Only scenarios impacted by the independent review fixes need to be re-verified:

1. **Admin list percentage formatting, channel lock & malformed field guard (browser).** With the disposable stack running (`GELYAN_DEV_DB=gelyan_p14e npm run dev -- --fresh`), sign in as `owner@gelyan.local` / `OwnerPassword!2026`, open **Marketing › Règles panier**, and create a `percent` (`10`) rule.
   - Check the list value (`10 %`, French formatting — not `10.00 %`).
   - Open the saved rule for editing: verify the **Canal** selector is disabled even before any order uses the rule.
   - Switch action to **Livraison offerte** (`free_shipping`), enter a malformed shipping restriction without `:` (e.g. `standard_flat_rate`), or enter a malformed attribute filter without `=` (e.g. `color_noir`), and try to submit.

   ✅ Inline French `<mat-error>` validation messages block submission instead of silently dropping the restriction.

2. **Checkout `not_applicable` coupon banner & product-page P2 check (browser).** Create an active `single_code` rule restricted to destination `FR` (code `FRANCE10`).
   - Open `http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir` and verify the product page heading renders **Hoodie Essentiel Kopang** with zero `<del>` crossed-out price and zero mention of `FRANCE10`.
   - Add the Hoodie to cart, apply `FRANCE10` on `/cart`, proceed to `/checkout`, and switch delivery country to `BE` (Belgique).

   ✅ The checkout summary displays the warning banner explaining that `FRANCE10` is not applicable for the selected destination country (`data-testid="checkout-coupon-not-applicable"`).

3. **Automated verification of review-hardened paths (terminal 2).** Run the full Definition-of-Done suite and Factur-X gate (covering IPv6 `/64` + IPv4-mapped IPv6 brute-force throttling, sub-cent/overflowing `422` validation, fractional `min_qty`, `min_subtotal` before `pending_destination`, canceled-order coupon rename guard, concurrent `uses_per_customer` and `uses_per_guest_email`, order-independent simulation, and real TTC invoice + partial/final credit memo Factur-X BG-27):

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE IF EXISTS gelyan_check_all WITH (FORCE);"
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "CREATE DATABASE gelyan_check_all OWNER gelyan_migrator;"
   DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_check_all" ./scripts/check-all.sh
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE IF EXISTS gelyan_check_all WITH (FORCE);"
   ```

   ✅ All 14 steps of `./scripts/check-all.sh` pass, including all 7 Factur-X fixtures (`01-b2c-20` through `07-coupon-discount`) and all Playwright + axe E2E tests (including `e2e/tests/23-p1-4e-coupons.spec.ts`).

## Retest after fix (independent review CR-01 to CR-13)

> Migration `33` changed during the review (new `CHECK`): recreate any local or E2E database that applied an earlier version of this branch (`npm run dev -- --fresh` does it), otherwise `sqlx migrate` reports that a previously applied migration was modified (CC-10).

Only the scenarios changed by the second independent review are listed. They use a fresh disposable database (`gelyan_p14e_retest`) and need nothing from the list above.

1. **Start the disposable stack (terminal 1).** Keep it open until step 9.

   ```bash
   GELYAN_DEV_DB=gelyan_p14e_retest GELYAN_DEV_LOG_FILE=.gelyan-dev/p14e-retest.log RUST_LOG=info npm run dev -- --fresh
   ```

   ✅ The summary lists the storefront at `http://127.0.0.1:4200/` and the Admin at `http://127.0.0.1:8090/admin/`.

2. **Create the test rules (browser).** Sign in at `http://127.0.0.1:8090/admin/login` with `owner@gelyan.local` / `OwnerPassword!2026`, open **Marketing › Règles panier › Nouvelle règle** and save these active rules on `Default Channel` (all groups, scope **Personnelle**):
   - `Bienvenue`, label `Bienvenue -10 %`, priority `10`, **Pourcentage** `10`, **Code unique** `BIENVENUE10`;
   - `Tout offert`, label `Tout offert`, priority `20`, **Pourcentage** `100`, tick shipping, **Code unique** `TOUTOFFERT`;
   - `Livre stop`, label `Offre livre -1 €`, priority `5`, **Montant fixe sur le panier** `1.00`, SKU included `KPG-BOOK-003`, tick *Arrêter les règles suivantes*, mode **Automatique**;
   - `Lot`, label `Lot -5 €`, priority `50`, **Montant fixe sur le panier** `5.00`, mode **Codes générés**.

   ✅ On a new rule, *Début* is pre-filled with the current time and the hint reads *Fuseau : Europe/Paris* (CR-11). With mode **Automatique**, the field *Utilisations max par e-mail invité* disappears; it is back with **Code unique** (CR-02).

3. **Refused guessable batch (browser).** Open the `Lot` rule, tab **Codes**, set quantity `100000`, length `6`, keep the alphanumeric format and click **Générer un lot**.

   ✅ The form shows *« Codes trop courts pour cette quantité : ils seraient faciles à deviner. Allongez les codes ou choisissez le format lettres et chiffres. »* and no batch appears (CR-08). With length `12`, the batch starts.

4. **Discounts shown as already deducted (browser).** Open `http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir`, click **Ajouter au panier**, then enter `bienvenue10` in *Code promo*.

   ✅ The line total shows `80,91 €` with *dont remise −8,99 €*; the summary shows *Remises déjà déduites des montants ci-dessus : Bienvenue -10 % (BIENVENUE10) −8,99 €*, the subtotal `80,91 €` and the total `80,91 €` — the discount is not subtracted a second time (CR-01).

5. **Not combinable after a stop rule (browser).** Open `http://127.0.0.1:4200/p/lookbook-printemps-ete-edition-imprimee`, click **Ajouter au panier**, and go back to the cart.

   ✅ *Offre livre -1 € −1,00 €* is listed and the code shows *« Code BIENVENUE10 non applicable : il ne se cumule pas avec une offre déjà appliquée à votre panier. »* (CR-10).

6. **Zero-total order refused (browser).** In the cart, click **Retirer** on the lookbook line, enter `TOUTOFFERT` and click **Appliquer** (total `0,00 €`). Click **Passer la commande**, fill e-mail `recette-p14e-zero@example.test`, `Erik`, `Lund`, `12 rue des Fjords`, `35000`, `Rennes`, choose *Colis suivi France* and *Virement bancaire*, tick the terms of sale and click **Commande avec obligation de paiement**.

   ✅ The page stays on checkout with *« Une commande à 0 € ne peut pas être payée en ligne. Retirez le code promo ou ajoutez un article, puis validez à nouveau. »* (CR-07).

7. **Nothing reserved by the refused order (terminal 2).**

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14e_retest" -Atc "SELECT count(*) FROM orders" -c "SELECT count(*) FROM sales_rule_usages" -c "SELECT code, times_used FROM sales_rule_coupons WHERE code='TOUTOFFERT'"
   ```

   ✅ Prints `0`, `0` and `TOUTOFFERT|0`.

8. **Locks, caps, per-rule Factur-X allowances and batch overlap (terminal 2).**

   ```bash
   DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14e_retest" cargo test -p gelyan-core --test p1_4e_coupons -- --test-threads=1
   cargo test -p gelyan-core --lib promotions::
   ```

   ✅ `15 passed` then `19 passed`, including `cc03_mode_switch_waits_for_in_flight_checkouts`, `cc04_automatic_rule_exhaustion_has_its_own_code`, `cc06_admin_edit_and_delete_of_one_rule_never_deadlock`, `automatic_free_shipping_on_a_free_method_never_blocks_a_later_coupon`, `cr03_admin_rule_edit_and_delete_never_deadlock_with_checkout`, `cr02_guest_email_limit_requires_a_code`, `cr07_zero_total_refused_and_cr09_unapplied_code_not_frozen`, `cr13_overlapping_batch_runs_never_overshoot`, `p4_stacked_rules_emit_one_bg27_allowance_per_rule_share`, `fixed_per_item_unit_cap_never_discounts_more_than_the_capped_units` and `prop_single_rule_totals_match_spec_formula`.

9. **Clean up (terminal 1, then terminal 2).** Press `Ctrl+C` in terminal 1, then:

   ```bash
   grep -E "BIENVENUE10|TOUTOFFERT|recette-p14e-zero@example\.test" .gelyan-dev/p14e-retest.log || echo "OK: zero leaked codes or emails"
   rm -f .gelyan-dev/p14e-retest.log
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE IF EXISTS gelyan_p14e_retest WITH (FORCE);"
   ```

   ✅ Prints `OK: zero leaked codes or emails`, then `DROP DATABASE`.

10. **Full checks.** `./scripts/check-all.sh` passes all 14 steps on a disposable database, and step 14 now validates the 7 Factur-X fixtures **plus** 4 PDFs sealed from real discounted orders (`orders/invoice`, `orders/partial-credit-memo`, `orders/final-credit-memo`, `orders/stacked-rules-invoice`) with veraPDF, the XSD and the EN 16931 Schematron (CR-06).

## Retest after fix (second independent review P14E-001 to P14E-040)

> **Historical** (written before spec decisions 44 and 45). Steps 4, 5 and 7 create an automatic public `-10 %` without a threshold or expect a *Prix de référence*: both are refused or removed now, and step 6 depends on step 4. Step 8 runs tests that no longer exist (`p14e005_…`). Step 3 (invalid numbers) still holds. Step 2 still refuses the rule, with the decision-45 message. The current checks are in the last section.

> Migration `33` changed again (new `sales_rule_revisions` table and trigger, privacy export projection): recreate any database that applied an earlier version of this branch (`npm run dev -- --fresh` does it).

Only the scenarios changed by this review are listed. They use a fresh disposable database (`gelyan_p14e_retest2`) and need nothing from the lists above.

1. **Start the disposable stack (terminal 1).** Keep it open until step 9.

   ```bash
   GELYAN_DEV_DB=gelyan_p14e_retest2 GELYAN_DEV_LOG_FILE=.gelyan-dev/p14e-retest2.log RUST_LOG=info npm run dev -- --fresh
   ```

   ✅ The storefront answers on `http://127.0.0.1:4200/` and the Admin on `http://127.0.0.1:8090/admin/`.

2. **A free automatic rule is refused on its field (browser).** Sign in at `http://127.0.0.1:8090/admin/login` with `owner@gelyan.local` / `OwnerPassword!2026`, open `http://127.0.0.1:8090/admin/marketing/sales-rules/new`, type `Tout gratuit` as name and label, set **Mode de déclenchement** to **Automatique**, **Pourcentage** to `100`, tick *Appliquer aussi ce pourcentage aux frais de livraison* and click **Créer la règle**.

   ✅ The conditions hint reads *… dans le mode fiscal du canal (TTC) …* before any save (P14E-026). The save is refused: under *Pourcentage* the form shows *« Une règle automatique à 100 % livraison comprise, sans condition, rendrait chaque panier gratuit … »* and the cursor is placed in that field (P14E-033, P14E-024).

3. **Invalid numbers are blocked, not dropped (browser, same form).** Type `150 €` in *Sous-total minimum éligible* and `2.5` in *Quantité minimum éligible*, then press `Tab`.

   ✅ *« Saisissez un montant valide (ex. 150 ou 150,00), sans symbole €. »* and *« Saisissez un nombre entier supérieur ou égal à 1, ou laissez vide. »* (P14E-008, P14E-023).

4. **Create the two test rules (browser).** In the same form, empty both fields, set *Pourcentage* to `10`, untick shipping, rename name to `Soldes -10` and label to `Soldes -10 %`, and click **Créer la règle** (automatic, public, announced). Then open `http://127.0.0.1:8090/admin/marketing/sales-rules/new` again: name `Seuil 150`, label `Bienvenue`, priority `20`, *Sous-total minimum éligible* `150`, **Code unique** `WWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWW` (32 × `W`), **Créer la règle**.

   ✅ Both show *Règle panier créée.*; `Seuil 150` shows *Calcul sur le prix courant* (conditional offer).

5. **30-day reference per line and a kept but unapplied code (browser).** Open `http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir`, click **Ajouter au panier**, open `http://127.0.0.1:4200/cart`, type `wwwwwwwwwwwwwwwwwwwwwwwwwwwwwwww` in *Code promo* and press `Entrée`.

   ✅ The line shows `80,91 €`, *dont remise −8,99 €* and *Prix de référence (le plus bas des 30 jours avant la réduction) : 89,90 € l’unité* (P14E-007). The code bar reads *Code enregistré, pas encore appliqué : WWWW…* with *il manque 60,10 € d’articles éligibles* — never *Code actif* (P14E-022).

6. **Long code never pushes amounts off screen (browser).** Add a second hoodie from the product page, go back to `/cart` and view it at 375, 1024 and 1280 px (browser responsive mode).

   ✅ The bar now reads *Code actif*, the summary lists *Soldes -10 % −17,98 €* and *Bienvenue (WWWW…) −16,18 €*, total `145,64 €`. The 32-character code wraps; the page never scrolls sideways at any width (P14E-034).

7. **Codes tab follows a mode change (browser).** Open the `Soldes -10` rule in **Marketing › Règles panier**, set **Mode de déclenchement** to **Codes générés**, click **Enregistrer les modifications**.

   ✅ *Modifications enregistrées.*; the **Codes** tab appears at once without reloading and offers **Générer le lot** with *Aucun code pour le moment.* (P14E-017).

8. **Automated counter-examples (terminal 2).**

   ```bash
   DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14e_retest2" cargo test -p gelyan-core --test p1_4e_coupons
   cargo test -p gelyan-core --lib promotions::
   npx ng test admin --watch=false --include='apps/admin/src/app/pages/marketing/sales-rules.spec.ts'
   ```

   ✅ `25 passed`, `25 passed` and `12 passed`, including `p14e001_delete_waits_for_a_generation_chunk`, `p14e002_control_characters_are_refused_in_labels`, `p14e005_reference_is_anchored_and_includes_public_campaigns`, `p14e009_renamed_code_is_never_debited_for_the_old_one`, `p14e011_guessing_bound_counts_earlier_batches_of_the_channel`, `p14e013_generated_draft_only_takes_its_own_codes`, `p14e016_release_only_touches_its_own_window`, `p14e030_oss_threshold_is_decided_after_discounts`, `p14e033_universal_free_automatic_rule_is_refused`, `p14e035_unedited_bounds_keep_their_instant`, `free_shipping_waits_for_the_method_before_stopping_later_rules` and `page_offset_refuses_overflow`. Factur-X (P14E-002/003/036) is covered by the `document` unit tests and by step 14 of `./scripts/check-all.sh`.

9. **Clean up (terminal 1, then terminal 2).** Press `Ctrl+C` in terminal 1, then:

   ```bash
   grep -E "WWWWWWWWWWWWWWWW" .gelyan-dev/p14e-retest2.log || echo "OK: zero leaked codes or emails"
   rm -f .gelyan-dev/p14e-retest2.log
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE IF EXISTS gelyan_p14e_retest2 WITH (FORCE);"
   ```

   ✅ Prints `OK: zero leaked codes or emails`, then `DROP DATABASE`.

## Retest after fix (counter-review P14E-041 to P14E-046)

> **Historical** (written before spec decision 44). Step 2 (a refused carrier shown under its field, P14E-046) still holds. In step 3, `p14e041_rule_edit_committed_during_the_lock_wait_is_seen` still exists; `p14e043_…` and the `promotions::reference` unit tests were removed with the 30-day reference. The current checks are in the last section.

> Migration `33` changed again (the revision trigger now also records deletions): recreate any database that applied an earlier version of this branch (`npm run dev -- --fresh` does it).

Only P14E-046 is visible in the browser; P14E-041 to P14E-045 are reproduced by the automated counter-examples of step 3, each first checked to fail without its fix.

1. **Start the disposable stack (terminal 1).** Keep it open until step 4.

   ```bash
   GELYAN_DEV_DB=gelyan_p14e_retest3 GELYAN_DEV_LOG_FILE=.gelyan-dev/p14e-retest3.log RUST_LOG=info npm run dev -- --fresh
   ```

   ✅ The Admin answers on `http://127.0.0.1:8090/admin/`.

2. **A refused carrier is shown under its field (browser).** Sign in at `http://127.0.0.1:8090/admin/login` with `owner@gelyan.local` / `OwnerPassword!2026` and open `http://127.0.0.1:8090/admin/marketing/sales-rules/new`. Type `Livraison offerte` as name and label, set **Type de remise** to **Livraison offerte**, type `inconnu:standard` in *Méthodes de livraison ciblées*, `LIVRAISON` in *Code promo unique*, and click **Créer la règle**. Then replace the methods with `standard:flat_rate` and click **Créer la règle** again.

   ✅ First save: under the methods field, *« Transporteur inconnu « inconnu » : choisissez un transporteur activé. »*, the cursor is in that field, and the top alert reads *Corrigez les champs signalés avant d’enregistrer.* As soon as the value changes the field error disappears; the second save shows *Règle panier créée.* (P14E-046).

3. **Automated counter-examples (terminal 2).**

   ```bash
   DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14e_retest3" cargo test -p gelyan-core --test p1_4e_coupons
   cargo test -p gelyan-core --lib -- promotions::reference facturx::document
   npx ng test admin --watch=false --include='apps/admin/src/app/pages/marketing/sales-rules.spec.ts'
   ```

   ✅ `27 passed`, `10 passed` and `13 passed`. They include:
   - `p14e041_rule_edit_committed_during_the_lock_wait_is_seen`: an Admin edit committed while the checkout waits on the coupon lock gives `cart_changed` and `times_used = 0` (was `Ok` and `1`);
   - `p14e043_campaign_history_is_rebuilt_per_product`: `57,60 €` after an earlier campaign that offered its own reference (was `72,00 €`), `45,00 €` after a deleted campaign (was `36,00 €`), `40,00 €` for a product added to a running campaign, kept after a rename (was `80,00 €`);
   - `three_rules_and_three_memos_add_up_to_the_invoice` and `every_partition_adds_up_per_rule`: credit memos of 3, 1 and 3 cents on an A/B/C = 1/3/3 invoice credit 1/3/3 (was 2/3/2), and no rule ever exceeds its invoice share;
   - `P14E-046` in the Admin spec.

4. **Clean up (terminal 1, then terminal 2).** Press `Ctrl+C` in terminal 1, then:

   ```bash
   grep -E "LIVRAISON|owner@gelyan" .gelyan-dev/p14e-retest3.log || echo "OK: zero leaked codes or emails"
   rm -f .gelyan-dev/p14e-retest3.log
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE IF EXISTS gelyan_p14e_retest3 WITH (FORCE);"
   ```

   ✅ Prints `OK: zero leaked codes or emails`, then `DROP DATABASE`.

## Retest after fix (third counter-review P14E-047 to P14E-050)

> **Historical**: the journal checked here was removed (owner decision after the fourth counter-review, spec decision 44). Kept as history.

> Migration `33` changed again (new `sales_rule_accessible_prices` and `sales_rule_price_refresh_state` tables): recreate any database that applied an earlier version of this branch (`npm run dev -- --fresh` does it). The dev worker refreshes the journal every 5 seconds (`GELYAN_DEV_SWEEP_SECS`).

1. **Start the disposable stack (terminal 1).** Keep it open until step 6.

   ```bash
   GELYAN_DEV_DB=gelyan_p14e_retest4 GELYAN_DEV_LOG_FILE=.gelyan-dev/p14e-retest4.log RUST_LOG=info npm run dev -- --fresh
   ```

   ✅ The storefront answers on `http://127.0.0.1:4200/` and the Admin on `http://127.0.0.1:8090/admin/`.

2. **A public campaign is journaled with the price the cart engine gives (browser, then terminal 2).** Sign in at `http://127.0.0.1:8090/admin/login` with `owner@gelyan.local` / `OwnerPassword!2026`, open `http://127.0.0.1:8090/admin/marketing/sales-rules/new`, type `Soldes -20` as name and `Soldes -20 %` as label, `KPG-HOODIE-001` in *SKU inclus*, `20` in *Pourcentage*, `SOLDES20` in *Code promo unique*, click **Créer la règle**, wait 10 seconds, then:

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14e_retest4" -c "SELECT p.sku, g.code AS groupe, j.price FROM sales_rule_accessible_prices j JOIN products p ON p.id = j.product_id JOIN customer_groups g ON g.id = j.customer_group_id ORDER BY j.recorded_at, g.code;"
   ```

   ✅ One row per customer group (`b2b`, `general`, `guest`, `vip`) for `KPG-HOODIE-001` at `71.9200` (89,90 € − 20 %).

3. **A deleted campaign still sets the next reference (browser).** On the rule page click **Supprimer**, then **Supprimer définitivement**. Create a second rule: `Suite -10` / `Suite -10 %`, `KPG-HOODIE-001` in *SKU inclus*, percentage `10`, code `SUITE10`, **Créer la règle**. Open `http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir`, click **Ajouter au panier**, open `http://127.0.0.1:4200/cart`, type `suite10` in *Code promo* and press `Entrée`.

   ✅ *Code actif : SUITE10*, *Prix de référence (le plus bas des 30 jours avant la réduction) : 71,92 € l’unité*, *Suite -10 % (SUITE10) −25,17 €*, total `64,73 €` — the price the deleted campaign really offered, minus 10 %.

4. **The journal follows the changes (terminal 2).** Wait 10 seconds, then:

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14e_retest4" -c "SELECT j.price, j.recorded_at FROM sales_rule_accessible_prices j JOIN customer_groups g ON g.id = j.customer_group_id WHERE g.code = 'guest' ORDER BY j.recorded_at;"
   ```

   ✅ Three rows: `71.9200`, then an empty price (deletion), then `64.7300` (the new campaign).

5. **Automated counter-examples (terminal 2).**

   ```bash
   DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14e_retest4" cargo test -p gelyan-core --test p1_4e_coupons
   ```

   ✅ `29 passed`, including `p14e047_reference_reads_the_accessible_price_journal` (blocked code: `72,00 €`, not `36,00 €`; stop lifted mid-campaign: `90 €` then `50 €`; campaign from D-400 to D-13: `57,60 €`, not `72,00 €`; half-cent: `72,03 €`, not `72,04 €`), `p14e047_worker_refresh_journals_rule_changes`, and `p14e041_rule_edit_committed_during_the_lock_wait_is_seen` with its PID-based barrier (P14E-050).

6. **Clean up (terminal 1, then terminal 2).** Press `Ctrl+C` in terminal 1, then:

   ```bash
   grep -E "SOLDES20|SUITE10|owner@gelyan" .gelyan-dev/p14e-retest4.log || echo "OK: zero leaked codes or emails"
   rm -f .gelyan-dev/p14e-retest4.log
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE IF EXISTS gelyan_p14e_retest4 WITH (FORCE);"
   ```

   ✅ Prints `OK: zero leaked codes or emails`, then `DROP DATABASE`.

## Retest after fix (fourth counter-review P14E-051 to P14E-057: announced reductions deferred to P1.4i)

> Owner decision: P1.4e ships without announced public cart reductions. Migration `33` changed again (no `sales_rule_revisions`, `sales_rule_accessible_prices` or `sales_rule_price_refresh_state`; new `CHECK chk_sales_rules_no_announced_reduction`): recreate any database that applied an earlier version of this branch. This replaces main step 6 as it was, step 5 of the second-review retest (*Prix de référence*) and the whole third-counter-review retest.

1. **Start the disposable stack (terminal 1).** Keep it open until step 6.

   ```bash
   GELYAN_DEV_DB=gelyan_p14e_retest5 GELYAN_DEV_LOG_FILE=.gelyan-dev/p14e-retest5.log npm run dev -- --fresh
   ```

   ✅ The storefront answers on `http://127.0.0.1:4200/` and the Admin on `http://127.0.0.1:8090/admin/`.

2. **The Admin refuses an announced reduction (browser).** Sign in at `http://127.0.0.1:8090/admin/login` with `owner@gelyan.local` / `OwnerPassword!2026` and open `http://127.0.0.1:8090/admin/marketing/sales-rules/new`. Name and label `Offre publique -20 %`, *Priorité* `50`, *Pourcentage* `20`, *Code promo unique* `NOEL20`, then **Créer la règle**.

   ✅ The notice under the action reads *Réduction annoncée : pas encore disponible* and suggests a catalogue promotion, a threshold or a personal offer; the error at the top starts with *Les réductions annoncées au public (pourcentage ou montant par article, sans seuil) ne sont pas encore disponibles*; the page stays on `/new`.

3. **A threshold makes it a conditional offer (browser).** On the same form, change name and label to `-20 % dès 2 articles`, *Priorité* `60`, *Quantité minimum éligible* `2`, code `LOT20`, then **Créer la règle**. Open `http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir`, click **Ajouter au panier** twice (going back to the product page in between), then on `http://127.0.0.1:4200/cart` type `lot20` and press `Entrée`.

   ✅ *Calcul sur le prix courant* before saving, then *Règle panier créée.* The product page shows no crossed-out price. The cart shows *Code actif : LOT20*, *-20 % dès 2 articles (LOT20) −35,96 €*, total `143,84 €`, and no *Prix de référence*.

4. **The database refuses it whatever the writer (terminal 2).**

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14e_retest5" -c "INSERT INTO sales_rules (channel_id, name, label_i18n, valid_period, coupon_mode, announcement, priority, action_type, action_value) SELECT id, 'Soldes', '{}'::jsonb, tstzrange(now(), NULL, '[)'), 'automatic', 'public', 990, 'percent', 20 FROM channels LIMIT 1;"
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14e_retest5" -Atc "SELECT to_regclass('sales_rule_revisions'), to_regclass('sales_rule_accessible_prices'), to_regclass('sales_rule_price_refresh_state');"
   ```

   ✅ `ERROR: new row for relation "sales_rules" violates check constraint "chk_sales_rules_no_announced_reduction"`, then `||` (the three removed tables do not exist).

   *(Since the fifth counter-review the refusal comes from the integrity trigger: `ERROR: chk_sales_rules_no_announced_reduction: announced cart reductions are deferred to P1.4i`.)*

5. **Automated tests (terminal 2).**

   ```bash
   DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14e_retest5" cargo test -p gelyan-core --test p1_4e_coupons
   ```

   ✅ `25 passed`, including `p2_announced_reductions_are_refused_until_p1_4i` (service on create and update, active or not, and `CHECK`) and `p14e041_rule_edit_committed_during_the_lock_wait_is_seen` with its PID-based barrier (P14E-050).

6. **Clean up (terminal 1, then terminal 2).** Press `Ctrl+C` in terminal 1, then:

   ```bash
   grep -E "NOEL20|LOT20|owner@gelyan" .gelyan-dev/p14e-retest5.log || echo "OK: zero leaked codes or emails"
   rm -f .gelyan-dev/p14e-retest5.log
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE IF EXISTS gelyan_p14e_retest5 WITH (FORCE);"
   ```

   ✅ Prints `OK: zero leaked codes or emails`, then `DROP DATABASE`.

## Retest after fix (fifth counter-review P14E-058 to P14E-062)

What changed:

- **P14E-058, P14E-060**: a minimum subtotal counts as a condition only above one minor unit of the channel currency (`0,01 €`), compared after rounding as the engine does. This holds in the Admin, the API and the database trigger `trg_sales_rules_integrity`.
- **P14E-058**: an active automatic 100 % rule with shipping is refused unless it has a product filter, whatever its minimum subtotal, minimum quantity, destinations or groups.
- **P14E-059**: an automatic rule is always public. *Personnelle* is disabled in that mode, and the API and `CHECK chk_sales_rules_automatic_is_public` refuse it.
- **P14E-061, P14E-062**: the older retests are marked historical, and the VAT test matrix keeps only the properties of the rules P1.4e accepts.

1. **Start the disposable stack (terminal 1).** Keep it open until step 6.

   ```bash
   GELYAN_DEV_DB=gelyan_p14e_retest6 GELYAN_DEV_LOG_FILE=.gelyan-dev/p14e-retest6.log npm run dev -- --fresh
   ```

   ✅ The storefront answers on `http://127.0.0.1:4200/` and the Admin on `http://127.0.0.1:8090/admin/`.

2. **A free automatic rule is refused, even with a minimum (browser).** Sign in at `http://127.0.0.1:8090/admin/login` with `owner@gelyan.local` / `OwnerPassword!2026`, then open `http://127.0.0.1:8090/admin/marketing/sales-rules/new`. Fill in:
   - name and label `Tout gratuit`;
   - *Mode de déclenchement* **Automatique**;
   - *Sous-total minimum éligible* `500`;
   - *Pourcentage* `100`;
   - tick *Appliquer aussi ce pourcentage aux frais de livraison*.

   Then click **Créer la règle**.

   ✅ Under *Pourcentage*: *« Une règle automatique à 100 % livraison comprise rendrait gratuit chaque panier qu’elle touche, même au-delà d’un minimum… »*. The rule is not created (P14E-058).

3. **A one-cent minimum is no condition (browser, same form).** Set *Pourcentage* to `20`, untick the shipping box, set *Sous-total minimum éligible* to `0,01`, press `Tab`, then click **Créer la règle**.

   ✅ The callout reads *Réduction annoncée : pas encore disponible* before saving. The save is refused with *« Les réductions annoncées au public (pourcentage ou montant par article, sans seuil) ne sont pas encore disponibles… »* (P14E-058, P14E-060).

4. **An automatic rule cannot be personal (browser, same form).** Open *Portée de l’annonce (Omnibus)*.

   ✅ *Personnelle (geste individuel)* is greyed out and cannot be picked while the mode is *Automatique* (P14E-059).

5. **The database refuses the same three rules whatever the writer (terminal 2).**

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14e_retest6" -c "INSERT INTO sales_rules (channel_id, name, label_i18n, is_active, valid_period, coupon_mode, announcement, priority, action_type, action_value, conditions) SELECT id, 'Soldes -20', '{}'::jsonb, TRUE, tstzrange(now(), NULL, '[)'), 'automatic', 'public', 900, 'percent', 20, '{\"min_subtotal\": \"0.001\"}'::jsonb FROM channels LIMIT 1;"
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14e_retest6" -c "INSERT INTO sales_rules (channel_id, name, label_i18n, is_active, valid_period, coupon_mode, announcement, priority, action_type, action_value) SELECT id, 'Offre -5', '{}'::jsonb, TRUE, tstzrange(now(), NULL, '[)'), 'automatic', 'personal', 901, 'fixed_cart', 5 FROM channels LIMIT 1;"
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14e_retest6" -c "INSERT INTO sales_rules (channel_id, name, label_i18n, is_active, valid_period, coupon_mode, announcement, priority, action_type, action_value, applies_to_shipping, conditions) SELECT id, 'Tout gratuit', '{}'::jsonb, TRUE, tstzrange(now(), NULL, '[)'), 'automatic', 'public', 902, 'percent', 100, TRUE, '{\"min_subtotal\": \"500\"}'::jsonb FROM channels LIMIT 1;"
   ```

   ✅ The three commands fail, in order:
   - `ERROR:  chk_sales_rules_no_announced_reduction: announced cart reductions are deferred to P1.4i`;
   - `ERROR:  new row for relation "sales_rules" violates check constraint "chk_sales_rules_automatic_is_public"`;
   - `ERROR:  chk_sales_rules_universal_free_automatic: an automatic 100 % rule with shipping needs a product filter`.

6. **Automated tests, then clean up.** Press `Ctrl+C` in terminal 1, then in terminal 2:

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "CREATE DATABASE gelyan_p14e_retest6b;"
   DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14e_retest6b" cargo test -p gelyan-core --test p1_4e_coupons -- --test-threads=4
   grep -E "OwnerPassword|owner@gelyan" .gelyan-dev/p14e-retest6.log || echo "OK: zero leaked emails"
   rm -f .gelyan-dev/p14e-retest6.log
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE IF EXISTS gelyan_p14e_retest6 WITH (FORCE);" -c "DROP DATABASE IF EXISTS gelyan_p14e_retest6b WITH (FORCE);"
   ```

   ✅ `25 passed`, including:
   - `p2_announced_reductions_are_refused_until_p1_4i`: thresholds of `0.01`, `0.001` and `0.004` are refused by the service, by `INSERT` and by `UPDATE`; automatic rules declared personal are refused by the service and by `CHECK`; `150` is accepted;
   - `p14e033_universal_free_automatic_rule_is_refused`: minimums of `500` and `0.01`, three items, and activating a draft are all refused, while an included or excluded SKU is accepted, in Rust and in SQL.

   Then `OK: zero leaked emails`, and two `DROP DATABASE`.

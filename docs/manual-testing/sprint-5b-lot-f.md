# Sprint 5b Lot F — Admin Settings & Tax

Run the commands from the repository root with native PostgreSQL 18, Meilisearch Community Edition,
Rust, Node.js, and Google Chrome. The automated checks use `gelyan_5b_lot_f_checks` and
`gelyan_lot_f_e2e`. The browser walkthrough uses `gelyan_dev` in a separate PostgreSQL cluster.

1. **Run the full check suite** on the provisioned local PostgreSQL cluster.

   ```bash
   PGPASSWORD=gelyan_migrator_dev psql -h 127.0.0.1 -U gelyan_migrator -d postgres -X -v ON_ERROR_STOP=1 -c 'CREATE DATABASE gelyan_5b_lot_f_checks'
   DATABASE_URL=postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_5b_lot_f_checks E2E_DB=gelyan_lot_f_e2e ./scripts/check-all.sh
   ```

   ✅ The script prints `ALL DEFINITION-OF-DONE CHECKS PASSED.` Playwright checks all six
   Configuration pages for reflow and axe WCAG 2.1 AA violations at 375 and 1280 px.

2. **Start the disposable demo stack** in a separate terminal. Keep it open.

   ```bash
   (
     set -eu
     GELYAN_LOT_F_DIR=$(mktemp -d /tmp/gelyan-lot-f.XXXXXX)
     GELYAN_LOT_F_PG_BIN=$(pg_config --bindir)
     trap '"$GELYAN_LOT_F_PG_BIN/pg_ctl" -D "$GELYAN_LOT_F_DIR/pg" -m fast stop >/dev/null 2>&1 || true' EXIT
     "$GELYAN_LOT_F_PG_BIN/initdb" -D "$GELYAN_LOT_F_DIR/pg" -U postgres --auth=trust >/dev/null
     "$GELYAN_LOT_F_PG_BIN/pg_ctl" -D "$GELYAN_LOT_F_DIR/pg" -l "$GELYAN_LOT_F_DIR/postgres.log" -o "-h 127.0.0.1 -p 55433 -k $GELYAN_LOT_F_DIR" -w start
     psql 'postgresql://postgres@127.0.0.1:55433/postgres' -X -v ON_ERROR_STOP=1 -f scripts/provision-postgres-dev.sql
     GELYAN_DEV_PG=127.0.0.1:55433 GELYAN_DEV_STATE_DIR="$GELYAN_LOT_F_DIR/dev" npm run dev -- --fresh --stripe-mock
   )
   ```

   ✅ Sign in to [Gelyan Admin](http://127.0.0.1:8090/admin/) with the super administrator demo
   credentials printed in the terminal. The [storefront](http://127.0.0.1:4200/) is available,
   the catalog is indexed, and Stripe runs against the local mock.

3. **Change the VAT regime and OSS settings** in [Fiscalité (TVA)](http://127.0.0.1:8090/admin/taxes).

   - Select « Franchise en base de TVA », then « Annuler ». Select it again and confirm.
   - Select the demo channel under « Réglages pour ». Turn on « Appliquer dès le premier euro la TVA
     du pays du client » and select « Même prix HT, TVA du pays du client ». Select « Enregistrer ».

   ✅ The old address redirects to « Fiscalité (TVA) ». Cancelling restores the previous radio
   selection. Confirming applies the franchise and its statutory mention. The OSS meter shows the
   server's totals and order count. The save bar counts two edits. The opt-in is saved globally and
   the price policy is saved for the selected channel.

4. **Schedule VAT and add a country** on the same page.

   - Select France, open « Programmer un changement de taux », choose « Taux normal » and
     « Particuliers », enter `19,5`, and pick the next available day from « À partir du ».
     Review the preview and select « Programmer ». Expand « Voir l'historique des taux ».
   - Select « + Ajouter un pays ». Enter `DE`, choose « Taux normal » and « Particuliers », name
     the rule `Taux normal Allemagne`, enter `19,0`, and save with today's date.
   - In Allemagne, add a new « Taux normal » rule for « Professionnels » starting tomorrow.
     Name it `Allemagne · professionnels` and enter `19,5`. Once it is listed under
     « Changements programmés », edit the rate to `18,5`, then delete the future rule.

   ✅ The preview shows the previous rate through 23:59 Paris time. The French rate grid keeps the
   current rate, and the new rate is shown under « Changements programmés ». There are no closed
   French rates yet. After saving the new rule, the Allemagne chip is selected and its rate is shown.
   The future standalone rule can be edited and removed before it takes effect.

5. **Inspect Stripe and protect pending changes** in [Paiements](http://127.0.0.1:8090/admin/settings).

   - Copy the Stripe webhook URL and check the snackbar. Open the Stripe secret dialog with
     « Définir » or « Remplacer », type `sk_test_lot_f_walkthrough` and apply it. Use « Annuler » in the save bar.
   - Edit the bank transfer expiry. Select the demo channel and choose « Rester sur la page » in
     the dialog. Use the save bar to discard the edit.

   ✅ The old address redirects to « Paiements ». The BOFiP notice and Stripe test status are
   shown. The copied URL is `http://127.0.0.1:8090/api/webhooks/v1/stripe`. The secret field starts
   empty and masked, and the page only shows that a replacement is pending. Declining a scope change
   preserves the current scope and pending value.

6. **Edit a shipping rate** in [Livraison](http://127.0.0.1:8090/admin/settings/shipping).

   - Select « + Ajouter un tarif » and remove the new row. Change the first row's « Prix » to
     `12,30` and save. Reload the page.

   ✅ The extra row is removed. The saved amount reloads as the API decimal string `12.30`.

7. **Inspect search, stores, extensions, and read-only access.**

   - In [Recherche](http://127.0.0.1:8090/admin/settings/search), find the indexing status, last
     synchronization, and pending tasks.
   - In [Boutiques & canaux](http://127.0.0.1:8090/admin/settings/stores), inspect the channel and
     follow the storefront's public address. Select « Vêtements » under the current root and save.
     Select the original root again and save to restore the demo tree.
   - Open [Extensions](http://127.0.0.1:8090/admin/settings/extensions). In a separate browser
     session, sign in with the demo operator account and open Fiscalité and Paiements.

   ✅ Search health comes from the live dashboard. The storefront link opens port 4200. Both
   changes of root are available and confirmed with a snackbar. Extensions has an explicit empty
   state. The operator can consult VAT and payment configuration in read-only mode.

8. **Enter comma decimals in the catalog** at [Nouveau produit](http://127.0.0.1:8090/admin/products/new).

   - Enter `Produit décimal Lot F`, SKU `LOT-F-DECIMAL`, page address `produit-decimal-lot-f`, and
     price `30,50`. Choose « Litre (l) » and enter `1,25` for « Contenance ». Save the draft.
   - Open the price, tier, and promotion dialogs. Set the base price to `32,00`, add a tier of
     `29,50` from 5 units, and start a promotion at `25,50`.

   ✅ The draft, quantity, and all three price changes save. The tier and promotion use the
   server's French display strings.

9. **Clean up.** Stop the demo terminal with Ctrl+C. Its exit trap stops the temporary PostgreSQL
   cluster. Remove the automated test databases.

   ```bash
   PGPASSWORD=gelyan_migrator_dev psql -h 127.0.0.1 -U gelyan_migrator -d postgres -X -v ON_ERROR_STOP=1 -c 'DROP DATABASE gelyan_5b_lot_f_checks' -c 'DROP DATABASE gelyan_lot_f_e2e'
   ```

   ✅ The development services stop and SQL prints `DROP DATABASE` twice.

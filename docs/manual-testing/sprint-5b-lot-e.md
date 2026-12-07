### Sprint 5b Lot E — Admin Catalog

Run the commands from the repository root. Automated checks use
`gelyan_5b_lot_e_checks` and `gelyan_lot_e_e2e`. The browser walkthrough runs
against a fresh `gelyan_dev` in a temporary PostgreSQL cluster on port 55432.

1. **Run the full check suite** on the provisioned local PostgreSQL 18 cluster.

   ```bash
   PGPASSWORD=gelyan_migrator_dev psql -h 127.0.0.1 -U gelyan_migrator -d postgres -X -v ON_ERROR_STOP=1 -c 'CREATE DATABASE gelyan_5b_lot_e_checks'
   DATABASE_URL=postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_5b_lot_e_checks E2E_DB=gelyan_lot_e_e2e ./scripts/check-all.sh
   ```

   ✅ The script prints `ALL DEFINITION-OF-DONE CHECKS PASSED.` Playwright checks the
   five Catalog routes and the open attribute drawer against axe WCAG 2.1 AA at 375 and 1280 px.

2. **Start the disposable demo stack** in a separate terminal. Keep it open.

   ```bash
   (
     set -eu
     GELYAN_LOT_E_DIR=$(mktemp -d /tmp/gelyan-lot-e.XXXXXX)
     GELYAN_LOT_E_PG_BIN=$(pg_config --bindir)
     trap '"$GELYAN_LOT_E_PG_BIN/pg_ctl" -D "$GELYAN_LOT_E_DIR/pg" -m fast stop >/dev/null 2>&1 || true' EXIT
     "$GELYAN_LOT_E_PG_BIN/initdb" -D "$GELYAN_LOT_E_DIR/pg" -U postgres --auth=trust >/dev/null
     "$GELYAN_LOT_E_PG_BIN/pg_ctl" -D "$GELYAN_LOT_E_DIR/pg" -l "$GELYAN_LOT_E_DIR/postgres.log" -o "-h 127.0.0.1 -p 55432 -k $GELYAN_LOT_E_DIR" -w start
     psql 'postgresql://postgres@127.0.0.1:55432/postgres' -X -v ON_ERROR_STOP=1 -f scripts/provision-postgres-dev.sql
     GELYAN_DEV_PG=127.0.0.1:55432 GELYAN_DEV_STATE_DIR="$GELYAN_LOT_E_DIR/dev" npm run dev -- --fresh
   )
   ```

   ✅ Open [Gelyan Admin](http://127.0.0.1:8090/admin/) and sign in with the super
   administrator demo account printed in the terminal. The
   [storefront](http://127.0.0.1:4200/) is available and the Catalog is indexed.

3. **Filter the product list** at [Produits](http://127.0.0.1:8090/admin/products).

   - Select « En ligne », search for `chaussure`, then select « Rupture » in the
     « Stock » menu. Use the browser's Back button.
   - Follow the shoe's product link or open its row action menu.

   ✅ The URL records the view, search term, and stock filter. Back restores the shoe.
   The published product menu offers « Voir sur la boutique » and « Archiver… ».

4. **Create and edit a draft** at [Nouveau produit](http://127.0.0.1:8090/admin/products/new).

   - Enter `Bonnet test catalogue`, SKU `LOT-E-MANUAL`, page address
     `bonnet-test-catalogue`, initial price `30,00`, and stock quantity `8`.
     Select « Enregistrer le brouillon » in « Médias ».
   - Choose a small PNG. Enter `Vue de face` as its alternative text and select
     « Envoyer ». Repeat with `Vue de dos`, then select « Monter » on the second image.
   - Enter a short description. Use the three pricing dialogs to set the base to
     `32,00`, add a break at 5 units for `29,00`, and start a promotion at `25,00`.
   - Select « Litre (l) » and enter `2` for the size. In « Conformité », enter
     `Atelier démo`, `12 rue du Démo, Paris`, and `fabricant@example.test` for the
     manufacturer. Turn on the withdrawal exclusion and choose
     « Bien réalisé sur mesure ou nettement personnalisé ». Save.
   - Change the name, click « Produits » in the breadcrumb, and select « Rester sur
     la page ». Use « Annuler » to restore the saved name. Change the draft SKU
     to `LOT-E-MANUAL-RENAMED` and save.

   ✅ The draft opens at `#media`. Each image requires alternative text, is encoded
   as WebP, and can be reordered from the keyboard with an announcement. The three
   pricing saves preserve the pending description and display `25,00 €` and the
   server's `-9,4 %` tier discount. The unit price updates to `12,50 € / l` after saving. The guard
   preserves the pending name, and the draft accepts the new SKU.

5. **Create, rename, move and delete a category** at
   [Catégories](http://127.0.0.1:8090/admin/categories).

   - Select « Vêtements » and confirm that « Supprimer la catégorie » is disabled.
     Select « Nouvelle catégorie », enter `Accessoires Lot E` and
     `accessoires-lot-e`, and save.
   - Change the address to `nouveaux-accessoires-lot-e` and save. Visit
     [the old address](http://127.0.0.1:4200/c/vetements/accessoires-lot-e).
   - Focus « Accessoires Lot E » in the tree. Use Alt+↑ if there is a sibling above
     it, or Alt+↓ if there is only one below. Press Alt+← and confirm « Déplacer ».
     Visit [the previous address](http://127.0.0.1:4200/c/vetements/nouveaux-accessoires-lot-e).
   - Delete this empty category and confirm. Follow « Configuration › Boutiques &
     canaux » to view the root selector.

   ✅ The original and moved addresses redirect to the new canonical path. The
   tree keeps the relevant branches open, and the snackbar reports the generated
   redirects. The empty category can be deleted. The root selector is in Settings.

6. **Create an attribute, undo a live toggle, and check read-only access** at
   [Attributs](http://127.0.0.1:8090/admin/attributes).

   - Create a « Liste » named `Finition Lot E`. Add `Brillant` and `Mat`, move
     `Mat` above `Brillant` with « Monter », and save.
   - Turn off « Filtre en boutique » for the new row. Select « Annuler » in the
     snackbar. Reopen the attribute and press Escape.
   - In « Jeux d’attributs », create `Jeu Lot E` containing « Finition Lot E ».
   - In a separate browser session, sign in with the demo operator account
     printed in the terminal and reopen « Attributs ».

   ✅ The code is generated as `finition_lot_e` and locks after saving. The
   values persist in the announced order. The filter saves immediately and
   « Annuler » restores it. Escape closes the drawer and returns focus to its
   trigger. The operator can consult the schema and cannot change it.

7. **Clean up.** Stop the demo terminal with Ctrl+C. Its exit trap stops the
   temporary PostgreSQL cluster. Remove the two automated test databases.

   ```bash
   PGPASSWORD=gelyan_migrator_dev psql -h 127.0.0.1 -U gelyan_migrator -d postgres -X -v ON_ERROR_STOP=1 -c 'DROP DATABASE gelyan_5b_lot_e_checks' -c 'DROP DATABASE gelyan_lot_e_e2e'
   ```

   ✅ The development services stop and the SQL command reports `DROP DATABASE` twice.

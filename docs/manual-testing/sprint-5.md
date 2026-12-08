# Sprint 5 — Gelyan Admin acceptance (`v0.3.1`, Lot G closure)

Global acceptance of the redesigned Admin: the automated gate (Vitest on every Admin page, the 4
Playwright Admin journeys, axe WCAG 2.1 AA + reflow at 375 and 1280 px on every Admin page, the
Sprint 4 storefront suite), then the same journeys by hand with a keyboard and at 200 % zoom.

Run every command from the repository root with native PostgreSQL 18, Meilisearch Community
Edition, Rust, Node.js and Google Chrome. The automated gate uses the disposable databases
`gelyan_s5_checks` and `gelyan_s5_e2e`; the browser walkthrough uses `gelyan_dev`, which
`npm run dev -- --fresh` drops and recreates (never the working `gelyan` database).

1. **Run the full Definition of Done gate** (≈ 15 min, the E2E stack starts on its own ports).

   ```bash
   PGPASSWORD=gelyan_migrator_dev psql -h 127.0.0.1 -U gelyan_migrator -d postgres -X -v ON_ERROR_STOP=1 -c 'CREATE DATABASE gelyan_s5_checks'
   ```

   ```bash
   DATABASE_URL=postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_s5_checks E2E_DB=gelyan_s5_e2e ./scripts/check-all.sh
   ```

   ✅ SQL prints `CREATE DATABASE`. The script ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.`;
   its Vitest step reports `23 passed` files / `134 passed` tests for `admin`, and its Playwright
   step reports `53 passed` (specs `01` → `10`, including `09-admin-journeys` and
   `10-admin-accessibility`).

2. **Replay only the new Admin E2E specs** with the browser trace on failure.

   ```bash
   E2E_DB=gelyan_s5_e2e npx playwright test -c e2e/playwright.config.ts 09-admin-journeys 10-admin-accessibility
   ```

   ✅ `18 passed`: the order / dashboard / Ctrl K journey, the bank transfer confirmation, the
   price change dialog, the VAT schedule with its `409` overlap message, then axe + reflow at 375
   and 1280 px on the login page (normal and error), dashboard, orders (« À traiter », « Toutes »,
   bulk bar), order detail (pending wire, contract dialog, « Autres actions »), Ctrl K palette,
   « Modifier le prix… » dialog and the mobile navigation drawer.

3. **Start the demo stack** in a separate terminal and keep it open.

   ```bash
   npm run dev -- --fresh --stripe-mock
   ```

   ✅ The terminal prints the demo credentials (`owner@gelyan.local` / `OwnerPassword!2026`), the
   API + Admin on `http://127.0.0.1:8090/admin/` and the storefront on `http://127.0.0.1:4200/`.

4. **Place a bank transfer order** (browser) on the
   [Hoodie Essentiel](http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir) page: « Ajouter au
   panier », « Passer la commande », e-mail `recette-s5@example.test`, any French address,
   « Colis suivi France », « Virement bancaire », accept the CGV and select « Commande avec
   obligation de paiement ».

   ✅ The confirmation page shows a reference `ORD-2026-000…` and the bank transfer instructions.
   Note the order number.

5. **Sign in and read the dashboard** at [Gelyan Admin](http://127.0.0.1:8090/admin/login) with
   `owner@gelyan.local` / `OwnerPassword!2026`.

   ✅ You land on `/admin/dashboard`: the « Mode démo actif » banner, « Bonjour Admin », the
   « À traiter » card listing your order with « Confirmer le virement », the three « Activité des
   7 derniers jours » tiles, « Seuil OSS UE 2026 », « Catalogue à surveiller » and « État des
   services ». The sidebar « Commandes » entry shows the gold counter.

6. **Search with the palette, keyboard only.** Press `Ctrl K`, type the order number, press `↓`
   if needed, then `Entrée`. Press `Ctrl K` again, type `KPG-HOODIE-001`, then `Échap`.

   ✅ The palette opens with the focus in the search field, groups « Commandes » / « Produits »,
   opens the order detail on `Entrée`, and `Échap` closes it and puts the focus back where it was.
   `Ctrl K` typed inside a text field does nothing.

7. **Confirm the bank transfer from « À traiter ».** Open
   [Commandes](http://127.0.0.1:8090/admin/orders), open your order, select « Confirmer la
   réception du virement », type the amount of the « Prochaine étape » alert with a comma (for
   example `55,90`), reference `VIR-E2E-S5G`, then « Confirmer le virement ».

   ✅ The list opens on the « À traiter » view. The button moves the focus to « Montant reçu ».
   After confirming: badges « Confirmée » / « Payée », the history shows « Paiement confirmé par
   virement » by « Admin Gelyan », « Voir l'instantané contractuel » opens a definition list (no
   JSON) that `Échap` closes. The sidebar counter is refreshed without reloading; the order now
   waits for « Préparer l'envoi », which still counts as an action to take.

8. **Change a price through the dialog.** Open
   [Produits](http://127.0.0.1:8090/admin/products), search `KPG-HOODIE-001`, open the product,
   select « Modifier le prix… » in « Prix », type `94,50` and « Enregistrer ».

   ✅ The dialog shows the immutable-change notice and the focus starts in « Nouveau prix TTC ».
   « Prix de vente courant » becomes `94,50 €`, « Historique des prix » lists `94,50 € TTC`,
   « Prix le plus bas sur 30 jours » stays filled, and no « Modifications non enregistrées » save
   bar appears.

9. **Schedule a VAT rate change.** Open
   [Fiscalité (TVA)](http://127.0.0.1:8090/admin/settings/tax), select « Programmer un changement
   de taux », choose « Taux réduit » and « Particuliers », type `7,0`, pick the 1st day of any
   later month in « À partir du », then « Programmer ». Repeat with `8` on a later date.

   ✅ Before saving, the info alert reads « Le taux de 5,5 % restera appliqué jusqu'au … à 23:59
   (heure de Paris), puis 7,0 % prendra le relais automatiquement. » « Changements programmés »
   then lists the change at `7 %`. The second schedule is refused inside the dialog with « Cette
   règle chevauche une période existante ou un changement est déjà programmé. »

10. **Keyboard, zoom and reflow check** (browser). On the dashboard, an order detail and the
    product page: navigate with `Tab` / `Maj+Tab` only, then zoom the browser to 200 %, then
    narrow the window to about 375 px wide and use « Ouvrir la navigation ».

    ✅ Every control shows a visible focus ring and is reachable in a logical order; dialogs trap
    the focus and `Échap` returns it to the button that opened them. At 200 % and 375 px no page
    scrolls horizontally (only wide data tables scroll inside their card); the navigation opens as
    a drawer, `Échap` closes it and gives the focus back to « Ouvrir la navigation ».

11. **Clean up.** Stop the demo terminal with `Ctrl+C`, then drop the gate databases.

    ```bash
    PGPASSWORD=gelyan_migrator_dev psql -h 127.0.0.1 -U gelyan_migrator -d postgres -X -v ON_ERROR_STOP=1 -c 'DROP DATABASE IF EXISTS gelyan_s5_checks' -c 'DROP DATABASE IF EXISTS gelyan_s5_e2e'
    ```

    ✅ The services stop and SQL prints `DROP DATABASE` twice.

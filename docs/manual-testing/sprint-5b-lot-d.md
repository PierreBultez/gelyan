### Sprint 5b Lot D — Admin Sales

Run these steps from the repository root on the Lot D branch. Use the dedicated
`gelyan_5b_lot_d_checks` database for the automated gate and the disposable `gelyan_dev` stack
for the browser scenarios.

1. **Run the full check suite** in a terminal.

   ```bash
   (
     read -rsp 'Password for the local gelyan_migrator role: ' GELYAN_LOT_D_DB_PASSWORD || exit
     printf '\n'
     export PGPASSWORD="$GELYAN_LOT_D_DB_PASSWORD"
     psql 'postgresql://gelyan_migrator@127.0.0.1:5432/postgres' -X -v ON_ERROR_STOP=1 -c 'CREATE DATABASE gelyan_5b_lot_d_checks' &&
       DATABASE_URL='postgresql://gelyan_migrator@127.0.0.1:5432/gelyan_5b_lot_d_checks' ./scripts/check-all.sh
   )
   ```

   ✅ The script prints `ALL DEFINITION-OF-DONE CHECKS PASSED.` It covers Rust, PostgreSQL,
   OpenAPI and Orval, license checks, strict Angular builds, Vitest, SSR hydration, and
   Playwright. The Sales pages pass axe WCAG 2.1 AA at 375 px and 1280 px.

2. **Start the disposable demo stack** in a terminal and keep it open.

   ```bash
   npm run dev -- --fresh
   ```

   ✅ The Admin is available at [http://127.0.0.1:8090/admin/](http://127.0.0.1:8090/admin/) and
   the storefront at [http://127.0.0.1:4200/](http://127.0.0.1:4200/). Sign in to the Admin with
   the super administrator demo account printed in the terminal. The dashboard displays « Mode démo actif »
   and « Rien à traiter. Les nouvelles commandes apparaîtront ici. ».

3. **Create two bank-transfer orders** in the browser.

   - Add one [Hoodie Essentiel Kopang — Noir](http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir)
     to the cart. Go to checkout.
   - Enter Camille Moreau, `ventes-a@example.test`, 12 rue des Fjords, 35000 Rennes. Choose
     « Colis suivi France », select « Virement bancaire », accept the terms, and submit.
   - Repeat with `ventes-b@example.test`. Keep both order numbers from the confirmation pages.

   ✅ Each confirmation displays an order number and bank-transfer instructions. The amount due
   for each order is 95,80 €.

4. **Open an order that requires action**.

   - Reload [the dashboard](http://127.0.0.1:8090/admin/dashboard). Check the seven-day
     activity, latest orders, OSS threshold, catalog watchlist, and service status.
   - Select « Confirmer la réception » for the older order.
   - Expand « Détail de la TVA par taux ». Open « Voir l'instantané contractuel », then press
     Escape.

   ✅ The queue and sidebar show two tasks. The link opens the order at `#payment-panel` and
   focuses « Montant reçu ». At 20 %, the VAT breakdown shows 79,83 € taxable and 15,97 € VAT.
   The contract dialog displays labeled fields and returns focus to its opener.

5. **Use the views, filters, order navigation, and CSV export**.

   - Open [Commandes](http://127.0.0.1:8090/admin/orders). Confirm that « À traiter » is
     selected. Switch to « Toutes » and open the newer order. Follow « Commande suivante » to
     the older order, then « Commande précédente » back. Use « Commandes » in the breadcrumb.
   - When the rows are visible, search for `ventes-a@example.test` and select « Exporter (CSV) ».
     Use browser Back to restore the previous search state.
   - Choose « Paiement attendu » under « Paiement », « Non expédiée » under « Expédition », then
     « Aujourd'hui » under « Période ». Open « Plage personnalisée », select today's date twice
     in the calendar, and select « Appliquer ». Remove the payment chip and clear all filters.
   - Select the older order's checkbox. Use « Exporter » in the selection bar, then
     « Désélectionner ».

   ✅ The addresses encode the view, search, payment, fulfillment, and Paris calendar bounds.
   Back restores the list, and the navigation arrows follow its sort. Both downloads are named
   `commandes-gelyan.csv`, begin with bytes `EF BB BF`, and contain the older order alone.

6. **Publish a note, suspend and resume, then confirm payment**.

   - Open the older order. Publish « Adresse vérifiée avec le client. » under « Historique et notes ».
   - Use « Autres actions » → « Suspendre la commande… ». Enter « Adresse à contrôler » and confirm.
     After the « Suspendue » badge appears, use « Autres actions » → « Lever la suspension ».
   - Enter `95,80` in « Montant reçu » and `DEMO-ENCAISSE-1` in « Référence bancaire ». Select
     « Confirmer le virement ».

   ✅ The note is displayed with its author, « Admin Gelyan », in the timeline. The suspension
   requires a reason. The order is confirmed and paid after settlement, and the timeline records
   the bank transfer.

7. **Cancel the other order, then record and settle a late bank transfer**.

   - Open the newer order. Use « Autres actions » → « Annuler la commande… », enter
     « Virement non reçu », and confirm. Read the dialog's reserved-stock release explanation.
   - In « Virement reçu après annulation », enter `95,80` and reference `DEMO-TARDIF-1`.
     Select « Enregistrer le virement » and confirm.
   - Select « Marquer remboursé » in the header to focus the refund row. Select its button,
     enter `DEMO-RETOUR-1`, and confirm.

   ✅ The sidebar badge updates immediately to one task after cancellation, two when the late
   payment creates a refund task, and one after settlement. The order remains « Annulée » and
   the refund is displayed as « Remboursé ».

8. **Verify the operator's payment permissions**.

   - In a separate browser session, sign in at
     [http://127.0.0.1:8090/admin/](http://127.0.0.1:8090/admin/) with the operator demo account
     printed in the terminal. Open the newer order from « Annulées ».

   ✅ The operator can consult the canceled order and the refund. Recording and settlement
   controls are restricted to the privileged roles.

9. **Clean up**. Stop the demo terminal with Ctrl+C, then remove the disposable check database.

   ```bash
   psql 'postgresql://gelyan_migrator@127.0.0.1:5432/postgres' -W -X -v ON_ERROR_STOP=1 -c 'DROP DATABASE gelyan_5b_lot_d_checks'
   ```

   ✅ The check database is removed. The next fresh demo startup recreates `gelyan_dev`.

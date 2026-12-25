# Buttons stuck on a silent or failing API — manual test

The order button must come back when the shop settings never answer, and the add-to-cart button must
come back after a detour by a product page that failed.

1. Start the demo stack on its own disposable database and state directory (both created again on each run):

   ```bash
   GELYAN_DEV_DB=gelyan_stuck_buttons GELYAN_DEV_STATE_DIR=/tmp/gelyan-stuck-buttons npm run dev -- --fresh
   ```

   ✅ `Gelyan is running`.

2. In Chrome, open <http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir>, click **Ajouter au panier**.
   ✅ The cart opens with the hoodie.

3. Open the developer tools (F12), **Console** tab, and paste this line: the shop settings never answer any more.

   ```js
   window.realFetch = window.fetch; window.fetch = (u, o) => String(u?.url ?? u).includes('/bootstrap') ? new Promise((_, no) => (o?.signal ?? u.signal)?.addEventListener('abort', () => no(new DOMException('aborted', 'AbortError')))) : window.realFetch(u, o);
   ```

4. Without reloading, click **Passer la commande**. Fill in the form (postcode `35000`, city `Rennes`), choose
   « Colis suivi France » and « Virement bancaire », accept the terms, then click
   **Commande avec obligation de paiement**.
   ✅ The button is busy for about 8 seconds, then « Conditions de vente non vérifiées » appears with
   « Réessayer ». The form is kept, the button can be used again and no order was sent.

5. Click **Réessayer** and wait 10 seconds.
   ✅ The message is still there, the form too.

6. Paste this line in the console (the shop answers again), then click **Réessayer**.

   ```js
   window.fetch = window.realFetch;
   ```

   ✅ The message leaves and no order is sent by itself.

7. Click **Commande avec obligation de paiement**.
   ✅ The confirmation page opens with an order number.

8. Open <http://127.0.0.1:8090/admin/products>, sign in with the Owner account printed by the stack, search
   `KPG-HOODIE-001` and open **Hoodie Essentiel Kopang — Noir**. In **À porter avec**, search `KPG-SHOE-002` and add
   the shoe.
   ✅ The shoe is listed in the card.

9. Open <http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir> again and paste this line in the console: adds take
   1.2 seconds, and the next product page fails.

   ```js
   window.realFetch = window.fetch; window.fetch = async (u, o) => { const url = String(u?.url ?? u); if (url.includes('/cart/items')) await new Promise((r) => setTimeout(r, 1200)); return url.includes('/resolve') && !url.includes('hoodie-essentiel-kopang-noir') ? new Response(null, { status: 503 }) : window.realFetch(u, o); };
   ```

10. Click **Ajouter au panier** and, at once, the shoe of « À porter avec ».
    ✅ « Produit momentanément indisponible ». The page stays there: the cart does not open.

11. Wait 2 seconds, then click Back in Chrome.
    ✅ The hoodie is shown and the button says « Ajouter au panier », not « Ajout en cours… ».

12. Click **Ajouter au panier**.
    ✅ The cart opens.

13. Stop the stack with Ctrl+C.

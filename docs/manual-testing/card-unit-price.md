# Unit price on product cards — manual test

Product cards show the price per litre, kilogram or metre, like the product page. A product sold by the piece or the pair shows none.

1. Start the demo shop on its own disposable database (dropped and created again on each run):

   ```bash
   GELYAN_DEV_DB=gelyan_cardunit GELYAN_DEV_STATE_DIR=.gelyan-dev/cardunit npm run dev -- --fresh
   ```

   ✅ `Gelyan is running`.

2. Open <http://localhost:4200/c/entretien>.
   ✅ The card *Lessive Délicate Bio 500 ml* shows `11,00 € TTC`, then `soit 22,00 € / l`: the promotional price of a 500 ml bottle. The workshop, sold by the piece, shows no such line.

3. Open <http://localhost:4200/recherche?q=lessive>.
   ✅ Same card, same line.

4. Open <http://localhost:4200/c/vetements/hauts-hoodies>.
   ✅ No card shows « soit … ».

5. Sign in on <http://localhost:8090/admin/login> with `owner@gelyan.local` / `OwnerPassword!2026`. In <http://localhost:8090/admin/products>, search for `Hoodie Essentiel Kopang — Noir` and open it. Under **À porter avec**, search for `lessive` and add *Lessive Délicate Bio 500 ml*.
   ✅ The product is in the list.

6. Open <http://localhost:4200/p/hoodie-essentiel-kopang-noir>.
   ✅ Under *À porter avec*, the card shows `soit 22,00 € / l`. The hoodie's own page still shows its price per piece.

7. Press Ctrl+C in the terminal.
   ✅ Everything stops.

The automated journeys (`npm run test:e2e -- 31-card-unit-price`, `3 passed`) also cover the home page, 375 and 1280 px, and axe.

## Retest after fix (red CI on 25 December 2026)

The first image of a page could use the system fonts, then move when the style sheet arrived. With the shop of step 1 running:

1. Check that the style sheet now comes before the first image:

   ```bash
   curl -s http://localhost:4200/ | grep -o '<link[^>]*stylesheet[^>]*>'
   ```

   ✅ One line, without `media="print"`.

2. Replay step 2.
   ✅ Same result as before.

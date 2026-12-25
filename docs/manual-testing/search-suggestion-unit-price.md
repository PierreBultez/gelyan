# Unit price in search suggestions — manual test

The suggestions under the search field show the price per litre, kilogram or metre, like the product cards. A product sold by the piece or the pair shows none.

1. Start the demo shop on its own disposable database (dropped and created again on each run):

   ```bash
   GELYAN_DEV_DB=gelyan_suggestunit GELYAN_DEV_STATE_DIR=.gelyan-dev/suggestunit npm run dev -- --fresh
   ```

   ✅ `Gelyan is running`.

2. Open <http://localhost:4200/> and type `lessive` in the search field, without pressing Enter.
   ✅ *Lessive Délicate Bio 500 ml* shows `11,00 €`, with `soit 22,00 € / l` below it.

3. Replace the text with `hoodie`.
   ✅ The suggestions show a price, and no « soit … » line: these products are sold by the piece.

4. Narrow the window to 375 px (F12, then the phone icon) and type `lessive` again.
   ✅ The price and `soit 22,00 € / l` stay on one line each, inside the list. The page does not scroll sideways.

5. Sign in on <http://localhost:8090/admin/login> with `owner@gelyan.local` / `OwnerPassword!2026`. In <http://localhost:8090/admin/products>, open *Lessive Délicate Bio 500 ml*, and under **Prix** change **Contenance** from `500` to `250`, then **Enregistrer**. Wait one minute (the browser keeps a search answer for 60 seconds), reload <http://localhost:4200/> and type `lessive` again.
   ✅ The suggestion shows `soit 44,00 € / l`.

6. In a second terminal, check the version of the indexed documents:

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_suggestunit" -Atc "SELECT DISTINCT document_schema FROM search_index_states"
   ```

   ✅ `3`.

7. Press Ctrl+C in the first terminal.
   ✅ Everything stops.

**Upgrading an existing shop.** Documents indexed before this version have no unit price. The server queues the reindex by itself when it starts; until it ends, suggestions show the price alone and the filters keep working. An automated test covers this case (`an_upgrade_adds_the_unit_price_without_losing_the_filters`).

The automated journeys (`npm run test:e2e -- 31-card-unit-price`, `5 passed`) also cover 375 and 1280 px, and axe.

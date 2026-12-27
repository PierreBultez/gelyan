# Sprint P1.5c — Catalogue and installation

This list runs locally with the disposable database `gelyan_dev`, native PostgreSQL 18, Meilisearch CE, the Admin on `http://localhost:8090/admin` and the storefront on `http://localhost:4200`. Port `8080` is not used.

You need PostgreSQL 18 with the development roles, Meilisearch CE, Rust/Cargo and the npm packages. Every command runs from the repository root. Your photos stay in `var/demo-assets/originals/`: no command below changes that folder.

The photo pack is not published before P1.5d. Steps 4 and 5 make a provisional one from your photos.

1. **Build the CLI and the SDKs (terminal 1).**

   ```bash
   npm run -s sdk:build && cargo build -q -p gelyan-cli && python3 scripts/build-demo-brief.py --check
   ```

   ✅ Ends with `100 products, 276 photos, 0 to generate`.

2. **Check your photos (terminal 1).**

   ```bash
   target/debug/gelyan-cli demo check-photos --dir var/demo-assets/originals
   ```

   ✅ `"valid": 276`, and every list is empty.

3. **The full demo is refused until the pack exists (terminal 1).**

   ```bash
   target/debug/gelyan-cli demo install
   ```

   ✅ An error says that the photo pack is not published yet and names `--without-photos` and `--photos`. Nothing is written.

4. **Make a provisional pack (terminal 1).** About eight minutes: every photo is resized and encoded.

   ```bash
   mkdir -p var/cache/demo-assets && target/debug/gelyan-cli demo pack-photos --dir var/demo-assets/originals --out var/cache/demo-assets/provisional.tar.zst | grep -E '"photos"|size_bytes|sha256'
   ```

   ✅ `"photos": 276`, a size of about 208 MB and a SHA-256.

5. **Start the shop with this pack (terminal 1).** This erases `gelyan_dev`. Keep the terminal open until step 14.

   ```bash
   npm run dev -- --fresh --photos var/cache/demo-assets/provisional.tar.zst
   ```

   ✅ Ends with `Gelyan is running — Ctrl+C to stop everything`, then `Photos: 275 installed`. The 276th is the sharing image, used from P1.5d.

6. **Read the report (terminal 2).**

   ```bash
   grep -E '"(products|variants|pages|coupon_code|coupon_starts_at|photos_installed|media_bytes|duration_seconds)"' .gelyan-dev/demo-install.json
   ```

   ✅ 100 products, 598 variants, 3 pages, `KOPANG10` with a start date in about a month, 275 photos, about 251 million bytes, less than a minute.

7. **Walk the shop (browser, 1280 px, then 375 px).** Open `http://localhost:4200/`, then `http://localhost:4200/c/homme`.

   ✅ Home: the campaign, four departments with a photo, eight new products, the editorial band. *Homme*: 36 products with their photo and their colour swatches. The *Démo* banner is on every page.

8. **One photo per colour (browser).** Open `http://localhost:4200/p/hoodie-kveld`. Choose each colour, then *Vert forêt* and *XL*, then *XXL*.

   ✅ The photo follows the colour. *Vert forêt / XL* is out of stock and another colour is offered. *XXL* costs 94,90 €.

9. **Promotions and their reference price (browser).** Wait two minutes after the start of step 5: the server first records the price history, and shows no reference before. Then open `http://localhost:4200/p/veste-fjell-en-toile-ciree`, `http://localhost:4200/p/col-roule-vinter` and `http://localhost:4200/p/lessive-vask-pour-laine-500-ml`.

   ✅
   - Fjell, once a colour and a size are chosen: 159,00 € instead of 189,00 €, −15 %.
   - Vinter, once a size is chosen: only *Rouille* is on sale, 79,00 € instead of 99,00 €.
   - Vask: 11,00 €, reference 12,00 € (an earlier promotion, not the list price of 14,50 €), 22,00 € per litre.

   Before a size is chosen, Fjell and Vinter show the sale price alone. This is the rule since P1.1: a parent shows a reduction only when one variant alone has the lowest price.

10. **Other special cases (browser).** Open `http://localhost:4200/p/chemise-bjork-en-flanelle-de-laine`, `http://localhost:4200/p/pull-take-en-mohair`, `http://localhost:4200/p/ceinture-ask-gravee-a-vos-initiales` and `http://localhost:4200/p/lookbook-nord`.

    ✅
    - Bjørk: 89,90 €, 84,90 € from 3, 79,90 € from 6. *Rouille* shows the rust shirt, *Gris granit* the grey one and a close-up of its fabric.
    - Tåke: every size is out of stock.
    - Belt: once a size is chosen, no right of withdrawal, with the reason. The text asks for the initials through the contact form.
    - Lookbook: 18,00 €, VAT at 5,5 %.

11. **An order without shipping (browser).** Open `http://localhost:4200/p/atelier-en-ligne-stell-entretenir-la-laine-et-le-cuir`, click **Ajouter au panier**, then **Passer la commande**.

    ✅ 35,00 €, *Article immatériel — aucune livraison requise.* The checkout asks for a billing address only.

12. **Search and pages (browser).** Search `casqette` (with the mistake). Then open `http://localhost:4200/notre-histoire`, `http://localhost:4200/guide-des-tailles` and `http://localhost:4200/aide/livraison-retours`.

    ✅ The search finds *Casquette Vind en laine*. *Notre histoire* says that Kopang is fictional and that its photos were generated by AI with Nano Banana 3.

13. **A second installation is refused (terminal 2).**

    ```bash
    target/debug/gelyan-cli --database-url postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev demo install --without-photos
    ```

    ✅ `refusing to run demo install on a non-empty database`. The shop is unchanged.

14. **The demo without photos (terminal 1).** Stop the stack with Ctrl+C, then start it again. It erases `gelyan_dev`.

    ```bash
    npm run dev -- --fresh
    ```

    ✅ A clear warning says that this shop has no photos and how to add yours. `http://localhost:4200/c/homme` shows grey empty slots, no broken image.

15. **A shop without products (terminal 1).** Stop with Ctrl+C, then:

    ```bash
    npm run dev -- --fresh --blank
    ```

    ✅ `http://localhost:4200/` opens without any product. Stop with Ctrl+C when you are done.

The coupon `KOPANG10` cannot be tried on the first day: an announced reduction needs 30 recorded days of prices. The test `the_coupon_waits_for_thirty_recorded_days_then_reduces_accessories` moves the clock and proves it.

## Retest after fix (CI run and review findings P15C-001 to P15C-007)

The first CI run failed on two Playwright tests that a slow machine makes fail. The review then found
six defects, fixed with the width of a button of the contact page, and a second review one more
(step 3). The steps marked « erases » remove `gelyan_dev`. Step 3 uses the pack made in step 4 above.

1. **Unusable photos no longer cost the database (terminal 1).**

   ```bash
   echo damaged > /tmp/gelyan-bad-pack.tar.zst; npm run dev -- --fresh --photos /tmp/gelyan-bad-pack.tar.zst
   ```

   ✅ `these photos cannot be used (see the message above): nothing was erased`.

2. **Ctrl+C leaves no half-made shop (terminal 1, erases).** Press Ctrl+C as soon as `photos: 20/276` shows.

   ```bash
   npm run dev -- --fresh --photos var/demo-assets/originals
   ```

   ✅ `database gelyan_dev was not completely filled: it was removed`.

3. **Two runs at once never remove each other's database (terminal 1; temporary database `gelyan_race`).** The first command plays the second run: it creates the database while the photos are being checked.

   ```bash
   (sleep 3; psql postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres -qc 'CREATE DATABASE gelyan_race') & GELYAN_DEV_DB=gelyan_race GELYAN_DEV_STATE_DIR=/tmp/gelyan-race npm run dev -- --no-build --photos var/cache/demo-assets/provisional.tar.zst
   ```

   ✅ It stops on `database "gelyan_race" already exists`, without `it was removed`.

4. **The other database is still there (terminal 1).**

   ```bash
   psql postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres -c 'DROP DATABASE gelyan_race'
   ```

   ✅ `DROP DATABASE`: it existed, and is now cleaned up.

5. **A page of the merchant is never overwritten (terminal 1, erases).**

   ```bash
   npm run dev -- --fresh --blank
   ```

   Open `http://localhost:8090/admin/`, sign in as `owner@gelyan.local` / `OwnerPassword!2026`, then write and publish the page *Livraison et retours* in *Contenu › Pages*.

6. **The demo is refused (terminal 2).**

   ```bash
   target/debug/gelyan-cli --database-url postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev demo install --without-photos
   ```

   ✅ `refusing to run demo install on a non-empty database`. Your page is unchanged.

7. **The contact page fits a phone (browser, 375 px).** Open `http://localhost:4200/aide/contact`.

   ✅ *Télécharger les coordonnées du médiateur* is on two lines. The page does not scroll sideways.

8. **Automatic tests (terminal 2, Ctrl+C in terminal 1 first; disposable `gelyan_e2e` database).**

   ```bash
   npm run test:e2e -- tests/10- tests/11- tests/23- tests/25-
   ```

   ✅ No failed test.

## Retest after fix (276 photos)

The owner supplied the last 44 photos on 26 December 2026: 43 close-ups and the rust Bjørk shirt. The
code that installs photos did not change. Step 3 erases `gelyan_dev`.

1. **All photos are accepted (terminal 1).**

   ```bash
   cargo build -q -p gelyan-cli && target/debug/gelyan-cli demo check-photos --dir var/demo-assets/originals
   ```

   ✅ `"valid": 276`, and every list is empty.

2. **Make the pack again (terminal 1).** About eight minutes. `--allow-missing` is no longer needed.

   ```bash
   target/debug/gelyan-cli demo pack-photos --dir var/demo-assets/originals --out var/cache/demo-assets/provisional.tar.zst | grep -E '"photos"|size_bytes|sha256'
   ```

   ✅ `"photos": 276`, 208,471,926 bytes and a SHA-256.

3. **Start the shop with this pack (terminal 1, erases).**

   ```bash
   npm run dev -- --fresh --photos var/cache/demo-assets/provisional.tar.zst
   ```

   ✅ `Photos: 275 installed`, less than a minute after the database is created.

4. **The rust Bjørk (browser, 1280 px, then 375 px).** Open `http://localhost:4200/p/chemise-bjork-en-flanelle-de-laine` and choose *Rouille*, then *Gris granit*.

   ✅ *Rouille* shows a rust shirt with two chest pockets. *Gris granit* shows the grey shirt, and its close-up in the gallery.

5. **The new close-ups (browser, same widths).** Open `http://localhost:4200/p/hoodie-kveld`, `http://localhost:4200/p/bottes-fjord-en-cuir-gras`, `http://localhost:4200/p/jupe-skog-en-tweed` and `http://localhost:4200/p/mug-leire-en-gres`.

   ✅ Each gallery ends with a close-up of the material. No empty slot, no broken image, no sideways scroll.

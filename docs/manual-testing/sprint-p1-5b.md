# Sprint P1.5b — Home, menu and product page

This list runs locally with the disposable database `gelyan_dev`, native PostgreSQL 18, Meilisearch CE, the Admin on `http://localhost:8090/admin` and the storefront on `http://localhost:4200`. Port `8080` is not used.

You need PostgreSQL 18 with the development roles, Meilisearch CE, Rust/Cargo, the npm packages and ImageMagick (`magick`). Every command runs from the repository root.

Catalogue pages may stay up to one minute in the browser cache. After a change in the Admin, reload the shop page (F5).

1. **Start the disposable stack (terminal 1).** Keep this terminal open until step 14.

   ```bash
   npm run dev -- --fresh
   ```

   ✅ Ends with `Gelyan is running — Ctrl+C to stop everything`.

2. **Create three small test images (terminal 2).** Your own `site__*.jpg` photos work too.

   ```bash
   mkdir -p .gelyan-dev/p15b && magick -size 1500x1000 gradient:'#46505a'-'#c9b79c' .gelyan-dev/p15b/campagne.png && magick -size 800x1000 gradient:'#1e4d3a'-'#c9b79c' .gelyan-dev/p15b/campagne-mobile.png && magick -size 2520x1080 gradient:'#2f3b45'-'#8a8a85' .gelyan-dev/p15b/bandeau.png && ls .gelyan-dev/p15b
   ```

   ✅ Lists `bandeau.png  campagne-mobile.png  campagne.png`.

3. **The menu, with the keyboard (browser, window at least 1280 px wide).** Open `http://localhost:4200/`. Press Tab until the arrow next to **Vêtements**, press Enter, press Tab once, then Escape.

   ✅ The menu shows *Vêtements*, *Éditions & Livres*, *Entretien textile*. Nothing opens when the mouse only passes over it. Enter opens *Hauts & Hoodies*, *Chaussures*, *Pulls*. Escape closes the list and the focus is back on the arrow. A click on **Vêtements** itself opens its page.

4. **The menu on a phone (browser).** Open `http://localhost:4200/` in a window 375 px wide (device toolbar of the browser). Open the menu, then the arrow next to **Vêtements**. Press Escape twice.

   ✅ The sub-categories appear under *Vêtements*. The first Escape closes them, the second closes the menu.

5. **Fill the home page (browser).** Open `http://localhost:8090/admin/login`, sign in with `owner@gelyan.local` / `OwnerPassword!2026`, then open `http://localhost:8090/admin/content/home`. Add the images one after the other: wait for each to appear.
   - Switch on **Afficher la campagne**. Set *Image large* to `.gelyan-dev/p15b/campagne.png`, *Image mobile* to `.gelyan-dev/p15b/campagne-mobile.png`, *Texte alternatif de l'image* to `Dégradé gris`, *Titre de la campagne* to `Taillé pour le froid`, the first link to `Voir la collection` and `/c/vetements`.
   - Switch on **Afficher le bandeau**. Set *Image du bandeau* to `.gelyan-dev/p15b/bandeau.png` and *Titre du bandeau* to `Notre atelier`. Leave its text empty.
   - Click **Enregistrer**.

   ✅ *Page d'accueil enregistrée.*

6. **The visitor sees it (browser).** Open `http://localhost:4200/` at 1280 px, then at 375 px.

   ✅
   - At 1280 px: campaign (grey image), departments, new products, band.
   - At 375 px: the campaign text comes first, then the green mobile image. The band is hidden because it has no text.
   - The page does not move while it loads.

7. **Change the layout (browser).** On `http://localhost:8090/admin/content/home`, choose **Catalogue** and click **Enregistrer**. Reload `http://localhost:4200/`. Do it again with **Histoire**.

   ✅ *Catalogue*: new products, departments, campaign, band. *Histoire*: campaign, band, departments, new products.

8. **Hide a category (browser).** On `http://localhost:8090/admin/categories`, click **Éditions & Livres**, switch off **Afficher dans le menu de la boutique** and click **Enregistrer**. Reload `http://localhost:4200/`, then open `http://localhost:4200/page-absente`.

   ✅ *Éditions & Livres* is gone from the header, the home tiles, the footer and the 404 page.

9. **« À porter avec » (browser).** On `http://localhost:8090/admin/products`, open **Pull marin Kopang** (SKU `KP-PULL-MARIN`, the parent product). In **À porter avec**, search `KPG` and add *Chaussure Toile d'Été — Écru*, then *Lookbook Printemps-Été — Édition Imprimée*. Open `http://localhost:4200/p/pull-marin-kopang`, then `http://localhost:4200/p/lookbook-printemps-ete-edition-imprimee`.

   ✅ The first page ends with **À porter avec**: the shoe, then the Lookbook. The second page shows the title *Lookbook Printemps-Été — Édition Imprimée*, without such a section.

10. **No second call (browser).** Open the developer tools, tab **Network**, type `api/store` in the filter and reload `http://localhost:4200/`.

    ✅ No request to `/home` or `/bootstrap`: the page uses what the server sent. Your first click to another page then asks for `/bootstrap` once, to get the current settings.

11. **The server sends the full page, without a cookie (terminal 2).**

    ```bash
    curl -s -D - http://localhost:4200/ | grep -oiE '^set-cookie.*|^cache-control.*|data-section="[a-z_]+"'
    ```

    ✅ Prints one `cache-control` line, then `campaign`, `editorial`, `departments` and `new_products`. No `set-cookie`.

12. **`featured_products` is gone (terminal 2).**

    ```bash
    curl -s http://localhost:8090/api/store/v1/bootstrap | grep -c featured_products
    ```

    ✅ Prints `0`.

13. **A shop without content (browser).** On `http://localhost:8090/admin/content/home`, switch the four sections off and click **Enregistrer**. Reload `http://localhost:4200/`.

    ✅ The page shows the name *Boutique France*, then the new products.

14. **Stop the stack and clean up.** Press Ctrl+C in terminal 1, then run in terminal 2:

    ```bash
    rm -r .gelyan-dev/p15b
    ```

    ✅ No message.

15. **One part of the API fails (terminal 2).** The script starts the shop in front of a fake API and makes `/home`, `/bootstrap`, then both fail. It also starts the shop behind a simulated HTTPS proxy.

    ```bash
    npm run test:ssr-smoke
    ```

    ✅ Shows `✓ Home page stays usable without /home or /bootstrap, and is not cached`, `✓ Transferred answers follow X-Forwarded-Proto from a trusted proxy only`, and ends with `ALL SSR HYDRATION SMOKE CHECKS PASSED.`

16. **Automated journeys of the sprint (terminal 2).** Three minutes; needs `openssl`; uses its own database `gelyan_e2e`.

    ```bash
    GELYAN_E2E_PREBUILT=1 npx playwright test -c e2e/playwright.config.ts 30-p1-5b
    ```

    ✅ `19 passed`: keyboard, mouse, axe, layout shift (also behind HTTPS and with late fonts), layouts, sections, « Back », Admin changes, API failures.

17. **Full gate (terminal 2).**

    ```bash
    psql postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres -c 'CREATE DATABASE gelyan_p15b_check' && RUST_TEST_THREADS=6 DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p15b_check ./scripts/check-all.sh
    ```

    ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (Rust 1,323 passed, 0 failed, 16 ignored: benches and live carrier tests; Vitest storefront 353, Admin 495; Playwright + axe 199; Factur-X 11 PASS). Allow about 30 minutes.

18. **Remove the test database (terminal 2).**

    ```bash
    psql postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres -c 'DROP DATABASE gelyan_p15b_check'
    ```

    ✅ Prints `DROP DATABASE`.

## Retest after fix (review of 25 December 2026)

Replay step 9 (its second address was wrong) and steps 15 to 18. Then, with the stack of step 1 running:

1. **Phone menu with a mouse (browser, 375 px wide, touch simulation off).** Open `http://localhost:4200/`, open the menu, then the arrow next to **Vêtements**. Press the mouse button on **Entretien textile**, wait a moment, release.

   ✅ The page *Entretien textile* opens at the first click.

2. **Back to the home page (browser).** Open `http://localhost:4200/`, scroll to the last new product, click it, then use the Back button.

   ✅ The same product is on the screen again.

3. **The checkout survives an outage (browser).** Open `http://localhost:4200/p/hoodie-essentiel-kopang-noir` and click **Ajouter au panier**. In the developer tools, tab **Network**, block the requests whose address contains `/api/store/v1/bootstrap` (Chrome: *Network request blocking*). In the cart, click the button that leads to the order.

   ✅ The form is there, with the message *Conditions de vente non vérifiées*. Type an e-mail address: it stays.

4. **The order is possible again (browser).** Remove the blocking, then click **Réessayer**.

   ✅ The message disappears and the e-mail address is still there.

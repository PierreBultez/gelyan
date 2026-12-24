# Sprint P1.5a — Store content, server and Admin

This list runs locally with the disposable database `gelyan_dev`, native PostgreSQL 18, Meilisearch CE, the Admin on `http://localhost:8090/admin` and the storefront on `http://localhost:4200`. Port `8080` is not used.

You need PostgreSQL 18 with the development roles, Meilisearch CE, Rust/Cargo, the npm packages, `jq` and ImageMagick (`magick`). Every command runs from the repository root.

The storefront still shows its current menu and home page: the theme reads the new content in P1.5b. Here, « the shop » is the public API.

1. **Start the disposable stack (terminal 1).** Keep this terminal open until the last step.

   ```bash
   npm run dev -- --fresh
   ```

   ✅ Ends with `Gelyan is running — Ctrl+C to stop everything`.

2. **Create four small test images (terminal 2).**

   ```bash
   mkdir -p .gelyan-dev/p15a && magick -size 1500x1000 gradient:'#46505a'-'#c9b79c' .gelyan-dev/p15a/campagne.png && magick -size 2520x1080 gradient:'#2f3b45'-'#8a8a85' .gelyan-dev/p15a/bandeau.png && magick -size 800x1000 gradient:'#c9b79c'-'#fffdf8' .gelyan-dev/p15a/rayon.png && magick -size 1600x2000 xc:'#8a8a85' .gelyan-dev/p15a/pull-gris.png && ls .gelyan-dev/p15a
   ```

   ✅ Lists `bandeau.png  campagne.png  pull-gris.png  rayon.png`.

3. **The menu comes from the categories (terminal 2).**

   ```bash
   curl -s http://localhost:8090/api/store/v1/bootstrap | jq -c '.main_menu[] | [.label, .path, [.children[].label]]'
   ```

   ✅ Prints three lines, in this order: `Vêtements` with its sub-categories, `Éditions & Livres`, `Entretien textile`.

4. **Hide a category (browser).** Open `http://localhost:8090/admin/login` and sign in with `owner@gelyan.local` / `OwnerPassword!2026`. Open `http://localhost:8090/admin/categories`, click **Éditions & Livres**, switch off **Afficher dans le menu de la boutique** and click **Enregistrer**.

   ✅ The tree shows the badge *Hors menu* next to *Éditions & Livres*.

5. **The menu follows (terminal 2).**

   ```bash
   curl -s http://localhost:8090/api/store/v1/bootstrap | jq -c '[.main_menu[].label]'
   ```

   ✅ Prints `["Vêtements","Entretien textile"]`.

6. **Give a category an image (browser).** On `http://localhost:8090/admin/categories`, click **Vêtements**. Under **Image de la catégorie**, click **Choisir une image** and pick `.gelyan-dev/p15a/rayon.png`.

   ✅ The image appears at once in its frame, with **Remplacer** and **Retirer**. There is nothing else to save.

7. **Fill the home page (browser).** Open `http://localhost:8090/admin/content/home`.
   - Choose the layout **Histoire**.
   - Switch on **Afficher la campagne**. Set *Image large* to `.gelyan-dev/p15a/campagne.png`, *Texte alternatif de l'image* to `Dégradé gris`, *Titre de la campagne* to `Collection granite`, the first link to `Découvrir` and `/c/vetements`.
   - Switch on **Afficher le bandeau**. Set *Image du bandeau* to `.gelyan-dev/p15a/bandeau.png`, *Titre du bandeau* to `Notre atelier`, the link to `Lire` and `/c/entretien`.
   - Click **Mobile · 375 px**, then **Ordinateur · 1280 px** above the preview, then **Enregistrer**.

   ✅
   - The preview follows each change. Its order is campaign, band, departments, new products.
   - At 375 px, the band is hidden because it has no text.
   - *Page d'accueil enregistrée.* appears.

8. **Read it like a theme (terminal 2).**

   ```bash
   curl -s http://localhost:8090/api/store/v1/home | jq -c '{layout_key, campagne: .campaign.title, liens: .campaign.links, bandeau: .editorial.title, rayons: [.departments[] | [.label, (.image != null)]], nouveautes: (.new_products.products | length)}'
   ```

   ✅ Prints `"layout_key":"story"`, `"campagne":"Collection granite"`, the link `Découvrir`, `"bandeau":"Notre atelier"`, `Vêtements` with `true` and `Entretien textile` with `false`, and `4` new products.

9. **Refuse an unsafe link (browser).** On `http://localhost:8090/admin/content/home`, set the page of the first link to `javascript:alert(1)`. Then set it to `/c/page-absente` and click **Enregistrer**.

   ✅ With the first value, the field is in error and **Enregistrer** is disabled. With the second, the server refuses: the field is in error, nothing is saved and what you typed stays. Click **Annuler** to go back to the saved page.

10. **Two people save the same page (browser).** Open `http://localhost:8090/admin/content/home` in two tabs, A and B. In A, set *Titre de la campagne* to `Version A` and click **Enregistrer**. In B, set it to `Version B` and click **Enregistrer**.

    ✅ B shows *Une autre personne a enregistré cette page* and keeps `Version B` in the field. Click **Recharger la version enregistrée** in B: the field shows `Version A`.

11. **A link breaks later (browser).** On `http://localhost:8090/admin/categories`, click **Entretien textile**, switch off **Catégorie active** and click **Enregistrer**. Then open `http://localhost:8090/admin/content/home`.

    ✅ Under the link of the band: *Lien cassé : cette page n'est plus en ligne. La boutique masque ce lien.*

12. **The shop hides it (terminal 2).**

    ```bash
    curl -s http://localhost:8090/api/store/v1/home | jq -c '{bandeau: .editorial.title, lien: .editorial.link}'
    ```

    ✅ Prints `{"bandeau":"Notre atelier","lien":null}`.

13. **« À porter avec » (browser).** On `http://localhost:8090/admin/products`, open **Pull marin Kopang** (SKU `KP-PULL-MARIN`, the parent product). In **À porter avec**, search `KPG` and add *Chaussure Toile d'Été — Écru*, then *Lookbook Printemps-Été — Édition Imprimée*. Click **Monter** on the Lookbook.

    ✅ The Lookbook is first. Each change is saved at once: reload the page and the order is the same.

14. **The product page of the shop receives the list (terminal 2).**

    ```bash
    curl -s 'http://localhost:8090/api/store/v1/resolve?path=pull-marin-kopang' | jq -c '[.product.related_products[].name]'
    ```

    ✅ Prints the Lookbook, then the shoe.

15. **One photo per colour (browser).** Still in **Pull marin Kopang**, open the variant `KP-PULL-MARIN-GRISGRANIT-M`. In **Médias**, set *Texte alternatif des images à ajouter* to `Pull gris`, click **Parcourir** and pick `.gelyan-dev/p15a/pull-gris.png` (click **Envoyer** if it is still waiting).

    ✅ After a few seconds, the photo appears in **Médias** as the main image. The size L has none in the Admin.

16. **Size L receives the photo of size M (terminal 2).**

    ```bash
    curl -s 'http://localhost:8090/api/store/v1/resolve?path=pull-marin-kopang' | jq -c '.product.configurable.variants[] | select(.sku | test("GRIS")) | [.sku, .media[0].width, .media[0].height, .media[0].url]'
    ```

    ✅ Prints two lines, sizes L and M, both `1600,2000` with the same address.

17. **Price per pair (browser).** On `http://localhost:8090/admin/products`, search `KPG-SHOE-002` and open **Chaussure Toile d'Été — Écru**. In **Prix**, set *Unité* to **Paire** and *Contenance* to `1`, then click **Enregistrer**. Open `http://localhost:4200/p/chaussure-toile-ete-ecru`.

    ✅ The storefront shows `soit 79,00 € / paire` under the price.

18. **Keyboard and narrow screen (browser).** Open `http://localhost:8090/admin/content/home` in a window 375 px wide (device toolbar of the browser) and use only Tab, Space, the arrows and Enter to switch a section and save.

    ✅ Every control shows its focus and works. Nothing scrolls sideways.

19. **Stop the stack.** Press Ctrl+C in terminal 1.

    ✅ The prompt comes back.

20. **Automated tests of the sprint (terminal 2).**

    ```bash
    psql postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres -c 'CREATE DATABASE gelyan_p15a_check' && SQLX_OFFLINE=true RUST_TEST_THREADS=6 DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p15a_check cargo test -p gelyan-core -p gelyan-api --test p1_5a_store_content --test p1_5a_store_content_http
    ```

    ✅ `10 passed` and `7 passed`, no failure.

21. **Full gate (terminal 2).**

    ```bash
    RUST_TEST_THREADS=6 DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p15a_check ./scripts/check-all.sh
    ```

    ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (Rust 1,323 passed, 0 failed, 16 ignored: benches and live carrier tests; Vitest storefront 302, Admin 495; Playwright + axe 160; Factur-X 11 PASS). Allow about 25 minutes.

22. **Clean up (terminal 2).**

    ```bash
    rm -r .gelyan-dev/p15a && psql postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres -c 'DROP DATABASE gelyan_p15a_check'
    ```

    ✅ Prints `DROP DATABASE`.

## Retest after fix

Covers the review of 24 December 2026. The photo of an order line still disappears when the merchant deletes that photo: the owner confirmed this rule.

1. **Start the disposable stack (terminal 1).**

   ```bash
   npm run dev -- --fresh
   ```

   ✅ Ends with `Gelyan is running — Ctrl+C to stop everything`.

2. **Create two test images (terminal 2).**

   ```bash
   mkdir -p .gelyan-dev/p15a && magick -size 1500x1000 gradient:'#46505a'-'#c9b79c' .gelyan-dev/p15a/campagne.png && magick -size 2520x1080 gradient:'#2f3b45'-'#8a8a85' .gelyan-dev/p15a/bandeau.png && ls .gelyan-dev/p15a
   ```

   ✅ Lists `bandeau.png  campagne.png`.

3. **Two people save the home page at the same moment, with images (terminal 2).** Five rounds: one save keeps the image, the other replaces it.

   ```bash
   bash <<'RETEST'
   A=http://localhost:8090/api/admin/v1; H='X-Gelyan-Client: retest'; J=.gelyan-dev/retest.cookies
   curl -s -c $J -H "$H" -H 'Content-Type: application/json' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' $A/auth/login -o /dev/null
   S=$(curl -s http://localhost:8090/api/store/v1/bootstrap | jq -r '.store.id // .store_id'); KEPT=null
   save() { curl -s -b $J -H "$H" -H 'Content-Type: application/json' -X PUT -w '%{http_code}\n' -o /dev/null $A/stores/$S/home -d "{\"expected_revision\":$1,\"layout_key\":\"campaign\",\"sections\":{\"campaign\":{\"enabled\":true,\"wide_media_id\":$2,\"alt\":\"Test\",\"overline\":\"\",\"title\":\"Retest\",\"text\":\"\",\"links\":[]},\"departments\":{\"enabled\":true},\"new_products\":{\"enabled\":true,\"title\":\"Nouveautés\",\"count\":4},\"editorial\":{\"enabled\":false,\"alt\":\"\",\"title\":\"\",\"text\":\"\"}}}"; }
   for i in $(seq 5); do
     R=$(curl -s -b $J $A/stores/$S/home | jq .revision)
     NEW=$(curl -s -b $J -H "$H" -F file=@.gelyan-dev/p15a/campagne.png $A/stores/$S/home/media | jq .id)
     save $R $KEPT & save $R $NEW & wait
     KEPT=$(curl -s -b $J $A/stores/$S/home | jq .sections.campaign.wide_media_id)
   done | sort | uniq -c
   RETEST
   ```

   ✅ After about 20 seconds, prints `5 200` and `5 409`. Never `500`.

4. **A refused link can be tried again (browser).** Sign in at `http://localhost:8090/admin/login` with `owner@gelyan.local` / `OwnerPassword!2026` and open `http://localhost:8090/admin/content/home`. Set the first link to `Lire` and `/c/page-absente`, click **Enregistrer**, then **Annuler**, then type the same link again.

   ✅ The server refuses the save and the field is in error. After **Annuler**, the same value is no longer in error and **Enregistrer** is enabled. Click **Annuler** again.

5. **Legal pages are suggested (browser).** Clear the page field of the first link and open its suggestions.

   ✅ The list contains `/legal/cgv` and `/aide/garanties-legales`. Click **Annuler**.

6. **The phone preview is never blank (browser).** Switch every section off, then switch on **Afficher le bandeau**, set *Titre du bandeau* to `Notre atelier` and click **Mobile · 375 px**. Then switch on **Afficher les rayons**.

   ✅ Alone, the band stays visible. With the departments, the band without text is hidden.

7. **Stop the stack and clean up.** Press Ctrl+C in terminal 1, then run in terminal 2:

   ```bash
   rm -r .gelyan-dev/p15a .gelyan-dev/retest.cookies
   ```

   ✅ No message.

8. **Search, « À porter avec », archived and draft photos (terminal 2).** These cases need many products: the tests create them.

   ```bash
   psql postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres -c 'CREATE DATABASE gelyan_p15a_check' && SQLX_OFFLINE=true RUST_TEST_THREADS=6 DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p15a_check cargo test -p gelyan-core -p gelyan-api --test p1_5a_store_content --test p1_5a_store_content_http; psql postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres -c 'DROP DATABASE gelyan_p15a_check'
   ```

   ✅ `10 passed` and `7 passed`, then `DROP DATABASE`.

## Retest after the second review

Covers the three fixes of the second review of 24 December 2026: the photo of a card without a filter, what is typed during a save of the home page, and the keyboard focus of « Monter ».

1. **Start the disposable stack (terminal 1).**

   ```bash
   npm run dev -- --fresh
   ```

   ✅ Ends with `Gelyan is running — Ctrl+C to stop everything`.

2. **A card keeps the parent's photo when the store hides sold-out products (terminal 2).** The script reads the hoodie in a category, in the search and filtered on black, with the store setting on, then off. It prints the end of each photo address and puts the setting back.

   ```bash
   bash <<'RETEST'
   A=http://localhost:8090/api/admin/v1; P=http://localhost:8090/api/store/v1; H='X-Gelyan-Client: retest'; J=.gelyan-dev/retest.cookies
   curl -s -c $J -H "$H" -H 'Content-Type: application/json' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' $A/auth/login -o /dev/null
   C=$(curl -s "$P/resolve?path=vetements" | jq -r .category.id)
   sold_out() { curl -s -b $J -H "$H" -H 'Content-Type: application/json' -X PUT -w "show sold-out: $1 (%{http_code})\n" -o /dev/null $A/config/values -d "{\"scope_type\":\"global\",\"updates\":[{\"module_id\":\"core_catalog_listing\",\"path\":\"show_out_of_stock_products\",\"value\":$1}]}"; }
   photo() { curl -s "$P/$2" | jq -r --arg n "$1" '.items[] | select(.sku == "KPG-HOODIE-CFG") | "  \($n): \(.image_url[-12:])"'; }
   echo "parent: $(curl -s "$P/resolve?path=hoodie-essentiel-kopang" | jq -r '.product.media[0].url[-12:]')"
   for shown in true false; do
     sold_out $shown
     photo category "categories/$C/products"
     photo search 'search?q=hoodie'
     photo 'filtered on black' "categories/$C/products?f.color=noir"
   done
   sold_out true
   RETEST
   ```

   ✅ In both blocks, `category` and `search` show the same address as `parent`. `filtered on black` shows another one.

3. **Nothing typed during a save is lost (browser).** Sign in at `http://localhost:8090/admin/login` with `owner@gelyan.local` / `OwnerPassword!2026` and open `http://localhost:8090/admin/content/home`. In the developer tools of the browser, tab **Network**, choose **Slow 3G** (or **3G**). Set *Titre de la campagne* to `Hiver`, click **Enregistrer** and at once add ` doux` in the same field.

   ✅ After *Page d'accueil enregistrée.*, the field still shows `Hiver doux` and **Enregistrer** is still there. Set the network back to **No throttling** and click **Enregistrer**: after a reload, the field shows `Hiver doux`.

4. **« Monter » keeps the keyboard focus (browser).** On `http://localhost:8090/admin/products`, open **Pull marin Kopang** (SKU `KP-PULL-MARIN`). In **À porter avec**, add the products found with `KPG-SHOE-002`, `KPG-BOOK-003` and `KPG-HOODIE-CFG`. Go to **Monter** on the last one with Tab and press Enter twice.

   ✅ The product goes up to the first position without pressing Tab again. The next Tab reaches **Descendre** on the same row.

5. **Stop the stack and clean up.** Press Ctrl+C in terminal 1, then run in terminal 2:

   ```bash
   rm .gelyan-dev/retest.cookies
   ```

   ✅ No message.

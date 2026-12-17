# Sprint P1.4f — Storefront search and faceted navigation

This list runs locally with a disposable database (`gelyan_p14f`), native PostgreSQL 18, Meilisearch CE, the Admin on `http://127.0.0.1:8090/admin/` and the Kopang storefront on `http://127.0.0.1:4200/`. Port `8080` is not used.

You need PostgreSQL 18 with the development roles (`gelyan_migrator`, `gelyan_app`, `gelyan_privacy`), Meilisearch CE (`~/.local/bin/meilisearch` or on `PATH`), Rust/Cargo, `python3` and the npm packages installed. Every command runs from the repository root and touches only the disposable database dropped at the end. The demo catalogue has a *Pulls* category (`/c/vetements/pulls`) with five products: *Pull col rond — Gris granit* (59 €, size M), *Pull léger — Sable* (49 €, L), *Pull épais — Noir* (79 €, S, sold out), *Pull du soir — Bleu nuit* (99 €, XL, listed in categories only) and the configurable *Pull marin Kopang* (from 69 €: Noir S/M, Gris granit M/L; its Bleu nuit variant is archived).

1. **Automated gate (terminal 1).**

   ```bash
   ./scripts/check-all.sh
   ```

   ✅ Ends with `All checks passed`.

2. **Start the disposable stack (terminal 1).** Keep it open until the cleanup step.

   ```bash
   GELYAN_DEV_DB=gelyan_p14f GELYAN_DEV_LOG_FILE=.gelyan-dev/p14f.log RUST_LOG=info npm run dev -- --fresh
   ```

   ✅ The summary lists the storefront at `http://127.0.0.1:4200/`, the Admin at `http://127.0.0.1:8090/admin/` and `Search http://127.0.0.1:7700 (Meilisearch CE, indexed)`.

3. **Migration 34 (terminal 2).**

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14f" -Atc "SELECT code || '|' || is_filterable || '|' || is_filterable_in_search || '|' || facet_position FROM attribute_definitions WHERE is_filterable OR is_filterable_in_search ORDER BY facet_position, code; SELECT count(*) FROM search_synonyms; SELECT count(*) FROM search_stop_words;"
   ```

   ✅ Prints `color|true|true|30`, `size|true|true|40`, `season|true|true|50` (in that order), then `0` and `0`.

4. **S1 through the API: OR inside a filter, AND between filters, disjunctive counts (terminal 2).**

   ```bash
   curl -s "http://127.0.0.1:8090/api/store/v1/categories/$(curl -s 'http://127.0.0.1:8090/api/store/v1/resolve?path=vetements/pulls' | python3 -c 'import json,sys; print(json.load(sys.stdin)["category"]["id"])')/products?f.color=noir,gris-granit" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["total"], sorted(i["name"] for i in d["items"])); print({o["code"]: o["count"] for f in d["facets"] if f["code"]=="color" for o in f["options"]})'
   ```

   ✅ Prints `3` with *Pull col rond — Gris granit*, *Pull marin Kopang* and *Pull épais — Noir*, then the colour counts `{'gris-granit': 2, 'noir': 2, 'bleu-nuit': 1, 'sable': 1}` (in any order): the other colours keep their counts while two colours are selected.

   ```bash
   curl -s "http://127.0.0.1:8090/api/store/v1/categories/$(curl -s 'http://127.0.0.1:8090/api/store/v1/resolve?path=vetements/pulls' | python3 -c 'import json,sys; print(json.load(sys.stdin)["category"]["id"])')/products?f.color=noir,gris-granit&f.size=m" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["total"], sorted(i["name"] for i in d["items"])); print([(a["facet"], a["value"], a["label"]) for a in d["applied"]])'
   ```

   ✅ Prints `2` with *Pull col rond — Gris granit* and *Pull marin Kopang* (the configurable once), then the three applied filters with their French labels (`('color', 'noir', 'Noir profond')` for the black option).

5. **S2 through the API: price bounds and inclusive filter (terminal 2).**

   ```bash
   curl -s "http://127.0.0.1:8090/api/store/v1/categories/$(curl -s 'http://127.0.0.1:8090/api/store/v1/resolve?path=vetements/pulls' | python3 -c 'import json,sys; print(json.load(sys.stdin)["category"]["id"])')/products?price=-5900" | python3 -c 'import json,sys; d=json.load(sys.stdin); p=[f["price"] for f in d["facets"] if f["code"]=="price"][0]; print(p["min_minor"], p["max_minor"], p["min_display"], p["max_display"]); print(d["total"], sorted(i["name"] for i in d["items"]))'
   ```

   ✅ Prints `4900 9900 49,00 € 99,00 €` (bounds computed without the price filter), then `2` with *Pull col rond — Gris granit* (exactly 59,00 €, kept by the inclusive bound) and *Pull léger — Sable*. The HT bounds of a B2B channel are covered by the `s2_*` test in `crates/gelyan-core/tests/p1_4f_search_facets.rs`.

6. **S1 and S2 in the storefront, 1280 px (browser).** Open `http://127.0.0.1:4200/c/vetements/pulls`.
   - Tick **Noir profond**, then **Gris granit**, then size **M** in the left column.
   - Remove one chip, then click **Tout effacer**.
   - Type `59` in **Maximum (€)** and press `Tab`; then move the slider's left thumb with the arrow keys.
   - Choose **Prix croissant** in **Trier par**, then tick **En stock uniquement**.

   ✅
   - The address becomes `?color=noir`, `?color=gris-granit,noir`, then `?color=gris-granit,noir&size=m`; the count reads *5*, *2*, *3*, then *2 produits*; focus stays on the box you ticked and the page does not scroll.
   - The colour counts stay *(2)* for Noir profond and Gris granit whatever the colour selection (with **M** ticked they follow the size: *(1)* and *(2)*); a chip per value removes it and focus moves to the next chip (or to the product count when none is left); **Tout effacer** returns to 5 products.
   - The fields show `49` and `99` and the panel reads *De 49,00 € à 99,00 €*; with `59` the address ends with `?prix=-5900`, two products remain, and the bounds text does not change.
   - The sort adds `tri=prix-croissant` and lists *Pull léger — Sable* first; **En stock uniquement** adds `stock=1` and hides *Pull épais — Noir*.

7. **S6 in the storefront, 375 px (browser).** Open the developer tools, switch to a 375 px wide device and reload `http://127.0.0.1:4200/c/vetements/pulls`. With the keyboard only: `Tab` to **Filtrer** and press `Enter`; `Tab` to **Noir profond** and press `Space`; `Tab` to **Afficher 2 produits** and press `Enter`. Reopen it and press `Escape`.

   ✅ The filter column is hidden and **Filtrer** opens a dialog titled *Filtrer*. Ticking Noir profond updates the address to `?color=noir`, a screen reader announces *2 produits trouvés* (from a live region inside the dialog, since the page behind it is hidden from assistive technology), focus stays on the box, and the bottom button reads **Afficher 2 produits**. Closing (button or `Escape`) returns focus to **Filtrer (1)**.

8. **Search page and header search (browser).** At 1280 px open `http://127.0.0.1:4200/`, type `pull` in the header search, then click **Voir tous les résultats**. Then type `chaussure` and press `Enter` without choosing a suggestion. Then open `http://127.0.0.1:4200/recherche?q=zzqxwv`.

   ✅ The suggestions still appear as before, with **Voir tous les résultats (4)** at the bottom; it opens `/recherche?q=pull` titled *Résultats pour « pull »*, with a **Catégorie** filter (search page only) and no *Pull du soir — Bleu nuit* (category-only product). `Enter` opens `/recherche?q=chaussure`. The last page shows *Aucun produit ne correspond à « zzqxwv »*, spelling advice and links to the main categories.

9. **S3: shared URL, SSR, robots and canonical (terminal 2).**

   ```bash
   curl -s -o /dev/null -w '%{http_code} %{redirect_url}\n' -H 'Accept: text/html' 'http://127.0.0.1:4200/c/vetements/pulls?size=m&color=noir,gris-granit&page=1'
   ```

   ✅ Prints `301 http://127.0.0.1:4200/c/vetements/pulls?color=gris-granit,noir&size=m` (one canonical address per filter state).

   ```bash
   curl -s -D - -H 'Accept: text/html' 'http://127.0.0.1:4200/c/vetements/pulls?color=gris-granit,noir&size=m' | grep -oiE '^(cache-control|set-cookie):[^\r]*|<meta name="robots"[^>]*>|<link rel="canonical"[^>]*>'
   ```

   ✅ Prints `cache-control: public, …`, `<meta name="robots" content="noindex, follow">` and `<link rel="canonical" href="http://127.0.0.1:4200/c/vetements/pulls">`, and no `set-cookie`. Opening that address in a fresh browser tab shows the same two products before any script runs (view the page source: the cards are in the HTML).

   ```bash
   curl -s -H 'Accept: text/html' 'http://127.0.0.1:4200/c/vetements/pulls' | grep -oE '<meta name="robots"[^>]*>|<link rel="canonical"[^>]*>'; curl -s -H 'Accept: text/html' 'http://127.0.0.1:4200/recherche?q=pull' | grep -oE '<meta name="robots"[^>]*>'
   ```

   ✅ The plain category prints only its self canonical (no robots tag); the search page prints `<meta name="robots" content="noindex, follow">`. `?page=2` alone keeps a self canonical (`listing-url.spec.ts`; the demo category has a single page).

10. **Admin filter settings (browser).** Sign in at `http://127.0.0.1:8090/admin/login` with `owner@gelyan.local` / `OwnerPassword!2026`, open **Catalogue › Attributs**, click **Couleur**. Then click **Nouvel attribut**, label `Prix test`, code `prix`, type **Liste**.

    ✅ The drawer shows **Filtres en boutique** with **Filtre sur les pages catégorie**, **Filtre sur la page de recherche** and **Position du filtre** `30`. For the new attribute, an alert reads *Le code « prix » est réservé aux adresses de la boutique…* and **Enregistrer** does nothing; switching the type to **Texte** disables the three filter settings with *Seuls les attributs de type liste…*. Close the drawer without saving.

11. **S4: synonyms and stop words (terminal 2 + browser).**

    ```bash
    curl -s 'http://127.0.0.1:8090/api/store/v1/search?q=chandail' | python3 -c 'import json,sys; print(json.load(sys.stdin)["total"])'
    ```

    ✅ Prints `0`.

    In the Admin open **Catalogue › Recherche**. In **Ajouter un synonyme**, keep **Groupe équivalent**, type `pull` in **Termes équivalents** and click **Ajouter**; then type `chandail, pull` and click **Ajouter**. Wait for **Mise à jour de la recherche** to read **Terminé**, then run:

    ```bash
    curl -s 'http://127.0.0.1:8090/api/store/v1/search?q=chandail' | python3 -c 'import json,sys; print(sorted(i["name"] for i in json.load(sys.stdin)["items"]))'
    ```

    ✅ The first attempt shows *Un groupe de synonymes compte au moins deux termes…* under the field; the second lists `chandail ↔ pull` and the status goes *En attente* → *En cours* → *Terminé* with a French date. The command lists the four searchable pulls (*Pull col rond — Gris granit*, *Pull léger — Sable*, *Pull marin Kopang*, *Pull épais — Noir*).

    Add the stop word `marin` under **Mots vides**, wait for **Terminé**, then run:

    ```bash
    curl -s 'http://127.0.0.1:8090/api/store/v1/search?q=pull%20marin&sort=name_asc' | python3 -c 'import json,sys; print(json.load(sys.stdin)["total"])'
    ```

    ✅ Prints `4`: *marin* is ignored, so `pull marin` finds every pull. Delete `marin` and the synonym (each asks for confirmation) and wait for **Terminé**: `q=chandail` prints `0` again.

12. **S5: Meilisearch stopped, then restarted (terminal 2, terminal 3, browser).**

    ```bash
    pkill -f 'meilisearch --http-addr 127.0.0.1:7700'
    ```

    ✅ Terminal 1 prints `[search] stopped — search answers 503 and category pages fall back to SQL…` and the stack keeps running.

    ```bash
    curl -s -o /dev/null -w '%{http_code} %{header_json}\n' 'http://127.0.0.1:8090/api/store/v1/search?q=pull' | python3 -c 'import json,sys; code, _, h = sys.stdin.read().partition(" "); h = json.loads(h); print(code, h["cache-control"], h["retry-after"])'
    curl -s -D - -o /dev/null -H 'Accept: text/html' 'http://127.0.0.1:4200/c/vetements/pulls' | grep -iE '^(HTTP|cache-control)'
    ```

    ✅ Prints `503 ['no-store'] ['30']`, then `HTTP/1.1 200 OK` and `cache-control: public, max-age=15`. In the browser, `http://127.0.0.1:4200/c/vetements/pulls` lists the five pulls with *Filtres momentanément indisponibles* and no filter column; `http://127.0.0.1:4200/recherche?q=pull` shows *Recherche momentanément indisponible* with category links. Nothing answers 500.

    Restart Meilisearch in terminal 3 (keep it open until the cleanup step):

    ```bash
    meilisearch --http-addr 127.0.0.1:7700 --master-key gelyan_dev_meilisearch_master_key_32chars --db-path .gelyan-dev/meilisearch --env development --no-analytics
    ```

    ✅ Reloading both pages shows the filters and the search results again (no restart of the stack). A degraded category page is cached for 15 seconds, so wait that long before reloading it.

13. **S7: hostile values (terminal 2).**

    ```bash
    curl -s -o /dev/null -w '%{http_code}\n' 'http://127.0.0.1:8090/api/store/v1/search?q=pull&f.color=noir%22%20OR%201%3D1'; curl -s 'http://127.0.0.1:8090/api/store/v1/search?q=pull&price=abc' | python3 -c 'import json,sys; print(json.load(sys.stdin)["type"])'; curl -s -o /dev/null -w '%{http_code}\n' -H 'Accept: text/html' 'http://127.0.0.1:4200/c/vetements/pulls?color=noir%22%20OR%20color%20!%3D%20%22x'
    ```

    ✅ Prints `400`, `urn:gelyan:error:invalid_listing_query`, then `200` (the storefront drops the value; the page lists the five pulls). The escaping of every value is covered by proptests in `crates/gelyan-search-meilisearch/src/filter.rs` and `s7_*` in `crates/gelyan-core/tests/p1_4f_search_facets.rs`.

14. **Search terms never reach the logs (terminal 2).**

    ```bash
    curl -s -o /dev/null 'http://127.0.0.1:8090/api/store/v1/search?q=recettesecretep14f'; grep -c recettesecretep14f .gelyan-dev/p14f.log
    ```

    ✅ Prints `0`.

15. **Cleanup.** Press `Ctrl+C` in terminal 3, then in terminal 1, and run:

    ```bash
    dropdb --if-exists -h 127.0.0.1 -U gelyan_migrator gelyan_p14f && rm -f .gelyan-dev/p14f.log
    ```

    ✅ Both stop without error and the database is gone.

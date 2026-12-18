# Sprint P1.4f — Storefront search and faceted navigation

This list runs locally with a disposable database (`gelyan_p14f`), native PostgreSQL 18, Meilisearch CE, the Admin on `http://127.0.0.1:8090/admin/` and the Kopang storefront on `http://127.0.0.1:4200/`. Port `8080` is not used.

You need PostgreSQL 18 with the development roles (`gelyan_migrator`, `gelyan_app`, `gelyan_privacy`), Meilisearch CE (`~/.local/bin/meilisearch` or on `PATH`), Rust/Cargo, `python3` and the npm packages installed. Every command runs from the repository root and touches only the disposable database dropped at the end. The demo catalogue has a *Pulls* category (`/c/vetements/pulls`) with five products: *Pull col rond — Gris granit* (59 €, size M), *Pull léger — Sable* (49 €, L), *Pull épais — Noir* (79 €, S, sold out), *Pull du soir — Bleu nuit* (99 €, XL, listed in categories only) and the configurable *Pull marin Kopang* (from 69 €: Noir S/M, Gris granit M/L; its Bleu nuit variant is archived).

1. **Automated gate (terminal 1).**

   ```bash
   ./scripts/check-all.sh
   ```

   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.`

2. **Start the disposable stack (terminal 1).** Keep it open until the cleanup step.

   ```bash
   GELYAN_DEV_DB=gelyan_p14f GELYAN_DEV_LOG_FILE=.gelyan-dev/p14f.log RUST_LOG=info npm run dev -- --fresh
   ```

   ✅ The summary lists the storefront at `http://127.0.0.1:4200/`, the Admin at `http://127.0.0.1:8090/admin/` and `Search http://127.0.0.1:7700 (Meilisearch CE, indexed)`.

3. **Migrations 34 and 35 (terminal 2).**

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14f" -Atc "SELECT code || '|' || is_filterable || '|' || is_filterable_in_search || '|' || facet_position FROM attribute_definitions WHERE is_filterable OR is_filterable_in_search ORDER BY facet_position, code; SELECT count(*) FROM search_synonyms; SELECT count(*) FROM search_stop_words; SELECT column_name || '|' || data_type || '|' || is_nullable FROM information_schema.columns WHERE table_name = 'search_index_states' AND column_name = 'rebuild_required';"
   ```

   ✅ Prints `color|true|true|30`, `size|true|true|40`, `season|true|true|50` (in that order), then `0`, `0` and `rebuild_required|boolean|NO`.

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

## Retest after fix (review R1–R15)

Covers only the scenarios the review fixes touch. Start from step 1 and 2 above (`npm run dev -- --fresh` recreates `gelyan_p14f` with migrations 34 and 35), then:

1. **Automated gate (terminal 1).** `./scripts/check-all.sh` ✅ ends with `ALL DEFINITION-OF-DONE CHECKS PASSED`. The new cases: `failed_reindex_retry_is_superseded_by_a_pending_twin` (R1), `a_store_reindex_waits_while_another_holds_the_store_lock` (R7), `a_filter_enabled_before_its_settings_reach_the_engine_never_degrades_listings` (R2), `old_documents_never_empty_listings_before_the_first_current_reindex` (R3), `p1_4f_live_hostile_facet_values_round_trip_exactly` (R8), the task-polling schedule (R4) and the Vitest cases for focus (R5), price bounds (R12), the canonical `page` (R11) and the reserved-code toggle (R14).

2. **Index state after the first reindex (terminal 2).**

   ```bash
   psql -h 127.0.0.1 -U gelyan_migrator -d gelyan_p14f -Atc "select array_length(filterable_attributes,1), document_schema, documents_indexed_at is not null from search_index_states"
   ```

   ✅ Prints `11|2|t`: settings applied, documents at schema 2.

3. **Category listing uses the engine, sub-category chip, validation, whole bounds, canonical page (terminal 2).**

   ```bash
   A=http://127.0.0.1:8090/api/store/v1; PULLS=$(curl -s "$A/resolve?path=vetements/pulls" | python3 -c 'import json,sys; print(json.load(sys.stdin)["category"]["id"])')
   curl -s "$A/categories/$PULLS/products?f.color=noir,gris-granit" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d.get("facets_unavailable"), d["total"], [f["code"] for f in d["facets"]])'
   curl -s "$A/search?q=pull&category=$PULLS" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["total"], [(a["facet"], a["label"]) for a in d["applied"]])'
   curl -s -o /dev/null -w '%{http_code}\n' "$A/search?q=pull&category=00000000-0000-7000-8000-000000000000"
   curl -s -o /dev/null -w '%{http_code}\n' "$A/search?q=$(python3 -c 'print("a"*201)')&limit=5"
   curl -s "$A/categories/$PULLS/products?price=4917-5950" | python3 -c 'import json,sys; d=json.load(sys.stdin); p=[f["price"] for f in d["facets"] if f["code"]=="price"][0]; print(p["selected_min_minor"], p["selected_min_whole"], p["selected_max_minor"], p["selected_max_whole"])'
   for q in 'page=02' 'page=01' 'utm_source=b,a&color=noir'; do curl -s -o /dev/null -w "$q -> %{http_code} %{redirect_url}\n" -H 'Accept: text/html' "http://127.0.0.1:4200/c/vetements/pulls?$q"; done
   ```

   ✅ Prints, in order: `False 3 ['price', 'in_stock', 'color', 'size', 'season']`; `4 [('category', 'Pulls')]`; `400`; `400`; `4917 49 5950 60`; then `page=02 -> 301 …/c/vetements/pulls?page=2`, `page=01 -> 301 …/c/vetements/pulls`, `utm_source=b,a&color=noir -> 301 …/c/vetements/pulls?color=noir&utm_source=b,a` (campaign value not re-sorted).

4. **R5: focus when an unticked option disappears (browser, 1280 px).** Open `http://127.0.0.1:4200/c/vetements/pulls?color=sable&size=s` (« Aucun produit trouvé »; « Sable (0) » is listed only because it is ticked). Press `Tab` until **Sable** has focus and press `Space`.

   ✅ The URL becomes `?size=s`, « 2 produits trouvés » is announced, « Sable » leaves the list, and focus is on **Noir profond**, the first box of the same « Couleur » filter (never on the page body).

5. **R12: a shared price bound stays exact (browser).** Open `http://127.0.0.1:4200/c/vetements/pulls?prix=7050-`. The chip reads « À partir de 70,50 € » and the minimum field shows `70`. Type `90` in **Maximum (€)** and press `Tab`.

   ✅ The URL becomes `?prix=7050-9000`: the untouched minimum keeps 70,50 € instead of being widened to 70 €.

6. **R14: the list toggle respects reserved codes (browser).** Sign in to the Admin as in step 10 above, open **Catalogue › Attributs**, click **Nouvel attribut**, label `Prix test`, code `prix`, type **Liste**. The red message « Le code « prix » est réservé… » shows; turn off **Filtre sur les pages catégorie** and **Filtre sur la page de recherche** (the message goes away) and click **Enregistrer**.

   ✅ In the list, the « Prix test » row has its **Filtre catégorie** switch off and disabled; its **Recherche** switch stays usable.

7. **Cleanup.** Same as step 15 above.

### Retest after fix — counter-review round 1 (C1–C6)

Automated only: these fixes touch concurrency and focus edge cases that a manual session cannot reproduce reliably.

1. **Automated gate (terminal 1).** `./scripts/check-all.sh` ✅ ends with `ALL DEFINITION-OF-DONE CHECKS PASSED`. New or extended cases: `failed_reindex_retry_is_superseded_by_a_pending_twin` now also checks that the dashboard search status stays `Ok` (C1); `a_reclaimed_copy_of_the_running_reindex_does_not_requeue` (C3); Vitest « forgets the focus target once the untick is answered with the option still listed » (C6). C2 (settings ordering) has no dedicated race test: it relies on the per-store settings lock that every settings path goes through. C4 (lock guard on panic or cancellation) is checked by code review only.
2. **Steps 4 and 5 of « Retest after fix » above** (focus after unticking « Sable », shared price bound) ✅ behave as described.

### Retest after fix — counter-review round 2 (D1–D4)

Automated only (concurrency and lease edge cases).

1. **Automated gate (terminal 1).** `./scripts/check-all.sh` ✅ ends with `ALL DEFINITION-OF-DONE CHECKS PASSED`. New cases: `a_cancelled_reindex_wait_never_leaks_the_store_lock` (D3: a direct reindex waits for the running one; no lock is left behind after a cancelled wait) and `an_extended_lease_keeps_a_long_reindex_claimed` (D2: an extended claim is not reclaimed; a lapsed one is). D1 is covered by the same test since round 3 (it fails with the round-1 guard). D4 is this wording.
2. **Migration (terminal 2).** `psql -h 127.0.0.1 -U gelyan_migrator -d gelyan_p14f -Atc "select count(*) from information_schema.columns where table_name = 'async_jobs' and column_name = 'lease_extended_until'"` ✅ prints `1`.

### Retest after fix — counter-review round 3 (E1–E6)

Automated only.

1. **Automated gate (terminal 1).** `./scripts/check-all.sh` ✅ ends with `ALL DEFINITION-OF-DONE CHECKS PASSED`. Changes: `a_cancelled_reindex_wait_never_leaks_the_store_lock` now probes the lock from another pool, and fails with the round-1 guard (E1, E2: D1's cancelled-wait leak was real and is fixed); the worker follows a running job's lease extension for the dashboard heartbeat, unit test `an_extended_lease_keeps_the_worker_healthy` (E4); a lost reindex lease is logged once (E5); `claim_next_job` has its doc comment back (E3); E6 is documented in spec §9.

### Retest after fix — counter-review round 4 (F1–F2)

Round 4 verdict: clean. Polish applied: the worker reads the lease extension alongside the running job instead of pausing it (F1); spec §9 says the worker is shown healthy while the reindex keeps its lease (F2). F3 (database vs application clock for the heartbeat window) is noted, no change.

1. **Automated gate (terminal 1).** `./scripts/check-all.sh` ✅ ends with `ALL DEFINITION-OF-DONE CHECKS PASSED`.


### Retest after fix — deep review P14F-001…047

Covers only the scenarios these fixes touch; everything else is automated (`p1_4f_search_facets.rs`: 25 tests, live Meilisearch included; Vitest storefront 263, admin 331). Start from steps 1 and 2 above (`npm run dev -- --fresh` recreates `gelyan_p14f` with migrations 34 and 35), then:

1. **Automated gate (terminal 1).** `./scripts/check-all.sh` ✅ ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (Playwright + axe 121/121).

2. **New SQL guards: campaign code, store codes sharing an index, undeletable stop word (terminal 2).**

   ```bash
   DB=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14f
   psql "$DB" -Atc "INSERT INTO attribute_definitions (code, label_i18n, data_type, is_filterable) VALUES ('utm_source', '{\"fr\":\"X\"}', 'select', TRUE)"
   psql "$DB" -Atc "INSERT INTO stores (channel_id, code, name, base_url) SELECT channel_id, 'Default.FR', 'Twin', 'http://twin.test' FROM stores WHERE code = 'default_fr'"
   psql "$DB" -Atc "INSERT INTO search_stop_words (store_id, word) SELECT id, '.' FROM stores WHERE code = 'default_fr'"
   ```

   ✅ Three errors, in order: `chk_attribute_definitions_filter_reserved_codes`, `duplicate key value violates unique constraint "uq_stores_search_index_suffix"` (`Key (search_index_suffix(code))=(default_fr)`), `chk_search_stop_words_word`.

3. **A price sort beats relevance; the bootstrap lists the real top-level categories (terminal 2).**

   ```bash
   A=http://127.0.0.1:8090/api/store/v1
   for s in price_asc price_desc; do curl -s "$A/search?q=pull&sort=$s" | python3 -c 'import json,sys; print([i["price"]["amount"] for i in json.load(sys.stdin)["items"]])'; done
   curl -s "$A/bootstrap" | python3 -c 'import json,sys; print([c["name"] for c in json.load(sys.stdin)["main_categories"]])'
   ```

   ✅ `['49.00', '59.00', '69.00', '79.00']`, `['79.00', '69.00', '59.00', '49.00']`, then `['Vêtements', 'Éditions & Livres', 'Entretien textile']`.

4. **A product hidden since its last indexing never shows, and the counts follow (terminal 2).** The SQL update enqueues no search job, like a change whose job has not run yet.

   ```bash
   psql "$DB" -qAtc "UPDATE products SET visibility = 'catalog' WHERE sku = 'KP-PULL-LEGER-SABLE'"
   curl -s "$A/search?q=sable" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["total"], [i["name"] for i in d["items"]])'
   curl -s "$A/search?q=sable&limit=5" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["estimated_total_hits"], [h["name"] for h in d["hits"]])'
   psql "$DB" -qAtc "UPDATE products SET visibility = 'catalog_search' WHERE sku = 'KP-PULL-LEGER-SABLE'"
   ```

   ✅ Both print `1 ['Hoodie Essentiel Kopang']`: *Pull léger — Sable* is dropped from the list, the suggestions and both counts.

5. **No search term in `Location`; campaign values kept; old category address keeps its filters; stable `ETag` (terminal 2).**

   ```bash
   H=http://127.0.0.1:4200
   curl -s -o /dev/null -D - -H 'Accept: text/html' "$H/recherche?tri=nom&q=sonde+confidentielle" | grep -iE '^HTTP|^location'
   curl -s -o /dev/null -D - -H 'Accept: text/html' "$H/recherche?tri=nom&page=1" | grep -iE '^HTTP|^location'
   curl -s -o /dev/null -w '%{http_code} %{redirect_url}\n' -H 'Accept: text/html' "$H/c/vetements/pulls?utm_source=b&color=noir&utm_source=a"
   psql "$DB" -qAtc "INSERT INTO route_aliases (store_id, path, target_type, target_id, redirect_to, http_status, is_system_managed) SELECT store_id, 'anciens-pulls', target_type, target_id, 'vetements/pulls', 301, FALSE FROM route_aliases WHERE path = 'vetements/pulls' AND target_type = 'category'"
   curl -s -o /dev/null -w '%{http_code} %{redirect_url}\n' -H 'Accept: text/html' "$H/c/anciens-pulls?color=noir&prix=7000-&utm_source=a"
   E=$(curl -s -o /dev/null -D - -H 'Accept: text/html' "$H/c/vetements/pulls" | grep -i '^etag' | tr -d '\r' | cut -d' ' -f2); curl -s -o /dev/null -H 'Accept: text/html' "$H/recherche?q=pull"; curl -s -o /dev/null -w '%{http_code}\n' -H 'Accept: text/html' -H "If-None-Match: $E" "$H/c/vetements/pulls"
   ```

   ✅ In order:
   - `HTTP/1.1 200 OK` with no `location`: a search with terms is never redirected.
   - `HTTP/1.1 301 Moved Permanently` with `location: /recherche?tri=nom`.
   - `301 …/c/vetements/pulls?color=noir&utm_source=b&utm_source=a`: both campaign values are kept, in order.
   - `301 …/c/vetements/pulls?color=noir&prix=7000-&utm_source=a`.
   - `304`: same `ETag` after another render in between.

6. **A crossed price range is refused (browser, 1280 px).** Open `http://127.0.0.1:4200/c/vetements/pulls?prix=7050-`, type `70` in **Maximum (€)** and press `Tab`.

   ✅ The address stays `?prix=7050-`, the red message « Le prix maximum doit être supérieur ou égal au prix minimum. » shows under the fields, and they read `70` and `99` again.

7. **Focus survives the stock switch (browser, 1280 px).** Open `http://127.0.0.1:4200/c/vetements/pulls?color=noir&prix=7900-7900&stock=1`, press `Tab` until **En stock uniquement** has focus and press `Space`.

   ✅ The address becomes `?color=noir&prix=7900-7900`, the availability filter disappears (zero in stock), and focus is on the filter panel, never on the page body.

8. **Search unavailable links to the store's categories (terminal 2).** Stop the stack's Meilisearch, then read the search page:

   ```bash
   kill $(ss -ltnp | grep ':7700 ' | grep -oP 'pid=\K[0-9]+')
   curl -s -o /dev/null -D - -H 'Accept: text/html' "$H/recherche?q=pull" | grep -iE '^HTTP|^cache-control'
   curl -s -H 'Accept: text/html' "$H/recherche?q=pull" | python3 -c 'import sys,re; m=re.search(r"<nav aria-label=\"Rayons\".*?</nav>", sys.stdin.read(), re.S); print(re.findall(r"href=\"([^\"]+)\"", m.group(0)))'
   ```

   ✅ `HTTP/1.1 200 OK`, `cache-control: no-store`, then `['/c/vetements', '/c/editions-livres', '/c/entretien']`: the store's own top-level categories (the former demo navigation also listed *Chaussures*).

9. **Cleanup.** Press `Ctrl+C` in terminal 1, then run:

   ```bash
   psql postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres -qc "DROP DATABASE IF EXISTS gelyan_p14f WITH (FORCE)" && rm -f .gelyan-dev/p14f.log
   ```

   ✅ No error; the database is gone.

### Retest after fix — counter-review of the P14F fixes (G1–G10)

Covers only what G1–G10 changed. Automated: `p1_4f_search_facets.rs` gains 4 live tests (G2 job created ahead, G3 lost index, G4 sorts before the new settings, G5 product page price) and a unit test for G1; each fails without its fix. Vitest covers G6 and G9. Start from steps 1 and 2 above, then:

1. **Automated gate (terminal 1).** `./scripts/check-all.sh` ✅ ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (Vitest storefront 264, admin 331; Playwright + axe 121/121).

2. **The product page and the card price an HT row the same way on a TTC channel (G5, terminal 2).**

   ```bash
   DB=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14f
   A=http://127.0.0.1:8090/api/store/v1
   psql "$DB" -qAtc "UPDATE product_prices SET price = 60.00, tax_included = FALSE WHERE product_id = (SELECT id FROM products WHERE sku = 'KP-PULL-LEGER-SABLE') AND min_qty = 1"
   curl -s "$A/resolve?path=pull-leger-sable" | python3 -c 'import json,sys; d=json.load(sys.stdin); p=d.get("product",d); print(p["price_display"], p["tax_included"])'
   curl -s "$A/resolve?path=vetements/pulls" | python3 -c 'import json,sys; d=json.load(sys.stdin); c=d.get("category",d); print([(i["name"],i["price_display"]) for i in c["products"] if "Sable" in i["name"]])'
   ```

   ✅ `72,00 € True`, then `[('Pull léger — Sable', '72,00 €')]`: both show 72,00 € TTC (before the fix the product page showed 60,00 €).

3. **A document write never recreates a lost index (G3, terminal 2).** The dev key is the default from `scripts/dev.sh`.

   ```bash
   M=http://127.0.0.1:7700; K="Authorization: Bearer ${GELYAN_DEV_SEARCH_KEY:-gelyan_dev_meilisearch_master_key_32chars}"
   curl -s -H "$K" -X DELETE $M/indexes/gelyan_products_default_fr >/dev/null; sleep 2
   psql "$DB" -qAtc "INSERT INTO async_jobs (queue, job_type, payload) SELECT 'default', 'search.upsert_product', jsonb_build_object('product_id', id) FROM products WHERE sku = 'KP-PULL-LEGER-SABLE'"
   sleep 30
   psql "$DB" -Atc "SELECT job_type, queue, status FROM async_jobs WHERE job_type IN ('search.upsert_product','search.reindex_store') ORDER BY created_at DESC LIMIT 2"
   curl -s "$A/search?q=sable" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["total"], [i["name"] for i in d["items"]])'
   ```

   ✅ The newest rows are `search.reindex_store|search_reindex|completed` then `search.upsert_product|default|completed`: the write queued a full rebuild instead of recreating the index with default settings. The search then answers `2 ['Pull léger — Sable', 'Hoodie Essentiel Kopang']`.

4. **The price message never outlives the filters (G6, browser, 1280 px).** Open `http://127.0.0.1:4200/c/vetements/pulls?prix=-7050`, type `71` in **Minimum (€)**, press `Tab`, then click **Tout effacer**.

   ✅ After `Tab`, the address stays `?prix=-7050` and « Le prix maximum doit être supérieur ou égal au prix minimum. » shows, announced from the minimum field too. After **Tout effacer**, the address is `/c/vetements/pulls` and the message is gone.

5. **Cleanup.** Press `Ctrl+C` in terminal 1, then run:

   ```bash
   psql postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres -qc "DROP DATABASE IF EXISTS gelyan_p14f WITH (FORCE)" && rm -f .gelyan-dev/p14f.log
   ```

   ✅ No error; the database is gone.

### Retest after fix — second counter-review (H1–H3)

Automated: `p1_4f_search_facets.rs` gains `a_missing_index_under_configuration_is_not_reported_lost` (H2), and the G4 test now checks the offered sorts (H3). Vitest covers H1 on the category page. Each new check fails without its fix. Start from steps 1 and 2 above, then:

1. **Automated gate (terminal 1).** `./scripts/check-all.sh` ✅ ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (Vitest storefront 265, admin 331; Playwright + axe 121/121).

2. **Only relevance is offered until the new sort fields are applied (H3, terminal 2).**

   ```bash
   DB=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14f
   A=http://127.0.0.1:8090/api/store/v1
   show() { curl -s "$A/search?q=pull&sort=price_asc" | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["sort"], [s["code"] for s in d["sorts"]], len(d["items"]))'; }
   show
   psql "$DB" -qAtc "UPDATE search_index_states SET filterable_attributes = '{}'"
   show
   ```

   ✅ First `price_asc ['relevance', 'newest', 'price_asc', 'price_desc', 'name_asc'] 4`. Then, with the state of an index whose P1.4f settings were never recorded, `relevance ['relevance'] 4`: the search still answers and offers no sort it would ignore.

3. **Cleanup.** Press `Ctrl+C` in terminal 1, then run:

   ```bash
   psql postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres -qc "DROP DATABASE IF EXISTS gelyan_p14f WITH (FORCE)" && rm -f .gelyan-dev/p14f.log
   ```

   ✅ No error; the database is gone.

### Retest after fix — third counter-review (I1–I2)

Verdict of that round: clean; its two FAIBLE findings were fixed anyway. Both are timing or engine-failure cases a person cannot trigger reliably by hand, so they are covered by live tests that fail without their fix:
- `a_missing_index_under_configuration_is_not_reported_lost` (I1): a search job that finds no index waits while settings are applied, then writes to the recreated index; nothing is reset and no extra rebuild is queued.
- `a_failed_lost_index_report_keeps_the_sql_fallback` (I2): a category page whose lost-index report fails still gets its SQL fallback (5 products, filters unavailable).

1. **Automated gate (terminal 1).** `./scripts/check-all.sh` ✅ ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (Vitest storefront 265, admin 331; Playwright + axe 121/121; `p1_4f_search_facets` 31 tests).

2. **Only the new P1.4f live tests (terminal 1).** With the disposable Meilisearch of step 1 still running (`MEILISEARCH_URL`, `MEILISEARCH_API_KEY` exported):

   ```bash
   CI=true cargo test -p gelyan-core --test p1_4f_search_facets -- a_missing_index_under_configuration a_failed_lost_index_report
   ```

   ✅ `test result: ok. 2 passed`.

### Retest after fix — fourth counter-review (J1–J3)

J1 is a lock-timing case, covered by a live test that fails without the fix: `a_search_job_waits_for_the_settings_lock_only_so_long` holds the store's settings lock and checks that a search job gives up after its bounded wait (2 s), without resetting anything or queueing a rebuild. `a_failed_lost_index_report_keeps_the_sql_fallback` now also checks the search path, and the I1 test checks that the document lands in the recreated index.

1. **Automated gate (terminal 1).** `./scripts/check-all.sh` ✅ ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (Vitest storefront 265, admin 331; Playwright + axe 121/121; `p1_4f_search_facets` 32 tests).

2. **Only the lock tests (terminal 1).** With the disposable Meilisearch of step 1 still running:

   ```bash
   CI=true cargo test -p gelyan-core --test p1_4f_search_facets -- a_search_job_waits a_missing_index_under_configuration a_failed_lost_index_report
   ```

   ✅ `test result: ok. 3 passed`, in a few seconds (the bounded wait is 2 s).

### Retest after fix — fifth counter-review (K1–K3)

A search job now waits at most 2 s for a store's settings lock (K1), and the bounded-wait test fails instead of hanging when the wait is unbounded (K2). Same two steps as the previous retest:

1. **Automated gate (terminal 1).** `./scripts/check-all.sh` ✅ ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (Vitest storefront 265, admin 331; Playwright + axe 121/121; `p1_4f_search_facets` 32 tests). On a machine with many cores, if a `cargo test` step fails with `out of shared memory` while applying migration 1, the parallel test databases have exhausted PostgreSQL's lock table (`max_locks_per_transaction` × `max_connections`): rerun with `RUST_TEST_THREADS=8 ./scripts/check-all.sh`.

2. **Only the lock tests (terminal 1).**

   ```bash
   CI=true cargo test -p gelyan-core --test p1_4f_search_facets -- a_search_job_waits a_missing_index_under_configuration a_failed_lost_index_report
   ```

   ✅ `test result: ok. 3 passed`, in a few seconds.

### Retest after fix — variant matching, replay and batch reads (P14F-024, 006, 043, K1–K3)

1. **Targeted retest.** Use the same development roles and disposable Meilisearch CE as above. Export `DATABASE_URL` for the test migrator, `MEILISEARCH_URL` and `MEILISEARCH_API_KEY`. From the repository root run

   ```bash
   CI=true cargo test -p gelyan-core --lib --test p1_4f_search_facets -- batch_documents_match a_reactivation_during_replay a_single_active_variant a_search_job_waits a_missing_index_under_configuration a_failed_lost_index_report
   ```

   Expect one library test and five integration tests to pass. The library test compares a mixed batch with individual documents and counts three reads for either one or several simple products after context loading. The integration tests exercise the schema-1 upgrade, same-SKU selections, a reactivation before the replay delete, retry of a conflicting write, bounded lock polling and fallback during index loss.

2. **Storefront.** On the disposable demo stack from step 2, open `/c/vetements/pulls?color=gris-granit&size=s` at 375 and 1280 px. No product matches. Change `size=s` to `size=m`. Two products match, with one *Pull marin Kopang* at €74. Change to `size=l&stock=1`. No product matches because grey L is sold out. These checks also run in Playwright. Follow the main cleanup step afterwards.

3. **Full gate.** `RUST_TEST_THREADS=8 ./scripts/check-all.sh` must end with `ALL DEFINITION-OF-DONE CHECKS PASSED.`.

### Retest after fix — contre-revue P14F-R2-001…R2-018

Automated coverage of the review fixes. Use the development roles and disposable Meilisearch CE from the top of this file; export `DATABASE_URL`, `GELYAN_CORE_DATABASE_URL`, `MEILISEARCH_URL` and `MEILISEARCH_API_KEY`.

1. **Backend integration (terminal 1).**

   ```bash
   CI=true cargo test -p gelyan-core --test p1_4f_search_facets
   CI=true cargo test -p gelyan-api --test p1_4f_search_facets_http
   ```

   ✅ `36 passed` and `2 passed`. The new cases include `a_lost_index_is_unavailable_and_queues_its_rebuild` (an empty recreated index stays unavailable until the full reindex), `a_reindex_never_records_schema_after_an_index_loss`, `listings_and_suggestions_check_the_sql_stock_when_products_are_hidden`, the grey-M variant query assertion and the new offer tests for representative price bounds, name tie-breaks and projection truncation. The unit suite in `gelyan-search-meilisearch` adds `offer_projection_requests_only_the_fields_the_query_uses`.

2. **HTTP contract (terminal 1).** Already in the second command above: instant search refuses `f.color`/`f.size` with `400 invalid_listing_query` and the search-page assertions still pass.

3. **Storefront and Admin (terminal 1).** `npm run test:apps` ✅ `273` storefront and `334` admin tests. The new cases cover the stale-suggestion race, clear/submit invalidation, 201-character truncation and control characters in the header, the single slider commit, the card's representative-variant link, code-point counting in the Admin, the late-success store guard, the dialog close/focus on SQL fallback and the partial-results hint on an empty list.

4. **Playwright + axe.** `CI=true npm run test:e2e` ✅ `121 passed` (the freshness test now states the accepted async contract).

5. **Full gate.** `RUST_TEST_THREADS=8 ./scripts/check-all.sh` ✅ ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.`, including migration 35 and the regenerated `.sqlx`, OpenAPI and SDKs.

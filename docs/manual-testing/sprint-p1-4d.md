# Sprint P1.4d — Product CSV import from a Magento export

This list runs on your machine with the original Kopang fixtures of the repository. It proves that Gelyan imports a file in the Magento 2.4 export format as specified. Your own export is a separate check, [I7](#i7--your-own-magento-export), at the end.

You need PostgreSQL 18 with the development roles, Meilisearch CE and the npm packages ([setup](../development-setup.md)). The database `gelyan_p14d` is created for this test and dropped at the end. The Admin runs on port 8090 and the storefront on 4200; port 8080 is not used. Run the commands from the repository root.

1. **Start everything (terminal 1).** Keep this terminal open.

   ```bash
   GELYAN_DEV_DB=gelyan_p14d npm run dev -- --fresh
   ```

   ✅ The summary lists the storefront on `http://127.0.0.1:4200/` and the Admin on `http://127.0.0.1:8090/admin/`.

2. **Open the import screen (browser).** Open `http://127.0.0.1:8090/admin/login` and sign in with `owner@gelyan.local` / `OwnerPassword!2026`. In the menu, open **Catalogue → Import CSV**.

   ✅ The page « Importer des produits depuis Magento » shows four steps, **Fichiers** highlighted. *Envoyer et analyser* is disabled until a CSV is chosen.

3. **Send the fixture files (browser).** In **Export produits (CSV)**, choose `crates/gelyan-core/tests/fixtures/catalog-import/catalog_product_kopang.csv`. In **Images (ZIP, facultatif)**, choose `crates/gelyan-core/tests/fixtures/catalog-import/images_kopang.zip`. Click **Envoyer et analyser**.

   ✅ After a few seconds the step **Correspondances** opens. Every value already has a choice: Gelyan proposed the single channel, the single root, « Standard Rate Goods » for both tax classes, « Default » for both attribute sets, and « Ignorer ces lignes » for the two store views, whose codes match no store.

4. **Correct two mappings (browser).** Change only these two, leave the options as they are, then click **Vérifier le fichier**.

   | Value of the file | Choice |
   | --- | --- |
   | « fr » (Vues magasin) | Boutique France — Default Channel |
   | « Aucun » (Classes de TVA) | VAT Exempt |

   ✅ The step **Vérification** opens after a few seconds.

5. **Read the dry run (browser).**

   ✅ À créer **12**, À mettre à jour **0**, Inchangés **0**, En erreur **0**, Catégories à créer **5**, Options à créer **3**, Images à ajouter **14**, Variantes à rattacher **8**. The price preview lists five products with the price of the file and the price shown to customers. The report has no error. It lists 19 lines: warnings for the unknown attributes « entretien » and « matiere » and for the columns Gelyan does not import (line 2), the ignored store view « en » (line 9) and the draft of `KP-BOUGIE-ANCIENNE` (line 20, disabled on every channel); informations for the cleaned description (line 2), the 3 new options and the 5 new categories. No technical code is displayed.

6. **Filter and download the report (browser).** Click **Avertissements**, then **Tout**, then **Télécharger le rapport (CSV)**.

   ✅ The table follows the filter. The downloaded file opens in a spreadsheet with French accents intact.

7. **Import (browser).** Click **Importer 12 produits**.

   ✅ « Terminé » after about a minute (the development server is a debug build and encodes 14 product photos in WebP and AVIF; a release build is much faster): Créés **12**, Mis à jour **0**, Inchangés **0**, Non importés **0**. **Produits créés (12 premiers)** opens the list of SKUs; `KP-PLAID-GRANIT` opens its product page in the Admin.

8. **See a product in the shop (browser).** Open `http://127.0.0.1:4200/p/plaid-granit`.

   ✅ « Plaid Granit » is displayed with three photos: the plaid laid flat, the knotted fringes, the plaid on an armchair. The description is a formatted paragraph; the script that the file contained is gone. On `http://127.0.0.1:4200/p/cabas-kopang`, choosing « Noir » or « Gris granit » shows the photo of that colour.

9. **Import the same files again (browser).** Back on **Catalogue → Import CSV**, click **Nouvel import** if the finished import is still shown, then send the same two files as in step 3 and click **Vérifier le fichier** without changing anything.

   ✅ The mappings are the ones you chose at step 4. The dry run says À créer **0**, Inchangés **12**, Images à ajouter **0**, and the button reads **Terminer l’import (aucun changement)**. After it: Créés **0**, Inchangés **12**. The list **Imports récents** shows two imports « Terminé ».

10. **Refuse a file that is not UTF-8 (terminal 2, then browser).** Create the file, then send it in **Fichiers** (CSV only).

    ```bash
    printf 'sku,name\nKP-LATIN,\xe9t\xe9\n' > /tmp/p14d-latin1.csv
    ```

    ✅ The import ends in **Échec** with « Le fichier n’est pas encodé en UTF-8. Exportez-le à nouveau depuis Magento. » The report has one error on line 2. No product is created.

11. **Check the API protections (terminal 2).** Run the four commands in order.

    ```bash
    curl -sS -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8090/api/admin/v1/catalog-imports
    ```

    ```bash
    curl -sS -c /tmp/p14d-cookies -H 'X-Gelyan-Client: manual' -H 'Content-Type: application/json' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8090/api/admin/v1/auth/login
    ```

    ```bash
    curl -sS -b /tmp/p14d-cookies -F csv=@crates/gelyan-core/tests/fixtures/catalog-import/catalog_product_kopang.csv -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8090/api/admin/v1/catalog-imports
    ```

    ```bash
    curl -sS -b /tmp/p14d-cookies -H 'X-Gelyan-Client: manual' -D - -o /dev/null http://127.0.0.1:8090/api/admin/v1/catalog-imports | grep -i '^cache-control'
    ```

    ✅ `401` without a session, `200` for the sign-in, `403` for an upload without the anti-CSRF header (no import is created), and `cache-control: no-store`.

12. **Clean up.** Press `Ctrl+C` in terminal 1, then drop the test database and the temporary files.

    ```bash
    psql postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres -c "DROP DATABASE IF EXISTS gelyan_p14d"
    ```

    ```bash
    rm -f /tmp/p14d-latin1.csv /tmp/p14d-cookies
    ```

    ✅ The first command prints `DROP DATABASE`.

## Retest after fix

This part covers only the scenarios touched by the review fixes. Migration 32 changed (stricter storage keys), so start from a fresh database as in step 1.

1. **Start again (terminal 1).** Run step 1, then steps 2 to 4.

   ✅ Same results as before.

2. **Price preview (browser).** On **Vérification**, look at the column **Canal** of the price preview.

   ✅ It shows « Default Channel », never a code.

3. **Filter, then download the report twice (browser).** Click **Informations** then **Avertissements** quickly, then **Télécharger le rapport (CSV)** twice quickly, then import (step 7).

   ✅ The table shows only warnings (no « Information » row stays behind). Both files open with the 19 lines and French accents intact.

4. **Description layout (browser).** Open `http://127.0.0.1:4200/p/plaid-granit` and expand the description.

   ✅ The paragraph and the bullet list follow each other with no empty line between them.

5. **Short description with HTML (terminal 2, then browser).** Create a one-product file whose short description contains HTML.

   ```bash
   python3 -I -c "import csv; src='crates/gelyan-core/tests/fixtures/catalog-import/catalog_product_kopang.csv'; rows=list(csv.reader(open(src, encoding='utf-8-sig', newline=''))); head=rows[0]; row=next(r for r in rows[1:] if r[0]=='KP-PLAID-GRANIT' and r[1]==''); row[head.index('short_description')]='<p>Laine &amp; coton <strong>des Vosges</strong></p>'; w=csv.writer(open('/tmp/p14d-short.csv', 'w', encoding='utf-8', newline='')); w.writerow(head); w.writerow(row)"
   ```

   Send `/tmp/p14d-short.csv` with the fixture ZIP, click **Vérifier le fichier**, then import.

   ✅ The dry run says À mettre à jour **1**. The report has the information « La description courte est importée en texte simple : sa mise en forme HTML a été retirée. » on line 2. Open `http://127.0.0.1:4200/p/plaid-granit?retest=1` (the page you saw at step 4 stays in the browser cache for up to a minute): the text under the title reads « Laine & coton des Vosges », with no tag and no `&amp;`.

6. **Clean up.** Run step 12, then remove the extra file.

   ```bash
   rm -f /tmp/p14d-short.csv
   ```

## Retest after fix — deep review (P14D-001 to P14D-066)

This part covers the scenarios the deep review changed. Start from a fresh database.

1. **Start again (terminal 1).** Run step 1, then steps 2 and 3.

   ✅ On **Correspondances**, **Prix du fichier** reads « TTC (toutes taxes comprises) », the display of « Default Channel », and its help says it follows the channel chosen for the website.

2. **Same dry run and import as before (browser).** Run steps 4, 5 and 7.

   ✅ The same counts as steps 5 and 7: À créer **12**, Images à ajouter **14**, Variantes à rattacher **8**, then Créés **12**. While the import runs, the button reads **Arrêter l’import**, with a line saying that the batch in progress is canceled whole.

3. **Swap the photos of a product (terminal 2, then browser).** Create a file where the detail photo of the plaid becomes its main photo, with a description without tags.

   ```bash
   python3 -I -c "import csv; src='crates/gelyan-core/tests/fixtures/catalog-import/catalog_product_kopang.csv'; rows=list(csv.reader(open(src, encoding='utf-8-sig', newline=''))); head=rows[0]; row=next(r for r in rows[1:] if r[0]=='KP-PLAID-GRANIT' and r[1]==''); row[head.index('base_image')]='/k/p/kp-plaid-granit-detail.jpg'; row[head.index('additional_images')]='/k/p/kp-plaid-granit.jpg,/k/p/kp-plaid-granit-cache.jpg'; row[head.index('short_description')]='__EMPTY__VALUE__'; row[head.index('description')]='Laine & coton des Vosges'; w=csv.writer(open('/tmp/p14d-photos.csv', 'w', encoding='utf-8', newline='')); w.writerow(head); w.writerow(row)"
   ```

   Click **Nouvel import**, send `/tmp/p14d-photos.csv` with the fixture ZIP, click **Vérifier le fichier**, then import.

   ✅ The dry run says À mettre à jour **1**, Images à ajouter **0**. After the import: Mis à jour **1**, and the product still has three photos (nothing added twice).

4. **See the new main photo and the structured data (terminal 2).**

   ```bash
   curl -sS 'http://127.0.0.1:4200/p/plaid-granit?retest=2' | grep -o '"description":"[^"]*"' | head -1
   ```

   ✅ `"description":"Laine \u0026 coton des Vosges"`: `\u0026` is how the page writes « & » inside JSON. Before the fix it read `\u0026amp;`. Open `http://127.0.0.1:4200/p/plaid-granit?retest=2`: the first photo is now the knotted fringes.

5. **A product on sale cannot lose its weight (terminal 2, then browser).**

   ```bash
   python3 -I -c "import csv; src='crates/gelyan-core/tests/fixtures/catalog-import/catalog_product_kopang.csv'; rows=list(csv.reader(open(src, encoding='utf-8-sig', newline=''))); head=rows[0]; row=next(r for r in rows[1:] if r[0]=='KP-PLAID-GRANIT' and r[1]==''); row[head.index('weight')]='0'; w=csv.writer(open('/tmp/p14d-weight.csv', 'w', encoding='utf-8', newline='')); w.writerow(head); w.writerow(row)"
   ```

   Click **Nouvel import**, send `/tmp/p14d-weight.csv` alone, and click **Vérifier le fichier**.

   ✅ En erreur **1**. The report has the error « Ce produit est en vente : son poids doit rester supérieur à zéro. » on line 2, column `weight`. The alert says « Aucun produit du fichier ne peut être importé », not that there are too many errors, and no import button is offered. Click **Annuler l’import**.

6. **A quote left open is refused (terminal 2, then browser).**

   ```bash
   printf 'sku,name\nKP-QUOTE,"Plaid\n' > /tmp/p14d-quote.csv
   ```

   Click **Nouvel import** and send `/tmp/p14d-quote.csv` alone.

   ✅ The import ends in **Échec** with « Un guillemet ouvert n’est jamais refermé : le fichier est tronqué ou mal exporté. » The report has one error on line 2.

7. **Clean up.** Run step 12, then remove the extra files.

   ```bash
   rm -f /tmp/p14d-photos.csv /tmp/p14d-weight.csv /tmp/p14d-quote.csv
   ```

## Retest after fix — counter-review (P14D-012, P14D-010, P14D-064)

Attaching variants must not publish a draft configurable the file does not ask to publish. Start from a fresh database. The failed `COMMIT` paths (P14D-010, P14D-064) need a lost connection and are covered by the integration test `review_failed_commit_keeps_staged_images_for_the_deferred_cleanup`, not by this list.

1. **Start again (terminal 1).** Run step 1, then step 2.

2. **Create the two files (terminal 2).** The first holds the bag `KP-CABAS` alone. The second holds its eight variants and the bag again, with `product_online` left empty.

   ```bash
   python3 -I -c "import csv; src='crates/gelyan-core/tests/fixtures/catalog-import/catalog_product_kopang.csv'; rows=list(csv.reader(open(src, encoding='utf-8-sig', newline=''))); head=rows[0]; par=next(r for r in rows[1:] if r[0]=='KP-CABAS' and r[1]==''); kids=[r for r in rows[1:] if r[0].startswith('KP-CABAS-') and r[1]=='']; w=csv.writer(open('/tmp/p14d-parent.csv', 'w', encoding='utf-8', newline='')); w.writerow(head); w.writerow(par); par[head.index('product_online')]=''; w=csv.writer(open('/tmp/p14d-variants.csv', 'w', encoding='utf-8', newline='')); w.writerow(head); w.writerows(kids); w.writerow(par)"
   ```

3. **Import the bag without its variants (browser).** Send `/tmp/p14d-parent.csv` with the fixture ZIP, click **Vérifier le fichier** (the mappings are prefilled), then **Importer 1 produit**.

   ✅ The dry run says À créer **1** and lists eight errors « La variante « KP-CABAS-… » n'existe ni dans le fichier ni dans Gelyan. » and the warning « Le produit configurable est importé en brouillon : corrigez ses variantes en erreur puis activez-le. » The import ends « Terminé avec erreurs », Créés **1**. The bag is a draft enabled on « Default Channel ».

4. **Import the variants (browser).** Click **Nouvel import**, send `/tmp/p14d-variants.csv` with the fixture ZIP, click **Vérifier le fichier**, then **Importer 9 produits**.

   ✅ The dry run says À créer **8**, À mettre à jour **1**, En erreur **0**, Variantes à rattacher **8**. The import ends « Terminé », Créés **8**, Mis à jour **1**.

5. **The bag is still a draft (terminal 2).**

   ```bash
   curl -sS -o /dev/null -w '%{http_code}\n' 'http://127.0.0.1:4200/p/cabas-kopang?retest=3'
   ```

   ✅ `404`: its eight variants are attached, but the file did not ask to publish it. Before the fix this printed `200`.

6. **Publish it from the file (browser, then terminal 2).** Click **Nouvel import**, send `/tmp/p14d-parent.csv` (its `product_online` is `1`) with the fixture ZIP, click **Vérifier le fichier**, then **Importer 1 produit**.

   ```bash
   curl -sS -o /dev/null -w '%{http_code}\n' 'http://127.0.0.1:4200/p/cabas-kopang?retest=4'
   ```

   ✅ The dry run says À mettre à jour **1**, En erreur **0**; the import ends « Terminé », Mis à jour **1**. The command prints `200`.

7. **Clean up.** Run step 12, then remove the extra files.

   ```bash
   rm -f /tmp/p14d-parent.csv /tmp/p14d-variants.csv
   ```

## I7 — your own Magento export

This check uses your real export and, if you have it, the ZIP of `pub/media/catalog/product` without its `cache` folder. Nothing is copied into the repository. Use a database of its own.

1. **Start a clean shop (terminal 1).**

   ```bash
   GELYAN_DEV_DB=gelyan_p14d_i7 npm run dev -- --fresh
   ```

   ✅ The Admin is on `http://127.0.0.1:8090/admin/`.

2. **Prepare Gelyan (browser).** Create the attributes used by your products (**Catalogue → Attributs**), including the variant axes of your configurable products (a list attribute with **Axe de variante** switched on). Without them, the report lists « Attribut inconnu » and the configurable products stay drafts.

3. **Import (browser).** In **Catalogue → Import CSV**, send your CSV and your ZIP, map every value, read the dry run, then import.

   ✅ Every line of the report names a line number of your file. The counts of the dry run match the counts of the import. Importing the same files a second time gives *Créés 0* and adds no image.

4. **Clean up.** Press `Ctrl+C` in terminal 1, then drop the database.

   ```bash
   psql postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres -c "DROP DATABASE IF EXISTS gelyan_p14d_i7"
   ```

   ✅ `DROP DATABASE`.

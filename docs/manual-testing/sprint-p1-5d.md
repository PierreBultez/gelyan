# Sprint P1.5d — Finish and full verification

This list runs locally with the disposable database `gelyan_dev`, native PostgreSQL 18, Meilisearch CE, the Admin on `http://127.0.0.1:8090/admin` and the storefront on `http://127.0.0.1:4200`. Port `8080` is not used.

Keep the address `127.0.0.1`, not `localhost`: the payment page returns to `127.0.0.1`, and the browser would not find your order.

You need PostgreSQL 18 with the development roles, Meilisearch CE, Rust/Cargo, the npm packages and Google Chrome. Every command runs from the repository root. Look at each page twice: at 1280 px, then at 375 px (device toolbar of the browser).

The first start downloads the photo pack (about 208 MB) and keeps it in `var/cache/demo-assets/`.

1. **Install the full shop without any option (terminal 1).** This erases `gelyan_dev`. The two mocks only simulate the card payment and the pick-up points. Keep the terminal open until the end.

   ```bash
   npm run dev -- --fresh --stripe-mock --mondial-relay-mock
   ```

   ✅ `Checking the photo pack of the demo`, then `Gelyan is running — Ctrl+C to stop everything` and `Photos: 276 installed`.

2. **The downloaded pack is the published one (terminal 2).**

   ```bash
   sha256sum var/cache/demo-assets/a8256adef3fad2df61c9e73ced65c27e5d634f088b419b3c0160d475bf403365.tar.zst
   ```

   ✅ The fingerprint printed is the name of the file.

3. **The cache works without network (terminal 2).** The command points at a proxy that does not exist. It only checks the photos: nothing is installed.

   ```bash
   HTTPS_PROXY=http://127.0.0.1:9 target/debug/gelyan-cli demo install --check-only
   ```

   ✅ `"missing_photos": []`, after about fifteen seconds.

4. **Header and home (browser).** Open `http://127.0.0.1:4200/`.

   ✅ At 1280 px the four departments hold on one line. The footer has *Suivre une commande* and says that Kopang is a fictional brand. No empty slot.

5. **Search and category (browser).** Type `hoodie` in the search field, then open `http://127.0.0.1:4200/c/homme`.

   ✅ The suggestion shows the whole name *Hoodie Kveld*. The category shows 36 products with their photo. At 375 px, names, prices and swatches stay inside their card.

6. **Product pages (browser).** Open `http://127.0.0.1:4200/p/hoodie-kveld`, then `http://127.0.0.1:4200/p/ceinture-ask-gravee-a-vos-initiales`, then `http://127.0.0.1:4200/p/atelier-en-ligne-stell-entretenir-la-laine-et-le-cuir`.

   ✅ Hoodie: *Guide des tailles* next to the sizes, *Composition et entretien*, *À porter avec*. Belt: at 375 px the length buttons stay inside the page. Workshop: *Va bien avec*, no size guide.

7. **Switch on the pick-up points (browser).** Open `http://127.0.0.1:8090/admin/login`, sign in with `owner@gelyan.local` / `OwnerPassword!2026`, go to **Paramètres → Livraison** and choose the channel **Kopang** in the scope selector. In *Mondial Relay — Point Relais*, switch on **Activer Mondial Relay**, set **Code enseigne** to `BDTEST13` and **Clé privée** to `TestAPI1key` (public test values, sent to the local mock only), then click **Enregistrer**.

   ✅ The settings are saved.

8. **An order to a pick-up point (browser).** On `http://127.0.0.1:4200/p/hoodie-kveld`, choose *Vert forêt* and *M*, click **Ajouter au panier**, then **Passer la commande**. Enter an e-mail address, choose *Point Relais Mondial Relay*, search `75011`, choose the first point and confirm. Fill in the names, an address in Paris and a mobile number. Choose *Carte bancaire*, accept the terms, click **Commande avec obligation de paiement**, then **Payer** on the simulated payment page.

   ✅ *Merci*, with the photo of the green hoodie, the pick-up point and the total 94,30 €. Nothing is charged: the payment page is local.

9. **The delivery choice is kept (browser).** Add another product to the cart and open `http://127.0.0.1:4200/checkout`. Fill in the address and choose *Colis suivi France* at once, without waiting for the rates.

   ✅ The box stays ticked and the summary shows 5,90 €.

10. **Tracking and invoice (terminal 2, then browser).** This prints the link sent by e-mail for the order of step 8.

    ```bash
    grep -rhoE 'http[^ ]*/suivi-commande#t=[A-Za-z0-9_-]+' .gelyan-dev/mail | tail -1
    ```

    Open the link and click **Télécharger**.

    ✅ The page shows the steps, the photo, the pick-up point and the invoice. The PDF opens.

11. **Withdrawal (browser).** On the tracking page, click **Exercer mon droit de rétractation**. Fill in the names, the order number and the e-mail address, click **Relire ma déclaration**, then **Confirmer la rétractation**.

    ✅ *Étape 1 sur 2*, *Étape 2 sur 2*, then *Rétractation enregistrée*.

12. **Legal pages and 404 (browser).** Open `http://127.0.0.1:4200/legal/mentions-legales`, `http://127.0.0.1:4200/guide-des-tailles` and `http://127.0.0.1:4200/page-absente`.

    ✅ At 1280 px the legal pages have a side menu. The 404 page offers the search, the home page and the departments. The *Démo* banner is everywhere.

13. **The sharing image (terminal 2).**

    ```bash
    curl -s http://127.0.0.1:4200/ | grep -oE '<meta property="og:(title|image)"[^>]*>'
    ```

    ✅ The title is *Kopang* and the image is a file of the shop. In `http://127.0.0.1:8090/admin/content/home` (`owner@gelyan.local` / `OwnerPassword!2026`), the card *Partage* changes it.

14. **Speed (terminal 2).** About a minute and a half.

    ```bash
    node scripts/measure-web-vitals.mjs http://127.0.0.1:4200
    ```

    ✅ LCP under 2500 ms and CLS under 0.1 on the three pages.

15. **Automatic tests (terminal 2, Ctrl+C in terminal 1 first; disposable `gelyan_e2e` database).**

    ```bash
    npm run test:e2e -- tests/05- tests/32-
    ```

    ✅ No failed test.

## Retest after fix

**An unchanged page keeps its `ETag`.** Two head tags could change place between two renders, so the cache received the whole page again. With the shop of step 1 running (terminal 2):

```bash
for i in $(seq 20); do curl -s -o /dev/null -D - http://127.0.0.1:4200/p/hoodie-kveld | grep -i '^etag'; done | sort | uniq -c
```

✅ One line only, starting with `20`.

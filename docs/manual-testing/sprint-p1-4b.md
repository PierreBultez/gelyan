# Sprint P1.4b — Pick-up points and Mondial Relay

Everything runs locally on native PostgreSQL 18, native Meilisearch CE, and the zero-dependency Mondial Relay API1 mock (`e2e/support/mondial-relay-mock.mjs` on `http://127.0.0.1:12113`). Nothing leaves your machine unless you run the separate optional live API1 check at the end. Use the storefront at `http://127.0.0.1:4200` and the Admin at `http://127.0.0.1:8090/admin/` (port 8080 is not used).

1. **Run the automated verification gate (terminal).** From the repository root, run the full gate (SQLx offline check, `cargo fmt`, `cargo clippy`, `cargo deny`, Rust unit/proptest/PostgreSQL 18 tests, OpenAPI & SDK check, npm license audit, strict Angular builds, Vitest, Playwright + axe WCAG 2.1 AA, Factur-X validation, and rollout guard):

   ```bash
   ./scripts/check-all.sh
   ```

   ✅ Every gate passes with exit code `0`, including `crates/gelyan-shipping-mondial-relay` unit/proptest tests, `p1_4b_pickup_points`, `p1_4b_pickup_http`, `20-p1-4b-mondial-relay.spec.ts` (axe at 375 px & 1280 px), and `./scripts/check-facturx.sh`.

2. **Provision local PostgreSQL roles (terminal, once).** Safe to repeat:

   ```bash
   sudo -u postgres psql -f scripts/provision-postgres-dev.sql
   ```

   ✅ The command completes without `ERROR`.

3. **Start the disposable stack with the local Mondial Relay mock (terminal 1).** This drops and recreates only `gelyan_dev`, applies migrations through `31`, builds/starts the API on `8090`, storefront SSR on `4200`, Meilisearch CE on `7700`, and the local Mondial Relay mock on `12113`. Keep this terminal open and run all remaining commands in a second terminal:

   ```bash
   npm run dev -- --fresh --mondial-relay-mock
   ```

   ✅ The startup summary lists Storefront `http://127.0.0.1:4200/`, Admin `http://127.0.0.1:8090/admin/`, and Mondial Relay mock `http://127.0.0.1:12113`.

4. **Check Admin Mondial Relay configuration, write-only secrets, and synthetic connection test (browser).** Open [http://127.0.0.1:8090/admin/login](http://127.0.0.1:8090/admin/login) and sign in with `owner@gelyan.local` / `OwnerPassword!2026`. Go to **Paramètres → Livraison**, switch the scope selector to the channel (**Kopang**), and inspect **Mondial Relay — Point Relais**:
   - Note that before credentials are saved, the status badge shows **Désactivé** or **Identifiants manquants** and **Tester la connexion** is disabled.
   - Set **Activer Mondial Relay** to on, click **Définir** on **Code enseigne** (`BDTEST13`) and **Clé privée** (`TestAPI1key`), and click **Enregistrer**.
   - Reload the page: verify the secrets are write-only (never displayed back in inputs).
   - Click **Tester la connexion**.

   ✅ The status badge switches to **Prêt**, the write-only secrets never come back in the UI or `GET /api/admin/v1/config/values`, and **Tester la connexion** displays `Connexion réussie (1 point(s) relais trouvé(s) lors du test de connexion).`.

5. **Verify R1 — Search `75011`, sorted list, French hours/closures, keyboard selection, and `aria-live` (browser).** Open [http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir](http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir) and click **Ajouter au panier**, then open [http://127.0.0.1:4200/checkout](http://127.0.0.1:4200/checkout). Open DevTools **Network** tab first (for R3):
   - Select **Point Relais Mondial Relay** (`4,40 €`).
   - Enter `75011` in **Code postal** and click **Rechercher** (or press `Enter`).
   - Expand **Voir les horaires d’ouverture** on the first point.
   - Browse points using only the keyboard (`Tab` to the radio group, press `ArrowDown` twice to reach the 3rd point without collapsing the list or sending any network call), then press `Tab` to **Valider ce point relais** and press `Enter`.

   ✅ `3 points relais trouvés près de 75011` is announced in the `aria-live="polite"` status line, then `Point relais sélectionné : ATELIER ROQUETTE COLIS.` stays mounted and announced after confirmation. Results are sorted by distance (`320 m`, `950 m`, `2,4 km`) with French days (`Lundi`…`Dimanche`), French closure notice (`Fermé du 14 août 2027 au 16 août 2027`), and `Accessible PMR` badge. The Network tab shows **zero** requests outside `127.0.0.1` / `localhost` (no carrier, map, tile server, or CDN host — R3) and only **one** `PUT /api/store/v1/cart/shipping` request upon explicit confirmation.

6. **Verify R1 — 15-minute in-memory search cache (terminal + browser).** Check the mock's current `searchCalls`, then in the browser click **Changer de point relais**, search `75011` again, and re-check `searchCalls`:

   ```bash
   curl -sS http://127.0.0.1:12113/__state
   ```

   ✅ After repeating the identical `75011` search within 15 minutes, the 3 points appear immediately and `searchCalls` in `/__state` does **not** increment.

7. **Verify R1 — 7-second carrier delay fallback while home delivery stays selectable (terminal + browser).** Inject a 7 s delay on the mock, then search `75001` in the browser:

   ```bash
   curl -sS -X POST http://127.0.0.1:12113/__control -H 'Content-Type: application/json' -d '{"delayMs":7000}'
   ```

   ✅ After the 6 s server timeout, the picker displays `La recherche de points relais est momentanément indisponible. Vous pouvez choisir la livraison à domicile.` and **Colis suivi France métropolitaine** / **Livraison standard** remain selectable. Reset the mock before the next step:

   ```bash
   curl -sS -X POST http://127.0.0.1:12113/__reset
   ```

   ✅ The mock returns `{"ok":true}`.

8. **Verify R2 — Deleted pick-up point rejected before PlaceOrder Phase 1 (browser + terminal).** In the browser checkout, re-select **Point Relais Mondial Relay**, search `75011`, and choose **LIBRAIRIE VOLTAIRE RELAIS** (`000101`). Fill in billing address (`Camille Laurent`, `10 rue de Rivoli`, `75001 Paris`, e-mail `recette-p14b@example.test`), recipient (`Camille Laurent`, mobile `06 44 55 66 77`), select **Virement bancaire**, and accept the CGV. Before submitting, delete point `000101` on the mock:

   ```bash
   curl -sS -X POST http://127.0.0.1:12113/__control -H 'Content-Type: application/json' -d '{"removedPointIds":["000101"]}'
   ```

   Click **Commande avec obligation de paiement**.

   ✅ Checkout stays on `/checkout`, shows `Ce point relais n’est plus disponible pour votre colis. Veuillez choisir un autre point relais.`, clears the selected point from the cart, and creates no order. Reset the mock:

   ```bash
   curl -sS -X POST http://127.0.0.1:12113/__reset
   ```

   ✅ The mock returns `{"ok":true}`.

9. **Verify R2 — Carrier timeout with fresh snapshot (< 24 h) places the order and flags « Point non revérifié » (browser + terminal).** Re-search `75011` and re-select **LIBRAIRIE VOLTAIRE RELAIS** (`000101`). Inject a 7 s delay on the mock, then click **Commande avec obligation de paiement**:

   ```bash
   curl -sS -X POST http://127.0.0.1:12113/__control -H 'Content-Type: application/json' -d '{"delayMs":7000}'
   ```

   ✅ The order succeeds and redirects to `/order-confirmation`, displaying the frozen pick-up point (`LIBRAIRIE VOLTAIRE RELAIS`, `14 BOULEVARD VOLTAIRE`, `75011 PARIS`). Reset the mock:

   ```bash
   curl -sS -X POST http://127.0.0.1:12113/__reset
   ```

   ✅ The mock returns `{"ok":true}`.

10. **Verify R2 — Frozen pick-up point in e-mails, guest tracking, Admin order detail, and shipments (terminal + browser).** Inspect the captured demo e-mails in `.gelyan-dev/mail/` for `recette-p14b@example.test`:

    ```bash
    grep -l "recette-p14b@example.test" .gelyan-dev/mail/*.txt | xargs grep -n "LIBRAIRIE VOLTAIRE RELAIS\|/suivi-commande#t="
    ```

    - Open the printed `http://127.0.0.1:4200/suivi-commande#t=...` link in the browser.
    - Open [http://127.0.0.1:8090/admin/orders](http://127.0.0.1:8090/admin/orders), open the new order, confirm the bank transfer, and create a shipment with carrier `Mondial Relay`.

    ✅ Both `order_confirmation` and `guest_tracking_link` e-mails contain `LIBRAIRIE VOLTAIRE RELAIS` and `75011 PARIS`; the guest tracking page displays the frozen point; Admin order detail displays the frozen point, monospace ID `000101` with **Copier**, `fr-FR` `Choisi le` date, and the **Point non revérifié** warning badge; the shipment panel copies the frozen point and displays the **Point non revérifié** badge.

11. **Verify R3 — Zero credentials or recipient PII in service logs (terminal).** Check `.gelyan-dev/services.log`:

    ```bash
    ! grep -Eq "BDTEST13|TestAPI1key|\+33644556677|06 44 55 66 77" .gelyan-dev/services.log && echo "clean"
    ```

    ✅ Prints `clean` (zero matches).

12. **Optional — Separate live Mondial Relay API1 integration test (terminal, external network).** This test is `#[ignore]`d in CI and runs only on explicit opt-in against `https://api.mondialrelay.com/Web_Services.asmx`. Note that as of December 2026, Mondial Relay's live server returns HTTP `200` with `<STAT>95</STAT>` (*Merchant account not activated*) for the V-5.14 published test credentials `BDTEST13` / `TestAPI1key` (mapped by Gelyan to `CarrierErrorCategory::Misconfigured`). To test against an active Mondial Relay API1 account, pass its credentials via environment variables:

    ```bash
    GELYAN_MONDIAL_RELAY_LIVE_ENSEIGNE=BDTEST13 GELYAN_MONDIAL_RELAY_LIVE_PRIVATE_KEY=TestAPI1key cargo test -p gelyan-shipping-mondial-relay -- --ignored --nocapture
    ```

    ✅ With `BDTEST13`/`TestAPI1key`, the crate confirms valid SOAP/MD5 exchange and fails with `ServiceUnavailableCode { code: "carrier_misconfigured" }` reflecting Mondial Relay's upstream `<STAT>95</STAT>` (*Merchant account not activated*); with an active API1 merchant account, the test passes, returns live sorted points for `75011`, and verifies lookup by ID.

13. **Cleanup (terminal).** Stop `npm run dev` with `Ctrl+C` in terminal 1, and drop the disposable `gelyan_dev` database if you no longer need it:

    ```bash
    sudo -u postgres psql -c "DROP DATABASE IF EXISTS gelyan_dev;"
    ```

    ✅ All background dev processes are stopped and no persistent state remains outside the repository.

---

## Retest after fix (independent review rounds 1 & 2 — `MR-01`..`MR-16`)

Only the scenarios impacted by the independent review fixes need re-checking when re-verifying after the review commits:

1. **Keyboard navigation, `Enter` confirmation & live status region (`MR-07`, `MR-08`, `MR-14` — browser).** On [http://127.0.0.1:4200/checkout](http://127.0.0.1:4200/checkout), select **Point Relais Mondial Relay**, search `75011`, focus the first radio button, press `ArrowDown` twice to highlight **ATELIER ROQUETTE COLIS**, and press `Enter` directly on the radio (or click **Valider ce point relais**).
   - ✅ Zero `PUT /api/store/v1/cart/shipping` requests are sent while pressing `ArrowDown`, the list stays open, pressing `Enter` prevents outer checkout form submission (`defaultPrevented === true`) and sends only 1 `PUT`, and `[data-testid="pickup-live-status"]` stays mounted and announces `Point relais sélectionné : ATELIER ROQUETTE COLIS.`.
2. **Factur-X pick-up point invoice (`MR-06` — terminal).** Run the normative Factur-X validation gate (now including `06-pickup-point-delivery`):
   ```bash
   ./scripts/check-facturx.sh
   ```
   - ✅ All 6 fixtures pass (`06-pickup-point-delivery: PASS (PDF/A-3b, XSD and EN 16931 Schematron)`), with `<ram:ShipToTradeParty><ram:Name>LIBRAIRIE VOLTAIRE RELAIS</ram:Name>` embedded in `factur-x.xml` and rendered under « Livraison (Point relais) » in the PDF.
3. **Admin carrier status & shipment carrier override (`MR-03`, `MR-11` — browser).** In Admin **Paramètres → Livraison**, verify the Mondial Relay connection test reports `Connexion réussie (1 point(s) relais trouvé(s) lors du test de connexion).` with carrier-agnostic wording; on a paid relay order, creating a manual shipment overridden to `Colissimo` succeeds cleanly without HTTP 500.
4. **Migration 31 `pg_temp.orders` shadow test, PlaceOrder TOCTOU, weight-band cache isolation & `relay_xl` cap (`MR-01`, `MR-02`, `MR-04`, `MR-05`, `MR-09`, `MR-10`, `MR-13`, `MR-15`, `MR-16` — terminal).** Covered end-to-end by `./scripts/check-all.sh` (`p1_4b_pickup_points`, `p1_4b_pickup_http`, `gelyan-shipping-mondial-relay` unit tests, Vitest, and `20-p1-4b-mondial-relay.spec.ts`).

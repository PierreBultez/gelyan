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

3. **Start the disposable stack with the local Mondial Relay mock (terminal 1).** This drops and recreates only `gelyan_dev`, applies migrations through `31`, builds/starts the API on `8090`, storefront SSR on `4200`, Meilisearch CE on `7700`, and the local Mondial Relay mock on `12113`. Service logs also go to `.gelyan-dev/services.log` (checked in step 11) at the pinned `info` level. Keep this terminal open and run all remaining commands in a second terminal:

   ```bash
   GELYAN_DEV_LOG_FILE=.gelyan-dev/services.log RUST_LOG=info npm run dev -- --fresh --mondial-relay-mock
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

   ✅ `3 points relais trouvés près de 75011` is announced in the `aria-live="polite"` status line, then `Point relais sélectionné : ATELIER ROQUETTE COLIS.` stays mounted and announced after confirmation. Results are sorted by distance (`320 m`, `950 m`, `2,4 km`) with French days (`Lundi`…`Dimanche`), a French closure notice on the first point (`Fermé du … au …`, a 3-day period about six weeks from today, computed by the mock so it never expires), and `Accessible PMR` badge. The Network tab shows **zero** requests outside `127.0.0.1` / `localhost` (no carrier, map, tile server, or CDN host — R3) and only **one** `PUT /api/store/v1/cart/shipping` request upon explicit confirmation.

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
    grep -c "outage tolerance applied" .gelyan-dev/services.log
    ```

    ✅ Prints at least `1`: the witness line of step 9 is in the log, so the next check runs on a real log.

    ```bash
    ! grep -Eq "BDTEST13|TestAPI1key|\+33644556677|06 44 55 66 77" .gelyan-dev/services.log && echo "clean"
    ```

    ✅ Prints `clean` (zero matches).

12. **Optional — Live Mondial Relay API1 diagnostic (terminal, external network).** Two `#[ignore]`d tests run only on explicit opt-in against `https://api.mondialrelay.com/Web_Services.asmx`. The first one uses the V-5.14 published test credentials and prints only the numeric `STAT` (never a key, digest or SOAP body):

    ```bash
    cargo test -p gelyan-shipping-mondial-relay live_api1_public_credentials_diagnostic -- --ignored --nocapture
    ```

    ✅ Prints `mondial_relay API1 diagnostic: STAT=95` and `test result: ok. 1 passed`. `95` means the service answered « merchant account not activated » and did not report `97` (invalid security key); the run fails on `97`. The V-5.14 status table does not say in which order activation and signature are checked, so this run proves neither the MD5 signature nor search or lookup. The full proof needs an **active** API1 account:

    ```bash
    GELYAN_MONDIAL_RELAY_LIVE_ENSEIGNE=<your enseigne> GELYAN_MONDIAL_RELAY_LIVE_PRIVATE_KEY=<your key> cargo test -p gelyan-shipping-mondial-relay live_api1_active_account_search_75011_and_lookup_by_id -- --ignored --nocapture
    ```

    ✅ With an active account: points for `75011` sorted by distance, then the first point found again by id. Without the two variables the test fails on purpose with `set GELYAN_MONDIAL_RELAY_LIVE_ENSEIGNE and GELYAN_MONDIAL_RELAY_LIVE_PRIVATE_KEY to an ACTIVE API1 account`.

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

## Retest after fix (independent review round 3 — `P14B-001`..`P14B-031`)

One self-contained list. Steps 3 to 13 reuse the stack started in step 2; storefront on `http://127.0.0.1:4200`, Admin on `http://127.0.0.1:8090/admin/`.

1. **Automated gate (terminal).** From the repository root:

   ```bash
   ./scripts/check-all.sh
   ```

   ✅ Exit code `0`. It covers the review regressions that need a fault no browser can produce: `p14b_review_regressions_refusals_weight_races_and_country` (`001`, `002`, `004`, `005`, `008`, `009`, `019`, `030`), migration 31 constraints with `NULL`/missing keys (`006`, `007`), the `§5` snapshot example (`026`), the `gelyan-shipping-mondial-relay` `p14b_*` unit tests (`001`, `003`, `010`–`013`, `028`), `p1_4b_pickup_http` (`no-store` on 200/409/422/429 and on a forged session, `/resolve` unchanged, `pickup_country_unavailable` on a warm cache: `014`, `015`, `017`), Vitest (`016`, `017`, `019`, `020`, `027`), and `20-p1-4b-mondial-relay.spec.ts` (keyboard only at 1280 and 375 px, guest network guard, log witnesses, `008` + `018`: `021`, `022`, `025`, `031`).

2. **Start the stack with the mock (terminal 1, keep it open).**

   ```bash
   GELYAN_DEV_LOG_FILE=.gelyan-dev/services.log RUST_LOG=info npm run dev -- --fresh --mondial-relay-mock
   ```

   ✅ The summary lists Storefront `http://127.0.0.1:4200/`, Admin `http://127.0.0.1:8090/admin/` and the Mondial Relay mock `http://127.0.0.1:12113`; service logs are copied to `.gelyan-dev/services.log`.

3. **Admin connection test probes the documented postcode (`P14B-023`, `P14B-024` — browser + terminal 2).** Sign in at `http://127.0.0.1:8090/admin/login` (`owner@gelyan.local` / `OwnerPassword!2026`), open **Paramètres → Livraison**, choose the channel scope, enable Mondial Relay, set **Code enseigne** `BDTEST13` and **Clé privée** `TestAPI1key`, save, then click **Tester la connexion**. Then:

   ```bash
   curl -sS http://127.0.0.1:12113/__state | grep -o '"kind":"search","country":"[A-Z]*","postcode":"[0-9]*"' | tail -1
   ```

   ✅ `Connexion réussie (…)` in the panel, shown under the Mondial Relay section (the panel follows the module that declares it); the command prints `"kind":"search","country":"FR","postcode":"75001"`.

4. **Only the countries the rate serves, Luxembourg prefix accepted (`P14B-017`, `P14B-020` — browser).** Add the hoodie at `http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir`, open `http://127.0.0.1:4200/checkout` and choose **Point Relais Mondial Relay**. Open **Pays du point relais**. Then, in Admin, add `LU` to the allowed countries of Mondial Relay, save, reload the checkout, choose **Luxembourg** and search `L-1111`, then `L1111`.

   ✅ First only **France** is listed. After the Admin change, **France** and **Luxembourg** are listed; both `L-1111` and `L1111` find `KIOSQUE GARE LUXEMBOURG` (no postcode error).

5. **A new search context drops old results (`P14B-016` — browser).** Choose **France**, search `75011`, tick a point without validating it, then edit the postcode to `75001` (or change the country).

   ✅ The list and the **Valider ce point relais** button disappear at once; nothing can be validated from the old list.

6. **Closure date and accessibility badge (`P14B-021`, `P14B-012` — browser).** Search `75011` again.

   ✅ `LIBRAIRIE VOLTAIRE RELAIS` shows `Accessible PMR` and `Fermé du … au …` for a period about six weeks from today; the other points show no PMR badge.

7. **Distinct billing kept in relay mode (`P14B-018` — browser).** Choose **Colis suivi France métropolitaine**, fill the address `Camille Laurent, 5 rue de la République, 69002 Lyon`, untick **Adresse de facturation identique**, fill the billing address `Camille Laurent, 8 rue Nationale, 59000 Lille`. Switch to **Point Relais Mondial Relay**, then back to home delivery, then to relay again.

   ✅ In relay mode the billing block still shows Lille and the checkbox reads **Facturer à cette adresse** (unticked); back to home delivery, the Lyon address is unchanged.

8. **No order for the old point while the new one is being saved (`P14B-008` — terminal 2 + browser).** In relay mode, search `75011` and validate **LIBRAIRIE VOLTAIRE RELAIS**. Fill e-mail `recette-p14b-r3@example.test`, recipient `Camille` / `Laurent` / `06 44 55 66 77`, choose **Virement bancaire** and accept the CGV. Slow down the lookup of `ATELIER ROQUETTE COLIS`:

   ```bash
   curl -sS -X POST http://127.0.0.1:12113/__control -H 'Content-Type: application/json' -d '{"lookupDelays":{"000303":3000}}'
   ```

   Click **Changer de point relais**, search `75011`, tick **ATELIER ROQUETTE COLIS**, click **Valider ce point relais** and immediately **Commande avec obligation de paiement**.

   ✅ The mock returns `{"ok":true}`; the page shows `Patientez : la sélection du point relais est en cours.` and no order is created; once **ATELIER ROQUETTE COLIS** shows as selected, clicking the order button again places the order for **ATELIER ROQUETTE COLIS**. In Admin, the order's billing address is the Lille one (`P14B-018`). Clear the delay:

   ```bash
   curl -sS -X POST http://127.0.0.1:12113/__reset
   ```

   ✅ `{"ok":true}`.

9. **Explicit refusal never uses the outage tolerance (`P14B-001` — terminal 2 + browser).** Add the hoodie again, open the checkout, choose relay, validate **LIBRAIRIE VOLTAIRE RELAIS**, fill the form as in step 8, then make the carrier refuse:

   ```bash
   curl -sS -X POST http://127.0.0.1:12113/__control -H 'Content-Type: application/json' -d '{"forceStat":"91"}'
   ```

   Click **Commande avec obligation de paiement**.

   ✅ `Ce point relais n’est plus disponible pour votre colis. Veuillez choisir un autre point relais.`, the selected point is cleared and no order is created (with `"delayMs":7000` instead, step 9 of the main list still places the order with the **Point non revérifié** badge). Reset:

   ```bash
   curl -sS -X POST http://127.0.0.1:12113/__reset
   ```

   ✅ `{"ok":true}`.

10. **Recipient name length (`P14B-027` — browser).** Paste 121 characters into **Prénom du destinataire** and submit.

    ✅ The field shows `Le prénom du destinataire ne doit pas dépasser 120 caractères.` and the error summary links to that field (not to the phone).

11. **Private responses are never cached (`P14B-015` — terminal 2).**

    ```bash
    curl -sS -D - -o /dev/null http://127.0.0.1:8090/api/store/v1/cart | grep -i '^cache-control'
    ```

    ✅ Prints `cache-control: no-store`.

    ```bash
    curl -sS -D - -o /dev/null "http://127.0.0.1:8090/api/store/v1/resolve?path=hoodie-essentiel-kopang-noir" | grep -i '^cache-control'
    ```

    ✅ Prints `cache-control: public, max-age=60`: the public `/resolve` keeps its own policy.

12. **Log witnesses (`P14B-031` — terminal 2).** After step 9 of the main list (7 s delay):

    ```bash
    grep -c "outage tolerance applied" .gelyan-dev/services.log
    ```

    ✅ At least `1`; then the secret check of step 11 of the main list prints `clean`.

13. **Live diagnostic (`P14B-028` — terminal 2, external network).**

    ```bash
    cargo test -p gelyan-shipping-mondial-relay live_api1_public_credentials_diagnostic -- --ignored --nocapture
    ```

    ✅ `mondial_relay API1 diagnostic: STAT=95` and `1 passed`.

14. **Cleanup.** Stop `npm run dev` with `Ctrl+C` in terminal 1.

    ✅ All dev processes stop.


## Retest after fix (counter-review of `6865626` — `P14B-008`, `P14B-012`, `P14B-028`)

1. **Automated gate (terminal 1).** Run `./scripts/check-all.sh`.

   ✅ Exit code `0`.
2. **Start the stack (terminal 1, keep it open).**
   ```bash
   GELYAN_DEV_LOG_FILE=.gelyan-dev/services.log RUST_LOG=info npm run dev -- --fresh --mondial-relay-mock
   ```
   ✅ Storefront `http://127.0.0.1:4200/`, Admin `http://127.0.0.1:8090/admin/`, mock `http://127.0.0.1:12113`.
3. **Enable Mondial Relay (browser).** Sign in at `http://127.0.0.1:8090/admin/login` (`owner@gelyan.local` / `OwnerPassword!2026`), open **Paramètres → Livraison**, choose the channel scope, enable Mondial Relay with **Code enseigne** `BDTEST13` and **Clé privée** `TestAPI1key`, then save.

   ✅ « Réglages enregistrés · … » with the channel name.
4. **An older tab never clears a newer selection of the same point (`P14B-008` — terminal 2).** The script below fills a cart, confirms point `000101` in `relay` mode for France, then submits twice as an older tab would: once showing the same point in `relay_xl` mode, once showing the same point id in Belgium.
   ```bash
   B=http://127.0.0.1:8090; O='Origin: http://127.0.0.1:4200'; J='Content-Type: application/json'
   P=$(curl -s "$B/api/store/v1/resolve?path=hoodie-essentiel-kopang-noir" | python3 -c 'import json,sys;print(json.load(sys.stdin)["product"]["id"])')
   T=$(curl -s -H "$O" -H "$J" -d "{\"product_id\":\"$P\",\"qty\":\"1\"}" $B/api/store/v1/cart/items | python3 -c 'import json,sys;print(json.load(sys.stdin)["cart_token"])')
   curl -s -o /dev/null -H "$O" -H "x-cart-token: $T" "$B/api/store/v1/pickup-points?carrier=mondial_relay&method=relay&country=FR&postcode=75011"
   TOT=$(curl -s -H "$O" -H "x-cart-token: $T" -H "$J" -X PUT -d '{"carrier_code":"mondial_relay","method_code":"relay","pickup_point_id":"000101","pickup_country_code":"FR"}' $B/api/store/v1/cart/shipping | python3 -c 'import json,sys;d=json.load(sys.stdin);print(json.dumps(d.get("cart",d)["grand_total"]))')
   TV=$(curl -s $B/api/store/v1/bootstrap | python3 -c 'import json,sys;d=json.load(sys.stdin);print(d.get("terms_version") or d.get("legal",{}).get("terms_version",""))')
   place() { curl -s -H "$O" -H "x-cart-token: $T" -H "$J" -X POST $B/api/store/v1/checkout/place-order -d "{\"customer_email\":\"onglet@example.test\",\"customer_first_name\":\"Camille\",\"customer_last_name\":\"Laurent\",\"billing_address\":{\"first_name\":\"Camille\",\"last_name\":\"Laurent\",\"street_line1\":\"10 rue de Rivoli\",\"city\":\"Paris\",\"postcode\":\"75001\",\"country_code\":\"FR\"},\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"$TV\",\"expected_grand_total\":$TOT,\"shipping_carrier_code\":\"mondial_relay\",\"shipping_method_code\":\"$1\",\"expected_pickup_point_id\":\"000101\",\"expected_pickup_country_code\":\"$2\",\"pickup_recipient\":{\"first_name\":\"Camille\",\"last_name\":\"Laurent\",\"phone\":\"06 44 55 66 77\"}}" | python3 -c 'import json,sys;d=json.load(sys.stdin);print(d.get("status"), d.get("type","").rsplit(":",1)[-1])'; }
   echo "older tab, same point, relay_xl: $(place relay_xl FR)"
   echo "older tab, same point, BE:       $(place relay BE)"
   curl -s -H "$O" -H "x-cart-token: $T" $B/api/store/v1/cart | python3 -c 'import json,sys;c=json.load(sys.stdin)["cart"];s=c.get("pickup_point_snapshot") or {};print("cart keeps:", c.get("shipping_method_code"), s.get("point_id"), s.get("country_code"))'
   ```
   ✅ Prints:
   ```text
   older tab, same point, relay_xl: 409 cart_changed
   older tab, same point, BE:       409 cart_changed
   cart keeps: relay 000101 FR
   ```
   No order is created, and the cart keeps the confirmed selection untouched (before the fix, the first call cleared it and answered `422 pickup_point_required`).
5. **The PMR badge ignores negative statements (`P14B-012` — terminal 2).**
   ```bash
   cargo test -p gelyan-shipping-mondial-relay p14b_012
   ```
   ✅ `1 passed`. The test covers « Accès PMR : non » and « Accès PMR indisponible » (no badge), « Accès PMR : oui » and « Accessible PMR, parking gratuit » (badge), « Accès PMR limité » (no badge, ambiguous).
6. **Live diagnostic wording (`P14B-028` — terminal 2, external network).**
   ```bash
   cargo test -p gelyan-shipping-mondial-relay live_api1_public_credentials_diagnostic -- --ignored --nocapture
   ```
   ✅ `mondial_relay API1 diagnostic: STAT=95` and `1 passed`. Read it as: the service reported « account not activated » and did not report `97`. It proves neither the MD5 signature nor search or lookup; only the active-account test does.
7. **Cleanup.** Stop `npm run dev` with `Ctrl+C` in terminal 1.

   ✅ All dev processes stop.

## Retest after fix (counter-review of `505c154` — `P14B-012`)

1. **Automated gate (terminal 1).** Run `./scripts/check-all.sh`.

   ✅ Exit code `0`.
2. **Parentheses and questions never show the PMR badge (terminal 1).**
   ```bash
   cargo test -p gelyan-shipping-mondial-relay p14b_012
   ```
   ✅ `1 passed`. The test now also covers « Accès PMR (non) » and « Accès PMR (indisponible) » (`false`, no badge), « Accès PMR (limité) », « Accessible PMR ? » and « Accessible PMR? oui » (unknown, no badge), and « Accessible PMR (oui) » (badge).

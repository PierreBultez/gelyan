# Sprint P1.4h — Carrier labels from the Admin (Mondial Relay API2 and Chronopost)

This walkthrough runs on a disposable database (`gelyan_p14h`) with the two local fake carriers
(`--mondial-relay-mock --chronopost-mock`). It calls **neither Mondial Relay nor Chronopost**. It
proves that Gelyan behaves as specified, **not** that the real carriers accept our requests: that is
the separate [live check (R5e)](#live-check-r5e--deferred-to-p17-not-executed) at the end, which is
**not executed and deferred to P1.7**. P1.4h may be merged on R5a–R5d; R5e remains the production
activation gate and its checklist is kept here for P1.7.

`scripts/dev.sh` injects fake label credentials for the local mocks (`test-api2@gelyan.local` /
`test-api2-password` / `BDTEST13` for Mondial Relay API2; `10203040` / `505152` for Chronopost). In
production these credentials come **only** from the server environment variables named in
`.env.example`; the Admin never stores or displays their values.

You need PostgreSQL 18 with the development roles, Meilisearch CE and the npm packages
([setup](../development-setup.md)). The database `gelyan_p14h` is created for the manual part of
this test, and `gelyan_p14h_check` is the disposable base database for the automated gate; both are
dropped at the end. Port 8080 is not used.

1. **Automated gate (terminal 1).**

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" \
     -c 'DROP DATABASE IF EXISTS gelyan_p14h_check WITH (FORCE)' \
     -c 'CREATE DATABASE gelyan_p14h_check OWNER gelyan_migrator'
   set -a; source .env; set +a
   export DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14h_check"
   RUST_TEST_THREADS=8 ./scripts/check-all.sh
   ```

   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` `check-all` migrates `DATABASE_URL` and runs
   the SQLx suite on that disposable base database; its E2E step uses its own disposable
   `gelyan_e2e` database. The owner's `gelyan` database is never migrated or used. The command
   uses the migrator login from `.env` and bounds Rust test concurrency to avoid
   `max_locks_per_transaction` when other local suites run.

2. **Start the disposable stack (terminal 1).** Keep this terminal open until cleanup.

   ```bash
   GELYAN_DEV_DB=gelyan_p14h GELYAN_DEV_STATE_DIR=.gelyan-dev/p14h GELYAN_DEV_LOG_FILE=.gelyan-dev/p14h.log RUST_LOG=info npm run dev -- --fresh --mondial-relay-mock --chronopost-mock
   ```

   ✅ The summary lists the storefront on `http://127.0.0.1:4200/`, the Admin on
   `http://127.0.0.1:8090/admin/`, the Mondial Relay mock on `http://127.0.0.1:12113/__state` and
   the Chronopost mock on `http://127.0.0.1:12114/__state`. The API log contains
   `Mondial Relay test loopback origin override enabled` and
   `Chronopost test loopback origin override enabled`.

3. **Configure both carriers in the Admin (browser).** Open
   `http://127.0.0.1:8090/admin/login`, sign in with `owner@gelyan.local` / `OwnerPassword!2026`,
   open **Paramètres → Livraison** and choose the **Canal** scope (not the store).

   In the **Mondial Relay** section: enable the module, set **Code enseigne** to `BDTEST13` and
   **Clé privée** to `TestAPI1key` (needed for the pick-up search), choose the label format `A5`,
   fill in the sender (**Kopang**, **Expedition**, `4 avenue de l'Entrepot`, `35000`, `Rennes`,
   `FR`, `+33299000000`, `expeditions@kopang.test`), then save.

   In the **Chronopost** section: enable the module, set the account number `10203040`, the
   password `505152` and the product code `T1`, choose the label format `A4`, fill in the same
   sender, then save.

   ✅ Both sections show an **Étiquettes …** readiness panel: badge **Prêt**, **Identifiants du
   transporteur — Présents** (never their value), **Adresse d'expédition — Configurée**.
   Chronopost also shows **Code produit du contrat — Configuré** and **Annulation transporteur —
   Disponible (service d’annulation du transporteur)**; Mondial Relay shows **Non disponible :
   annulation sur le portail du transporteur**. The panels make no
   carrier call (`GET http://127.0.0.1:12113/__state` and
   `GET http://127.0.0.1:12114/__state` still report `labelCalls: 0`).

4. **Open a terminal session against the Admin API (terminal 2).**

   ```bash
   curl -sS -c /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' -H 'Content-Type: application/json' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' http://127.0.0.1:8090/api/admin/v1/auth/login -o /dev/null -w 'login %{http_code}\n'
   ```

   ✅ Prints `login 200`. Later commands reuse `/tmp/p14h-cookies.txt`.

5. **Place a Mondial Relay order, pay it and create its shipment (browser + terminal 2).**

   In the storefront: open
   `http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir`, click **Ajouter au panier**, open
   `http://127.0.0.1:4200/checkout`, choose **Point Relais Mondial Relay**, search `75011`, select
   the first point (`LIBRAIRIE VOLTAIRE RELAIS`), confirm it, then fill e-mail
   `recette-p14h-mr@example.test`, **Camille Laurent**, `10 rue de Rivoli`, `75001`, `Paris`,
   recipient `Camille Laurent`, phone `06 44 55 66 77`, choose **Virement bancaire**, tick the
   terms and click **Commande avec obligation de paiement**.

   ✅ The confirmation page shows `ORD-2026-000001` and the frozen point.

   In terminal 2, confirm the bank transfer and create the shipment:

   ```bash
   ORDER_A=$(curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' 'http://127.0.0.1:8090/api/admin/v1/orders?q=ORD-2026-000001' | jq -r '.items[0].id')
   TOTAL=$(curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' "http://127.0.0.1:8090/api/admin/v1/orders/$ORDER_A" | jq -c '.grand_total')
   curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' -H 'Content-Type: application/json' -X POST -d "{\"received_amount\":$TOTAL,\"bank_reference\":\"VIR-P14H\"}" "http://127.0.0.1:8090/api/admin/v1/orders/$ORDER_A/confirm-bank-transfer" -o /dev/null -w 'confirm %{http_code}\n'
   curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' -H 'Content-Type: application/json' -X POST -d '{"mark_as_shipped":false,"tracks":[]}' "http://127.0.0.1:8090/api/admin/v1/orders/$ORDER_A/shipments" | jq -c '{id, shipment_number, status, can_generate: .label_capability.can_generate, format: .label_capability.format, weight: .suggested_label_weight_grams}'
   ```

   ✅ `confirm 200`; the shipment is `SHP-2026-000001`, status `created`, `can_generate: true`,
   format `a5`, suggested weight `580`. The recipient preview is unmasked for this role.

6. **Generate and download the Mondial Relay label (browser + terminal 2).**

   In the Admin, open **Commandes → ORD-2026-000001**, find the shipment and click **Générer
   l'étiquette**. The dialog shows the recipient (Camille Laurent, `14 BOULEVARD VOLTAIRE`, phone
   `+33644556677`), the frozen point (`LIBRAIRIE VOLTAIRE RELAIS`, `000101`), format `A5` and the
   weight prefilled with `580` g. Keep `580` (or enter `1000`), submit, and wait for the badge
   **Créée**.

   ✅ The label shows parcel number `90000001`, format `A5`, a tracking link to
   `https://www.mondialrelay.fr/suivi-de-colis?numeroExpedition=90000001`, and **Télécharger
   l'étiquette**. The shipment itself is still `created`.

   In terminal 2, verify the API state, the PDF headers and the digest:

   ```bash
   ORDER_A=$(curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' 'http://127.0.0.1:8090/api/admin/v1/orders?q=ORD-2026-000001' | jq -r '.items[0].id')
   curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' "http://127.0.0.1:8090/api/admin/v1/orders/$ORDER_A/shipments" | jq -c '.items[0] | {status, labels: [.labels[] | {status, parcel_number, label_format, label_sha256, portal_url, file_deleted_at}], tracks: [.tracks[] | {tracking_number, tracking_url}]}'
   LABEL_A=$(curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' "http://127.0.0.1:8090/api/admin/v1/orders/$ORDER_A/shipments" | jq -r '.items[0].labels[0].id')
   curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' -D /tmp/p14h-file.h -o /tmp/p14h-label.pdf -w 'file %{http_code}\n' "http://127.0.0.1:8090/api/admin/v1/shipment-labels/$LABEL_A/file"
   grep -iE 'cache-control|etag|content-disposition' /tmp/p14h-file.h
   sha256sum /tmp/p14h-label.pdf
   head -c 8 /tmp/p14h-label.pdf
   curl -sS http://127.0.0.1:12113/__state | jq -c '{labelCalls,labelPdfCalls}'
   ```

   ✅ Label `created`, parcel `90000001`, format `a5`, `portal_url`
   `https://connect.mondialrelay.com`, tracking row `90000001` with the Mondial Relay URL. The
   download answers `file 200`, `cache-control: no-store`, an ETag equal to the `label_sha256`
   (also printed by `sha256sum`), and the file starts with `%PDF-`. The mock reports
   `labelCalls: 1` and `labelPdfCalls: 1`.

7. **Mark the shipment shipped; check the e-mail and guest tracking (browser + terminal 2).**

   In the Admin order page, click **Expédier** on the shipment and confirm.

   ✅ The shipment becomes `Expédiée`; the label panel still shows the tracked parcel. In the mail
   drop:

   ```bash
   grep -rh 'Mondial Relay : numéro de suivi 90000001' .gelyan-dev/p14h/mail/ | head -1
   ```

   ✅ Prints the dispatch e-mail line with the parcel number and the trusted link
   `https://www.mondialrelay.fr/suivi-de-colis?numeroExpedition=90000001`. Open the guest tracking
   link from the order confirmation e-mail (`/suivi-commande#t=…`): the page lists the parcel
   number `90000001` and the same link.

8. **Cancel a created Mondial Relay label through the carrier portal (browser + terminal 2).**

   Place a second Mondial Relay order exactly as in step 5, with e-mail
   `recette-p14h-mr2@example.test` and phone `06 44 55 66 78`; it is `ORD-2026-000002`.

   Confirm its bank transfer and create its shipment in terminal 2:

   ```bash
   ORDER_B=$(curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' 'http://127.0.0.1:8090/api/admin/v1/orders?q=ORD-2026-000002' | jq -r '.items[0].id')
   TOTAL=$(curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' "http://127.0.0.1:8090/api/admin/v1/orders/$ORDER_B" | jq -c '.grand_total')
   curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' -H 'Content-Type: application/json' -X POST -d "{\"received_amount\":$TOTAL,\"bank_reference\":\"VIR-P14H\"}" "http://127.0.0.1:8090/api/admin/v1/orders/$ORDER_B/confirm-bank-transfer" -o /dev/null -w 'confirm %{http_code}\n'
   curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' -H 'Content-Type: application/json' -X POST -d '{"mark_as_shipped":false,"tracks":[]}' "http://127.0.0.1:8090/api/admin/v1/orders/$ORDER_B/shipments" | jq -c '{id, shipment_number, status}'
   ```

   ✅ `confirm 200`; the shipment is `SHP-2026-000002`. Generate its label in the Admin (parcel
   `90000002`).

   Click **Annuler l'étiquette** on the created label. The confirmation dialog explains that
   Mondial Relay publishes no cancellation service, shows **Vérifier sur le portail du
   transporteur** (linking to `https://connect.mondialrelay.com`) and asks you to tick **Je
   confirme avoir annulé la lettre de transport sur le portail de Mondial Relay**. Tick it, confirm,
   and wait for **Annulée**.

   ✅ The badge is **Annulée**, the download button and tracking link are gone, and **Générer
   l'étiquette** is available again (the active-label slot is released). In terminal 2:

   ```bash
   ORDER_B=$(curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' 'http://127.0.0.1:8090/api/admin/v1/orders?q=ORD-2026-000002' | jq -r '.items[0].id')
   curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' "http://127.0.0.1:8090/api/admin/v1/orders/$ORDER_B/shipments" | jq -c '.items[0] | {labels: [.labels[] | {status, parcel_number, void_mode, file_deleted_at, file_available}], tracks, can_generate: .label_capability.can_generate}'
   ```

   ✅ The label is `voided` with `void_mode: portal`, its parcel number `90000002` is kept, its
   `file_deleted_at` is set, `tracks` is empty and `can_generate` is `true`.

9. **Chronopost: uncertain, confirmed retry, then cancellation (browser + terminal 2).**

   Place a Chronopost Pickup order as in step 5, choosing **Chronopost Pickup** and the first point
   (`EPICERIE OBERKAMPF PICKUP`), with e-mail `recette-p14h-chr@example.test` and phone
   `06 44 55 66 79`; it is `ORD-2026-000003`. Confirm its bank transfer and create its shipment in
   terminal 2:

   ```bash
   ORDER_C=$(curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' 'http://127.0.0.1:8090/api/admin/v1/orders?q=ORD-2026-000003' | jq -r '.items[0].id')
   TOTAL=$(curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' "http://127.0.0.1:8090/api/admin/v1/orders/$ORDER_C" | jq -c '.grand_total')
   curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' -H 'Content-Type: application/json' -X POST -d "{\"received_amount\":$TOTAL,\"bank_reference\":\"VIR-P14H\"}" "http://127.0.0.1:8090/api/admin/v1/orders/$ORDER_C/confirm-bank-transfer" -o /dev/null -w 'confirm %{http_code}\n'
   curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' -H 'Content-Type: application/json' -X POST -d '{"mark_as_shipped":false,"tracks":[]}' "http://127.0.0.1:8090/api/admin/v1/orders/$ORDER_C/shipments" | jq -c '{id, shipment_number, status}'
   ```

   ✅ `confirm 200`; the shipment is `SHP-2026-000003`.

   Make the fake Chronopost answer with an invalid PDF, then request the label in the Admin
   (weight `1500` g):

   ```bash
   curl -sS -X POST http://127.0.0.1:12114/__control -H 'Content-Type: application/json' -d '{"labelMode":"invalid_pdf"}'
   ```

   ✅ The label becomes **Incertaine**. The panel shows the carrier reference `LBL-…`, the link
   **Vérifier sur le portail du transporteur** (`https://www.chronopost.fr/`), **Relancer quand
   même** and **Annuler l'étiquette**, and states that Gelyan never retries automatically. In
   terminal 2:

   ```bash
   ORDER_C=$(curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' 'http://127.0.0.1:8090/api/admin/v1/orders?q=ORD-2026-000003' | jq -r '.items[0].id')
   curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' "http://127.0.0.1:8090/api/admin/v1/orders/$ORDER_C/shipments" | jq -c '.items[0].labels[0] | {status, failure_category, carrier_reference, attempts, retry_allowed, void_allowed, portal_url}'
   curl -sS http://127.0.0.1:12114/__state | jq -c '{labelCalls,labelMode}'
   ```

   ✅ `status: "uncertain"`, `failure_category: "invalid_pdf"`, `attempts: 1`, `retry_allowed: true`,
   `void_allowed: true`, `portal_url: "https://www.chronopost.fr/"`, and the mock reports
   `labelCalls: 1`. Wait 5 seconds and run the last command again: the count is still `1` (no
   automatic retry).

   Switch the fake Chronopost back to success, then in the Admin click **Relancer quand même**,
   tick the explicit confirmation checkbox, optionally enter the reason
   `Vérifié sur le portail : aucun colis créé`, and confirm:

   ```bash
   curl -sS -X POST http://127.0.0.1:12114/__control -H 'Content-Type: application/json' -d '{"labelMode":"success"}'
   ```

   ✅ The label becomes **Créée** with parcel `CR900000002FR` and `attempts: 2`; the panel shows the
   operator (`Admin Gelyan`) and the retry reason, and the order history records the retry. In
   terminal 2:

   ```bash
   ORDER_C=$(curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' 'http://127.0.0.1:8090/api/admin/v1/orders?q=ORD-2026-000003' | jq -r '.items[0].id')
   curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' "http://127.0.0.1:8090/api/admin/v1/orders/$ORDER_C/shipments" | jq -c '.items[0].labels[0] | {status, parcel_number, attempts, operator_retry_reason, operator_retry_by_admin_name, failure_category}'
   curl -sS http://127.0.0.1:12114/__state | jq -c '{labelCalls,labelMode}'
   ```

   ✅ `status: "created"`, parcel `CR900000002FR`, `attempts: 2`, the operator and reason are
   recorded, and `labelCalls: 2`.

   Now test a refused cancellation, then a confirmed one. Make the fake carrier refuse:

   ```bash
   curl -sS -X POST http://127.0.0.1:12114/__control -H 'Content-Type: application/json' -d '{"cancelMode":"refused"}'
   ```

   Click **Annuler l'étiquette**, tick the confirmation and confirm. ✅ The dialog shows « Le
   transporteur a refusé d'annuler la lettre de transport. Vérifiez l'état du colis sur son
   portail. » and the label **stays Créée** with its file and tracking number.

   Make the fake carrier accept, then cancel again:

   ```bash
   curl -sS -X POST http://127.0.0.1:12114/__control -H 'Content-Type: application/json' -d '{"cancelMode":"success"}'
   ```

   ✅ The label becomes **Annulée** (`Annulée auprès du transporteur`), its file and tracking row
   are removed, and the mock reports `cancelCalls: 2`. Terminal verification:

   ```bash
   ORDER_C=$(curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' 'http://127.0.0.1:8090/api/admin/v1/orders?q=ORD-2026-000003' | jq -r '.items[0].id')
   LABEL_C=$(curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' "http://127.0.0.1:8090/api/admin/v1/orders/$ORDER_C/shipments" | jq -r '.items[0].labels[0].id')
   curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' "http://127.0.0.1:8090/api/admin/v1/orders/$ORDER_C/shipments" | jq -c '.items[0] | {labels: [.labels[] | {status, void_mode, parcel_number, file_available}], tracks}'
   curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' "http://127.0.0.1:8090/api/admin/v1/shipment-labels/$LABEL_C/file" -w 'file %{http_code}\n'
   ```

   ✅ The newest label is `voided` with `void_mode: carrier`, parcel `CR900000002FR`, no track; the
   file download answers `409`.

10. **Bulk generation from the orders list (browser + terminal 2).**

    Place a fourth Mondial Relay order (`ORD-2026-000004`, e-mail
    `recette-p14h-mr4@example.test`, phone `06 44 55 66 80`) exactly as in step 5, but **do not**
    confirm its bank transfer or create a shipment.

    In the Admin, open **Commandes**, select `ORD-2026-000001` (created label), `ORD-2026-000002`
    (voided label), `ORD-2026-000003` (voided label) and `ORD-2026-000004` (no shipment), then
    click **Générer les étiquettes** in the selection bar and confirm the dialog.

    ✅ A per-shipment report appears in the page and is announced in a live region:
    `ORD-2026-000001` → **Étiquette déjà existante**; `ORD-2026-000002` → **Étiquette demandée**;
    `ORD-2026-000003` → **Étiquette demandée**; `ORD-2026-000004` → **Refusée** with « Aucune
    expédition à étiqueter pour cette commande. » The request returns immediately with `requested`
    rows and one job per eligible shipment: no carrier is called inside the bulk request (the
    automated `bulk_generation_reports_each_shipment_and_never_calls_a_carrier` test and E2E 26
    prove it deterministically with a busy worker). Within a few seconds the two new labels become
    **Créée** (Mondial Relay parcel `90000003` for order B, Chronopost parcel `CR900000003FR` for
    order C).

    Terminal verification:

    ```bash
    for ON in 000001 000002 000003; do ID=$(curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' "http://127.0.0.1:8090/api/admin/v1/orders?q=ORD-2026-$ON" | jq -r '.items[0].id'); echo "== $ON =="; curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' "http://127.0.0.1:8090/api/admin/v1/orders/$ID/shipments" | jq -c '.items[0] | {shipment_number, status, labels: [.labels[] | {status, parcel_number}], tracks: [.tracks[] | {tracking_number}]}'; done
    ```

    ✅ `000001`: delivered later, label `created` `90000001`; `000002`: label `created` `90000003`
    (plus the old `voided` `90000002`); `000003`: label `created` `CR900000003FR` (plus the old
    `voided` `CR900000002FR`).

11. **Operator role: labels readable, masked label recipient, no write action (browser).**

    Sign out and sign in as `ops@gelyan.local` / `OperatorPassword!2026`, then open
    **Commandes → ORD-2026-000001**.

    ✅ The label and its state are visible, but **Générer l'étiquette**, **Télécharger l'étiquette**,
    **Relancer quand même** and **Annuler l'étiquette** are absent; the label recipient preview says
    **Client protégé** with no address, phone or e-mail; the orders list has no **Générer les
    étiquettes** bulk action. (Sign back in as the owner for the remaining browser steps.)

12. **Retention: the label file is deleted 90 days after delivery, the row keeps parcel and digest
    (browser + terminal 2).**

    In the Admin, open the shipment of `ORD-2026-000001` and mark it **Livrée**. Then backdate its
    delivery and update timestamps beyond the 90-day window:

    ```bash
    ORDER_A=$(curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' 'http://127.0.0.1:8090/api/admin/v1/orders?q=ORD-2026-000001' | jq -r '.items[0].id')
    SHIP_A=$(curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' "http://127.0.0.1:8090/api/admin/v1/orders/$ORDER_A/shipments" | jq -r '.items[0].id')
    psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14h" -c "UPDATE shipments SET delivered_at = now() - interval '100 days', updated_at = now() - interval '100 days' WHERE id = '$SHIP_A' RETURNING shipment_number, delivered_at;"
    ```

    ✅ Prints `SHP-2026-000001` with a delivery date about 100 days ago.

    Stop the stack in terminal 1 (`Ctrl+C`) and restart it without `--fresh` (housekeeping runs on
    the first tick; `--no-build` reuses the existing build):

    ```bash
    GELYAN_DEV_DB=gelyan_p14h GELYAN_DEV_STATE_DIR=.gelyan-dev/p14h GELYAN_DEV_LOG_FILE=.gelyan-dev/p14h.log RUST_LOG=info npm run dev -- --no-build --mondial-relay-mock --chronopost-mock
    ```

    ✅ In `.gelyan-dev/p14h.log`:

    ```bash
    grep -E 'shipment label file retention done' .gelyan-dev/p14h.log | tail -1
    ```

    prints `report=LabelPurgeReport { scanned: 1, deleted: 1, failures: 0, skipped: 0 }` (or
    `deleted` ≥ 1 if other due labels exist). The file is gone, the label row remains:

    ```bash
    ORDER_A=$(curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' 'http://127.0.0.1:8090/api/admin/v1/orders?q=ORD-2026-000001' | jq -r '.items[0].id')
    curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' "http://127.0.0.1:8090/api/admin/v1/orders/$ORDER_A/shipments" | jq -c '.items[0] | {status, labels: [.labels[] | {status, parcel_number, label_sha256, file_deleted_at, file_available, download_allowed}], tracks: [.tracks[] | {tracking_number}]}'
    LABEL_A=$(curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' "http://127.0.0.1:8090/api/admin/v1/orders/$ORDER_A/shipments" | jq -r '.items[0].labels[0].id')
    curl -sS -b /tmp/p14h-cookies.txt -H 'X-Gelyan-Client: manual' "http://127.0.0.1:8090/api/admin/v1/shipment-labels/$LABEL_A/file" -o /tmp/p14h-retention.json -w 'file %{http_code}\n'
    cat /tmp/p14h-retention.json
    ```

    ✅ `label` status stays `created`, `parcel_number` `90000001` and `label_sha256` are kept,
    `file_available` and `download_allowed` are `false`, `file_deleted_at` is set, the tracking row
    remains, and the download answers `409` with `urn:gelyan:error:label_file_deleted`.

13. **Erasure: the label file of an erased customer's order is deleted at once (automated test).**

    The immediate erasure deletion, the privacy routines and the RGPD export (`shipment_labels`,
    format 2.5) are exercised by the dedicated test:

   ```bash
   export DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14h"
   SQLX_OFFLINE=true cargo test -p gelyan-core --test p1_4h_carrier_labels r5d_erasure -- --test-threads=1
   ```

    ✅ `test r5d_erasure_deletes_label_files_at_once_and_export_lists_parcel_numbers ... ok`.
    To see the same result in the browser, run the full RGPD erasure procedure of
    [sprint P1.3c](sprint-p1-3c.md) on an order that has a label: once the erasure transaction
    commits, the label file is removed immediately (the `shipment_labels` row keeps its parcel
    number and digest until final anonymisation, which wipes the parcel number and free-text
    retry/void reasons) and the access export lists `shipment_labels`; the portability export lists
    the parcel numbers.

    The HTTP test `erasure_deletes_label_files_and_retries_after_a_storage_outage` proves the
    failure path: when the storage refuses a deletion during erasure, the erasure itself commits
    and the API answers `503 erasure_label_files_pending`; the detail page then offers
    **Relancer la suppression des fichiers** (and the API accepts the same idempotent replay), or
    the housekeeping sweep eventually deletes the file. The sweep reaches the erased customer's
    restricted archive through `label_files_due_for_retention`; private files left by a
    carrier-confirmed void or by a crash between the storage write and the result save are
    recorded in `label_orphan_files` and retried by the same sweep (covered by
    `void_delete_failure_records_an_orphan_that_retention_cleans` and
    `crash_after_storage_write_records_an_orphan_that_retention_cleans`). While the erasure is in
    that failed-cleanup state, an Admin download of the PDF answers `409 label_file_deleted` without
    any byte, even though the storage still holds the object (covered by the HTTP test). An orphan
    already recorded for an order that is erased later is removed by a later sweep (failed
    deletions are deferred with exponential backoff), not by the erasure endpoint itself; the live
    label files are deleted immediately.

14. **Cleanup (terminal 2).** Stop the stack with `Ctrl+C` in terminal 1, then run:

    ```bash
    psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c "DROP DATABASE gelyan_p14h WITH (FORCE)" -c "DROP DATABASE IF EXISTS gelyan_p14h_check WITH (FORCE)"
    rm -rf .gelyan-dev/p14h /tmp/p14h-cookies.txt /tmp/p14h-file.h /tmp/p14h-label.pdf /tmp/p14h-retention.json
    ```

    ✅ Both disposable databases (`gelyan_p14h` and `gelyan_p14h_check`) and local state are gone;
    the owner's `gelyan` database was never touched.

## Migration 37 on an existing database (upgrade check)

This optional section proves migration 37 applies on a database already populated at migration 36
and preserves its rows. It uses its own disposable database, `gelyan_p14h_upgrade`, dropped at the
end. Run it from the repository root after step 2 (it needs the built `gelyan-cli`).

1. Create the database and apply migrations 1–36 with `psql`; install the demo fixtures; record the
   product count:

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c 'DROP DATABASE IF EXISTS gelyan_p14h_upgrade' -c 'CREATE DATABASE gelyan_p14h_upgrade OWNER gelyan_migrator'
   for f in crates/gelyan-core/migrations/202601010000{01..36}_*.sql; do psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14h_upgrade" -v ON_ERROR_STOP=1 -q -f "$f" >/dev/null; done
   target/debug/gelyan-cli --database-url "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14h_upgrade" demo install
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14h_upgrade" -Atc "SELECT count(*) FROM products"
   ```

   ✅ Prints `40`.

2. Apply migration 37 and verify the rows and grants:

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14h_upgrade" -v ON_ERROR_STOP=1 -q -f crates/gelyan-core/migrations/20260101000037_p1_4h_carrier_labels.sql
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14h_upgrade" -Atc "SELECT count(*) FROM products"
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14h_upgrade" -Atc "SELECT to_regclass('public.shipment_labels') IS NOT NULL, to_regclass('public.label_orphan_files') IS NOT NULL, has_table_privilege('gelyan_app','shipment_labels','DELETE'), has_table_privilege('gelyan_app','shipment_labels','INSERT'), has_function_privilege('gelyan_app','label_files_due_for_retention(timestamptz,timestamptz,integer)','EXECUTE')"
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -c 'DROP DATABASE gelyan_p14h_upgrade WITH (FORCE)'
   ```

   ✅ The product count is still `40`; the second query prints `t|t|f|t|t` (both new tables exist,
   `gelyan_app` has no `DELETE` on `shipment_labels`, has `INSERT` and may run the due-files helper).
   This upgrade check creates no order, so it only proves the product rows are preserved; the new
   `source_label_id` column is nullable, so a pre-existing tracking row keeps `NULL` (the reviewer
   separately observed that on a populated database with an order, shipment and track). No row of
   any existing table is rewritten.

## Live check (R5e) — deferred to P1.7 (NOT EXECUTED)

**Status: deferred to P1.7 (owner decision, 20 December 2026); not executed.** P1.4h's own
acceptance covers R5a–R5d and review/merge; R5e remains the **production activation gate**. Keep
the label credentials unset in production until P1.7 closes it. No Mondial Relay API2 sandbox
account, no Chronopost account and no explicit approval for one real, billable Chronopost shipment
and its cancellation were available when P1.4h was delivered. The tests below are ignored by
default and make real carrier calls; run them only in P1.7 after the owner provides the credentials
and approves the Chronopost shipment. Never put credential values in a file, the guide, the PR or
the logs.

1. **Mondial Relay API2 sandbox label.** Export the API2 credentials issued for the sandbox account
   (`GELYAN_MONDIAL_RELAY_API2_LOGIN`, `GELYAN_MONDIAL_RELAY_API2_PASSWORD`,
   `GELYAN_MONDIAL_RELAY_API2_CUSTOMER_ID`; optional `GELYAN_MONDIAL_RELAY_API2_POINT_ID`, default
   `FR-66974`). The test forces the **sandbox** endpoint and never production:

   ```bash
   GELYAN_MONDIAL_RELAY_API2_LOGIN=... GELYAN_MONDIAL_RELAY_API2_PASSWORD=... GELYAN_MONDIAL_RELAY_API2_CUSTOMER_ID=... \
     SQLX_OFFLINE=true cargo test -p gelyan-shipping-mondial-relay --lib live_api2_sandbox_create_label -- --ignored --nocapture
   ```

   ✅ The sandbox accepts `ShipmentCreationRequest`, returns a `ShipmentNumber` and a PDF URL, and
   the PDF starts with `%PDF-`. Record what this settles: the `StatusList` XML shape
   (attributes vs child elements, currently both accepted), the PDF URL host, the accepted
   `AddressAdd2`/`AddressAdd3` and `PhoneNo`/`MobileNo` mappings, the `OrderNo` and `Location`
   formats, and the response to a wrong weight or unknown point. Update spec §9 and §11 if any
   assumption is wrong.

2. **Chronopost label and documented cancellation.** Export the account variables and the explicit
   approval guard (`GELYAN_CHRONOPOST_ACCOUNT_NUMBER`, `GELYAN_CHRONOPOST_PASSWORD`,
   `GELYAN_CHRONOPOST_PRODUCT_CODE`, `GELYAN_CHRONOPOST_LIVE_APPROVED=1`; optional
   `GELYAN_CHRONOPOST_POINT_ID`, default `7501A`). The creation test creates a **real, billable**
   shipment and prints its skybill number; keep that number for the cancellation test:

   ```bash
   GELYAN_CHRONOPOST_ACCOUNT_NUMBER=... GELYAN_CHRONOPOST_PASSWORD=... GELYAN_CHRONOPOST_PRODUCT_CODE=... GELYAN_CHRONOPOST_LIVE_APPROVED=1 \
     SQLX_OFFLINE=true cargo test -p gelyan-shipping-chronopost --lib live_chronopost_create_label -- --ignored --nocapture
   ```

   ✅ Chronopost accepts `shippingMultiParcelV7`, returns one skybill number and a base64 PDF that
   starts with `%PDF-`. Record what this settles: weight unit and decimal format, `shipHour`,
   dimensions, `mode=PDF`, `customerValue`, the accepted relay/product fields, the real error
   codes/texts, and whether an invalid account/password or product arrives as an HTTP 500/403 SOAP
   Fault (the classifier in §10 is a stopgap until this check), plus the relay-address shape of the
   recipient for a Pickup shipment.

   Then cancel that exact letter of transport with `GELYAN_CHRONOPOST_CANCEL_SKYBILL=<skybill>`
   and the same variables plus `GELYAN_CHRONOPOST_LIVE_APPROVED=1`:

   ```bash
   GELYAN_CHRONOPOST_ACCOUNT_NUMBER=... GELYAN_CHRONOPOST_PASSWORD=... GELYAN_CHRONOPOST_PRODUCT_CODE=... GELYAN_CHRONOPOST_LIVE_APPROVED=1 GELYAN_CHRONOPOST_CANCEL_SKYBILL=... \
     SQLX_OFFLINE=true cargo test -p gelyan-shipping-chronopost --lib live_chronopost_cancel_label -- --ignored --nocapture
   ```

   ✅ `cancelSkybill` returns `errorCode=0` and the letter is cancelled. Record the real refusal
   message for a parcel already taken in charge and the observed wait before cancellation is
   accepted.

3. **Close R5e in P1.7.** If both checks pass, update the acceptance table in
   [spec §11](../specs/pickup-point-carriers.md#11-implementation-notes-p14h), the P1.7 roadmap
   entry and the roadmap poster checkbox (`p1-7-r5e`), then enable the real label credentials in
   production. If an assumption is wrong, fix the carrier mapping, document the settled behaviour
   in §9/§10, rerun the fake-server and E2E checks, and only then close R5e. Do not mark R5e passed
   before both real checks succeed.

   **A successful creation or cancellation is not enough to close R5e.** The three ignored tests
   prove the happy path only; they print the parcel/skybill, format, PDF size and cancellation
   acceptance. Record the assumptions of §9/§10 in a small evidence table, with a distinct proof
   for each item that is actually claimed:

   - Mondial Relay: `StatusList` shape and error codes, PDF URL host, sender/recipient field
     mappings, `Location`/`OrderNo` formats, wrong-weight and unknown-point refusals.
   - Chronopost: weight unit and decimals, `shipHour`, dimensions, `mode=PDF`, `customerValue`,
     accepted relay/product fields, the real error numbers/texts and whether an invalid
     account/password/product is an HTTP 500/403 SOAP Fault, the relay-address recipient shape,
     cancellation timing and the refusal for a parcel already taken in charge.

   A negative probe (wrong credential/product/weight, unknown or closed point, already-taken
   parcel) is a separate carrier call and needs its own authorisation; never infer those results
   from the happy path and never extend the billable approval to extra calls. Leave any assumption
   without direct evidence explicitly open in §9/§10 and in the P1.7 entry; do not mark R5e or the
   activation gate closed in that case.

## Retest after fix (independent review)

The fresh-context review of `b7cd08b` reported 1 blocker, 3 high, 2 medium and 6 low findings; all
confirmed defects were fixed in `ffa02d8` (code, migration 37, tests, docs), the parallel log-test
fixture in `5786932`, and the Admin erasure-file replay + residual documentation in `a622a81`. The
full gate was rerun on the final code with a freshly recreated disposable base database
`gelyan_p14h_check` (migrator); the owner's `gelyan` database was never touched.

```bash
psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" \
  -c 'DROP DATABASE IF EXISTS gelyan_p14h_check WITH (FORCE)' \
  -c 'CREATE DATABASE gelyan_p14h_check OWNER gelyan_migrator'
DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14h_check" \
  RUST_TEST_THREADS=8 ./scripts/check-all.sh
```

✅ `ALL DEFINITION-OF-DONE CHECKS PASSED.` — zero-Axum boundaries, precision guard, `cargo fmt --check`, Clippy, `cargo-deny`, SQLx offline metadata and PostgreSQL suite (P1.4h core 22, HTTP 17), OpenAPI/SDK regeneration, npm audit/licences, strict TypeScript build, Angular Vitest (storefront 35 files/290 tests, admin 57 files/433 tests), production/SSR builds, SSR hydration smoke, Playwright **144 passed** (spec 26 **8/8**), consumer rollout rehearsal, and Factur-X **11 PASS**.

Targeted commands (also part of the gate):

```bash
set -a; source /home/pierre/Documents/Gelyan/.env; set +a
export DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14h_check"
SQLX_OFFLINE=true cargo test -p gelyan-core --test p1_4h_carrier_labels
# 22 passed
SQLX_OFFLINE=true cargo test -p gelyan-api --test p1_4h_carrier_labels_http
# 17 passed (includes media 404, erasure 503 + replay, manual-URL guest/customer, HTTP-500 faults, MR refusal classes)
SQLX_OFFLINE=true cargo test -p gelyan-shipping-chronopost
# 79 passed; 6 ignored live tests
npm run test:admin
# 57 files / 433 tests
```

Impacted scenarios rechecked:

| Review item | Retest evidence | Result |
| --- | --- | --- |
| Public `/media` label exposure | `download_requires_creation_and_detects_tampering_and_deletion` asserts `/media/<label key>` → 404 with no `%PDF-`; HTTP 17 passed | Fixed |
| `carrier_reference` collisions | same-timestamp UUIDv7, burst and DB-unique tests in core 22; unique index in migration 37 | Fixed |
| Chronopost HTTP-500/403 SOAP faults | Chronopost 79 tests + HTTP `chronopost_http_500_soap_faults_are_classified_before_the_http_status` + aligned E2E mock | Fixed |
| Erasure under RLS, 503 and replay | core erasure/RLS tests; HTTP `erasure_deletes_label_files_and_retries_after_a_storage_outage` (503 `erasure_label_files_pending`, replay 200); Admin Vitest replay button; E2E 16/26 | Fixed |
| Orphan files after void/crash | core `void_delete_failure_records_an_orphan_that_retention_cleans` and `crash_after_storage_write_records_an_orphan_that_retention_cleans`; retention sweep retries; E2E 26 | Fixed |
| Manual tracking URLs | HTTP guest-tracking and customer-area assertions with an `https://attacker.example` URL while label links remain; E2E 26 | Fixed |
| Retry on terminal shipment | core `retry_refuses_a_shipment_that_became_terminal`; `FOR SHARE` + 23514 mapping | Fixed |
| Migration 37 on populated data | [Migration 37 upgrade check](#migration-37-on-an-existing-database-upgrade-check) (40 → 40, grants `t|t|f|t|t`); reviewer independently observed an old track keeping `source_label_id = NULL` | Fixed |
| Operator masking wording | test/E2E names now say masked label recipient; existing order-level PII scope documented | Narrowed |
| Accepted residuals | orphan already recorded for an erased order is cleared by a later sweep (failed deletions deferred with backoff); two concurrent carrier-mode voids can both reach cancellation (single DB winner, dialogs locked) | Documented |

R5e (real Mondial Relay API2 sandbox label and real Chronopost label/cancellation) was **not**
executed during retest; it is deferred to P1.7 and remains the production activation gate. No live
carrier call was made.

## Retest after second review (exhaustive review, 41 findings)

The exhaustive second review of `906b83d` reported **41 findings** (0 critical, 16 high, 19 moderate,
5 low, 1 suggestion), 22 of them blocking before merge, and returned *CORRECTIONS REQUISES AVANT
FUSION*. All 41 were triaged and the fixes were integrated; R5e stays deferred to P1.7 (it was out
of scope for this review). The main corrections are: attempt/generation ownership in every worker
and void transition; local storage temp cleanup and bounded PDF reads; sweep deferral/pagination;
reviewer-identified RLS/recipient/anonymisation gaps; atomic void orphan; PDF URL/XML/runtime
safety; locked label-generated tracking rows; partial-weight bulk rejection; Admin interaction,
polling, enrichment and history fixes; and the P1.4g cache-test isolation.

Targeted results on the fix commit (disposable databases only; owner `gelyan` untouched):

| Check | Result |
| --- | --- |
| `cargo test -p gelyan-core --test p1_4h_carrier_labels` | **37 passed** (includes attempt ownership, commit ambiguity, void rollback, bounded read, sweep 101st, export recipient filter, anonymisation wipe, bulk partial weight, offline journal replay) |
| `cargo test -p gelyan-api --test p1_4h_carrier_labels_http` | **20 passed** (includes erasure download refusal after 503, lock of label tracking, homonym tracking rows, retry projection, isolated log-privacy) |
| `cargo test -p gelyan-core --test p1_4g_legal_cms` | **30 passed** (cache test no longer races wall-clock publication) |
| Carrier crates | support **31**, Mondial Relay **49** (+3 ignored), Chronopost **82** (+6 ignored) |
| `cargo test -p gelyan-server` / `-p gelyan-api --lib` | **22** / **22** passed |
| `npm run test:admin` / `npm run build:admin` | **58 files / 455 tests** passed; strict build clean |
| Playwright `26` / adjacent `13`+`16`+`20`+`21` | `26`: **9/9**; adjacent: **18 passed** (on the integrated tree, `e2e` stack) |
| R5e / P1.7 | Not executed, unchanged (production label credentials stay unset) |

Full gate on the fix commit: ✅ `ALL DEFINITION-OF-DONE CHECKS PASSED.` on `0a8f33f` (fresh `gelyan_p14h_check`, migrator): zero-Axum boundaries, precision guard, `cargo fmt --check`, Clippy, `cargo-deny`, SQLx suite (P1.4h core **37**, HTTP **20**), OpenAPI/SDK regeneration without diff, npm audit/licences, strict TypeScript build, Angular Vitest (storefront 35/290, admin **58/455**), production/SSR builds, SSR smoke, Playwright **145 passed** (spec 26 **9/9**), consumer rollout, and Factur-X **11 PASS**.

Review-finding coverage (all IDs P14H-*): **001** open-order download guard and refusal after the
erasure 503 (**002** recipient-filtered export; **033** final anonymisation wipes parcel number and
free-text reasons); **003/004/005/007/016** attempt/generation ownership, recovery-before-delete,
commit reconciliation and void identity; **006** orphan insert inside the void transaction with
portal reconciliation; **008/041** local temp cleanup and bounded PDF read; **017** sweep deferral
and pagination; **009/010** restored label jobs held and offline journal replay purging restored
PDFs/orphans; **011/012/013/019/038** loopback PDF origin, preproduction/sandbox label runtime
guards, padded API2 credentials and strict XML attributes; **014/015/022/035/036** locked tracking
rows, bulk partial-weight refusal, Admin link by `source_label_id`, enrichment fallback and late
dispatch-email warning; **018/021/023/026–029/037/040/041** job index, portal reconciliation,
retry projection, live fixtures, R5e proof checklist, French history, configuration message,
secondary action and bounded reads; **020/024/039** dialog locking, resilient polling and the bulk
E2E barrier; **025/030/032** isolated log-privacy test, removed lint allowances and deterministic
cache test; **031** shared projection/readiness cache; **034** export retention notice. The two
accepted low residuals remain R-012 (two concurrent carrier-mode calls; one DB winner) and the
orphan sweep delay.

The review also confirmed that a `LIVE_APPROVED` flag applies only to the ignored Chronopost
tests, never to the merchant server; production label credentials stay unset until P1.7 closes R5e.

## Retest after counter-review (4 residuals)

The counter-review of `c4cdc22` found **37 of 41** fixes satisfactory and **4 partial**:
**P14H-007** (blocking: the losing reconciliation could still delete a winning created PDF) and
**P14H-016** (blocking: a dialog opened for attempt A could still confirm void/retry of a newer
attempt B), plus **P14H-008** (abandoned-temp sweep only called by its test) and **P14H-009**
(restore release command mixed refunds and labels) before production activation. R5e remains
deferred to P1.7. All four are fixed:

| Finding | Fix | Regression evidence |
| --- | --- | --- |
| P14H-007 | On `LostRace`, save reconciliation re-reads `shipment_labels.label_storage_key` after the winning transaction has committed. A live reference (or any database doubt) keeps the PDF; only an unreferenced attempt key is removed. An orphan row alone is a cleanup request, not a live reference. | New test `lost_close_reconciliation_keeps_the_winning_created_pdf` holds the winning `created` transaction uncommitted while the reconciliation probes `requested`, commits it before the close returns zero rows, then asserts the PDF survives, no orphan is left, the sweep keeps it and download works. |
| P14H-016 | `AdminShipmentLabelDto.attempt_version` (`generation:attempts:started-at nanos`) is echoed by retry/void request bodies. The server checks it immediately after reading the row, before any carrier call, file deletion, tracking change, readiness work or new job, and the final SQL transition repeats the generation/attempt/start predicate. A stale/missing token answers `409 label_retry_not_allowed` or `label_void_not_allowed`; the Admin tells the operator to reload and confirm again. OpenAPI and both SDKs regenerated. | Two two-session HTTP tests (`stale_attempt_confirmation_cannot_void_or_retry_a_newer_created_attempt`, `..._newer_uncertain_attempt`) assert 409 with no carrier call, no PDF/track change, no new job/audit entry; the current version then succeeds. Admin Vitest checks the dialogs send the displayed version and keep the row on 409. |
| P14H-008 | `MediaStorage::cleanup_abandoned_label_temps` (default no-op) is implemented by local storage; the worker maintenance pass now sweeps `.tmp-*` siblings under `shipping-labels/` older than five minutes (bounded scan), covering a late temp write whose key was already closed and whose orphan row was consumed. | New test `worker_maintenance_sweeps_only_abandoned_label_temps` drives the real `AsyncWorker::run_maintenance_tick`: the stale temp disappears, a fresh temp and a final PDF stay. |
| P14H-009 | The restore procedure's refund queries/release now filter on `payment.execute_refund`/`stripe.execute_refund`; labels have a distinct family-scoped `UPDATE ... RETURNING`, and the runbook states the exact order: keep real label credentials unset while reconciling, re-enable them before releasing a reconciled label job, and start the worker only afterwards. | New test `p14h_009_restore_release_commands_are_family_scoped` runs the real script data changes with one job of each family: each wrong-family command changes zero rows; the correct commands release exactly their own one row. |

Targeted results on the fix tree (disposable databases; no real carrier call):

- `cargo test -p gelyan-core --test p1_4h_carrier_labels` → **39 passed**; media unit tests → **11 passed**; restore test above → **passed**.
- `cargo test -p gelyan-api --test p1_4h_carrier_labels_http` → **22 passed**; `cargo test -p gelyan-api --lib` → **24 passed**.
- `npm run test:admin` → **58 files / 456 tests**; `npm run build:admin`; `npm run sdk:generate` and `npm run sdk:build` success.
- Playwright spec 26 on the integrated tree → **9/9 passed** (including the retry/void flows and portal reconciliation now carrying `attempt_version`).
- Counter-review CI failure: the Rust/Factur-X job was blocked by repeated HTTP 429 while downloading the Factur-X validators (before any code validation). `.github/workflows/ci.yml` now caches the verified `target/facturx-validation/tools` and `scripts/check-facturx.sh` retries longer with network-error support; CI result on the fix commit: ✅ green on `d2630af` — [run 50629629439](https://github.com/PierreBultez/gelyan/actions/runs/50629629439): Rust/SQLx/Factur-X **pass** (18m9s; Factur-X 11 PASS), Angular/SDK/Playwright **pass** (15m21s).

Full gate on the fix commit: ✅ `ALL DEFINITION-OF-DONE CHECKS PASSED.` on `d2630af` (fresh `gelyan_p14h_check`): P1.4h core **39**, HTTP **22**, API lib **24**, media **11**, Admin **58/456**, storefront **35/290**, Playwright **145 passed** (spec 26 **9/9**), consumer rollout, Factur-X **11 PASS**.

Accepted low residuals remain R-012 (two concurrent carrier-mode calls; one DB winner, dialogs locked) and the deferred sweep of an orphan recorded before a later erasure. R5e stays deferred to P1.7 and production label credentials stay unset; `p1-4h` stays unchecked until review closes and the PR is merged.

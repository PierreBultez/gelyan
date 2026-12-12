# Sprint P1.3a — Transactional emails: local manual test walkthrough

> **Scope**: `gelyan-ext::EmailTransport` with validated MIME attachments, encrypted `lettre` SMTP transport + bounded demo capture transport, MiniJinja text/HTML templates, frozen sale-time contract documents (`contract_documents`), PII-free delivery intents (`email_outbox`) with an erasable recipient copy, `async_jobs` worker dispatch with lease fencing, order confirmation / invoice / shipment notices, Admin mail queue (`/admin/mail`, roles `admin` and `super_admin`) and per-store mail settings (`/admin/settings/mail`). Branch `sprint/p1.3a-transactional-emails`.
>
> Port **8080 is reserved for the legacy Magento instance** — this walkthrough never uses it. The dev stack uses the API+Admin on **8090** and the storefront on **4200**, on the disposable `gelyan_dev` database (recreated by `--fresh`); your working `gelyan` database is never touched. Every command below was executed by the author, in this order, against this exact flow. Each code block runs on its own (it recomputes the ids it needs); the only shared state is the two cookie files written in step 3.

1. **Start the whole stack (demo mode)** — builds, creates/migrates/seeds `gelyan_dev`, starts Meilisearch CE (7700), the API + worker + Admin SPA (8090) and the SSR storefront (4200):

   ```bash
   npm run dev -- --fresh
   ```

   ✅ Ends with `Gelyan is running — Ctrl+C to stop everything`, then `Storefront http://127.0.0.1:4200/` and `Admin http://127.0.0.1:8090/admin/`. Keep this terminal open and run the next steps in a second terminal at the repository root.

2. **Demo mode is on (capture transport forced, zero external send)**:

   ```bash
   curl -sf http://127.0.0.1:8090/health; echo; curl -s -o /dev/null -w 'storefront: %{http_code}\n' http://127.0.0.1:4200/
   ```

   ✅ `{"status":"ok","database":"ok",…,"demo_mode":true,…}` and `storefront: 200`.

3. **Admin sessions (owner = `super_admin`, ops = `operator`)**:

   ```bash
   curl -s -o /dev/null -w 'owner login: %{http_code}\n' -c /tmp/gelyan-p13a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' http://127.0.0.1:8090/api/admin/v1/auth/login
   curl -s -o /dev/null -w 'ops login: %{http_code}\n' -c /tmp/gelyan-p13a-ops.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"email":"ops@gelyan.local","password":"OperatorPassword!2026"}' http://127.0.0.1:8090/api/admin/v1/auth/login
   ```

   ✅ `owner login: 200` and `ops login: 200`.

4. **Scenario A — unpaid bank transfer order (E2)**: place a guest order through the storefront API:

   ```bash
   DB="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev"
   PID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
   TOK=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
   curl -s -o /dev/null -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${TOK}" -d '{"country_code":"FR","postcode":"75001"}' http://127.0.0.1:8090/api/store/v1/cart/destination
   curl -s -o /dev/null -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${TOK}" -d '{"carrier_code":"standard","method_code":"free_shipping"}' http://127.0.0.1:8090/api/store/v1/cart/shipping
   GT=$(curl -s -H "X-Cart-Token: ${TOK}" http://127.0.0.1:8090/api/store/v1/cart | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
   BILL='{"first_name":"Claire","last_name":"Moreau","street_line1":"8 rue de Rivoli","city":"Paris","postcode":"75001","country_code":"FR"}'
   curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${TOK}" -d "{\"customer_email\":\"claire@example.test\",\"customer_first_name\":\"Claire\",\"customer_last_name\":\"Moreau\",\"billing_address\":${BILL},\"shipping_address\":${BILL},\"shipping_carrier_code\":\"standard\",\"shipping_method_code\":\"free_shipping\",\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"demo-v2.0-fr\",\"expected_grand_total\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"}}" http://127.0.0.1:8090/api/store/v1/checkout/place-order | python3 -c 'import sys,json; d=json.load(sys.stdin); print("order:", d.get("order_number"), d.get("order_status"), d.get("payment_status"), d.get("grand_total_display"))'
   ```

   ✅ `order: ORD-2026-000001 pending pending 89,90 €`.

5. **Scenario A (cont.) — the confirmation is queued without personal data and delivered as « simulation »**:

   ```bash
   sleep 3
   curl -s -b /tmp/gelyan-p13a-owner.cookies -H 'X-Gelyan-Client: manual-test' 'http://127.0.0.1:8090/api/admin/v1/mail/outbox?limit=20' | python3 -c 'import sys,json; d=json.load(sys.stdin); [print(i["template_id"], i["status"], "transport="+str(i["transport_code"]), i["recipient_role"], i["recipient_email"], i["context"]["kind"], i["context"]["reference"], "attempts=%s/%s" % (i["attempts"], i["max_attempts"]), "accepted=" + str(bool(i["accepted_at"]))) for i in d["items"]]; print("total:", d["total"])'
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev" -Atc "SELECT 'address columns in email_outbox: ' || count(*) FROM information_schema.columns WHERE table_name = 'email_outbox' AND column_name ILIKE '%email%'"
   ```

   ✅ `order_confirmation sent transport=capture order_contact claire@example.test order ORD-2026-000001 attempts=1/6 accepted=True`, `total: 1`, and `address columns in email_outbox: 0` (the address lives only in the erasable `email_outbox_recipients` copy).

6. **Scenario A (cont.) — the exact sale-time documents are frozen and referenced by digest (P0)**:

   ```bash
   psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev" -Atc "SELECT k, d.version, d.content_sha256 = o.contract_snapshot->'contract_documents'->k->>'sha256' AS digest_matches, length(d.content_text) > 100 AS has_text FROM orders o CROSS JOIN unnest(ARRAY['terms','contract_information','withdrawal_form']) k JOIN contract_documents d ON d.id = (o.contract_snapshot->'contract_documents'->k->>'id')::uuid WHERE o.order_number = 'ORD-2026-000001' ORDER BY k"
   ```

   ✅ Three lines: `contract_information|informations-contrat-l221-13-biens-v3|t|t`, `terms|demo-v2.0-fr|t|t`, `withdrawal_form|formulaire-retractation-r221-1-v1|t|t`. (The rendered e-mail carrying the three texts, the attachments and the paid/unpaid wording is asserted byte by byte by automated tests T2 and T14.)

7. **Private search and role restriction (P1)**: a search term never travels in a URL, and operators are refused:

   ```bash
   curl -s -o /dev/null -w 'GET with q in the URL: %{http_code}\n' -b /tmp/gelyan-p13a-owner.cookies -H 'X-Gelyan-Client: manual-test' 'http://127.0.0.1:8090/api/admin/v1/mail/outbox?q=claire%40example.test'
   curl -s -b /tmp/gelyan-p13a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"q":"claire@example.test","limit":10}' http://127.0.0.1:8090/api/admin/v1/mail/outbox/search | python3 -c 'import sys,json; d=json.load(sys.stdin); print("POST search:", d["total"], d["items"][0]["context"]["reference"])'
   curl -s -o /tmp/gelyan-p13a-ops.json -w 'operator list: %{http_code} ' -b /tmp/gelyan-p13a-ops.cookies -H 'X-Gelyan-Client: manual-test' http://127.0.0.1:8090/api/admin/v1/mail/outbox; python3 -c 'import json; print(json.load(open("/tmp/gelyan-p13a-ops.json"))["type"])'
   curl -s -o /dev/null -w 'operator health: %{http_code}\n' -b /tmp/gelyan-p13a-ops.cookies -H 'X-Gelyan-Client: manual-test' http://127.0.0.1:8090/api/admin/v1/mail/health
   ```

   ✅ `GET with q in the URL: 400`, `POST search: 1 ORD-2026-000001`, `operator list: 403 urn:gelyan:error:insufficient_role`, `operator health: 403`.

8. **Intent detail and retry guards (E1)**: stable Message-ID, no internal payload exposed, a sent row is never re-sent:

   ```bash
   EID=$(psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev" -Atqc "SELECT id FROM email_outbox WHERE template_id = 'order_confirmation' ORDER BY created_at LIMIT 1")
   curl -s -b /tmp/gelyan-p13a-owner.cookies -H 'X-Gelyan-Client: manual-test' "http://127.0.0.1:8090/api/admin/v1/mail/outbox/${EID}" | python3 -c 'import sys,json; d=json.load(sys.stdin); i=d["item"]; print("status:", i["status"], "| idem:", d["idempotency_key"], "| relay:", d["relay_id"], "| payload exposed:", "payload" in d)'
   curl -s -o /tmp/gelyan-p13a-retry.json -w 'retry on a sent row: %{http_code} ' -X POST -b /tmp/gelyan-p13a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"accept_relay_change":false}' "http://127.0.0.1:8090/api/admin/v1/mail/outbox/${EID}/retry"; python3 -c 'import json; print(json.load(open("/tmp/gelyan-p13a-retry.json"))["type"])'
   curl -s -o /dev/null -w 'retry with an unknown option: %{http_code}\n' -X POST -b /tmp/gelyan-p13a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"force":true}' "http://127.0.0.1:8090/api/admin/v1/mail/outbox/${EID}/retry"
   ```

   ✅ `status: sent | idem: order_confirmation:<order-uuid>:order_contact | relay: capture | payload exposed: False`, `retry on a sent row: 409 urn:gelyan:error:already_sent`, `retry with an unknown option: 422`.

9. **Atomic manual retry (P1)**: force a permanent failure on the disposable database, then fire two retries at once:

   ```bash
   DB="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev"
   EID=$(psql "$DB" -Atqc "SELECT id FROM email_outbox WHERE template_id = 'order_confirmation' ORDER BY created_at LIMIT 1")
   psql "$DB" -qc "BEGIN; ALTER TABLE email_outbox DISABLE TRIGGER trg_email_outbox_intent_guard; UPDATE email_outbox SET status = 'failed', accepted_at = NULL, failure_category = 'permanent', failure_code = 'smtp_rejected', smtp_reply_code = 550, active_job_id = NULL WHERE id = '${EID}'; ALTER TABLE email_outbox ENABLE TRIGGER trg_email_outbox_intent_guard; COMMIT;"
   for i in 1 2; do curl -s -o /dev/null -w "concurrent retry: %{http_code}\n" -X POST -b /tmp/gelyan-p13a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"accept_relay_change":false}' "http://127.0.0.1:8090/api/admin/v1/mail/outbox/${EID}/retry" & done; wait
   sleep 4
   psql "$DB" -Atc "SELECT status, 'attempts=' || attempts, 'attempt_base=' || attempt_base, 'max=' || max_attempts, message_id FROM email_outbox WHERE id = '${EID}'"
   psql "$DB" -Atc "SELECT 'email.deliver jobs for this intent: ' || count(*) FROM async_jobs WHERE job_type = 'email.deliver' AND payload->>'email_id' = '${EID}'"
   ```

   ✅ One `concurrent retry: 200` and one `concurrent retry: 409` (any order); then `sent|attempts=2|attempt_base=1|max=6|<order-confirmation-…@127.0.0.1>` — same Message-ID, a fresh bounded budget — and `email.deliver jobs for this intent: 2` (the original delivery + exactly one retry).

10. **Scenario B — invoice e-mail with the sealed Factur-X PDF (E2)**: confirm the transfer; the issuance records a durable « mail once sealed » decision that the seal consumes:

    ```bash
    DB="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev"
    OID=$(psql "$DB" -Atqc "SELECT id FROM orders WHERE order_number = 'ORD-2026-000001'")
    curl -s -o /dev/null -w 'confirm-bank-transfer: %{http_code}\n' -X POST -b /tmp/gelyan-p13a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"received_amount":{"amount":"89.90","currency":"EUR"},"bank_reference":"VIR-MANUEL-1"}' "http://127.0.0.1:8090/api/admin/v1/orders/${OID}/confirm-bank-transfer"
    sleep 8
    curl -s -b /tmp/gelyan-p13a-owner.cookies -H 'X-Gelyan-Client: manual-test' 'http://127.0.0.1:8090/api/admin/v1/mail/outbox?template=invoice' | python3 -c 'import sys,json; d=json.load(sys.stdin); [print(i["template_id"], i["status"], "transport="+str(i["transport_code"]), i["context"]["kind"], i["context"]["reference"]) for i in d["items"]]'
    psql "$DB" -Atc "SELECT 'seal notification consumed: ' || (consumed_at IS NOT NULL AND email_id IS NOT NULL) FROM invoice_seal_notifications"
    psql "$DB" -Atqc "SELECT pdf_sha256 FROM invoices LIMIT 1"; sha256sum ".gelyan-dev/media/$(psql "$DB" -Atqc 'SELECT pdf_storage_key FROM invoices LIMIT 1')" | cut -d' ' -f1
    ```

    ✅ `confirm-bank-transfer: 200`; `invoice sent transport=capture invoice INV-2026-000001`; `seal notification consumed: true`; the two SHA-256 lines are identical. (Recovery after a purged render job still mails a P1.3a invoice once, never a historical one, and a tampered PDF is refused: tests T4 and `sprint1_http`.)

11. **Scenario C — one dispatch notice per physical shipment (E2)**: create a shipped shipment, then deliver it — no extra mail:

    ```bash
    DB="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev"
    OID=$(psql "$DB" -Atqc "SELECT id FROM orders WHERE order_number = 'ORD-2026-000001'")
    SID=$(curl -s -X POST -b /tmp/gelyan-p13a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"mark_as_shipped":true,"carrier_code":"standard","method_code":"free_shipping","tracks":[{"carrier_code":"standard","tracking_number":"TRACK-MANUEL-1"}]}' "http://127.0.0.1:8090/api/admin/v1/orders/${OID}/shipments" | python3 -c 'import sys,json; print(json.load(sys.stdin)["id"])')
    curl -s -o /dev/null -w 'transition delivered: %{http_code}\n' -X POST -b /tmp/gelyan-p13a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"status":"delivered"}' "http://127.0.0.1:8090/api/admin/v1/shipments/${SID}/transition"
    sleep 4
    curl -s -b /tmp/gelyan-p13a-owner.cookies -H 'X-Gelyan-Client: manual-test' 'http://127.0.0.1:8090/api/admin/v1/mail/outbox?limit=20' | python3 -c 'import sys,json; from collections import Counter; d=json.load(sys.stdin); print(sorted(Counter(i["template_id"]+":"+i["status"] for i in d["items"]).items()), "total:", d["total"])'
    curl -s -b /tmp/gelyan-p13a-owner.cookies -H 'X-Gelyan-Client: manual-test' http://127.0.0.1:8090/api/admin/v1/mail/health | python3 -c 'import sys,json; d=json.load(sys.stdin); print("health:", d["status"], "failed:", d["failed_count"], "uncertain:", d["uncertain_count"], "due:", d["due_count"])'
    ```

    ✅ `transition delivered: 200`; `[('invoice:sent', 1), ('order_confirmation:sent', 1), ('shipment_tracking:sent', 1)] total: 3`; `health: ok failed: 0 uncertain: 0 due: 0`.

12. **Mail settings are validated at save time, never silently replaced (P0/P1)**:

    ```bash
    curl -s -o /tmp/gelyan-p13a-cfg.json -w 'cleartext SMTP to a host name: %{http_code} ' -X PUT -b /tmp/gelyan-p13a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"scope_type":"global","updates":[{"module_id":"core_mail","path":"smtp_security","value":"none"},{"module_id":"core_mail","path":"smtp_host","value":"localhost.attacker.example"},{"module_id":"core_mail","path":"links_base_url","value":"https://boutique.example/chemin?x=1"}]}' http://127.0.0.1:8090/api/admin/v1/config/values; python3 -c 'import json; d=json.load(open("/tmp/gelyan-p13a-cfg.json")); print(d["type"], sorted(d.get("errors", d.get("fields", {})).keys()))'
    curl -s -o /dev/null -w 'valid encrypted SMTP relay: %{http_code}\n' -X PUT -b /tmp/gelyan-p13a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"scope_type":"global","updates":[{"module_id":"core_mail","path":"transport","value":"smtp"},{"module_id":"core_mail","path":"smtp_host","value":"smtp.example.invalid"},{"module_id":"core_mail","path":"smtp_port","value":587},{"module_id":"core_mail","path":"smtp_security","value":"starttls"},{"module_id":"core_mail","path":"smtp_username","value":"demo@example.invalid"},{"module_id":"core_mail","path":"smtp_password","value":"secret-demo"}]}' http://127.0.0.1:8090/api/admin/v1/config/values
    ```

    ✅ `cleartext SMTP to a host name: 422 urn:gelyan:error:invalid_mail_config ['core_mail.links_base_url', 'core_mail.smtp_host']` (nothing stored), then `valid encrypted SMTP relay: 200`.

13. **Scenario D — demo mode never resolves nor opens SMTP (E1)**, even with the relay and credentials of step 12: place a second order, it is still captured:

    ```bash
    DB="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev"
    PID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
    TOK=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
    curl -s -o /dev/null -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${TOK}" -d '{"country_code":"FR","postcode":"75001"}' http://127.0.0.1:8090/api/store/v1/cart/destination
    curl -s -o /dev/null -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${TOK}" -d '{"carrier_code":"standard","method_code":"free_shipping"}' http://127.0.0.1:8090/api/store/v1/cart/shipping
    GT=$(curl -s -H "X-Cart-Token: ${TOK}" http://127.0.0.1:8090/api/store/v1/cart | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
    BILL='{"first_name":"Léa","last_name":"Martin","street_line1":"3 place Bellecour","city":"Lyon","postcode":"69002","country_code":"FR"}'
    curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${TOK}" -d "{\"customer_email\":\"lea@example.test\",\"customer_first_name\":\"Léa\",\"customer_last_name\":\"Martin\",\"billing_address\":${BILL},\"shipping_address\":${BILL},\"shipping_carrier_code\":\"standard\",\"shipping_method_code\":\"free_shipping\",\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"demo-v2.0-fr\",\"expected_grand_total\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"}}" http://127.0.0.1:8090/api/store/v1/checkout/place-order | python3 -c 'import sys,json; print("order:", json.load(sys.stdin).get("order_number"))'
    sleep 4
    curl -s -b /tmp/gelyan-p13a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"q":"lea@example.test"}' http://127.0.0.1:8090/api/admin/v1/mail/outbox/search | python3 -c 'import sys,json; d=json.load(sys.stdin); [print(i["template_id"], i["status"], "transport="+str(i["transport_code"])) for i in d["items"]]'
    ```

    ✅ `order: ORD-2026-000002` then `order_confirmation sent transport=capture` — `smtp.example.invalid` was never resolved (test T7 asserts zero resolution and zero connection with a spy transport).

14. **Scenario E — Admin UI (browser)**: open `http://127.0.0.1:8090/admin/` and sign in with `owner@gelyan.local` / `OwnerPassword!2026`.

    - Click **Ventes › E-mails**. ✅ The table lists four rows with French labels only (« Confirmation de commande » ×2, « Facture (PDF scellé) », « Avis d’expédition », « Contact de la commande », « Commande ORD-2026-000001 », « Facture INV-2026-000001 », « Expédition SHP-2026-000001 »), the badge « Simulation (capture, aucun envoi externe) », dates such as « 11 décembre 2026 à 10:09 », a paginator « 1–4 sur 4 », and no « Relancer » button on these sent rows.
    - Type `claire@example.test` in « Rechercher un envoi ». ✅ After a short pause only Claire’s rows remain and the address bar still shows `/admin/mail` without the address. Click « Effacer les filtres »: ✅ every row comes back at once.
    - Click « Confirmation de commande » on a row, then **Informations techniques**. ✅ The timeline reads « Simulation locale, aucun envoi externe ». The technical block shows the stable identifier `<order-confirmation-…@127.0.0.1>`, the transport « Simulation (capture locale) » and the template version `v1`. (Labels updated in P1.3e.)
    - Open **Configuration › E-mails** (`/admin/settings/mail`). ✅ French labels « Nom de l’expéditeur », « Adresse d’expédition », « Adresse de réponse », « Langue des messages » (only « Français (France) »), « Mode d’envoi », « Origine des liens de la boutique », « Chiffrement SMTP » (server, port, delay and credentials under the advanced settings); no switch for the guest tracking link or the password reset (both arrive with P1.4).
    - Sign out, sign in with `ops@gelyan.local` / `OperatorPassword!2026`. ✅ **Ventes** has no « E-mails » entry, and `http://127.0.0.1:8090/admin/mail` shows « La file d’envoi est réservée aux administrateurs. »

15. **Automated gate (Definition of Done)** — stop the stack (`Ctrl+C` in the first terminal) first, since the E2E suite starts its own on other ports:

    ```bash
    DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev PATH="$HOME/.local/bin:$PATH" ./scripts/check-all.sh
    ```

    ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (fmt, clippy `-D warnings`, cargo-deny, sqlx metadata, the PostgreSQL `#[sqlx::test]` suite incl. `p1_3a_transactional_emails.rs` T1–T14 and `p1_3a_mail_http.rs`, OpenAPI + both Orval SDKs, npm license audit, Vitest, production builds, SSR smoke, Playwright E2E + axe incl. `14-admin-p1-3a-mail.spec.ts`, Factur-X gate).

16. **Cleanup** (optional full reset):

    ```bash
    psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -qc "DROP DATABASE IF EXISTS gelyan_dev WITH (FORCE)"; rm -f /tmp/gelyan-p13a-*.cookies /tmp/gelyan-p13a-*.json
    ```

    ✅ Database dropped; the next `npm run dev -- --fresh` recreates it.

## Retest after fix (review of `ea614b3`, 38 findings)

Only the scenarios impacted by the review fixes; the walkthrough above already runs them end to end on the fixed code.

| Finding(s) | Fix | Retest |
| :--- | :--- | :--- |
| P0 contract documents (#1) | `contract_documents` frozen by SHA-256 at sale time; confirmation carries the three texts | Step 6 · T2, T14 |
| P0 cleartext SMTP (#2), P1 SMTP profile (#3) | `none` only towards a literal loopback IP; host, port, security, timeout and secrets read from one scope in one snapshot | Step 12 · T6, T8 |
| P1 lease (#4), reclaim test (#23) | handoff starts only while the job lease is still owned; reclaim after acceptance → « à vérifier » once | T5, T5b |
| P1 atomic retry (#5), relay decision (#7) | retry reserved in one transaction (unique active job), relay kept after an uncertain outcome unless `accept_relay_change` | Step 9 · T9, T10 |
| P1 ambiguous SMTP (#6), free SMTP text (#18) | post-DATA errors → `uncertain`; only bounded codes and reply codes stored | T6b |
| P1 intent/job consistency (#8), states (#22), attempts (#19) | every stop path updates intent and job together; row CHECKs and transition trigger; attempts and acceptance dated separately | T1, T11 |
| P1 dedup after purge (#9), SQL window (#10), erasable address (#11) | minimal intent kept 400 days; parameterless purge with fixed windows; address in an erasable copy, re-checked against the order | Step 5 · T1b, T12 |
| P1 source/scope/contact (#12), link origins (#15), withdrawal URL (#16) | intent checked against its source, store and recipient at each attempt; links built on a parsed trusted origin; `GELYAN_WITHDRAWAL_URL` honoured | Step 12 · T11, T14 |
| P1 Admin authorization (#13), search in URL (#14) | `MAIL_QUEUE_ROLES` (`super_admin`, `admin`) on every route; search only via `POST /mail/outbox/search` | Steps 7, 14 · `p1_3a_mail_http.rs`, E2E 14 |
| P1 Factur-X recovery (#17), recovery scenario (#25) | `invoice_seal_notifications` decided at issuance, consumed by any seal | Step 10 · T4, `sprint1_http` |
| P2 operator alert (#20) | `/mail/health` + Admin banner (degraded / outage) while orders continue | Step 11 · T13 |
| P2 capture bounds (#21), MIME (#30) | server capture keeps results only (256 entries, 1 h); MIME validated at construction | `gelyan-ext` unit tests |
| P2 demo SMTP proof (#24), six contracts (#26), language (#29), dates (#34) | spy transport proves zero resolution; complete fixtures per template; `fr-FR` only; weekday fixed | Step 13 · T7, T14, `render.rs` units |
| P2 pagination (#27), labels (#28), RFC 9457 (#31), E2E (#33); P3 version (#35), toggles (#36), debounce (#37) | paginator; shared label map; documented 400/403/404/409/415/422/429; Playwright + axe at 375/1280; stored version shown as is; no P1.4 switches; clear cancels the debounce | Step 14 · Vitest, E2E 14 |
| P2 walkthrough (#32), P3 data model (#38) | this file starts with `npm run dev`; `docs/04-data-model.md` §7 *P1.3a* | — |

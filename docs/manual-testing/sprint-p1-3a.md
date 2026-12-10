# Sprint P1.3a — Transactional emails: local manual test walkthrough

> **Scope**: `gelyan-ext::EmailTransport` with typed MIME attachments, `lettre` SMTP transport (encrypted) + demo capture transport, MiniJinja text/HTML templates, reliable outbox (`email_outbox` + `async_jobs` worker), order confirmation / invoice / shipment notices, Admin mail queue (`/admin/mail`) and per-store mail settings (`/admin/settings/mail`). Branch `sprint/p1.3a-transactional-emails`.
>
> Port **8080 is reserved for the legacy Magento instance** — this walkthrough never uses it. The dev stack below uses the API+Admin on **8090** and the storefront on **4200**.

Everything below runs on the disposable `gelyan_dev` database (recreated by `--fresh`); your working `gelyan` database is never touched. Every command was executed by the author against this exact flow.

1. **Automated gate (Definition of Done)** — native PostgreSQL 18 on `127.0.0.1:5432`, Meilisearch CE on `~/.local/bin`:

   ```bash
   DATABASE_URL=postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev PATH="$HOME/.local/bin:$PATH" ./scripts/check-all.sh
   ```

   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` (fmt, clippy `-D warnings`, cargo-deny, sqlx metadata + PostgreSQL `#[sqlx::test]` suite incl. `p1_3a_transactional_emails.rs` T1–T8, OpenAPI + both Orval SDKs, npm license audit, Vitest, production builds, SSR smoke, Playwright E2E + axe, Factur-X gate).

2. **Start the whole stack (demo mode)** — builds, creates/migrates/seeds `gelyan_dev`, starts Meilisearch CE (7700), the API+worker+Admin SPA and the SSR storefront:

   ```bash
   npm run dev -- --fresh
   ```

   ✅ Ends with `Gelyan is running — Ctrl+C to stop everything` and prints:
   `Storefront http://127.0.0.1:4200/` · `Admin http://127.0.0.1:8090/admin/` (`owner@gelyan.local` / `OwnerPassword!2026`) · `Admin API http://127.0.0.1:8090/api/admin/v1` · `Search http://127.0.0.1:7700` · `Database psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev"`. Verify demo mode (capture mail forced, zero external sends):

   ```bash
   curl -sf http://127.0.0.1:8090/health
   curl -s -o /dev/null -w 'storefront: %{http_code}\n' http://127.0.0.1:4200/
   ```

   ✅ `{"status":"ok",...,"demo_mode":true,...}` and `storefront: 200`.

3. **Admin login (cookie jar for the API calls below)**:

   ```bash
   curl -s -o /dev/null -w 'owner login: %{http_code}\n' -c /tmp/gelyan-p13a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' http://127.0.0.1:8090/api/admin/v1/auth/login
   ```

   ✅ `owner login: 200`.

4. **Scenario A — order confirmation for an UNPAID bank transfer (E2)**: place a guest order by API (physical product, bank transfer; the wording « Virement bancaire en attente » / never « Payé » is asserted on the captured message by automated test T2):

   ```bash
   DB="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev"
   PID=$(psql "$DB" -Atqc "SELECT id FROM products WHERE sku='KPG-HOODIE-001'")
   CART=$(curl -s -X POST -H 'Content-Type: application/json' -d "{\"product_id\":\"${PID}\",\"qty\":\"1\"}" http://127.0.0.1:8090/api/store/v1/cart/items)
   TOK=$(echo "$CART" | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart_token"])')
   curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${TOK}" -d '{"country_code":"FR","postcode":"75001"}' http://127.0.0.1:8090/api/store/v1/cart/destination -o /dev/null
   curl -s -X PATCH -H 'Content-Type: application/json' -H "X-Cart-Token: ${TOK}" -d '{"carrier_code":"standard","method_code":"free_shipping"}' http://127.0.0.1:8090/api/store/v1/cart/shipping -o /dev/null
   GT=$(curl -s -H "X-Cart-Token: ${TOK}" http://127.0.0.1:8090/api/store/v1/cart | python3 -c 'import sys,json; print(json.load(sys.stdin)["cart"]["grand_total"]["amount"])')
   BILL='{"first_name":"Claire","last_name":"Moreau","street_line1":"8 rue de Rivoli","city":"Paris","postcode":"75001","country_code":"FR"}'
   curl -s -X POST -H 'Content-Type: application/json' -H "X-Cart-Token: ${TOK}" -d "{\"customer_email\":\"claire@example.test\",\"customer_first_name\":\"Claire\",\"customer_last_name\":\"Moreau\",\"billing_address\":${BILL},\"shipping_address\":${BILL},\"shipping_carrier_code\":\"standard\",\"shipping_method_code\":\"free_shipping\",\"payment_provider_code\":\"bank_transfer\",\"terms_accepted\":true,\"terms_version\":\"demo-v1.0-fr\",\"expected_grand_total\":{\"amount\":\"${GT}\",\"currency\":\"EUR\"}}" http://127.0.0.1:8090/api/store/v1/checkout/place-order | python3 -c 'import sys,json; d=json.load(sys.stdin); print("order:", d.get("order_number"), d.get("order_status"), d.get("payment_status"), d.get("grand_total_display"))'
   sleep 3
   curl -s -b /tmp/gelyan-p13a-owner.cookies -H 'X-Gelyan-Client: manual-test' 'http://127.0.0.1:8090/api/admin/v1/mail/outbox?limit=20' | python3 -c 'import sys,json; d=json.load(sys.stdin); [print(i["template_id"], i["status"], "transport="+str(i["transport_code"]), i["recipient_email"], i["message_id"]) for i in d["items"]]; print("total:", d["total"])'
   ```

   ✅ `order: ORD-2026-000001 pending pending 89,90 €` then one outbox row: `order_confirmation sent transport=capture claire@example.test <order-confirmation-…@127.0.0.1>`, `total: 1`. In demo mode the capture transport is selected before any SMTP connection, even with no mail configuration at all (synthetic sender, covered by test T8).

5. **Scenario A (cont.) — intent detail & safe retry guard (E1)**: the outbox row carries a stable message id, a unique idempotency key per event+role, and an identifiers-only payload; retrying a `sent` row is refused:

   ```bash
   EID=$(curl -s -b /tmp/gelyan-p13a-owner.cookies -H 'X-Gelyan-Client: manual-test' 'http://127.0.0.1:8090/api/admin/v1/mail/outbox?limit=20' | python3 -c 'import sys,json; print(json.load(sys.stdin)["items"][0]["id"])')
   curl -s -b /tmp/gelyan-p13a-owner.cookies -H 'X-Gelyan-Client: manual-test' "http://127.0.0.1:8090/api/admin/v1/mail/outbox/${EID}" | python3 -c 'import sys,json; d=json.load(sys.stdin); i=d["item"]; print("status:", i["status"], "| transport:", i["transport_code"], "| idem:", d["idempotency_key"], "| payload:", d["payload"], "| handed_off:", i["handed_off_at"])'
   curl -s -o /tmp/gelyan-p13a-retry.json -w 'retry on sent row: %{http_code}\n' -X POST -b /tmp/gelyan-p13a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{}' "http://127.0.0.1:8090/api/admin/v1/mail/outbox/${EID}/retry"
   ```

   ✅ `status: sent | transport: capture | idem: order_confirmation:<order-uuid>:order_contact | payload: {'order_id': '…'} | handed_off: 2026-…Z` and `retry on sent row: 409` with `urn:gelyan:error:already_sent`. (Rollback/replay idempotence, lease reclaim → « à vérifier », and crash-after-SMTP are covered by automated tests T1/T5/T6.)

6. **Scenario B — invoice email with the sealed Factur-X PDF (E2)**: confirm the bank transfer; the worker seals the PDF and the invoice mail is dispatched with the exact sealed bytes (byte-identity asserted by automated test T4; here the seal digest on disk must match `invoices.pdf_sha256`):

   ```bash
   OID=$(curl -s -b /tmp/gelyan-p13a-owner.cookies -H 'X-Gelyan-Client: manual-test' 'http://127.0.0.1:8090/api/admin/v1/mail/outbox?limit=20' | python3 -c 'import sys,json; print(json.load(sys.stdin)["items"][0]["context_label"].split()[-1])')
   curl -s -o /dev/null -w 'confirm-bank-transfer: %{http_code}\n' -X POST -b /tmp/gelyan-p13a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"received_amount":{"amount":"89.90","currency":"EUR"},"bank_reference":"VIR-MANUEL-1"}' "http://127.0.0.1:8090/api/admin/v1/orders/${OID}/confirm-bank-transfer"
   sleep 6
   curl -s -b /tmp/gelyan-p13a-owner.cookies -H 'X-Gelyan-Client: manual-test' 'http://127.0.0.1:8090/api/admin/v1/mail/outbox?template=invoice' | python3 -c 'import sys,json; d=json.load(sys.stdin); [print(i["template_id"], i["status"], "transport="+str(i["transport_code"])) for i in d["items"]]'
   DB="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_dev"
   KEY=$(psql "$DB" -Atqc "SELECT pdf_storage_key FROM invoices LIMIT 1")
   psql "$DB" -Atqc "SELECT pdf_sha256 FROM invoices LIMIT 1"
   sha256sum ".gelyan-dev/media/${KEY}"
   ```

   ✅ `confirm-bank-transfer: 200`; one `invoice sent transport=capture` row; the two SHA-256 lines are identical (e.g. `99855c97…ad15`). No mail is ever sent for historical invoices on recovery (asserted by T4).

7. **Scenario C — one dispatch notice per physical shipment (E2)**: create the shipment already marked shipped, then move it to `delivered` — no additional mail:

   ```bash
   SID=$(curl -s -X POST -b /tmp/gelyan-p13a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"mark_as_shipped":true,"carrier_code":"standard","method_code":"free_shipping","tracks":[{"carrier_code":"standard","tracking_number":"TRACK-MANUEL-1"}]}' "http://127.0.0.1:8090/api/admin/v1/orders/${OID}/shipments" | python3 -c 'import sys,json; d=json.load(sys.stdin); print(d.get("id"))')
   curl -s -o /dev/null -w 'transition delivered: %{http_code}\n' -X POST -b /tmp/gelyan-p13a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"status":"delivered"}' "http://127.0.0.1:8090/api/admin/v1/shipments/${SID}/transition"
   sleep 3
   curl -s -b /tmp/gelyan-p13a-owner.cookies -H 'X-Gelyan-Client: manual-test' 'http://127.0.0.1:8090/api/admin/v1/mail/outbox?limit=20' | python3 -c 'import sys,json; from collections import Counter; d=json.load(sys.stdin); print(Counter(i["template_id"] for i in d["items"]), "total:", d["total"])'
   ```

   ✅ `create shipment: 201`, `transition delivered: 200`, then exactly `Counter({'shipment_tracking': 1, 'invoice': 1, 'order_confirmation': 1}) total: 3` — one notice for the single physical dispatch, none for the later transition, none for drafts (T3).

8. **Scenario D — demo mode opens ZERO external connections (E1)**: configure a bogus SMTP transport with credentials, place another order, and observe the send still goes through the capture transport; secrets stay masked:

   ```bash
   curl -s -o /dev/null -w 'PUT config values: %{http_code}\n' -X PUT -b /tmp/gelyan-p13a-owner.cookies -H 'Content-Type: application/json' -H 'X-Gelyan-Client: manual-test' -d '{"scope_type":"global","updates":[{"module_id":"core_mail","path":"transport","value":"smtp"},{"module_id":"core_mail","path":"smtp_host","value":"10.255.255.1"},{"module_id":"core_mail","path":"smtp_port","value":25},{"module_id":"core_mail","path":"smtp_security","value":"starttls"},{"module_id":"core_mail","path":"smtp_username","value":"demo@example.invalid"},{"module_id":"core_mail","path":"smtp_password","value":"secret-demo"}]}' 'http://127.0.0.1:8090/api/admin/v1/config/values'
   # place a second order exactly as in step 4 (customer lea@example.test), then:
   sleep 4
   curl -s -b /tmp/gelyan-p13a-owner.cookies -H 'X-Gelyan-Client: manual-test' 'http://127.0.0.1:8090/api/admin/v1/mail/outbox?limit=20' | python3 -c 'import sys,json; d=json.load(sys.stdin); [print(i["template_id"], i["status"], "transport="+str(i["transport_code"]), i["recipient_email"]) for i in d["items"]]; print("total:", d["total"])'
   curl -s -b /tmp/gelyan-p13a-owner.cookies -H 'X-Gelyan-Client: manual-test' 'http://127.0.0.1:8090/api/admin/v1/config/values?module_id=core_mail' | python3 -c 'import sys,json; d=json.load(sys.stdin); [print(v["path"], "=", "***" if v.get("is_secret") else v.get("value"), "| secret_configured:", v.get("secret_configured")) for v in d.get("values", d) if v["module_id"]=="core_mail"]'
   ```

   ✅ `PUT config values: 200`; the new `order_confirmation` row is `sent transport=capture` (the unreachable `10.255.255.1:25` was never contacted); `smtp_username`/`smtp_password` print as `***` with `secret_configured: True` (encrypted at rest via `GELYAN_MASTER_KEY`); `transport = smtp`, `smtp_host = 10.255.255.1` are visible as plain values. Automated test T7 covers the same with in-code assertions.

9. **Scenario E — Admin UI (browser)** — sign in at `http://127.0.0.1:8090/admin/` with `owner@gelyan.local` / `OwnerPassword!2026`:

   - Open `http://127.0.0.1:8090/admin/mail` (nav « Ventes → E-mails »): ✅ the queue table lists the rows above with French status labels (« Envoyé »), the badge « Simulation (capture, aucun envoi externe) » on `capture` rows, template names (« Confirmation de commande », « Facture », « Avis d'expédition »), attempts and `fr-FR` formatted dates; the detail drawer shows the idempotency key, message id, attempts and handoff time; the « Relancer » action on a `sent` row returns a 409 conflict toast (`already_sent`).
   - Open `http://127.0.0.1:8090/admin/settings/mail` (nav « Paramètres → E-mails »): ✅ the `core_mail` section renders in the Gelyan Admin theme with sender, reply-to, locale, transport selector, trusted links origin and the SMTP fields (host/port/security/timeout) with username/password as secret fields; values set in step 8 are shown there.
   - API smoke for the SPA routes: `curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8090/admin/mail` and the same for `/admin/settings/mail` → ✅ `200` each.

10. **Content contracts (automated, pointer)** — the six message contracts (order confirmation, invoice, shipment, guest tracking link, password reset, withdrawal acknowledgment) render text+HTML and pass through the capture sink in T7; tracking/reset have **no live send** until P1.4 (asserted in T7). The unpaid-transfer wording, L221-13 frozen contract info and D221-5 withdrawal form version are asserted on the captured confirmation in T2 (incl. the paid variant); the multipart/PDF exchange with `Message-ID` and base64/quoted-printable decoding against a real loopback SMTP server is T6.

11. **Cleanup** — stop the stack with `Ctrl+C` in the `npm run dev` terminal (stops Meilisearch, API/worker and storefront). Optional full reset:

    ```bash
    psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -qc "DROP DATABASE IF EXISTS gelyan_dev WITH (FORCE)"
    ```

    ✅ Database dropped; the next `npm run dev -- --fresh` recreates it.

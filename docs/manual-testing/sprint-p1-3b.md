# Sprint P1.3b — Online withdrawal and merchant review

1. **Start the disposable demo.** From the repository root, run the following command and keep that terminal open. PostgreSQL 18, native Meilisearch and Chrome must be available. The command resets the demo database `gelyan_dev`.

   ```bash
   npm run dev -- --fresh
   ```

   ✅ The storefront is at [http://127.0.0.1:4200](http://127.0.0.1:4200) and the Admin is at [http://127.0.0.1:8090/admin](http://127.0.0.1:8090/admin). Port 8080 stays available for Magento. The demo uses mail capture.

2. **File from the storefront (W1, L1).** Open the storefront in a private window. Follow **Renoncer au contrat ici** or open [the form directly](http://127.0.0.1:4200/retractation). Use Tab and Enter to request review with empty fields. Fill in a synthetic name, a made-up contract reference and an address ending in `example.invalid`. Select **Relire ma déclaration**, return to edit it, then review and select **Confirmer la rétractation**. Repeat once with **Préciser un article** and enter a quantity. In checkout, the compact footer contains the same withdrawal link.

   ✅ Errors are announced. Review and editing leave the declaration unsent. Confirmation shows a printable declaration, an opaque reference and the database time with its UTC offset. Print preview includes the statement and merchant name. The whole and partial declarations both remain possible without a customer account.

3. **Replay a partial declaration against the API (W1).** In a second terminal, submit an unknown reference twice. Then reuse its key with a different address.

   ```bash
   key=$(python3 -c 'import uuid; print(uuid.uuid4())')
   body='{"given_name":"Léa","family_name":"Martin","submitted_order_reference":"INCONNU-RECETTE","receipt_email":"lea-retractation@example.invalid","requested_items":[{"description":"Pull bleu","qty":2}],"reason":"Coupe trop large"}'
   for attempt in first replay; do
     curl -sS -o "/tmp/gelyan-p13b-${attempt}.json" -w "${attempt} %{http_code}\n" \
       -H "Idempotency-Key: ${key}" -H 'Content-Type: application/json' --data "$body" \
       http://127.0.0.1:8090/api/store/v1/withdrawals
   done
   cmp /tmp/gelyan-p13b-first.json /tmp/gelyan-p13b-replay.json
   curl -sS -o /dev/null -w 'changed address %{http_code}\n' \
     -H "Idempotency-Key: ${key}" -H 'Content-Type: application/json' \
     --data "${body/lea-retractation/other-retractation}" http://127.0.0.1:8090/api/store/v1/withdrawals
   python3 -c 'import json; d=json.load(open("/tmp/gelyan-p13b-first.json")); print(d["case_reference"], d["confirmed_at_display"]); assert "order_id" not in d and "match_status" not in d'
   ```

   ✅ The two identical responses are `201` with byte-identical JSON. The address change returns `409`. The response contains the original declaration, a case reference and the confirmation time.

4. **Open the case and inspect its receipt (E2).** Sign in to the Admin with the demo owner account shown below. In **Ventes → Rétractations**, filter **Non rapprochées**. The first call below checks the queue and the second opens the case details.

   ```bash
   curl -fsS -c /tmp/gelyan-p13b-owner.cookies -o /dev/null \
     -H 'X-Gelyan-Client: manual-test' -H 'Content-Type: application/json' \
     --data '{"email":"owner@gelyan.local","password":"OwnerPassword!2026"}' \
     http://127.0.0.1:8090/api/admin/v1/auth/login
   curl -fsS -b /tmp/gelyan-p13b-owner.cookies -H 'X-Gelyan-Client: manual-test' \
     'http://127.0.0.1:8090/api/admin/v1/withdrawals?unmatched=true' |
     python3 -c 'import json,sys; case=json.load(open("/tmp/gelyan-p13b-first.json"))["case_reference"]; r=next(i for i in json.load(sys.stdin) if i["id"]==case); assert "receipt_email" not in r and "declaration" not in r; print(r["status"], r["order_id"])'
   id=$(python3 -c 'import json; print(json.load(open("/tmp/gelyan-p13b-first.json"))["case_reference"])')
   curl -fsS -b /tmp/gelyan-p13b-owner.cookies -H 'X-Gelyan-Client: manual-test' \
     "http://127.0.0.1:8090/api/admin/v1/withdrawals/${id}" |
     python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["receipt"]["declaration"]["receipt_email"], d["summary"]["receipt_transport"], d["summary"]["receipt_status"])'
   ```

   ✅ The queue shows `submitted None` with contact details absent. The detail shows `lea-retractation@example.invalid capture sent` after the worker finishes. Under **Accusé de réception**, the detail labels the transfer as a simulation and displays the actual handoff time independently of the filing time.

5. **Record an attempt, test a stale edit and close the unmatched case (W2).**

   ```bash
   id=$(python3 -c 'import json; print(json.load(open("/tmp/gelyan-p13b-first.json"))["case_reference"])')
   for attempt in first stale; do
     curl -sS -o /dev/null -w "${attempt} %{http_code}\n" \
       -b /tmp/gelyan-p13b-owner.cookies -H 'X-Gelyan-Client: manual-test' -H 'Content-Type: application/json' \
       --data '{"revision":0,"reason":"Référence inconnue","evidence":"Recherche dans le journal des commandes"}' \
       "http://127.0.0.1:8090/api/admin/v1/withdrawals/${id}/match"
   done
   curl -sS -o /dev/null -w 'close %{http_code}\n' \
     -b /tmp/gelyan-p13b-owner.cookies -H 'X-Gelyan-Client: manual-test' -H 'Content-Type: application/json' \
     --data '{"revision":1,"reason":"Contrat non identifié","lines":[],"further_information":"Transmettez votre confirmation de commande au service client."}' \
     "http://127.0.0.1:8090/api/admin/v1/withdrawals/${id}/decision"
   curl -fsS -b /tmp/gelyan-p13b-owner.cookies -H 'X-Gelyan-Client: manual-test' \
     "http://127.0.0.1:8090/api/admin/v1/withdrawals/${id}" |
     python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["summary"]["status"], [i["kind"] for i in d["actions"]])'
   ```

   ✅ The first attempt returns `204`, its stale replay returns `409`, and the documented closure returns `204`. The case reads `rejected ['evidence', 'decision']`. The reasons and instructions for providing evidence appear on the case page.

6. **Run the release checks.** Stop the demo with Ctrl+C. From the repository root, run the gate against the disposable database created in step 1. The default local connection below uses the demo migrator credentials. Playwright also creates its own disposable database.

   ```bash
   DATABASE_URL="postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" ./scripts/check-all.sh
   ```

   ✅ The Rust withdrawal scenarios show an exact acknowledgment surviving temporary and uncertain SMTP failures, a mixed basket routed to manual review, a cross-merchant link blocked, and concurrent credit issuance producing one credit, one refund and one stock release. The Playwright scenarios cover the form, a simulated intake failure and retry, print layout and private Admin review with axe WCAG 2.1 AA.

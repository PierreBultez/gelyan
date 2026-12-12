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

## Retest after fix

6. **Verify unpaid cancellation, linked credits and delivery charges.** With the demo from step 1 running, execute the following block in a second terminal. It uses five synthetic bank-transfer orders and records a simulated offline refund inside the Admin.

   ```bash
   python3 - <<'PY'
   import json
   import os
   import subprocess
   import uuid
   from decimal import Decimal

   base = "http://127.0.0.1:8090/api"
   pg = os.environ.get("GELYAN_DEV_PG", "127.0.0.1:5432")
   password = os.environ.get("GELYAN_DEV_MIGRATOR_PASSWORD", "gelyan_migrator_dev")
   product = subprocess.check_output(
       ["psql", f"postgres://gelyan_migrator:{password}@{pg}/gelyan_dev", "-Atqc",
        "SELECT id FROM products WHERE sku='KPG-HOODIE-001'"], text=True
   ).strip()
   cookie = "/tmp/gelyan-p13b-retest.cookies"

   def call(method, path, body=None, *, status=200, headers=()):
       args = ["curl", "-sS", "-X", method, "-w", "\n%{http_code}", "-b", cookie,
               "-c", cookie, "-H", "X-Gelyan-Client: manual-test"]
       for value in headers:
           args += ["-H", value]
       if body is not None:
           args += ["-H", "Content-Type: application/json", "--data", json.dumps(body)]
       raw, actual = subprocess.check_output(args + [base + path], text=True).rsplit("\n", 1)
       assert int(actual) == status, (path, actual, raw)
       return json.loads(raw) if raw else None

   call("POST", "/admin/v1/auth/login",
        {"email": "owner@gelyan.local", "password": "OwnerPassword!2026"})
   address = dict(first_name="Claire", last_name="Moreau", street_line1="8 rue de Rivoli",
                  city="Paris", postcode="75001", country_code="FR")

   for label, paid, accepted, include_delivery in [
       ("unpaid-full", False, 2, False),
       ("unpaid-partial", False, 1, False),
       ("paid-partial", True, 1, False),
       ("paid-full-without-delivery", True, 2, False),
       ("paid-full-with-delivery", True, 2, True),
   ]:
       cart = call("POST", "/store/v1/cart/items", {"product_id": product, "qty": "2"})
       token = [f"X-Cart-Token: {cart['cart_token']}"]
       call("PATCH", "/store/v1/cart/destination", {"country_code": "FR", "postcode": "75001"}, headers=token)
       call("PATCH", "/store/v1/cart/shipping", {"carrier_code": "standard", "method_code": "flat_rate"}, headers=token)
       cart = call("GET", "/store/v1/cart", headers=token)["cart"]
       order = call("POST", "/store/v1/checkout/place-order", dict(
           customer_email="claire@example.invalid", customer_first_name="Claire", customer_last_name="Moreau",
           billing_address=address, shipping_address=address, shipping_carrier_code="standard",
           shipping_method_code="flat_rate", payment_provider_code="bank_transfer", terms_accepted=True,
           terms_version=call("GET", "/store/v1/bootstrap")["terms_version"], expected_grand_total=cart["grand_total"],
       ), status=201, headers=token)
       order_path = f"/admin/v1/orders/{order['order_id']}"
       if paid:
           call("POST", order_path + "/confirm-bank-transfer",
                {"received_amount": order["grand_total"], "bank_reference": label})

       receipt = call("POST", "/store/v1/withdrawals", dict(
           given_name="Claire", family_name="Moreau", submitted_order_reference=order["order_number"],
           receipt_email="accuse@example.invalid",
       ), status=201, headers=[f"Idempotency-Key: {uuid.uuid4()}"])
       case = receipt["case_reference"]
       case_path = f"/admin/v1/withdrawals/{case}"
       call("POST", case_path + "/match", dict(revision=0, reason="Rapprochement vérifié",
            order_number=order["order_number"], evidence="Confirmation de commande vérifiée"), status=204)
       order_item = call("GET", case_path)["order_lines"][0]["id"]
       call("POST", case_path + "/decision", dict(revision=1, reason="Examen des quantités",
            lines=[dict(order_item_id=order_item, accepted_qty=accepted, rejected_qty=2-accepted,
                        reason="Décision sur ces unités")]), status=204)
       completion = {"revision": 2, "reason": "Traitement vérifié", "return_evidence": "Articles non expédiés"}

       if paid:
           invoice = call("GET", order_path + "/invoices")["items"][0]
           delivery = call("GET", order_path)["shipping_excl_tax"]["amount"]
           assert Decimal(delivery) > 0
           memo = call("POST", order_path + "/credit-memos", dict(
               invoice_id=invoice["id"], withdrawal_id=case, refund_mode="offline", mark_offline_settled=False,
               items=[dict(order_item_id=order_item, qty=str(accepted), return_to_stock=True)],
               shipping_refund_excl_tax=delivery if include_delivery else "0",
               reason="Rétractation",
           ), status=201)
           file = call("GET", case_path)
           assert file["credits"][0]["id"] == memo["id"]
           assert file["credits"][0]["refund_status"] == "pending"
           assert call("POST", case_path + "/complete", completion, status=409)["type"].endswith("withdrawal_refund_pending")
           call("POST", f"/admin/v1/payment-refunds/{memo['refund']['id']}/confirm", {"bank_reference": label})

       if label == "unpaid-partial":
           assert call("POST", case_path + "/complete", completion, status=409)["type"].endswith("withdrawal_unpaid_partial")
           assert call("GET", order_path)["order_status"] == "pending"
           assert call("GET", case_path)["summary"]["status"] == "approved"
           print(label, "pending / approved")
           continue

       call("POST", case_path + "/complete", completion, status=204)
       file = call("GET", case_path)
       assert file["summary"]["status"] == "completed"
       flag = "shipping_refund_pending"
       queue = call("GET", f"/admin/v1/withdrawals?order_id={order['order_id']}")[0]
       assert (flag in file["summary"]["review_flags"]) == (label == "paid-full-without-delivery")
       assert (flag in queue["review_flags"]) == (label == "paid-full-without-delivery")
       if paid:
           assert file["credits"][0]["refund_status"] == "succeeded"
           print(label, "succeeded / completed", "delivery review" if flag in queue["review_flags"] else "")
       else:
           assert call("GET", order_path)["order_status"] == "canceled"
           print(label, "canceled / completed")
   PY
   ```

   ✅ A full unpaid order is canceled and the case is completed. A partial unpaid order stays pending with its case approved. The paid cases show a linked credit memo and a succeeded refund before completion. Only the completed full withdrawal with outstanding delivery charges shows **Vérifier le remboursement des frais de livraison standard** in both the queue and the case detail.

7. **Run the release checks.** Stop the demo with Ctrl+C. From the repository root, run the gate against the disposable database created in step 1. The default local connection below uses the demo migrator credentials. Playwright also creates its own disposable database.

   ```bash
   DATABASE_URL="postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" ./scripts/check-all.sh
   ```

   ✅ The Rust withdrawal scenarios show an exact acknowledgment surviving temporary and uncertain SMTP failures, a mixed basket routed to manual review, a cross-merchant link blocked, and concurrent credit issuance producing one credit, one refund and one stock release. The retest also covers full and partial unpaid withdrawals, closing an already canceled order, deadline filtering after a late delivery update, an invalid storefront origin and the credit memo dialog’s case identifier. The Playwright scenarios cover the form, a simulated intake failure and retry, print layout and private Admin review with axe WCAG 2.1 AA.

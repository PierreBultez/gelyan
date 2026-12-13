# Sprint P1.3c — Privacy rights and restricted archive

1. **Start the disposable demo.** Provision the PostgreSQL 18 development cluster with the current
   [development script](../development-setup.md#2-provision-native-postgresql-18) so it has both
   runtime logins. From the repository root, run the command below and keep that terminal open.
   The command resets the demo database `gelyan_dev`. The P1.3c migrations (19–22) changed on this
   draft branch, so rebuild a demo database created from an earlier revision of the PR.

   ```bash
   npm run dev -- --fresh
   ```

   ✅ The storefront is at [http://127.0.0.1:4200](http://127.0.0.1:4200) and the Admin is at [http://127.0.0.1:8090/admin](http://127.0.0.1:8090/admin). Port 8080 stays available for Magento. The demo uses mail capture: messages are recorded as « Simulation » and keep no content, so the e-mailed links themselves are covered by the automated tests (step 12).

2. **File a request from the storefront (browser).** Open the storefront in a private window. In the footer, follow **Exercer mes droits sur mes données** ([direct link](http://127.0.0.1:4200/confidentialite)). Use Tab and Enter on **Envoyer ma demande** with every field empty. Then tick **Accéder à mes données** and **Effacer mes données**, enter `Léa`, `Martin` and `lea@example.invalid`, and send.

   ✅ The empty form announces « Vérifiez les champs signalés… ». After sending, **Demande reçue** says a confirmation link valid 30 minutes may be sent, with the reception date and the answer deadline (one month later). The page never says whether the address is known.

3. **Check the generic, uncached answer and the closed private paths (terminal).** In a second terminal, file the same request for an unknown address, call the link endpoint with a forged token and try to read an export through the public media route.

   ```bash
   for email in lea@example.invalid personne-inconnue@example.invalid; do
     curl -sS -D - -o /tmp/gelyan-p13c-ack.json -H 'Content-Type: application/json' \
       --data "{\"rights\":[\"access\",\"erasure\"],\"given_name\":\"Léa\",\"family_name\":\"Martin\",\"reply_email\":\"${email}\"}" \
       http://127.0.0.1:8090/api/store/v1/privacy/requests | grep -iE '^(HTTP|cache-control|referrer-policy)'
     python3 -c 'import json; print(sorted(json.load(open("/tmp/gelyan-p13c-ack.json"))))'
   done
   curl -sS -D - -o /tmp/gelyan-p13c-link.json -H 'Content-Type: application/json' --data '{"token":"jeton-invente"}' \
     http://127.0.0.1:8090/api/store/v1/privacy/verifications | grep -iE '^(HTTP|cache-control)'
   python3 -c 'import json; print(json.load(open("/tmp/gelyan-p13c-link.json"))["type"])'
   curl -sS -o /dev/null -w 'public media %{http_code}\n' http://127.0.0.1:8090/media/privacy/exports/00000000-0000-0000-0000-000000000000.json
   ```

   ✅ Both filings return `HTTP/1.1 202 Accepted` with `cache-control: no-store`, `referrer-policy: no-referrer` and the same five keys (`received_at`, `received_at_display`, `response_due_at`, `response_due_display`, `verification_minutes`). The forged link returns `409` with `urn:gelyan:error:privacy_link_unavailable` and `no-store`. The public media route answers `404`.

4. **Open a link page (browser).** Open [http://127.0.0.1:4200/confidentialite/verification#jeton-invalide](http://127.0.0.1:4200/confidentialite/verification#jeton-invalide). Look at the address bar, then select **Confirmer ma demande**.

   ✅ The page only explains the request and shows the button: opening it consumes nothing. The `#jeton-invalide` fragment disappears from the address bar at once (it never reaches the server or the history). After the click, « Ce lien n’est plus valable… » offers **Déposer une nouvelle demande**.

5. **Grant the privacy role (browser, Admin).** Sign in at [http://127.0.0.1:8090/admin](http://127.0.0.1:8090/admin) with `owner@gelyan.local` / `OwnerPassword!2026`. Open **Clients & contenu → Demandes RGPD**. Follow **Archive restreinte et conservation**, enter `owner@gelyan.local` and the reason `Délégué à la protection des données` under **Habilitations RGPD**, choose **Tous les canaux** in the scope field and select **Accorder**.

   ✅ Before the grant, the queue explains it is reserved to people holding the privacy role, even for the owner. After **Habilitation accordée.**, the page shows the archive lookup, **Purge et anonymisation** counters, **Gels de suppression** and the three **Durées de conservation des dossiers** with their justifications.

6. **Two people share one address (G1, terminal).** This places two bank-transfer orders with the same e-mail address for Léa Martin (paid) and Hugo Bernard (unpaid), files Léa’s access and erasure request, verifies it by another channel and resolves the ambiguous match.

   ```bash
   python3 - <<'PY'
   import json, os, subprocess
   base = "http://127.0.0.1:8090/api"
   cookie = "/tmp/gelyan-p13c-owner.cookies"
   pg = os.environ.get("GELYAN_DEV_PG", "127.0.0.1:5432")
   password = os.environ.get("GELYAN_DEV_MIGRATOR_PASSWORD", "gelyan_migrator_dev")
   product = subprocess.check_output(["psql", f"postgres://gelyan_migrator:{password}@{pg}/gelyan_dev", "-Atqc",
       "SELECT id FROM products WHERE sku='KPG-HOODIE-001'"], text=True).strip()

   def call(method, path, body=None, *, status=200, headers=()):
       args = ["curl", "-sS", "-X", method, "-w", "\n%{http_code}", "-b", cookie, "-c", cookie,
               "-H", "X-Gelyan-Client: manual-test"]
       for value in headers:
           args += ["-H", value]
       if body is not None:
           args += ["-H", "Content-Type: application/json", "--data", json.dumps(body)]
       raw, actual = subprocess.check_output(args + [base + path], text=True).rsplit("\n", 1)
       assert int(actual) == status, (path, actual, raw)
       return json.loads(raw) if raw else None

   call("POST", "/admin/v1/auth/login", {"email": "owner@gelyan.local", "password": "OwnerPassword!2026"})
   shared = "foyer-recette@example.invalid"
   numbers = {}
   for first, last, paid in [("Léa", "Martin", True), ("Hugo", "Bernard", False)]:
       address = dict(first_name=first, last_name=last, street_line1="3 rue des Lilas",
                      city="Lyon", postcode="69003", country_code="FR")
       cart = call("POST", "/store/v1/cart/items", {"product_id": product, "qty": "1"})
       token = [f"X-Cart-Token: {cart['cart_token']}"]
       call("PATCH", "/store/v1/cart/destination", {"country_code": "FR", "postcode": "69003"}, headers=token)
       call("PATCH", "/store/v1/cart/shipping", {"carrier_code": "standard", "method_code": "flat_rate"}, headers=token)
       cart = call("GET", "/store/v1/cart", headers=token)["cart"]
       order = call("POST", "/store/v1/checkout/place-order", dict(
           customer_email=shared, customer_first_name=first, customer_last_name=last,
           billing_address=address, shipping_address=address, shipping_carrier_code="standard",
           shipping_method_code="flat_rate", payment_provider_code="bank_transfer", terms_accepted=True,
           terms_version=call("GET", "/store/v1/bootstrap")["terms_version"], expected_grand_total=cart["grand_total"]), status=201, headers=token)
       if paid:
           call("POST", f"/admin/v1/orders/{order['order_id']}/confirm-bank-transfer",
                {"received_amount": order["grand_total"], "bank_reference": "RGPD-RECETTE"})
       numbers[first] = {"number": order["order_number"], "id": order["order_id"]}
   json.dump(numbers, open("/tmp/gelyan-p13c-orders.json", "w"))

   call("POST", "/store/v1/privacy/requests", dict(rights=["access", "erasure"], given_name="Léa",
        family_name="Martin", reply_email=shared), status=202)
   queue = call("GET", "/admin/v1/privacy/requests?open_only=true")
   assert shared not in json.dumps(queue)
   request = next(r for r in queue if r["masked_email"] == "f•••@example.invalid")
   rid = request["id"]
   open("/tmp/gelyan-p13c-request.txt", "w").write(rid)
   detail = call("GET", f"/admin/v1/privacy/requests/{rid}")
   call("POST", f"/admin/v1/privacy/requests/{rid}/verify",
        {"revision": detail["revision"], "evidence": "Rappel au numéro de la commande, code confirmé"}, status=204)
   detail = call("GET", f"/admin/v1/privacy/requests/{rid}")
   print("identity:", detail["summary"]["identity_status"])
   for r in detail["records"]:
       print(" ", r["record_type"], r["label"], r["basis"], r["decision"])
   lea = next(r for r in detail["records"] if r["label"] == numbers["Léa"]["number"])
   call("POST", f"/admin/v1/privacy/requests/{rid}/records/decision", dict(revision=detail["revision"],
        record_type="order", record_id=lea["record_id"], include=True,
        note="Commande vérifiée par le canal de contact déjà connu"), status=204)
   detail = call("GET", f"/admin/v1/privacy/requests/{rid}")
   hugo = next(r for r in detail["records"] if r["label"] == numbers["Hugo"]["number"])
   call("POST", f"/admin/v1/privacy/requests/{rid}/records/decision", dict(revision=detail["revision"],
        record_type="order", record_id=hugo["record_id"], include=False,
        note="Autre personne du foyer : prénom et nom différents"), status=204)
   detail = call("GET", f"/admin/v1/privacy/requests/{rid}")
   call("POST", f"/admin/v1/privacy/requests/{rid}/verify-reply", dict(revision=detail["revision"],
        evidence="Le code de remise envoyé à la boîte de recette a été confirmé"), status=204)
   print("after review:", detail["summary"]["identity_status"],
         [(r["label"], r["decision"]) for r in detail["records"]])
   PY
   ```

   ✅ The queue shows `f•••@example.invalid`, never the full address. After the assisted verification the identity is `ambiguous`: Léa’s order is `email_and_name pending` and Hugo’s is `email_only pending`. The two documented decisions leave only Léa’s order included. The final action records separate proof of control of the reply mailbox.

7. **Review the request in the Admin (browser).** Reload **Demandes RGPD** and open the request **Accès, Effacement · reçue le …** for `f•••@example.invalid`.

   ✅ The detail shows the full reply address (the view is recorded in **Journal** as « Fiche consultée »), the badges **Identité vérifiée** and **Données identifiées**, both orders with their matching basis in French (« Adresse et nom identiques », « Adresse seule (partagée possible) ») and decisions (**Inclus**, **Exclu**), the verification evidence and the deadline. No raw code or ISO date appears.

8. **Freeze the export before the erasure (terminal).**

   ```bash
   python3 - <<'PY'
   import glob, json, os, subprocess
   base = "http://127.0.0.1:8090/api"
   cookie = "/tmp/gelyan-p13c-owner.cookies"
   def call(method, path, body=None, *, status=200):
       args = ["curl", "-sS", "-X", method, "-w", "\n%{http_code}", "-b", cookie, "-H", "X-Gelyan-Client: manual-test"]
       if body is not None:
           args += ["-H", "Content-Type: application/json", "--data", json.dumps(body)]
       raw, actual = subprocess.check_output(args + [base + path], text=True).rsplit("\n", 1)
       assert int(actual) == status, (path, actual, raw)
       return json.loads(raw) if raw else None
   rid = open("/tmp/gelyan-p13c-request.txt").read().strip()
   numbers = json.load(open("/tmp/gelyan-p13c-orders.json"))
   detail = call("GET", f"/admin/v1/privacy/requests/{rid}")
   refused = call("POST", f"/admin/v1/privacy/requests/{rid}/erasure", {"revision": detail["revision"]}, status=409)
   print("erasure first:", refused["type"])
   export = call("POST", f"/admin/v1/privacy/requests/{rid}/export", {"revision": detail["revision"]}, status=201)
   file = call("GET", f"/admin/v1/privacy/requests/{rid}")["exports"][0]
   print("export:", file["scope"], file["format_version"], file["created_at"], "->", file["expires_at"])
   # The private object has its own random name: the only file in the private exports folder.
   (path,) = glob.glob(os.path.join(os.environ.get("GELYAN_DEV_STATE_DIR", ".gelyan-dev"),
                                  "media/privacy/exports/*.json"))
   text = open(path, encoding="utf-8").read()
   doc = json.loads(text)
   print("document:", doc["format"], doc["format_version"], sorted(doc))
   print("Léa's order inside:", numbers["Léa"]["number"] in text, "| Hugo inside:", numbers["Hugo"]["number"] in text or "Hugo" in text)
   print("secrets inside:", any(word in text for word in ("password", "token_hash", "argon2", "provider_transaction_id")))
   print("public media:", subprocess.check_output(["curl", "-sS", "-o", "/dev/null", "-w", "%{http_code}",
         "http://127.0.0.1:8090/media/" + path.split("/media/", 1)[1]], text=True))
   PY
   ```

   ✅ The erasure is refused first with `urn:gelyan:error:privacy_export_required_first`. The export is `access`, format `2.0`, and expires exactly 24 hours after its creation. The private file is `gelyan.privacy-export` with the keys `access`, `context`, `controller`, `format`, `format_version`, `generated_at`, `notice`, `request`, `scope`. It contains Léa’s order but neither Hugo’s order nor his name, and no secret. The public media route answers `404`. The detail page now lists **Export Accès du … · disponible jusqu’au …** and the **Export disponible** message.

9. **Erase immediately and close the ordinary paths (G1/G2, terminal).**

   ```bash
   python3 - <<'PY'
   import json, subprocess, time
   base = "http://127.0.0.1:8090/api"
   cookie = "/tmp/gelyan-p13c-owner.cookies"
   def call(method, path, body=None, *, status=200):
       args = ["curl", "-sS", "-X", method, "-w", "\n%{http_code}", "-b", cookie, "-H", "X-Gelyan-Client: manual-test"]
       if body is not None:
           args += ["-H", "Content-Type: application/json", "--data", json.dumps(body)]
       raw, actual = subprocess.check_output(args + [base + path], text=True).rsplit("\n", 1)
       assert int(actual) == status, (path, actual, raw)
       return json.loads(raw) if raw else None
   rid = open("/tmp/gelyan-p13c-request.txt").read().strip()
   numbers = json.load(open("/tmp/gelyan-p13c-orders.json"))
   lea, hugo = numbers["Léa"], numbers["Hugo"]
   for _ in range(30):
       detail = call("GET", f"/admin/v1/privacy/requests/{rid}")
       if any(m["kind"] == "export_ready" and m["delivery_status"] == "captured" for m in detail["messages"]):
           break
       time.sleep(1)
   else:
       raise RuntimeError("The export notice did not reach the demo relay")
   result = call("POST", f"/admin/v1/privacy/requests/{rid}/erasure", {"revision": detail["revision"]})["summary"]
   print("erased:", result["erased"], "| restricted orders:", result["restricted_orders"])
   print("retained:", [(o["order_number"], o["retained_until"][:10]) for o in result["retained"]["orders"]])
   print("temporary access:", [x["purpose"] for x in result["retained"]["exceptions"]])
   record = call("POST", "/admin/v1/privacy/archive/lookup",
                 {"order_number": lea["number"], "purpose": "Recette du droit à l'effacement"})["record"]
   print("archive read:", record["order_number"], record["grand_total_display"], record["restriction_reason"])
   assert any(x["purpose"] == "open_delivery" and not x["closed_at"] for x in record["exceptions"])
   print("Léa's order detail:", call("GET", f"/admin/v1/orders/{lea['id']}", status=404)["type"])
   listed = call("GET", f"/admin/v1/orders?q={lea['number']}")
   for x in record["exceptions"]:
       if not x["closed_at"]:
           call("POST", f"/admin/v1/privacy/archive/exceptions/{x['id']}/close", {"reason": "Finalité close pour la recette"}, status=204)
   call("GET", f"/admin/v1/orders/{lea['id']}", status=404)
   print("Léa's order in lists:", listed["total"], "| Hugo's order detail:", call("GET", f"/admin/v1/orders/{hugo['id']}")["order_number"])
   again = call("POST", f"/admin/v1/privacy/requests/{rid}/erasure", {"revision": 0})["summary"]
   print("replay identical:", again == result)
   PY
   ```

   ✅ The erasure reports `{'accounts': 0, 'addresses': 0, 'carts': 0, 'sessions_revoked': 0}` (guest orders only), one restricted order and Léa’s order retained until the end of the tenth fiscal year (`ORD-2026-000001`, `2036-12-31`: the instant is 1 January 2037 at midnight in Paris, still 31 December in UTC). The paid but unshipped order keeps a temporary `open_delivery` access. The audited archive read shows the order with its display amount (`96,80 €`) and reason `erasure`. While the delivery exception is open and again after it closes, the ordinary order detail answers `urn:gelyan:error:not_found`, lists find `0` order, and Hugo’s order stays fully available. Replaying the erasure returns the same summary.

10. **Close with the reasoned answer (browser + terminal).** In the Admin, reload the request. Select **Clôturer et répondre**, keep **Demande satisfaite**, write `Votre export a été fourni et vos données effacées ; la commande reste archivée le temps légal.` and select **Enregistrer**. Then, in the terminal:

    ```bash
    curl -fsS -b /tmp/gelyan-p13c-owner.cookies -H 'X-Gelyan-Client: manual-test' \
      "http://127.0.0.1:8090/api/admin/v1/privacy/requests/$(cat /tmp/gelyan-p13c-request.txt)" |
      python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["summary"]["status"], [(m["kind"], m["delivery_status"]) for m in d["messages"]])'
    ```

    ✅ The page shows **Traitée**, **Effacement exécuté** with the erased counts and **Commandes placées en archive restreinte : 1**, Léa’s order marked « archive restreinte », and **Ce qui reste conservé** with « Commande … · Preuve comptable et contractuelle · jusqu’au … » and the invoice. The terminal prints `fulfilled [('export_ready', 'captured'), ('response', 'captured')]` after the worker hands the answer to the capture transport (rerun after a few seconds if a status is still `waiting`).

11. **Disposal health and the erasure journal (terminal).** Read the indicators, export the journal outside the database and replay it: entries already in effect change nothing.

    ```bash
    curl -fsS -b /tmp/gelyan-p13c-owner.cookies -H 'X-Gelyan-Client: manual-test' \
      http://127.0.0.1:8090/api/admin/v1/privacy/disposal/health | python3 -m json.tool
    DB="postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev"
    export GELYAN_MASTER_KEY=00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff
    cargo run -q -p gelyan-cli -- --database-url "$DB" privacy journal-export --output /tmp/gelyan-p13c-journal.json
    python3 -c 'import json; print(json.load(open("/tmp/gelyan-p13c-journal.json"))["entries"])'
    cargo run -q -p gelyan-cli -- --database-url "$DB" privacy journal-replay \
      --input /tmp/gelyan-p13c-journal.json --media-dir "${GELYAN_DEV_STATE_DIR:-.gelyan-dev}/media"
    unset GELYAN_MASTER_KEY
    ```

    ✅ The counters show `restricted_orders: 1`, `journal_entries: 1`, `open_exceptions: 0` and `overdue_requests: 0`. The signed journal holds one `order_restricted` entry with identifiers only. The replay prints `1 journal entries read, 0 re-applied, 1 already in effect`. (A real restore is simulated by the automated test `g2c_failures_roll_back_and_replay_after_restore`.)

12. **Filing has its own rate limit (destructive, terminal).** Send twelve filings in a row from the same machine.

    ```bash
    for i in $(seq 1 12); do
      curl -sS -o /dev/null -w '%{http_code} ' -H 'Content-Type: application/json' \
        --data '{"rights":["access"],"given_name":"Rafale","family_name":"Test","reply_email":"rafale@example.invalid"}' \
        http://127.0.0.1:8090/api/store/v1/privacy/requests
    done; echo
    ```

    ✅ From a network address with an empty quota window, ten filings return `202` and the last
    two return `429`. Filings, verifications and downloads from the same address share the limit,
    so earlier calls in the last minute can make `429` appear sooner. The storefront form shows
    « Trop de demandes en peu de temps… » when it reaches the limit.

13. **Run the release checks.** Stop the demo with Ctrl+C. From the repository root, run the gate against the disposable database created in step 1. Playwright also creates its own disposable database.

    ```bash
    DATABASE_URL="postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" ./scripts/check-all.sh
    ```

    ✅ The gate is green. With separate `gelyan_privacy` and `gelyan_app` connections it proves G1 (shared address: link reuse, expiry and supersession, ambiguous identity, isolated export without secrets, concurrent idempotent erasure that keeps the other person’s cart and the Admin session, reasoned answer with CNIL mention) and G2 (archive closed to lists, details, children, accounting joins and writes; fiscal aggregates unchanged; audited lookup and temporary exceptions; exact retention boundary, fiscal year, DST, leap year, deferred delivery and younger credit memo; injected mid-scrub failure rolled back then replayed; export deletion failure observable and retried; restore then journal replay; holds and finite evidence periods). The HTTP test covers the generic `202`, headers, closed media route and grant scoping; Playwright covers filing, valid-link confirmation, keyboard download and Admin processing with axe WCAG 2.1 AA at 375 and 1280 px.

14. **Clean up.** Remove the temporary files.

    ```bash
    rm -f /tmp/gelyan-p13c-ack.json /tmp/gelyan-p13c-link.json /tmp/gelyan-p13c-owner.cookies \
      /tmp/gelyan-p13c-orders.json /tmp/gelyan-p13c-request.txt /tmp/gelyan-p13c-journal.json
    ```

    ✅ Nothing else remains: `npm run dev -- --fresh` recreates `gelyan_dev` next time.


## Retest after fix

1. **G1/G2 and the HTTP boundary.** After provisioning PostgreSQL 18, use the disposable
   database from the demo. This command creates per-test databases from the current migrations.

   ```bash
   DATABASE_URL="postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" \
     cargo test -p gelyan-core -p gelyan-api --test p1_3a_transactional_emails --test p1_3c_privacy_http
   ```

   ✅ Both channels are exercised. Candidates from a shared mailbox require an explicit decision,
   third-party delivery data stays out of the copy, and a live, delivered copy gates erasure.
   Ordinary SQL cannot read dossiers or grant rights. G2 checks audited access, closed ordinary
   CSV/PDF/mail paths, the retention clock, holds, rollback, private object deletion and idempotent
   replay. Use steps 6–11 to inspect the same controls by hand.

2. **Keyboard journey at 375 and 1280 px.** The Playwright runner starts its own stack.

   ```bash
   npm run test:e2e -- 16-p1-3c-privacy.spec.ts
   ```

   ✅ At both widths the request stays generic, a link fragment is removed on entry, an invalid
   link announces the error, and Tab and Enter activate a valid confirmation and the download of
   `mes-donnees.json`. Both outcomes receive focus and the axe checks pass. The browser uses
   capabilities for delivered demo mail intents; the Rust acceptance suite inspects the actual
   message content. In Admin, the assisted identity check and the delivery-address check are
   separate actions.

### Retest the Admin access check

Run the privacy Playwright command above on the disposable database. At 375 px the queue checks
the owner's permissions, displays the restricted-access notice and lets the owner grant access.
The queue then shows the masked request. At 1280 px the scenario opens the queue with the existing
grant. Each viewport reports its own result.

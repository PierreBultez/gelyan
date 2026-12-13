# Sprint P1.3e — KulaMail delivery and recovery

K1–K3 run on this machine against a local KulaMail mock. No account is needed and no e-mail leaves the machine. **K4, the check against the real provider, passed on 13 December 2026.** Its record is in the last section.

1. **Prepare the roles.** From the repository root, with native PostgreSQL 18, Meilisearch CE, system Chrome and the npm dependencies installed, run the provisioning script once. It can be repeated safely and adds the privacy role when the cluster predates P1.3c.

   ```bash
   sudo -u postgres psql -f scripts/provision-postgres-dev.sql
   ```

   ✅ The command ends without `ERROR`.

2. **Start the disposable stack with the mock.** This resets `gelyan_dev`. Keep this terminal open and use a second one for the other commands.

   ```bash
   npm run dev -- --fresh --kulamail-mock
   ```

   ✅ The summary lists the Admin at `http://127.0.0.1:8090/admin/` and the mock at `http://127.0.0.1:12112/__state`. The server is in closed pre-production, because demo mode never calls a provider. Port 8080 is not used.

3. **Set the sender (browser).** Open [Configuration → E-mails](http://127.0.0.1:8090/admin/settings/mail) and sign in with `owner@gelyan.local` and `OwnerPassword!2026`. In **Adresse d’expédition** enter `boutique@exemple.test`, then save.

   ✅ The change is saved. **Mode d’envoi** still offers SMTP as the default choice.

4. **Refuse an unsafe key, then connect (browser).** Under **Connexion KulaMail**, choose **Ajouter une connexion**. Keep **Production**, enter `ml_live_mock_full` as the sending key and choose **Vérifier et enregistrer**. Then replace it with `ml_live_mock_send` and submit again.

   ✅ The first key is refused, because it is not limited to sending. The second creates « Espace local (production) », marked **Inactive**. **Activer la connexion** is disabled. The key is never displayed again.

5. **Verify the domain and create the webhook (browser).** Choose **Ajouter une clé à droits étendus** and enter `ml_live_mock_full`. Choose **Consulter l’état du domaine**, then **Relancer la vérification DNS**. In **Adresse publique de la boutique (API)** enter `https://boutique.exemple.org`, then choose **Créer le webhook dans KulaMail**.

   ✅ The domain goes from « Vérification en attente » to « Vérifié ». The webhook button becomes **Réparer le webhook** and a signature secret is stored.

6. **Test, then activate (browser).** In **Votre boîte de contrôle** enter `controle@example.test` and choose **Envoyer un test**. Reload the page after a few seconds. Choose **Activer la connexion** and confirm. Select **KulaMail (API HTTPS)** in **Mode d’envoi** and save.

   ✅ **Dernier test** reads « Envoi accepté par KulaMail ». **Dernier retour signé et vérifié** separately reads « Reçu pour le dernier test. ». The connection becomes **Active** and the transport is saved.

7. **Restart to open the withdrawal function.** Press Ctrl+C in the first terminal, then run the following command there. The database and the webhook are kept.

   ```bash
   npm run dev -- --no-build --kulamail-mock
   ```

   ✅ In the second terminal, the following command prints `native withdrawal: True`.

   ```bash
   curl -fsS http://127.0.0.1:8090/api/store/v1/bootstrap | python3 -c 'import json,sys; print("native withdrawal:", json.load(sys.stdin)["native_withdrawal"])'
   ```

8. **File five synthetic withdrawals (terminal).** The mock chooses the outcome from the start of the address.

   ```bash
   for outcome in delivered bounced suppressed lost unheard; do curl -fsS -X POST http://127.0.0.1:8090/api/store/v1/withdrawals -H 'Content-Type: application/json' -H "Idempotency-Key: $(cat /proc/sys/kernel/random/uuid)" -d "{\"given_name\":\"Léa\",\"family_name\":\"Martin\",\"submitted_order_reference\":\"CONTRAT-${outcome}\",\"receipt_email\":\"${outcome}@example.test\"}" | python3 -c 'import json,sys; print(json.load(sys.stdin)["case_reference"])'; done
   ```

   ✅ Five case references appear.

9. **Read each outcome (browser).** Open [Ventes → E-mails](http://127.0.0.1:8090/admin/mail) and reload after about one minute. Click the receipt sent to `delivered@example.test`.

   ✅ The rows read « Rejeté par la messagerie » for `bounced`, « Envoi bloqué » for `suppressed` and « Accepté par la messagerie destinataire » for the three others. The timeline lists the preparation, the acceptance, the sending and the delivery. Nothing claims that the message was read.

10. **Check that the lost answer created no duplicate (terminal).** For both addresses the mock accepted the message and cut the connection before answering. It then sent the signed callbacks of `unheard` at once, and those of `lost` only after the request was repeated.

    ```bash
    curl -fsS http://127.0.0.1:12112/__state | python3 -c 'import json,sys; d=json.load(sys.stdin); [print(n, "messages:", len(m), "requests:", len(m[0]["posts"]), "identical:", len(set(m[0]["posts"]))==1) for n in ("lost","unheard") for m in [[x for x in d["messages"] if x["to"]==n+"@example.test"]]]'
    ```

    ✅ `lost messages: 1 requests: 2 identical: True`, then `unheard messages: 1 requests: 1 identical: True`.

11. **Decide what needs a person (browser).** In the queue, check **À traiter**. Choose **Décider** on the row of `suppressed@example.test`. Then choose **Décider** on the row of `bounced@example.test`.

    ✅ Only the two unresolved receipts are listed. Both explain why Gelyan does not resend, and neither offers **Relancer…**.

12. **Record another handoff (browser).** Open [Ventes → Rétractations](http://127.0.0.1:8090/admin/withdrawals) and the case of `bounced@example.test`. Open **Texte de l’accusé d’origine**. Choose **Consigner une remise par un autre moyen**, keep **Courrier postal**, enter the current date and time, enter `Recommandé 1A 000 000` as evidence and submit.

    ✅ The original text shows the case reference and filing time, which do not change. The timeline adds « Remis au client par un autre moyen » and the alert disappears.

13. **Refuse a forged callback (terminal).** The command reads the opaque address of the connection, then sends an invalid signature.

    ```bash
    curl -s -o /dev/null -w '%{http_code}\n' -X POST -H 'Content-Type: application/json' -H 'Mailler-Signature: t=1,v1=00' -d '{}' "http://127.0.0.1:8090/api/webhooks/v1/kulamail/$(psql "postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" -Atc 'SELECT endpoint_token FROM kulamail_connections')"
    ```

    ✅ `401`. The queue is unchanged.

14. **Check the operator's view (browser).** Sign out, then sign in with `ops@gelyan.local` and `OperatorPassword!2026`. Open [Configuration → E-mails](http://127.0.0.1:8090/admin/settings/mail), then [the queue](http://127.0.0.1:8090/admin/mail).

    ✅ The settings are read-only and the KulaMail section is absent. The queue is reserved for administrators.

15. **Check demo isolation.** Press Ctrl+C in the first terminal and start the ordinary demo there. This resets `gelyan_dev`.

    ```bash
    npm run dev -- --fresh --no-build
    ```

    ✅ As the owner, [Configuration → E-mails](http://127.0.0.1:8090/admin/settings/mail) states that demo mode keeps messages local. No connection can be added. Stop the demo with Ctrl+C.

16. **Run the 77 KulaMail database scenarios (terminal).** They use temporary databases. They cover queued SMTP messages at upgrade, sealed PDF digests, the frozen receipt, races, lost leases, key rotation, quota, erased recipients and expired links.

    ```bash
    DATABASE_URL="postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" RUST_TEST_THREADS=6 cargo test -p gelyan-core --test p1_3a_transactional_emails kulamail
    ```

    ✅ `77 passed`.

17. **Run the browser scenarios (terminal, automated Chrome).** They use separate databases and ports.

    ```bash
    npm run test:e2e -- 18-p1-3e
    ```

    ✅ Five tests pass, with axe and reflow checks at 375 and 1280 px.

18. **Rehearse the rollout (terminal).** The script starts the real server on a random database, with a loopback SMTP relay and the mock.

    ```bash
    python3 scripts/check-consumer-rollout.py
    ```

    ✅ The last eight lines confirm that an untested connection blocks startup, that a refused diagnostic test does not block a restart, that the signed callback was verified, that a lost answer followed by a restart left one provider message, that a refused receipt raised an alert and its reminder, that demo mode called neither KulaMail nor SMTP, that an isolated copy reached nobody, and that a restored shop sent nothing again before a decision.

19. **Run the full gate (terminal).**

    ```bash
    RUST_TEST_THREADS=6 DATABASE_URL="postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" ./scripts/check-all.sh
    ```

    ✅ The last line is `ALL DEFINITION-OF-DONE CHECKS PASSED.`

20. **Clean up (terminal).** Stop the demo first. This removes the disposable databases.

    ```bash
    for db in gelyan_dev gelyan_e2e gelyan_kulamail_e2e; do psql "postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/postgres" -qc "DROP DATABASE IF EXISTS ${db} WITH (FORCE)"; done
    ```

    ✅ The command prints no error.

## Retest after fix

These scenarios cover the corrections made after the independent reviews. They are self-contained and can be run without the list above. Scenarios 10 to 12 are new since the third review (`P13E-057` to `P13E-074`).

A rehearsal database created before these corrections no longer migrates: `migration 20260101000029 was previously applied but has been modified`. Use `--fresh` as below.

1. **Start the disposable stack (terminal 1).** This resets `gelyan_dev`. Keep the terminal open.

   ```bash
   npm run dev -- --fresh --kulamail-mock
   ```

   ✅ The summary lists the Admin on port 8090 and the mock on port 12112.

2. **Connect KulaMail (browser).** Open [Configuration → E-mails](http://127.0.0.1:8090/admin/settings/mail) and sign in with `owner@gelyan.local` and `OwnerPassword!2026`. Enter `boutique@exemple.test` in **Adresse d’expédition** and save. Choose **Ajouter une connexion**, enter `ml_live_mock_send` and choose **Vérifier et enregistrer**. Choose **Ajouter une clé à droits étendus** and enter `ml_live_mock_full`. Enter `https://boutique.exemple.org` in **Adresse publique de la boutique (API)** and choose **Créer le webhook dans KulaMail**. Enter `controle@example.test` in **Votre boîte de contrôle**, choose **Envoyer un test** and reload after a few seconds.

   ✅ **Dernier retour signé et vérifié** reads « Reçu pour le dernier test. »

3. **Activate, then choose the transport (browser).** Choose **Activer la connexion** and confirm. Select **KulaMail (API HTTPS)** in **Mode d’envoi** and save.

   ✅ The confirmation states that the shops keep their transport and mentions no retirement. After saving, the list of senders reads « utilise KulaMail » without a reload.

4. **Replace the connection (browser).** Choose **Ajouter une connexion**, select **Test**, enter `ml_test_mock_send` and save. In « Espace local (test) », choose **Envoyer un test**, then **Activer la connexion**. Read the confirmation and choose **Annuler**.

   ✅ The confirmation names « Espace local (production) » as the connection retired for good, and the shop that moves at once. Nothing changed. Choose **Retirer la connexion…** on the test space and confirm.

5. **See that a webhook change needs a new test (browser).** Choose **Remplacer le secret** and enter `whsec_wrong_paste_000001`.

   ✅ **Dernier retour signé et vérifié** reads « Nouveau test requis : le webhook ou son secret a changé depuis. » Choose **Créer le webhook dans KulaMail**, send a test and reload: « Reçu pour le dernier test. »

6. **File two receipts (terminal 1, then terminal 2).** Press Ctrl+C in terminal 1 and restart there without resetting.

   ```bash
   npm run dev -- --no-build --kulamail-mock
   ```

   In terminal 2:

   ```bash
   for outcome in bounced silent; do curl -fsS -X POST http://127.0.0.1:8090/api/store/v1/withdrawals -H 'Content-Type: application/json' -H "Idempotency-Key: $(cat /proc/sys/kernel/random/uuid)" -d "{\"given_name\":\"Léa\",\"family_name\":\"Martin\",\"submitted_order_reference\":\"CONTRAT-${outcome}\",\"receipt_email\":\"${outcome}@example.test\"}" | python3 -c 'import json,sys; print(json.load(sys.stdin)["case_reference"])'; done
   ```

   ✅ Two case references appear. In [Ventes → E-mails](http://127.0.0.1:8090/admin/mail) one message is « Rejeté par la messagerie » and waits for a decision. No banner announces slow sending.

7. **Follow an open message (browser, then terminal 2).** In the queue, click the receipt sent to `silent@example.test` and leave its timeline open. In terminal 2, make it wait for more than an hour.

   ```bash
   psql "postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" -qc "BEGIN; ALTER TABLE email_outbox DISABLE TRIGGER USER; UPDATE email_outbox e SET accepted_at=now()-interval '2 hours', last_attempt_at=now()-interval '2 hours' FROM email_outbox_recipients r WHERE r.email_id=e.id AND r.recipient_email='silent@example.test'; ALTER TABLE email_outbox ENABLE TRIGGER USER; COMMIT"
   ```

   ✅ Within about 30 seconds the row and the open timeline change together, without a click. The detail offers **Envoi constaté dans KulaMail…** and, as for any receipt, a link to record another handoff in the case.

8. **Keep a draft while checking a receipt (browser).** Open [Ventes → Rétractations](http://127.0.0.1:8090/admin/withdrawals) and the case of `CONTRAT-silent`. Choose **Noter une tentative**, type a reason, then choose **Vérifier auprès de KulaMail** lower on the page.

   ✅ The check ends and the typed reason is still there. Choose **Annuler**.

9. **Read the actual time of a handoff (browser).** In the case of `CONTRAT-bounced`, choose **Consigner une remise par un autre moyen** and enter `29/03/2026 02:30` as date and time.

   ✅ The form says that this hour does not exist in Paris. With `25/10/2026 02:30`, a list asks which of the two passages is meant. Both dates precede the filing and cannot be recorded. Choose **Annuler**, then stop the stack with Ctrl+C.

10. **File two privacy requests (terminal 1, then terminal 2).** Restart the stack in terminal 1.

    ```bash
    npm run dev -- --no-build --kulamail-mock
    ```

    In terminal 2:

    ```bash
    for outcome in silent bounced; do curl -fsS -o /dev/null -w '%{http_code}\n' -X POST http://127.0.0.1:8090/api/store/v1/privacy/requests -H 'Content-Type: application/json' -d "{\"rights\":[\"access\"],\"given_name\":\"Léa\",\"family_name\":\"Martin\",\"reply_email\":\"${outcome}@example.test\"}"; done
    ```

    ✅ `202` twice.

11. **Extend a deadline while the notice travels (browser).** Open [Archive et habilitations](http://127.0.0.1:8090/admin/privacy/archive). Enter `owner@gelyan.local` in **Adresse e-mail du compte Admin**, `Délégué` in **Motif**, choose the global scope and **Accorder**. Open [Demandes RGPD](http://127.0.0.1:8090/admin/privacy) and the request of `s•••@example.test`. Choose **Vérifier l’identité par un autre moyen**, describe the check and save. Do the same with **Vérifier l’adresse de remise**. Note the date under **Réponse avant le**. Choose **Prolonger le délai**, enter a reason, save, and reload after a few seconds.

    ✅ « L’avis de prolongation est en cours de remise » appears. The date has not moved, because KulaMail accepted the notice without delivering it. **Consigner la remise de l’avis** is offered. **Références chez KulaMail** lists two messages with their identifiers.

12. **Read a refused notice (browser).** Do the same with the request of `b•••@example.test`.

    ✅ « L’avis de prolongation n’a pas été remis avec certitude » appears and the date has not moved. Choose **Consigner la remise de l’avis**, enter the current time and save: the alert disappears and the date moves by two months. Stop the stack with Ctrl+C.

13. **Run the KulaMail regressions (terminal).** They cover what needs a race, a lost answer, an old message or another role: erasure and deadlines, closures on a stale screen, revoked keys and late answers, test spaces, webhook leases, lookup budgets, purges, and what a restore holds.

    ```bash
    DATABASE_URL="postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@${GELYAN_DEV_PG:-127.0.0.1:5432}/gelyan_dev" RUST_TEST_THREADS=6 cargo test -p gelyan-core --test p1_3a_transactional_emails kulamail
    ```

    ✅ `77 passed`.

14. **Rehearse a copy and a restore (terminal).** The script uses its own random databases.

    ```bash
    python3 scripts/check-consumer-rollout.py
    ```

    ✅ The last two lines read `Isolated copy called neither the provider nor a relay` and `Restored shop followed its sent messages and sent nothing again before a decision`.

## K4 — real provider

**Passed on 13 December 2026** on commit `3f2d2e9`, with PostgreSQL 18, a KulaMail test space, a KulaMail production space and a verified sending domain. Only synthetic data was used. Gelyan ran locally in closed pre-production. A temporary HTTPS tunnel exposed the callback route alone.

| Check | Space | Result |
| --- | --- | --- |
| Key and space checks, webhook creation, test message, signed callback | Both | Passed |
| Simulated delivery | Test | Delivered |
| Simulated permanent, temporary and policy rejections | Test | Rejected, each with its own reason |
| Simulated complaint | Test | Delivered, then reported as unwanted |
| Simulated delay | Test | Delivered. The delay itself appears after **Vérifier auprès de KulaMail**, because no webhook announces it |
| Second receipt to the rejected address | Test | Blocked by the provider, no resend |
| Order confirmation and invoice with its PDF | Test | Accepted and delivered |
| Withdrawal receipt, order confirmation and invoice to two control mailboxes of different providers | Production | Six messages accepted once, delivered and received |
| Attachments downloaded from the mailboxes | Production | Two invoices, terms and guarantee notice identical to the stored files (SHA-256). Both invoices pass PDF/A-3b validation |
| Open and click tracking | Production | Off for every message |

Observations:

- One provider filed one of the two invoices as spam. The other five messages reached the inbox. The sending domain had been verified that same day, the sender name did not match that domain, and the shop link pointed to `localhost`. The cause is not established. Before opening, send an invoice from the real shop to mailboxes of the main providers and check where it lands.
- A delivered status means that the recipient's server accepted the message. It does not tell the inbox from the spam folder.
- A retired connection keeps its webhook at the provider. When the same space is connected again, both endpoints receive each event. The status is not affected. Delete the former endpoint in KulaMail once its messages are settled.

A merchant repeats the connection, the test message and one real invoice with their own space before opening. A test space can still send real copies to the account's members.

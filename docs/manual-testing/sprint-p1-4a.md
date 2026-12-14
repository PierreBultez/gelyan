# Sprint P1.4a — Customer accounts and guest order tracking

Everything runs on this machine in demo mode: account e-mails are captured, nothing leaves the machine. The demo server also drops each e-mail as a text file in `.gelyan-dev/mail/`, and a small command prints the link of the latest e-mail of a given kind sent to an address. Use the storefront on `http://127.0.0.1:4200` and the Admin on `http://127.0.0.1:8090/admin/` (port 8080 is not used).

1. **Prepare the roles.** From the repository root, with native PostgreSQL 18, Meilisearch CE and the npm dependencies installed, run the provisioning script once. It can be repeated safely.

   ```bash
   sudo -u postgres psql -f scripts/provision-postgres-dev.sql
   ```

   ✅ The command ends without `ERROR`.

2. **Start the disposable stack.** This resets `gelyan_dev` and applies migrations through 30. Keep this terminal open and use a second one for the other commands.

   ```bash
   npm run dev -- --fresh
   ```

   ✅ The summary lists the storefront at `http://127.0.0.1:4200/` and the Admin at `http://127.0.0.1:8090/admin/`.

3. **Install the link helper (terminal).** It prints the link of the latest e-mail of a given kind sent to an address, read from the files the demo server drops in `.gelyan-dev/mail/`.

   ```bash
   cat > /tmp/gelyan-p14a-link.py <<'PY'
   import pathlib, re, sys
   kind, who = sys.argv[1], sys.argv[2].lower()
   path = {"verification": "/compte/verification", "reinitialisation": "/compte/reinitialiser",
           "nouvelle-adresse": "/compte/confirmer-email", "suivi": "/suivi-commande"}[kind]
   found = None
   for f in sorted(pathlib.Path(".gelyan-dev/mail").glob("*.txt"), key=lambda f: f.stat().st_mtime):
       text = f.read_text()
       to = re.search(r"^To: (.*)$", text, re.M)
       link = re.search(re.escape(path) + r"#t=[A-Za-z0-9_-]+", text)
       if to and to.group(1).strip().lower() == who and link:
           found = link.group(0)
   print(f"http://127.0.0.1:4200{found}" if found else "no link sent")
   PY
   echo ready
   ```

   ✅ `ready` is printed.

4. **Password policy and a generic answer (terminal).** The first call uses a common password, the next two register the same new address twice.

   ```bash
   for pw in Azerty123 Kopang12 Kopang12; do curl -sS -o /dev/null -w "%{http_code} " -X POST http://127.0.0.1:8090/api/store/v1/customer/registrations -H 'Content-Type: application/json' -H 'Origin: http://127.0.0.1:4200' -d "{\"email\":\"recette-p14a@example.test\",\"password\":\"$pw\",\"first_name\":\"Inès\",\"last_name\":\"Moreau\"}"; done; echo
   curl -sS -o /dev/null -w "%{http_code}\n" -X POST http://127.0.0.1:8090/api/store/v1/customer/registrations -H 'Content-Type: application/json' -H 'Origin: https://pirate.example' -d '{"email":"x@example.test","password":"Kopang12","first_name":"A","last_name":"B"}'
   ```

   ✅ The first line prints `422 202 202`: `Azerty123` is refused as too common, then the same `202` comes back whether the account is new or already exists. The second line prints `403` (`origin_not_allowed`).

5. **Register in the browser.** Open [http://127.0.0.1:4200/compte/inscription](http://127.0.0.1:4200/compte/inscription). Fill **Prénom** `Léa`, **Nom** `Martin`, **Adresse e-mail** `lea-p14a@example.test` and **Mot de passe** `abc12345`, then **Créer mon compte**. Replace the password with `motdepassesur` and submit again.

   ✅ `abc12345` is refused under the password field: « Choisissez au moins 8 caractères mêlant trois types… » and « Ce mot de passe est trop courant. » (it is also in the common list). With `motdepassesur` the page says « Merci. Si cette adresse n’a pas encore de compte, vous allez recevoir un lien… ».

6. **Sign-in before confirming.** Open [http://127.0.0.1:4200/compte/connexion](http://127.0.0.1:4200/compte/connexion), enter `lea-p14a@example.test` / `motdepassesur` and **Se connecter**.

   ✅ The page says the address is not confirmed yet and offers to resend the link. With a wrong password it only says « Adresse e-mail ou mot de passe incorrect » instead.

7. **Prepare a guest cart.** Open [http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir](http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir) and choose **Ajouter au panier**.

   ✅ The cart shows one « Hoodie Essentiel Kopang — Noir ».

8. **Confirm the address (terminal, then browser).** Print the verification link and open it in the same browser tab.

   ```bash
   python3 /tmp/gelyan-p14a-link.py verification lea-p14a@example.test
   ```

   ✅ The page « Confirmer mon adresse e-mail » asks for the account password and the `#t=…` fragment disappears from the address bar at once. A wrong password (`pas-le-bon-1`) shows « Mot de passe incorrect. Le lien reste valable : réessayez. ». With `motdepassesur`, **Confirmer mon adresse** lands on **Mon compte** (« Bonjour Léa »). In the developer tools (Application → Cookies) `__Host-gelyan_customer` is `HttpOnly`, `Secure`, `SameSite=Lax`, with a *Session* expiry. Opening the same link again, entering any password and choosing **Confirmer mon adresse** shows « Ce lien n’est plus valable… ».

9. **Merged cart and address book.** Open [http://127.0.0.1:4200/cart](http://127.0.0.1:4200/cart), then [http://127.0.0.1:4200/compte/adresses](http://127.0.0.1:4200/compte/adresses). Choose **Ajouter une adresse**, submit it empty, then enter `Léa` / `Martin` / `8 quai des Chartrons` / `33000` / `Bordeaux`, tick **Adresse de livraison par défaut** and **Enregistrer l’adresse**.

   ✅ The hoodie is still in the cart, now owned by the account. The empty submission announces « Vérifiez les champs signalés. » and each missing field. The saved address appears with « Adresse de livraison par défaut ».

10. **Signed-in checkout.** Open [http://127.0.0.1:4200/checkout](http://127.0.0.1:4200/checkout). Choose **Colis suivi France**, **Virement bancaire**, tick the CGV and select **Commande avec obligation de paiement**.

    ✅ Instead of an e-mail field the page says « Connecté en tant que lea-p14a@example.test ». **Utiliser une adresse enregistrée** preselects the Bordeaux address. The confirmation page shows the order and **no** « Créer un compte » offer.

11. **Customer area.** Open [http://127.0.0.1:4200/compte/commandes](http://127.0.0.1:4200/compte/commandes) and click the order number.

    ✅ The list and the detail show the order with « En attente de paiement », `fr-FR` dates and the amounts as displayed at checkout. No invoice yet: it appears under **Factures et avoirs** once the order is paid and invoiced in the Admin.

12. **Change the e-mail and see the reset embargo.** In [http://127.0.0.1:4200/compte/informations](http://127.0.0.1:4200/compte/informations), under **Adresse e-mail**, enter `lea-nouvelle@example.test` and the password `motdepassesur`, then **Changer mon adresse e-mail**. Then confirm it:

    ```bash
    python3 /tmp/gelyan-p14a-link.py nouvelle-adresse lea-nouvelle@example.test
    ```

    Open the printed link, enter the password `motdepassesur`, choose **Confirmer ma nouvelle adresse**, then in the terminal:

    ```bash
    curl -sS -o /dev/null -w "%{http_code}\n" -X POST http://127.0.0.1:8090/api/store/v1/customer/password-resets -H 'Content-Type: application/json' -H 'Origin: http://127.0.0.1:4200' -d '{"email":"lea-nouvelle@example.test"}'
    python3 /tmp/gelyan-p14a-link.py reinitialisation lea-nouvelle@example.test
    ```

    ✅ « Mes informations » shows the new address after confirmation. The reset request still answers `202`, but the helper prints `no link sent`: no reset link is issued for 72 hours after an e-mail change.

13. **Logout keeps the cart with the account.** Add any product to the cart, open [http://127.0.0.1:4200/compte](http://127.0.0.1:4200/compte) and choose **Se déconnecter**. Open [http://127.0.0.1:4200/cart](http://127.0.0.1:4200/cart), then [http://127.0.0.1:4200/compte/commandes](http://127.0.0.1:4200/compte/commandes).

    ✅ The cart is empty in this browser. The account page sends you to **Se connecter** with a `retour` parameter. Signing in again with `lea-nouvelle@example.test` / `motdepassesur` brings the cart back.

14. **Delays after wrong passwords (terminal).**

    ```bash
    for i in 1 2 3 4 5 6; do curl -sS -o /dev/null -w "%{http_code} " -X POST http://127.0.0.1:8090/api/store/v1/customer/sessions -H 'Content-Type: application/json' -H 'Origin: http://127.0.0.1:4200' -d '{"email":"personne-p14a@example.test","password":"mauvais-mot"}'; done; echo
    curl -sS -D - -o /dev/null -X POST http://127.0.0.1:8090/api/store/v1/customer/sessions -H 'Content-Type: application/json' -H 'Origin: http://127.0.0.1:4200' -d '{"email":"personne-p14a@example.test","password":"mauvais-mot"}' | grep -i -E '^HTTP|retry-after'
    ```

    ✅ The first line prints `401 401 401 401 401 429` for an address that has no account at all. The second call answers `429` with a `retry-after` of about 120 seconds (the first delay is 2 minutes).

15. **Guest order and tracking page.** In a private window, add the hoodie to the cart, check out as a guest with `invite-p14a@example.test` (any French address), **Colis suivi France**, **Virement bancaire**. Note the order number shown on the confirmation page (`ORD-…`), then print the tracking link of the confirmation e-mail:

    ```bash
    python3 /tmp/gelyan-p14a-link.py suivi invite-p14a@example.test
    ```

    Open the printed link in the private window. Then open [http://127.0.0.1:4200/suivi-commande#t=faux](http://127.0.0.1:4200/suivi-commande#t=faux), fill the order number and `quelqu-un@example.test` and choose **Recevoir un lien de suivi**.

    ✅ The confirmation page offers « Créer un compte ». The tracking link shows the order without any login and its fragment leaves the address bar. The wrong link shows « Ce lien de suivi n’est pas valable ou a expiré » and the form answers « Si ces informations correspondent à une commande… » whatever the e-mail.

16. **Admin « Clients ».** Sign in at [http://127.0.0.1:8090/admin/](http://127.0.0.1:8090/admin/) with `owner@gelyan.local` / `OwnerPassword!2026`. Open **Clients & contenu → Clients**, search `lea`, open Léa Martin, then choose **Déconnecter partout** and confirm. Sign out and sign in again as `ops@gelyan.local` / `OperatorPassword!2026` (operator) and reopen **Clients**.

    ✅ The owner sees the full address, the order and the saved address. Léa's account is active and confirmed, so three actions show: **Envoyer un lien de réinitialisation**, **Déconnecter partout** and **Désactiver le compte** (once deactivated, **Réactiver le compte** replaces them). **Renvoyer la confirmation d’adresse** shows only on an unconfirmed account, instead of the reset. Each action asks for a confirmation that explains its effect. After **Déconnecter partout**, « Toutes les sessions sont fermées. » and **Sessions ouvertes** reads `0`. The operator sees masked addresses (`l•••@example.test`) and no action button.

17. **Automated checks.** `check-all.sh` needs a database URL as `gelyan_migrator`; use a disposable `gelyan_check` database, never `gelyan_dev`. Stop the stack of step 2 first (Ctrl+C): the E2E run starts its own on other ports.

    ```bash
    export DATABASE_URL="postgres://gelyan_migrator:${GELYAN_DEV_MIGRATOR_PASSWORD:-gelyan_migrator_dev}@127.0.0.1:5432/gelyan_check"
    psql "${DATABASE_URL%/gelyan_check}/postgres" -qc 'DROP DATABASE IF EXISTS gelyan_check' -c 'CREATE DATABASE gelyan_check'
    ./scripts/check-all.sh
    npm run test:apps
    npm run test:e2e -- e2e/tests/19-p1-4a-accounts.spec.ts
    ```

    ✅ All three finish green. The Rust suites include `p1_4a_customer_accounts` (SQL invariants under `gelyan_app` with a fixed clock) and `p1_4a_accounts_http` (HTTP contract, cookie attributes, and captured logs free of tokens, passwords and addresses).

## Retest after fix (review round 1)

The independent review found seven issues; all are fixed (see spec §11). Run steps 1–3 above first. With the stack from step 2 still running, these scenarios cover only what changed.

1. **The verification link alone signs nobody in (browser).** Register `prise-p14a@example.test` with `motdepassesur` at [http://127.0.0.1:4200/compte/inscription](http://127.0.0.1:4200/compte/inscription), then print and open its link:

   ```bash
   python3 /tmp/gelyan-p14a-link.py verification prise-p14a@example.test
   ```

   Enter `pas-le-bon-1` and choose **Confirmer mon adresse**.

   ✅ « Mot de passe incorrect. Le lien reste valable : réessayez. ». The page also offers **Choisir un nouveau mot de passe**.

2. **« Mot de passe oublié » on an unverified account sends a real reset (terminal, then browser).**

   ```bash
   curl -sS -o /dev/null -w "%{http_code}\n" -X POST http://127.0.0.1:8090/api/store/v1/customer/password-resets -H 'Content-Type: application/json' -H 'Origin: http://127.0.0.1:4200' -d '{"email":"prise-p14a@example.test"}'
   python3 /tmp/gelyan-p14a-link.py reinitialisation prise-p14a@example.test
   ```

   Open the printed link, enter `Granit-Rose-Choisi-2026` and choose **Enregistrer**.

   ✅ The first command prints `202` and the second a `…/compte/reinitialiser#t=…` link. After **Enregistrer** you land on **Mon compte**, signed in. Opening the verification link of scenario 1 again, entering any password and choosing **Confirmer mon adresse** shows « Ce lien n’est plus valable… », and signing in with `motdepassesur` fails.

3. **Parallel wrong passwords are each counted (terminal).**

   ```bash
   for i in $(seq 1 12); do curl -sS -o /dev/null -w "%{http_code}\n" -X POST http://127.0.0.1:8090/api/store/v1/customer/sessions -H 'Content-Type: application/json' -H 'Origin: http://127.0.0.1:4200' -d '{"email":"rafale-p14a@example.test","password":"mauvais-mot"}' & done; wait
   ```

   ✅ Exactly five lines print `401`; the other seven print `429`, in any order.

4. **A cart started while signed in comes back after logout (browser).** Sign in as `prise-p14a@example.test` / `Granit-Rose-Choisi-2026` at [http://127.0.0.1:4200/compte/connexion](http://127.0.0.1:4200/compte/connexion). Add the hoodie from [http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir](http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir), choose **Se déconnecter** in [http://127.0.0.1:4200/compte](http://127.0.0.1:4200/compte), open [http://127.0.0.1:4200/cart](http://127.0.0.1:4200/cart), then sign in again.

   ✅ After logout the cart is empty. After signing in again, [http://127.0.0.1:4200/cart](http://127.0.0.1:4200/cart) shows the hoodie.

5. **Masked roles cannot search a full address (Admin).** Sign in at [http://127.0.0.1:8090/admin/](http://127.0.0.1:8090/admin/) as `ops@gelyan.local` / `OperatorPassword!2026`, open **Clients** and search `prise-p14a@example.test`. Sign out, sign in as `owner@gelyan.local` / `OwnerPassword!2026` and search the same text.

   ✅ The operator gets no result. The owner gets the account.

6. **Automated checks.** Run the commands of step 17.

   ✅ All finish green. `p1_4a_customer_accounts` now also runs `a2_pre_registered_address_cannot_be_taken_over`, `a3_parallel_guesses_are_each_counted`, `a5_expired_account_cart_does_not_block_the_merge` and `a5_cart_started_while_signed_in_is_kept_at_logout`.

## Retest after fix (review round 2)

The counter-review found that an e-mail change link still signed in without the password, that the Admin « Renvoyer la confirmation » action sent a reset, and that a reset dropped the order of the confirmation-page offer. With the stack from step 2 running:

1. **An e-mail change link needs the password (browser).** Sign in as `prise-p14a@example.test` / `Granit-Rose-Choisi-2026` (round 1, scenario 2). In [http://127.0.0.1:4200/compte/informations](http://127.0.0.1:4200/compte/informations), under **Adresse e-mail**, enter `prise2-p14a@example.test` and `Granit-Rose-Choisi-2026`, then **Changer mon adresse e-mail**. Print and open the link:

   ```bash
   python3 /tmp/gelyan-p14a-link.py nouvelle-adresse prise2-p14a@example.test
   ```

   Enter `pas-le-bon-1` and choose **Confirmer ma nouvelle adresse**, then enter `Granit-Rose-Choisi-2026` and choose it again.

   ✅ The page asks for the password. The wrong one shows « Mot de passe incorrect. Le lien reste valable : réessayez. ». The right one lands on **Mes informations** with `prise2-p14a@example.test` as the current address.

2. **Admin « Renvoyer la confirmation d’adresse » sends a verification link (browser, then terminal).** Register `attente-p14a@example.test` / `motdepassesur` at [http://127.0.0.1:4200/compte/inscription](http://127.0.0.1:4200/compte/inscription). In [http://127.0.0.1:8090/admin/](http://127.0.0.1:8090/admin/) as `owner@gelyan.local` / `OwnerPassword!2026`, open **Clients**, open that account, choose **Renvoyer la confirmation d’adresse** and confirm with **Renvoyer**. Then:

   ```bash
   python3 /tmp/gelyan-p14a-link.py verification attente-p14a@example.test
   python3 /tmp/gelyan-p14a-link.py reinitialisation attente-p14a@example.test
   ```

   ✅ The first command prints a `…/compte/verification#t=…` link; the second prints `no link sent`.

3. **Automated checks.** Run the commands of step 17.

   ✅ All green. `p1_4a_customer_accounts` also runs `f_admin_resend_sends_a_verification_link_not_a_reset` and `a1_reset_of_an_unverified_offer_account_keeps_the_order`, and `a4_email_change_confirms_and_embargoes_reset` checks the wrong-password case. The Playwright journey `19-p1-4a-accounts.spec.ts` also confirms an e-mail change in the browser (wrong, then right password, axe-clean page) at 375 and 1280 px.

## Retest after fix (review round 3)

The third review listed 60 findings (P14A-001…060); all are fixed. These scenarios cover what a person can see. Run them in order, from the repository root, after stopping any running stack.

1. **Start a fresh stack that also writes its logs to a file.** Keep this terminal open and use a second one for the other commands.

   ```bash
   GELYAN_DEV_LOG_FILE=.gelyan-dev/services.log npm run dev -- --fresh
   ```

   ✅ The summary lists the storefront at `http://127.0.0.1:4200/` and the Admin at `http://127.0.0.1:8090/admin/`.

2. **Install the link helper (second terminal).** Run the command of step 3 above (it now reads the e-mails the demo server drops in `.gelyan-dev/mail/`).

   ✅ `ready` is printed.

3. **The e-mail really carries the link (terminal).**

   ```bash
   curl -sS -o /dev/null -w "%{http_code}\n" -X POST http://127.0.0.1:8090/api/store/v1/customer/registrations -H 'Content-Type: application/json' -H 'Origin: http://127.0.0.1:4200' -d '{"email":"attente3-p14a@example.test","password":"Kopang12","first_name":"Paul","last_name":"Attente"}'
   sleep 6; python3 /tmp/gelyan-p14a-link.py verification attente3-p14a@example.test
   ```

   ✅ `202`, then a `http://127.0.0.1:4200/compte/verification#t=…` link read from the file of that e-mail.

4. **The first delay is longer than one minute (terminal).**

   ```bash
   for i in 1 2 3 4 5 6; do curl -sS -o /dev/null -w "%{http_code} " -X POST http://127.0.0.1:8090/api/store/v1/customer/sessions -H 'Content-Type: application/json' -H 'Origin: http://127.0.0.1:4200' -d '{"email":"personne3-p14a@example.test","password":"mauvais-mot"}'; done; echo
   curl -sS -D - -o /dev/null -X POST http://127.0.0.1:8090/api/store/v1/customer/sessions -H 'Content-Type: application/json' -H 'Origin: http://127.0.0.1:4200' -d '{"email":"personne3-p14a@example.test","password":"mauvais-mot"}' | grep -i retry-after
   ```

   ✅ `401 401 401 401 401 429`, then `retry-after` between 61 and 120.

5. **Live password checklist (browser).** Open [http://127.0.0.1:4200/compte/inscription](http://127.0.0.1:4200/compte/inscription), type `Moreau` in **Nom**, `ines3-p14a@example.test` in **Adresse e-mail**, then `ines3abc` in **Mot de passe**. Replace it with `Ines3-p14a!`, then with `Granit-Rose-2026`.

   ✅ Under the field, three rules show their state: « compter au moins 8 caractères avec trois types… », « compter 128 caractères au plus » and « ne pas contenir votre adresse e-mail ». With `ines3abc` only the strength rule is not met. With `Ines3-p14a!` only the e-mail rule is not met (the password holds the part before `@`, case ignored). With `Granit-Rose-2026` all three are met, and the note says that very common passwords are refused when sent.

6. **Account offer without anything in the address bar (browser).** In a private window, add [the hoodie](http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir) to the cart and check out as a guest with `offre3-p14a@example.test` (any French address), **Colis suivi France**, **Virement bancaire**. On the confirmation page choose **Créer un compte**.

   ✅ The address bar reads exactly `http://127.0.0.1:4200/compte/inscription`, with no order or e-mail parameter, and **Adresse e-mail** is already filled with `offre3-p14a@example.test`.

7. **The offered order joins the account (browser, terminal, browser).** Finish the registration with `Granit-Rose-2026`, then print the link:

   ```bash
   sleep 6; python3 /tmp/gelyan-p14a-link.py verification offre3-p14a@example.test
   ```

   Open it in the same private window, enter `Granit-Rose-2026` and choose **Confirmer mon adresse**, then open [Mes commandes](http://127.0.0.1:4200/compte/commandes).

   ✅ The guest order appears in the account.

8. **Admin actions follow the account state (Admin).** Sign in at [http://127.0.0.1:8090/admin/](http://127.0.0.1:8090/admin/) as `owner@gelyan.local` / `OwnerPassword!2026`, open **Clients & contenu → Clients**, then the account `attente3-p14a@example.test`, then `offre3-p14a@example.test`.

   ✅ The unconfirmed account offers **Renvoyer la confirmation d’adresse** and no reset. The confirmed one offers **Envoyer un lien de réinitialisation** and no resend.

9. **A reset during the e-mail-change embargo says that nothing was sent (browser, terminal, Admin).** Signed in as `offre3-p14a@example.test` in the private window, in [Mes informations](http://127.0.0.1:4200/compte/informations) change the address to `offre3b-p14a@example.test` with `Granit-Rose-2026`, then:

   ```bash
   sleep 6; python3 /tmp/gelyan-p14a-link.py nouvelle-adresse offre3b-p14a@example.test
   ```

   Open the link, confirm with `Granit-Rose-2026`. In the Admin, reload that customer, choose **Envoyer un lien de réinitialisation** and confirm.

   ✅ The Admin says « Aucun lien envoyé : l’adresse e-mail vient de changer, la réinitialisation est suspendue jusqu’au … », with a French date three days later, and not « Lien de réinitialisation envoyé. ».

10. **The tracking link stays out of the logs (terminal, browser, terminal).**

    ```bash
    sleep 6; python3 /tmp/gelyan-p14a-link.py suivi offre3-p14a@example.test
    ```

    Open the printed link in a new private window, then:

    ```bash
    LINK=$(python3 /tmp/gelyan-p14a-link.py suivi offre3-p14a@example.test)
    grep -c "order opened with a tracking link" .gelyan-dev/services.log
    grep -cF "${LINK#*#t=}" .gelyan-dev/services.log
    grep -c "#t=" .gelyan-dev/services.log
    ```

    ✅ The page shows the order. The first `grep` prints at least `1` (the audit line, with the order id only); the two others print `0`.

11. **Automated checks.** Stop the stack (Ctrl+C in the first terminal), then run the commands of step 17.

    ✅ All finish green. The new tests include, among others: `e_renewal_keeps_the_settlement_deadline`, `a3_daily_cap_is_persisted_and_ends_with_the_window`, `a1_concurrent_resends_leave_one_open_link`, `migration_repairs_double_defaults_on_original_dates`, `mail_notices_follow_the_account_state`, `f_admin_reset_states_and_embargo`, `f_admin_detail_pages_the_orders` (51st order on page 2), `p14a_account_copy_and_erasure_end_to_end` (P1.3c copy 2.2 and erasure), `customer_and_tracking_downloads_serve_the_sealed_bytes` (SHA-256 of the served PDF), the extended response-parity check in `p1_4a_accounts_http`, the shared password vectors in Rust and Vitest, and a Playwright journey that reads every link from the dropped e-mails, downloads the invoice from the keyboard alone, passes axe on the reset pages, and checks the API and SSR logs.

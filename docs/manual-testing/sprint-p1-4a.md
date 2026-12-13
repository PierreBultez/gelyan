# Sprint P1.4a — Customer accounts and guest order tracking

Everything runs on this machine in demo mode: account e-mails are captured, nothing leaves the machine. Links normally read from an e-mail are rebuilt by a small command from the token row and the demo key, as the automated tests do. Use the storefront on `http://127.0.0.1:4200` and the Admin on `http://127.0.0.1:8090/admin/` (port 8080 is not used).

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

3. **Install the link helper (terminal).** It prints the link the latest e-mail of a given kind would contain, for an address or an order number.

   ```bash
   cat > /tmp/gelyan-p14a-link.py <<'PY'
   import base64, hashlib, hmac, subprocess, sys, uuid
   kind, who = sys.argv[1], sys.argv[2].replace("'", "''")
   import os
   db = f"postgres://gelyan_migrator:{os.environ.get('GELYAN_DEV_MIGRATOR_PASSWORD', 'gelyan_migrator_dev')}@{os.environ.get('GELYAN_DEV_PG', '127.0.0.1:5432')}/gelyan_dev"
   if kind == "suivi":
       sql = f"SELECT t.id FROM order_tracking_tokens t JOIN orders o ON o.id=t.order_id WHERE o.order_number='{who}' AND t.revoked_at IS NULL ORDER BY t.created_at DESC LIMIT 1"
       tag, page = 0x44, "suivi-commande"
   else:
       purpose, tag, page = {"verification": ("email_verification", 0x41, "compte/verification"),
                             "reinitialisation": ("password_reset", 0x42, "compte/reinitialiser"),
                             "nouvelle-adresse": ("email_change", 0x43, "compte/confirmer-email")}[kind]
       sql = f"SELECT t.id FROM customer_tokens t JOIN customers c ON c.id=t.customer_id WHERE (lower(c.email)=lower('{who}') OR lower(t.target_email)=lower('{who}')) AND t.purpose='{purpose}' AND t.consumed_at IS NULL"
   row = subprocess.check_output(["psql", db, "-Atqc", sql], text=True).strip()
   if not row:
       sys.exit("no open link")
   key = hmac.new(bytes.fromhex("00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff"), b"gelyan/account-token/v1", hashlib.sha256).digest()
   data = bytes([tag]) + uuid.UUID(row).bytes
   token = base64.urlsafe_b64encode(data + hmac.new(key, data, hashlib.sha256).digest()).rstrip(b"=").decode()
   print(f"http://127.0.0.1:4200/{page}#t={token}")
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

    ✅ « Mes informations » shows the new address after confirmation. The reset request still answers `202`, but the helper prints `no open link`: no reset link is issued for 72 hours after an e-mail change.

13. **Logout keeps the cart with the account.** Add any product to the cart, open [http://127.0.0.1:4200/compte](http://127.0.0.1:4200/compte) and choose **Se déconnecter**. Open [http://127.0.0.1:4200/cart](http://127.0.0.1:4200/cart), then [http://127.0.0.1:4200/compte/commandes](http://127.0.0.1:4200/compte/commandes).

    ✅ The cart is empty in this browser. The account page sends you to **Se connecter** with a `retour` parameter. Signing in again with `lea-nouvelle@example.test` / `motdepassesur` brings the cart back.

14. **Delays after wrong passwords (terminal).**

    ```bash
    for i in 1 2 3 4 5 6; do curl -sS -o /dev/null -w "%{http_code} " -X POST http://127.0.0.1:8090/api/store/v1/customer/sessions -H 'Content-Type: application/json' -H 'Origin: http://127.0.0.1:4200' -d '{"email":"personne-p14a@example.test","password":"mauvais-mot"}'; done; echo
    curl -sS -D - -o /dev/null -X POST http://127.0.0.1:8090/api/store/v1/customer/sessions -H 'Content-Type: application/json' -H 'Origin: http://127.0.0.1:4200' -d '{"email":"personne-p14a@example.test","password":"mauvais-mot"}' | grep -i -E '^HTTP|retry-after'
    ```

    ✅ The first line prints `401 401 401 401 401 429` for an address that has no account at all. The second call answers `429` with a `retry-after` of about 60 seconds.

15. **Guest order and tracking page.** In a private window, add the hoodie to the cart, check out as a guest with `invite-p14a@example.test` (any French address), **Colis suivi France**, **Virement bancaire**. Note the order number shown on the confirmation page (`ORD-…`), then run, with that number:

    ```bash
    python3 /tmp/gelyan-p14a-link.py suivi ORD-2026-000002
    ```

    Open the printed link in the private window. Then open [http://127.0.0.1:4200/suivi-commande#t=faux](http://127.0.0.1:4200/suivi-commande#t=faux), fill the order number and `quelqu-un@example.test` and choose **Recevoir un lien de suivi**.

    ✅ The confirmation page offers « Créer un compte ». The tracking link shows the order without any login and its fragment leaves the address bar. The wrong link shows « Ce lien de suivi n’est pas valable ou a expiré » and the form answers « Si ces informations correspondent à une commande… » whatever the e-mail.

16. **Admin « Clients ».** Sign in at [http://127.0.0.1:8090/admin/](http://127.0.0.1:8090/admin/) with `owner@gelyan.local` / `OwnerPassword!2026`. Open **Clients & contenu → Clients**, search `lea`, open Léa Martin, then choose **Déconnecter partout** and confirm. Sign out and sign in again as `ops@gelyan.local` / `OperatorPassword!2026` (operator) and reopen **Clients**.

    ✅ The owner sees the full address, the order, the saved address and five possible actions, each behind a confirmation that explains its effect. After **Déconnecter partout**, « Toutes les sessions sont fermées. » and **Sessions ouvertes** reads `0`. The operator sees masked addresses (`l•••@example.test`) and no action button.

17. **Automated checks.**

    ```bash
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

6. **Automated checks.**

   ```bash
   ./scripts/check-all.sh
   npm run test:apps
   npm run test:e2e -- e2e/tests/19-p1-4a-accounts.spec.ts
   ```

   ✅ All three finish green. `p1_4a_customer_accounts` now also runs `a2_pre_registered_address_cannot_be_taken_over`, `a3_parallel_guesses_are_each_counted`, `a5_expired_account_cart_does_not_block_the_merge` and `a5_cart_started_while_signed_in_is_kept_at_logout`.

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

   ✅ The first command prints a `…/compte/verification#t=…` link; the second prints `no open link`.

3. **Automated checks.** Run the three commands of round 1, scenario 6.

   ✅ All green. `p1_4a_customer_accounts` also runs `f_admin_resend_sends_a_verification_link_not_a_reset` and `a1_reset_of_an_unverified_offer_account_keeps_the_order`, and `a4_email_change_confirms_and_embargoes_reset` checks the wrong-password case. The Playwright journey `19-p1-4a-accounts.spec.ts` also confirms an e-mail change in the browser (wrong, then right password, axe-clean page) at 375 and 1280 px.

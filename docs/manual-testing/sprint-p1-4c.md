# Sprint P1.4c — Chronopost Pickup next to Mondial Relay

This list runs on your machine with two local mocks. It calls neither Chronopost nor Mondial Relay. It proves that Gelyan behaves as specified, **not** that the real Chronopost service accepts Gelyan's requests: that is the separate [live check](#live-check-with-the-real-service-r4) at the end.

You need PostgreSQL 18 with the development roles, Meilisearch CE and the npm packages ([setup](../development-setup.md)). The database `gelyan_p14c` is created for this test and dropped at the end. Port 8080 is not used.

1. **Start everything (terminal 1, from the repository root).** Keep this terminal open.

   ```bash
   GELYAN_DEV_DB=gelyan_p14c GELYAN_DEV_LOG_FILE=.gelyan-dev/p14c.log RUST_LOG=info npm run dev -- --fresh --mondial-relay-mock --chronopost-mock
   ```

   ✅ The summary lists the storefront on `http://127.0.0.1:4200/`, the Admin on `http://127.0.0.1:8090/admin/`, and the two mocks on ports `12113` and `12114`.

2. **See both carriers in the Admin (browser).** Open `http://127.0.0.1:8090/admin/login`, sign in with `owner@gelyan.local` / `OwnerPassword!2026`, open **Paramètres → Livraison** and choose the channel (not the store) in **Réglages pour**.

   ✅ Mondial Relay and Chronopost each have their own section and their own « État de la connexion » panel.

3. **Turn Mondial Relay on (browser).** In its section, enable it, set **Code enseigne** to `BDTEST13` and **Clé privée** to `TestAPI1key`, then save.

   ✅ Its badge shows **Prêt**.

4. **Turn Chronopost on without an account (browser).** In its section, enable the module and save. Click **Tester la connexion**.

   ✅ The badge shows **Identifiants manquants**. The test answers « Recherche impossible sans compte ».

5. **Check that checkout hides it (browser).** Open `http://127.0.0.1:4200/p/hoodie-essentiel-kopang-noir`, click **Ajouter au panier**, then open `http://127.0.0.1:4200/checkout`.

   ✅ Home delivery and **Point Relais Mondial Relay** are offered. Chronopost is not, and no error is shown.

6. **Enter the test account (browser, Admin).** Set the account number `10203040`, the password `505152` and the product code `T1`. Save, then click **Tester la connexion**.

   ✅ The badge shows **Prêt** and the test answers « identifiants valides ». After a page reload, neither the account number nor the password is displayed.

7. **Search for points (browser, checkout).** Reload the checkout, choose **Chronopost Pickup**, type `75011` and click **Rechercher**. Open the hours of the first point.

   ✅ Three points, nearest first: `EPICERIE OBERKAMPF PICKUP` (280 m), `CONSIGNE PICKUP REPUBLIQUE` (890 m), `PRESSING CHARONNE PICKUP` (1,9 km). Hours are in French, and the first point announces a closure about six weeks from today.

8. **Check the 15-minute cache (terminal 2).** Run the command, search `75011` again in the browser, then run it again.

   ```bash
   curl -sS http://127.0.0.1:12114/__state | grep -o '"searchCalls":[0-9]*'
   ```

   ✅ The number is the same both times.

9. **Choose with the keyboard (browser).** Click in the postcode field and press `Enter`. Press `Tab` to reach the list, the arrows to move, and `Enter` to confirm.

   ✅ The chosen point is displayed. Nothing is saved while you move with the arrows.

10. **Switch between carriers (browser).** Choose **Point Relais Mondial Relay**, search `75011` and confirm `LIBRAIRIE VOLTAIRE RELAIS`. Then choose **Chronopost Pickup** again and search `75011`. Both first points have the same id, `000101`.

    ✅ The Mondial Relay point disappears as soon as you switch. No Chronopost point is ticked in advance.

11. **Slow down Chronopost (terminal 2, then browser).** Run the command, then search `75001` in the Chronopost selector.

    ```bash
    curl -sS -X POST http://127.0.0.1:12114/__control -H 'Content-Type: application/json' -d '{"delayMs":7000}'
    ```

    ✅ After about 6 seconds: « La recherche de points relais est momentanément indisponible ». Home delivery and Mondial Relay can still be chosen and used.

12. **Remove the point at the last moment (browser, then terminal 2).** Reset the mock with the first command. In the browser, choose **Chronopost Pickup**, search `75011` and confirm `EPICERIE OBERKAMPF PICKUP`. Fill in the e-mail `recette-p14c@example.test`, the address `Camille Laurent, 10 rue de Rivoli, 75001 Paris`, the recipient `Camille Laurent`, `06 44 55 66 77`, choose **Virement bancaire** and accept the terms. Run the second command, then click **Commande avec obligation de paiement**.

    ```bash
    curl -sS -X POST http://127.0.0.1:12114/__reset
    ```

    ```bash
    curl -sS -X POST http://127.0.0.1:12114/__control -H 'Content-Type: application/json' -d '{"removedPointIds":["000101"]}'
    ```

    ✅ No order is created. The page says the point is no longer available and asks for another one.

13. **Order during an outage (terminal 2, then browser).** Reset the mock, search `75011` and confirm `EPICERIE OBERKAMPF PICKUP` again. Run the second command, then order.

    ```bash
    curl -sS -X POST http://127.0.0.1:12114/__reset
    ```

    ```bash
    curl -sS -X POST http://127.0.0.1:12114/__control -H 'Content-Type: application/json' -d '{"delayMs":7000}'
    ```

    ✅ The order is placed. The confirmation shows `EPICERIE OBERKAMPF PICKUP`, `75011 PARIS`.

14. **Find the point in the e-mails (terminal 2).** Reset the mock, then list the e-mail lines. Open the `/suivi-commande` link in the browser.

    ```bash
    curl -sS -X POST http://127.0.0.1:12114/__reset
    ```

    ```bash
    grep -l "recette-p14c@example.test" .gelyan-dev/mail/*.txt | xargs grep -hn "EPICERIE OBERKAMPF PICKUP\|/suivi-commande#t="
    ```

    ✅ The point appears in the confirmation and tracking e-mails, and on the tracking page.

15. **Find the point in the Admin (browser).** Open `http://127.0.0.1:8090/admin/orders` and the new order. Confirm the bank transfer, create a shipment with carrier **Chronopost**, and download the invoice.

    ✅ The order and the shipment show the point, its id `000101`, the date of choice and the badge **Point non revérifié**. The invoice names the point as delivery place.

16. **Refuse the account (terminal 2, then browser).** Run the command. In a new checkout, choose **Chronopost Pickup** and search `69001`.

    ```bash
    curl -sS -X POST http://127.0.0.1:12114/__control -H 'Content-Type: application/json' -d '{"account":"00000001"}'
    ```

    ✅ Chronopost leaves the list: « Ce mode de livraison n’est plus proposé. Choisissez-en un autre. » Mondial Relay and home delivery still work. In the Admin, the Chronopost badge shows **Identifiants refusés**.

17. **Recover (terminal 2, then browser).** Reset the mock, then click **Tester la connexion** in the Chronopost section and reload the checkout.

    ```bash
    curl -sS -X POST http://127.0.0.1:12114/__reset
    ```

    ✅ The test answers « identifiants valides », the badge shows **Prêt** and Chronopost is offered again.

18. **Check the logs (terminal 2).** The first command proves that the log covers the journey. The second one looks for secrets and personal data.

    ```bash
    grep -c "chronopost refused the account\|outage tolerance applied" .gelyan-dev/p14c.log
    ```

    ```bash
    ! grep -Eq "10203040|505152|accountNumber|33644556677|06 44 55 66 77" .gelyan-dev/p14c.log && echo clean
    ```

    ✅ The first command prints at least `2`. The second prints `clean`.

19. **Clean up.** Press `Ctrl+C` in terminal 1, then drop the test database and log.

    ```bash
    psql postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres -c "DROP DATABASE IF EXISTS gelyan_p14c"
    ```

    ```bash
    rm -f .gelyan-dev/p14c.log
    ```

    ✅ The first command prints `DROP DATABASE`.

## Live check with the real service (R4)

**Not executed yet: it needs your Chronopost account.** It only searches for points and reads one point. It creates no shipment, no label and no invoice. The results contain no account number, password or request body.

1. **Type your account in the terminal.** The values stay in this terminal only, and `read -s` does not display them.

   ```bash
   read -rs -p "Account: " GELYAN_CHRONOPOST_LIVE_ACCOUNT; echo; read -rs -p "Password: " GELYAN_CHRONOPOST_LIVE_PASSWORD; echo; read -r -p "Product code: " GELYAN_CHRONOPOST_LIVE_PRODUCT_CODE; export GELYAN_CHRONOPOST_LIVE_ACCOUNT GELYAN_CHRONOPOST_LIVE_PASSWORD GELYAN_CHRONOPOST_LIVE_PRODUCT_CODE
   ```

2. **Ask the service what it answers.**

   ```bash
   cargo test -p gelyan-shipping-chronopost live_status_diagnostic -- --ignored --nocapture
   ```

   ✅ Prints only the numeric status. `0` means accepted.

3. **Search `75011`, then read the first point by its id.**

   ```bash
   cargo test -p gelyan-shipping-chronopost live_search_75011_then_detail_of_the_first_point -- --ignored --nocapture
   ```

   ✅ `1 passed`.

4. **Compare with the Chronopost site.** Start a shop outside demo mode with your account, search `75011`, and compare the first points with the Chronopost point finder: names, distances, opening days and maximum weight.

   ✅ Same points and same days. This settles the assumptions on units, dates and weekday numbering listed in the [specification](../specs/pickup-point-carriers.md#10-implementation-notes-and-verified-carrier-details-p14c).

5. **Forget the values.**

   ```bash
   unset GELYAN_CHRONOPOST_LIVE_ACCOUNT GELYAN_CHRONOPOST_LIVE_PASSWORD GELYAN_CHRONOPOST_LIVE_PRODUCT_CODE
   ```

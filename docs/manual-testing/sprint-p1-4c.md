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

   ✅ The badge shows **Prêt** and the test answers « le transporteur a accepté la recherche de test ». After a page reload, neither the account number nor the password is displayed.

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

    ✅ The test answers « le transporteur a accepté la recherche de test », the badge shows **Prêt** and Chronopost is offered again.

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

   ✅ Prints `http_status: Some(200), is_soap: true, error_code: Some(0)`, the raw maximum weight of the first point and a number of points, then `1 passed`. Note `raw_max_weight`: a value such as `20000` is in grams, `20` in kilograms. After a refusal, note `error_code`: the specification needs the real numbers.

3. **Search `75011`, then read the first point by its id.**

   ```bash
   cargo test -p gelyan-shipping-chronopost live_search_75011_then_detail_of_the_first_point -- --ignored --nocapture
   ```

   ✅ `1 passed`.

4. **Compare three points with the Chronopost site.**

   ```bash
   cargo test -p gelyan-shipping-chronopost live_public_points_to_compare -- --ignored --nocapture
   ```

   Search `75011` in the Chronopost point finder and compare the names, distances and opening hours **day by day**. The printed weight is the limit Gelyan applies, 20 kg at most. It can be lower than the one on the site.

   ✅ Same points and same days. If the days are shifted by one, the weekday numbering is wrong: do not enable the method.

5. **Check that the service controls the weight and the product.** This sends three searches for `75011`: 1 kg, 20 kg, then 1 kg with the product code `ZZ9`, which belongs to no contract.

   ```bash
   cargo test -p gelyan-shipping-chronopost live_weight_and_product_witnesses -- --ignored --nocapture
   ```

   It prints one line per search and a `grid:` line. Read them with this grid:

   | Printed | Meaning | What to do |
   | --- | --- | --- |
   | `accepted (n points)` for 1 kg and 20 kg, `grid: weight controlled by the service` | Success: the 20 kg answer drops the points that cannot take it | Nothing |
   | `grid: weight NOT controlled` | Absence of control: points below 20 kg come back for a 20 kg parcel | Do not enable the method; send me the line |
   | `grid: … inconclusive` | No point below 20 kg near `75011` | Run it again later, or tell me: I add another postcode |
   | `product ZZ9: refused (Product)` or `refused (Credentials)` | The product is controlled | Nothing |
   | `product ZZ9: accepted (n points)` | Absence of control of the product | Send me the line: Gelyan then relies on the Admin test only |
   | `refused (…)` for 1 kg with your product | Refusal of your account or product | Check the values, then run step 2 again |
   | `outage or unreadable answer` | Outage, or an answer Gelyan cannot read | Run it again in a few minutes; if it stays, run step 2 and send me its line |

   ✅ `1 passed`, and the first and last rows of the grid.

6. **Optional: see the answer to a wrong password.** This sends one search with the password `000000`. Skip it if Chronopost may lock your account after a wrong password.

   ```bash
   GELYAN_CHRONOPOST_LIVE_PASSWORD=000000 cargo test -p gelyan-shipping-chronopost live_status_diagnostic -- --ignored --nocapture
   ```

   ✅ The test **fails**, as expected, and prints how the service answers a wrong password. Note `error_code` and `result`. `Err(Credentials)` means that Gelyan recognises the refusal. `Err(Rejected(…))` means that this number must be added to the code. `Ok(…)` means that the service does not check the password.

7. **Forget the values.**

   ```bash
   unset GELYAN_CHRONOPOST_LIVE_ACCOUNT GELYAN_CHRONOPOST_LIVE_PASSWORD GELYAN_CHRONOPOST_LIVE_PRODUCT_CODE
   ```

## Retest after fix

Independent review and two counter-reviews, 14 and 15 December 2026. The last fixes change only error wording rules and a rare checkout case, both covered by automated tests: these steps stay valid. Steps 4, 6, 16 and 17 above cover most of the fixes. These steps add the two cases that were wrong. Start them after step 18, before the clean-up, with the shop still running.

1. **Start from a clean mock.**

   ```bash
   curl -sS -X POST http://127.0.0.1:12114/__reset
   ```

   ✅ `{"ok":true}`.

2. **Send a hostile city as an anonymous shopper.** The mock blocks it like a firewall.

   ```bash
   curl -sS -X POST http://127.0.0.1:12114/__control -H 'Content-Type: application/json' -d '{"blockCity":true}'
   ```

   ```bash
   TOKEN=$(curl -sS -X POST http://127.0.0.1:4200/api/store/v1/cart/items -H 'Content-Type: application/json' -H 'Origin: http://127.0.0.1:4200' -d "{\"product_id\":\"$(psql -qAtc "SELECT id FROM products WHERE sku = 'KPG-HOODIE-001'" postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14c)\",\"qty\":\"1\"}" | grep -o '"cart_token":"[^"]*"' | cut -d'"' -f4); curl -sS -o /dev/null -w '%{http_code}\n' -H "x-cart-token: $TOKEN" 'http://127.0.0.1:4200/api/store/v1/pickup-points?carrier=chronopost&method=pickup&country=FR&postcode=75011&city=blocked'
   ```

   ✅ Prints `422`. In the Admin, Chronopost stays **Prêt**. In a private window, a new cart still offers « Chronopost Pickup ».

3. **Refuse the account while a point is being chosen.** Wait one minute after step 2: Gelyan checks a refusal with Chronopost at most once a minute. Then, in the storefront, add the « Hoodie Essentiel Kopang — Noir » to the cart, open the checkout, choose « Chronopost Pickup » and search `75011`. Then run:

   ```bash
   curl -sS -X POST http://127.0.0.1:12114/__control -H 'Content-Type: application/json' -d '{"blockCity":false,"account":"00000001"}'
   ```

   Select a point and click « Valider ce point relais ».

   ✅ « Ce mode de livraison n’est plus proposé. Choisissez-en un autre. » Chronopost is gone, the other modes remain.

4. **Click « Commande avec obligation de paiement »** without choosing another mode.

   ✅ The same message stays and no order is sent. After a page reload, no mode is checked, and the button asks « Choisissez un mode de livraison ».

5. **Restore the mock**, then run « Tester la connexion » in the Admin.

   ```bash
   curl -sS -X POST http://127.0.0.1:12114/__reset
   ```

   ✅ « le transporteur a accepté la recherche de test », and Chronopost is offered again.

### Retest after fix — independent review P14C (15 December 2026)

The review found 30 problems. Most are covered by automated tests. These steps check, in the browser, the ones you can see. Start them after step 18 of the main list, before the clean-up, with the shop still running. Each step starts from a clean mock.

1. **Reset the mock (terminal 2).**

   ```bash
   curl -sS -X POST http://127.0.0.1:12114/__reset
   ```

   ✅ `{"ok":true}`.

2. **Change the product code (browser, Admin).** In **Paramètres → Livraison**, channel scope, set the Chronopost **Code produit** to `T2` and save. In the storefront, open the checkout of a cart, choose « Chronopost Pickup » and search `75011` again. Then run:

   ```bash
   curl -sS http://127.0.0.1:12114/__state | grep -o '"searchCalls":[0-9]*'
   ```

   ✅ Chronopost leaves the list: « Ce mode de livraison n’est plus proposé. Choisissez-en un autre. » The number of searches has grown: the old points were not reused. In the Admin, the badge shows **Code produit refusé**.

3. **Put the product code back.** Set `T1`, save, then click **Tester la connexion**.

   ✅ « le transporteur a accepté la recherche de test », badge **Prêt**.

4. **Damage the stored password (terminal 2).** This copies what a lost encryption key does.

   ```bash
   psql -qc "UPDATE config_values SET encrypted_value = decode('00', 'hex') || encrypted_value WHERE module_id = 'shipping_chronopost' AND path = 'credentials.password'" postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_p14c
   ```

   Reload the checkout, then the Admin shipping settings.

   ✅ Home delivery and Mondial Relay are offered, Chronopost is not, and no error is shown. The Chronopost badge shows **Indisponible**. The settings page still opens and saves.

5. **Type the password again (browser, Admin).** Set the Chronopost password `505152` and save. Reload the checkout.

   ✅ Badge **Prêt**, and « Chronopost Pickup » is offered again.

6. **Repeat a weight band (browser, Admin).** In the Chronopost section, under **Tranches de poids par pays**, click **+ Ajouter une tranche**. In the new row, keep `FR`, type `1000` in « Jusqu’à (g) » and `5,90` in « Prix ».

   ✅ « Ligne 5 : ce pays a déjà une tranche avec ce poids maximum. » appears under the table, and **Enregistrer** stays disabled. Remove the row with **Supprimer**.

7. **Look at the global scope (browser, Admin).** In **Réglages pour**, choose « Global ».

   ✅ The Chronopost panel says « État et test pour la boutique … », naming your channel and store.

8. **Refuse two services on one port (terminal 2).**

   ```bash
   GELYAN_DEV_CHRONOPOST_MOCK_PORT=12113 npm run dev -- --no-build --mondial-relay-mock --chronopost-mock
   ```

   ✅ It stops at once with « port 12113 is configured for two services ». The running shop is not touched.

9. **Change the contract during an outage (browser, then terminal 2).** In the storefront, add the « Hoodie Essentiel Kopang — Noir » to a new cart, open the checkout, choose « Chronopost Pickup », search `75011` and confirm `EPICERIE OBERKAMPF PICKUP`. Fill in the form as in step 12 of the main list. In the Admin, channel scope, set the Chronopost **Code produit** to `T5` and save. Then run the command and click « Commande avec obligation de paiement ».

   ```bash
   curl -sS -X POST http://127.0.0.1:12114/__control -H 'Content-Type: application/json' -d '{"delayMs":7000}'
   ```

   ✅ No order is created: the page says the point is no longer available. A point accepted under the old product code never uses the outage tolerance.

10. **Restore.** Reset the mock, set the **Code produit** back to `T1`, save and click **Tester la connexion**.

    ```bash
    curl -sS -X POST http://127.0.0.1:12114/__reset
    ```

    ✅ « le transporteur a accepté la recherche de test », badge **Prêt**.

#### Retest after fix — contract saved during the order (second counter-read of P14C-001)

11. **Save the contract while the order waits for Chronopost (terminal 2, browser).** Choose `EPICERIE OBERKAMPF PICKUP` again in a new cart and fill in the form as in step 9. Keep the Admin open on the Chronopost settings, channel scope, with the **Code produit** already set to `T6` but not saved. Run the command, click « Commande avec obligation de paiement », then within 5 seconds click **Enregistrer** in the Admin.

    ```bash
    curl -sS -X POST http://127.0.0.1:12114/__control -H 'Content-Type: application/json' -d '{"delayMs":7000}'
    ```

    ✅ No order is created: the page says the point is no longer available. A save during the carrier call never lets the older proof through.

12. **Restore** as in step 10 (reset the mock, **Code produit** `T1`, **Tester la connexion** → **Prêt**).

    ```bash
    curl -sS -X POST http://127.0.0.1:12114/__reset
    ```


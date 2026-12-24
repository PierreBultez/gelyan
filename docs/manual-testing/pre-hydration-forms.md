# Forms submitted before hydration — manual test

A storefront form sent before the JavaScript is ready must never put its fields in the URL, and must
keep what was typed.

1. Start the demo stack on its own disposable database, `gelyan_prehydration` (dropped and created again on each run):

   ```bash
   GELYAN_DEV_DB=gelyan_prehydration npm run dev -- --fresh
   ```

   ✅ `Gelyan is running`.

2. Check that the page holds native submissions:

   ```bash
   curl -s http://127.0.0.1:4200/retractation | grep -cE "form-action 'none'|addEventListener\('submit', window.gelyanEarlySubmit.hold"
   ```

   ✅ `2`.

3. In Chrome, open <http://127.0.0.1:4200/retractation>, open the developer tools (F12), **Network** tab, tick
   **Disable cache** and choose the **3G** throttling profile. Reload the page. As soon as the form appears, type a
   first name and press Enter.
   ✅ The address stays `/retractation`, without `?ng.form…`. A few seconds later the message « Vérifiez les champs
   signalés pour relire votre déclaration. » appears and the first name is still there.

4. Do the same on <http://127.0.0.1:4200/aide/contact> with the name.
   ✅ Same result: clean address, « Vérifiez les champs signalés avant d’envoyer votre message. », name kept.

5. Do the same with the search field of <http://127.0.0.1:4200/>: type `hoodie` and press Enter.
   ✅ The results page `/recherche?q=hoodie` opens once the page is ready (search terms belong in this address).

6. Stop the stack with Ctrl+C, then run the automated scenarios (disposable database, bundles held back):

   ```bash
   E2E_DB=gelyan_prehydration_e2e npm run test:e2e -- 29-pre-hydration-forms
   ```

   ✅ `20 passed`.

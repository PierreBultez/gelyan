# Sprint P1.2 (a + b + c) — Local verification of invoicing, shipments & refunds in Gelyan Admin

Phase P1.2 closes with this file: P1.2a delivered the backend (shipments, immutable invoices, credit
memos, online/offline refunds), P1.2b the Factur-X engine (see `sprint-p1-2b.md`), and **P1.2c the
Admin Angular v22 screens** — order detail « Expéditions / Factures / Avoirs & Remboursements » panels
and dialogs, the `next_action` banner, the global `/invoices` and `/credit-memos` lists under **Ventes**,
Factur-X PDF downloads with `409 pdf_not_ready` handling, Playwright E2E and axe WCAG 2.1 AA.

## 1. Prerequisites & automated gate

Native PostgreSQL 18+, native Meilisearch CE, system Chrome, Rust/Cargo, Node.js — zero Docker.
Set `DATABASE_URL` (or `MIGRATOR_DATABASE_URL`) to an existing disposable database owned by
`gelyan_migrator` on a cluster provisioned for development. The Playwright stage creates its own
`gelyan_e2e` database and starts Meilisearch and the Stripe mock.

```bash
./scripts/check-all.sh
```

Expected: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo deny check licenses
advisories`, `cargo test` (unit + `#[sqlx::test]`), OpenAPI/Orval 8 sync, npm license audit, strict
TypeScript builds, Vitest, SSR smoke and Playwright + axe all pass.

The P1.2c-specific gates, executed on this branch:

```bash
npm run test:admin        # Vitest for sections, dialogs, lists, PDF service and status labels
npm run build:admin       # strict Angular v22 build clean → dist/admin
npm run audit:licenses    # OK: All npm runtime and dev/build licenses comply with AGENTS.md
npm run test:e2e -- 13-admin-p1-2-invoicing-shipments.spec.ts  # P1.2c journeys and accessibility
npm run test:e2e          # full Playwright + axe WCAG 2.1 AA run on the disposable gelyan_e2e stack (requires PostgreSQL 18+, Meilisearch CE, system Chrome)
```

## 2. Disposable environment

```bash
npm run dev -- --fresh --stripe-mock    # disposable gelyan_dev on ports 8090, 4200, 7700 and 12111
```

Expected: the server migrates `gelyan_dev`, seeds the demo catalog (Kopang), creates the owner admin
`owner@gelyan.local` / `OwnerPassword!2026`, and serves `http://127.0.0.1:8090` (API),
`http://127.0.0.1:4200` (storefront) and `http://127.0.0.1:8090/admin/` (admin).

## 3. Start services

Keep the dev stack from §2 running. Open `http://127.0.0.1:8090/health` and
`http://127.0.0.1:8090/admin/login` in the browser.

✅ Expected: health answers `ok` and the admin login page is available on the same origin.

## 4. Scenarios

### 4.1 Sign in and open a paid order (browser)

1. Open `http://127.0.0.1:8090/admin/login`, sign in with `owner@gelyan.local` / `OwnerPassword!2026`.
2. In the storefront (`http://127.0.0.1:4200`), add « Chaussure toile été écru » twice to the cart,
   check out with Stripe (the dev Stripe mock) and pay.
3. Back in the admin, open the order from **Tableau de bord → À traiter** or `/orders`.

✅ Expected: the order is `Confirmée / Payée / Non expédiée`; the **« Prochaine étape : préparer
l'expédition »** banner is shown (the invoice was auto-issued on payment, so `issue_invoice` does not
win); the sidebar group **Ventes** lists **Commandes, Factures, Avoirs**.

### 4.2 Factures — download the Factur-X PDF (browser)

1. On `/orders/:id`, in the **Factures** panel, wait for the badge to read **« PDF Factur-X prêt »**
   (the worker seals the PDF asynchronously; while rendering the badge reads « PDF en cours de
   génération »).
2. Click **« Télécharger Factur-X (PDF) »**.

✅ Expected: a browser download of `INV-YYYY-NNNNNN.pdf` starting with `%PDF-`; re-clicking while
rendering shows the snackbar « Le PDF Factur-X est encore en cours de génération… » (the
`409 urn:gelyan:error:pdf_not_ready` path) and refreshes the badge instead of erroring.

### 4.3 Expéditions — partial then final shipment, delivered (browser)

1. Click **« Nouvelle expédition »**. Enter quantity `1` (of 2) and fill the **« Numéro de suivi
   initial (optionnel) »** field. Tick **« Marquer comme expédiée »** and click **« Créer l'expédition »**.
2. ✅ The shipment `SHP-YYYY-NNNNNN` appears with badge **« Expédiée »**, the tracking number and a
   readable carrier name.
3. Click **« Nouvelle expédition »** again, leave quantities empty to ship the rest and create it.
4. On each shipment, click **« Marquer livrée »** directly. The first is **« Expédiée »**, the
   second is **« Créée »** before delivery.
5. ✅ Both shipments show **« Livrée »**. The final delivery completes the order automatically.
   The next-action banner disappears and the order badge reads **« Terminée »**.

### 4.4 Avoirs & Remboursements — partial credit memo with restock + online refund (browser)

1. In **Avoirs & Remboursements**, click **« Créer un avoir »**, pick the invoice, enter quantity `1`,
   tick **« Remettre en stock »**, choose **« En ligne (Stripe) »** and check the live **Récapitulatif**.
2. Click **« Émettre l'avoir »**.
3. Wait for the worker: the refund badge becomes **« Remboursé »** and the PDF badge **« PDF Factur-X
   prêt »**; click **« Télécharger l'avoir (PDF) »**.

✅ Expected: `CM-YYYY-NNNNNN.pdf` downloads (`%PDF-`); the stock of the product is back up by 1.

### 4.5 Global lists (browser)

1. Open `/invoices`: search `q=INV-`, filter by date range and by **PDF prêt / en cours**; each row
   links to its order and offers the PDF button.
2. Open `/credit-memos`: search by number and filter by date range. Check the refund badge
   (« Remboursé », « En attente », « Échec »).

✅ Expected: French labels everywhere (no raw API codes, no ISO dates), `*_display` amounts verbatim.

### 4.6 Accessibility (browser)

At 375 px and 1280 px on `/invoices`, `/credit-memos`, and `/orders/:id`, check the page and open
**« Nouvelle expédition »**, **« Émettre une facture »**, and **« Créer un avoir »** on a paid order
with at least one invoice, uninvoiced quantities, and unshipped quantities. The targeted Playwright
run in §1 creates this fixture using a bank transfer and a partial invoice.

✅ Expected: no horizontal scroll; axe WCAG 2.1 AA reports zero violations (also covered
automatically by `e2e/tests/13-admin-p1-2-invoicing-shipments.spec.ts`).

## 5. Retest after fix

### CI follow-ups

- **#48505881515 / `e335aa8`** (§4.3–4.4). The shipment and credit-memo journeys reuse the sign-in
  session cookies. Both shipments are delivered before testing order completion.
- **#48511244561 / `5121a8f`** (§4.3). Fill tracking by the accessible name **« Numéro de suivi
  initial (optionnel) »** and verify the submitted number appears.
- **#48514980861 / `24bb3d8`** (§4.3). After the final delivery, verify the order reaches
  `completed` / `delivered`, the badge reads **« Terminée »**, and the banner disappears.
- **PDF button accessible names / `1bc2004`** (§4.5–4.6). On both global lists, the button's
  accessible name starts with **« PDF »**, and the download still produces the named document.
- **Factur-X validator downloads / `877833e`**. The existing CI gate in `scripts/check-facturx.sh`
  retries tool downloads on transient rate limits. Its validation still checks all five fixtures.

### Review follow-up

1. Repeat §4.3 with a paid order. Verify direct delivery from **« Créée »** and **« Expédiée »**.
   An **« Expédiée »** shipment also offers **« Marquer retournée »**. After return, tracking controls
   disappear. A fully refunded order offers no new shipment.
2. Repeat §4.2 and §4.5 with a ready PDF. Each click starts a named download. With an operator
   account (`ops@gelyan.local` / `OperatorPassword!2026`), shipment actions and document reads are
   available. Invoice, credit memo and refund mutation buttons are hidden, including the invoice
   shortcut in the order header. The Admin Vitest suite also checks that authorized users can issue
   an invoice for a suspended or completed order with uninvoiced quantities and an eligible payment.
3. In the targeted Playwright run, the paid bank-transfer order starts with a partial invoice. After
   the three dialog audits in §4.6, issue the second invoice. In **« Créer un avoir »**, switch invoices
   and verify quantities reset and values above that invoice's remaining quantity are rejected.
4. Keep **« Hors ligne (virement) »**, select **« Le virement de remboursement a déjà été effectué »**,
   optionally fill **« Référence bancaire (optionnelle) »**, and issue the credit memo with
   **« Remettre en stock »** on one unshipped unit. It immediately shows **« Remboursé »**. The credited
   invoice has no remaining creditable unit, the first invoice still has one, and only one of the
   two units remains shippable. Without the settlement checkbox, confirm a pending wire separately.

## 6. Cleanup

```bash
# stop the dev stack (Ctrl+C in the npm run dev terminal), then drop the disposable database
psql -h 127.0.0.1 -U gelyan_migrator -d postgres -v ON_ERROR_STOP=1 -c 'DROP DATABASE IF EXISTS gelyan_dev;'
```

Expected: the disposable database is gone; the owner's `gelyan` database was never touched.

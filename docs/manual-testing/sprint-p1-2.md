# Sprint P1.2 (a + b + c) — Local verification of invoicing, shipments & refunds in Gelyan Admin

Phase P1.2 closes with this file: P1.2a delivered the backend (shipments, immutable invoices, credit
memos, online/offline refunds), P1.2b the Factur-X engine (see `sprint-p1-2b.md`), and **P1.2c the
Admin Angular v22 screens** — order detail « Expéditions / Factures / Avoirs & Remboursements » panels
and dialogs, the `next_action` banner, the global `/invoices` and `/credit-memos` lists under **Ventes**,
Factur-X PDF downloads with `409 pdf_not_ready` handling, Playwright E2E and axe WCAG 2.1 AA.

## 1. Prerequisites & automated gate

Native PostgreSQL 18+, native Meilisearch CE, system Chrome, Rust/Cargo, Node.js — zero Docker.
Run the full Definition of Done on the disposable E2E stack (the script provisions its own
`gelyan_e2e` database, Meilisearch and Stripe mock):

```bash
./scripts/check-all.sh
```

Expected: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo deny check licenses
advisories`, `cargo test` (unit + `#[sqlx::test]`), OpenAPI/Orval 8 sync, npm license audit, strict
TypeScript builds, Vitest, SSR smoke and Playwright + axe all pass.

The P1.2c-specific gates, executed on this branch:

```bash
npm run test:admin        # 195 Vitest tests green (34 files), incl. the new sections, dialogs, lists, PDF service and status-label map
npm run build:admin       # strict Angular v22 build clean → dist/admin
npm run audit:licenses    # OK: All npm runtime and dev/build licenses comply with AGENTS.md
npx playwright test -c e2e/playwright.config.ts --list   # 67 E2E tests in 13 files, incl. 13-admin-p1-2-invoicing-shipments.spec.ts (5 tests)
npm run test:e2e          # full Playwright + axe WCAG 2.1 AA run on the disposable gelyan_e2e stack (requires PostgreSQL 18+, Meilisearch CE, system Chrome)
```

## 2. Disposable environment

```bash
npm run dev -- --fresh    # disposable gelyan_dev database, API on 8090, storefront on 4200, Meilisearch on 7700, Stripe mock on 12111
```

Expected: the server migrates `gelyan_dev`, seeds the demo catalog (Kopang), creates the owner admin
`owner@gelyan.local` / `OwnerPassword!2026`, and serves `http://127.0.0.1:8090` (API),
`http://127.0.0.1:4200` (storefront) and `http://127.0.0.1:4201` (admin, via `npm run start:admin`).

## 3. Start services

```bash
npm run dev -- --fresh          # starts API + worker + Meilisearch + Stripe mock on the dev ports
npm run start:admin             # admin on http://127.0.0.1:4201 (proxies /api to 8090)
```

Expected: `GET http://127.0.0.1:8090/health` answers `ok`; the admin login page loads at
`http://127.0.0.1:4201/admin/login`.

## 4. Scenarios

### 4.1 Sign in and open a paid order (browser)

1. Open `http://127.0.0.1:4201/admin/login`, sign in with `owner@gelyan.local` / `OwnerPassword!2026`.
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

1. Click **« Nouvelle expédition »**: enter quantity `1` (of 2), a tracking number, tick
   **« Marquer comme expédiée »**, then **« Créer l'expédition »**.
2. ✅ The shipment `SHP-YYYY-NNNNNN` appears with badge **« Expédiée »** and the tracking number.
3. Click **« Nouvelle expédition »** again, leave quantities empty (ships the rest), create.
4. On the second shipment click **« Expédier »** → **« En transit »** → **« Marquer livrée »**.
5. ✅ Badge **« Livrée »**; the banner switches to **« Marquer la commande terminée »**; click it.
6. ✅ The order badge becomes **« Terminée »**; the dashboard « À traiter » count decreases.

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
2. Open `/credit-memos`: same filters plus the refund badge (« Remboursé », « En attente », « Échec »).

✅ Expected: French labels everywhere (no raw API codes, no ISO dates), `*_display` amounts verbatim.

### 4.6 Accessibility (browser)

At 375 px and 1280 px on `/invoices`, `/credit-memos`, `/orders/:id` and each open dialog:

✅ Expected: no horizontal scroll; axe WCAG 2.1 AA reports zero violations (also covered
automatically by `e2e/tests/13-admin-p1-2-invoicing-shipments.spec.ts`).

## 5. Retest after fix (CI run #48505881515)

The first CI run failed in `13-admin-p1-2-invoicing-shipments.spec.ts`: the shipment and credit-memo
tests navigated on a fresh page without the admin session cookie (only the sign-in test had one), so the
app redirected to `/login` and `#order-shipments-panel` never appeared. Fixed by restoring
`storageState.cookies` before those navigations, and by marking **both** shipments delivered (only the
second was, so `fulfillment_status` never reached `delivered` and the « Marquer la commande terminée »
banner never appeared).

- Re-run: `npm run test:e2e` (all 5 tests of `13-admin-p1-2-invoicing-shipments.spec.ts` must pass).
- Impacted scenarios: only 4.3 (expéditions → terminée) and 4.4 (avoir + remboursement) in §4; the
  expected results are unchanged.

## 6. Cleanup

```bash
# stop the dev stack (Ctrl+C in the npm run dev terminal), then drop the disposable database
psql -h 127.0.0.1 -U gelyan_migrator -c 'DROP DATABASE IF EXISTS gelyan_dev;'
```

Expected: the disposable database is gone; the owner's `gelyan` database was never touched.

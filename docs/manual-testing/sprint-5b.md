# Sprint 5b — Local Manual Test Walkthrough (Admin redesign)

## Lot C — Theme and Admin shell

Covers branch `sprint/5b-admin-shell-theme` (handoff `docs/design/gelyan-admin/README.md` §3, §4, §5.1,
§7):

- **Theme**: `gelyan-admin-theme.css` copied to `apps/admin/src/styles/` with Tailwind v4; Angular
  Material themed in pure CSS (`gelyan-admin-material.css`, full `--mat-sys-*` set + component
  overrides); the prebuilt Material theme and the `.gelyan-admin-toolbar` overrides are gone.
- **Inter** self-hosted (`apps/admin/src/styles/fonts/`, copy of the storefront subset, relative
  `url()`, recorded in `docs/third-party-assets.md`).
- **`AdminShellComponent`**: `MatSidenav` rail (`side` ≥ 1024 px, `over` with a top-bar menu button
  below), working-store switcher (read-only with a single store), Ctrl/⌘ K search palette (orders +
  products, ARIA 1.2 combobox), grouped navigation with the « Commandes » to-do counter and
  `aria-current="page"`, signed-in admin with logout. P1 entries are not rendered; extension routes join
  their `group`. The top-bar scope selector is removed: settings pages carry their own « Réglages pour »
  bar.
- **Routes**: `/dashboard` (default page, landing frame until Lot D), `/settings/{stores,payments,
  shipping,tax,search,extensions}`, redirects `/taxes → /settings/tax` and `/settings →
  /settings/payments`, `CanDeactivate` guard on settings pages with unsaved edits.
- **Shared components**: `AdminStatusBadge`, `AdminAlert`, `AdminSaveBar`, inline SVG icon (Lucide ISC
  notice shipped), `admin-status-labels.ts` (tested exhaustively against the SDK enums), `fr-FR` /
  `Europe/Paris` date helper with relative wording. No money formatting in the frontend.

> Every command below is standalone and copy-pasteable from the repository root. Keep Terminal A
> running from step 2 to step 8, and run the other commands in Terminal B.

1. **Run the full automated Definition of Done gate on a disposable database** (Terminal B):
   ```bash
   git checkout sprint/5b-admin-shell-theme && git pull --ff-only && psql 'postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -X -q -c 'DROP DATABASE IF EXISTS gelyan_5b_checks' -c 'CREATE DATABASE gelyan_5b_checks' && DATABASE_URL='postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan_5b_checks' ./scripts/check-all.sh
   ```
   ✅ Ends with `ALL DEFINITION-OF-DONE CHECKS PASSED.` The Admin Vitest suite has 62 tests, including
   `AdminShellComponent`, `AdminCommandPaletteComponent`, `admin-status-labels`, `admin-dates`,
   `unsavedChangesGuard` and the shared UI components; the 18 Playwright + axe scenarios stay green.

2. **Start the native stack on a fresh disposable `gelyan_dev` database** (Terminal A — keep open):
   ```bash
   npm run dev -- --fresh
   ```
   ✅ Prints the Storefront (`http://127.0.0.1:4200/`), Admin (`http://127.0.0.1:8090/admin/`)
   and the `owner@gelyan.local` / `ops@gelyan.local` accounts.

3. **Sign in: the dashboard is the default page inside the new shell** (browser, window ≥ 1024 px):
   - Open `http://127.0.0.1:8090/admin/` and sign in as `owner@gelyan.local` / `OwnerPassword!2026`.
   - ✅ The URL is `/admin/dashboard`, the tab title « Tableau de bord · Gelyan Admin ». A navy sidebar
     shows « gelyan · ADMIN », the read-only store « Boutique France / fr-FR · EUR », « Rechercher… Ctrl K »,
     the groups Ventes, Catalogue and Configuration (no Factures, Expéditions, Rétractations, Import
     CSV, Clients, Pages légales or Équipe & sécurité), and « Admin Gelyan · Super administrateur » with a
     logout button. « Tableau de bord » is highlighted (gold background). The page shows the « Mode démo
     actif » banner and « Bonjour Admin ».

4. **Inter is self-hosted** (browser devtools console on the Admin):
   ```js
   await document.fonts.ready; ({ inter: document.fonts.check('600 14px Inter'), external: performance.getEntriesByType('resource').filter(r => /googleapis|gstatic|fontsource/.test(r.name)).length, woff2: performance.getEntriesByType('resource').map(r => r.name).filter(n => n.endsWith('.woff2')) })
   ```
   ✅ `inter: true`, `external: 0`, and one `…/admin/media/inter-latin-wght-400-600-<hash>.woff2`.

5. **Old URLs redirect** (browser):
   - Open `http://127.0.0.1:8090/admin/taxes`.
   - ✅ The URL becomes `/admin/settings/tax`; the page shows « TVA EN 16931, OSS UE & art. 293 B » then
     « Réglages de fiscalité »; « Fiscalité (TVA) » is the current sidebar entry.
   - Open `http://127.0.0.1:8090/admin/settings`.
   - ✅ The URL becomes `/admin/settings/payments`, title « Paiements », with a « Réglages pour : » selector
     and only the Bank Transfer and Stripe sections.

6. **Ctrl K search palette** (browser, from any page):
   - Press `Ctrl` + `K` (or `⌘` + `K`), type `hoodie`.
   - ✅ A dialog with the focused field « Rechercher une commande ou un produit » lists under « Produits »
     « Hoodie Essentiel Kopang — Noir · SKU KPG-HOODIE-001 » and announces « 1 résultat. ». `Enter` opens
     the product page and closes the dialog.

7. **Unsaved changes guard** (browser):
   - Open « Paiements », change « Method Title » (e.g. `Virement (test garde)`) without saving, then click
     « Commandes » in the sidebar.
   - ✅ A dialog asks « Quitter sans enregistrer ? — Votre modification sera perdue. » with « Rester sur la
     page » and « Quitter sans enregistrer ». « Rester sur la page » keeps the URL and the typed value;
     « Quitter sans enregistrer » opens Commandes.

8. **Narrow screens** (browser devtools, responsive mode 375 × 812, then reload `http://127.0.0.1:8090/admin/dashboard`):
   - ✅ The sidebar is hidden, a navy top bar shows « Ouvrir la navigation » and there is no horizontal
     scroll. The button opens the sidebar over the page with a scrim; choosing « Produits » navigates and
     closes it.

9. **Cleanup**: stop Terminal A with `Ctrl+C`, then (Terminal B):
   ```bash
   psql 'postgresql://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres' -X -q -c 'DROP DATABASE IF EXISTS gelyan_5b_checks'
   ```
   ✅ The check database is removed. `gelyan_dev` is recreated by the next `npm run dev -- --fresh`.

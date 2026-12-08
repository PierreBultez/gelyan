# Manual Testing Walkthrough — Phase P1.1 (Configurable Products, Swatches & Virtual Products)

> Self-contained local verification guide for **Sprint P1.1c** and the complete **Phase P1.1** delivery (`apps/storefront-angular` Kopang « Granite » SSR storefront, enriched `gelyan-cli demo install` fixtures, Meilisearch CE variant-SKU search, and Admin order snapshot). Uses a disposable database (`gelyan_dev` via `npm run dev -- --fresh`) so your working `gelyan` database is never modified.

---

## 1. Prerequisites & Automated Gate

Run the full Definition-of-Done check script (Rust formatting, Clippy, `cargo deny`, `sqlx` offline metadata + `#[sqlx::test]`, OpenAPI/Orval 8 SDKs, npm licenses, Vitest, Angular production builds, SSR hydration smoke test incl. configurable deep-link, and Playwright E2E + axe WCAG 2.1 AA at 375 px & 1280 px):

```bash
DATABASE_URL="postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/gelyan" ./scripts/check-all.sh
```

- ✅ Expected: `ALL DEFINITION-OF-DONE CHECKS PASSED.` (including `apps/storefront-angular` Vitest **13 files / 123 tests**, `npm run test:ssr-smoke` with configurable deep-link server-counter check, and `e2e/tests/12-storefront-p1-1-configurables.spec.ts` with **0 axe WCAG 2.1 AA violations** at 375 px & 1280 px).

---

## 2. Start a Fresh Disposable Environment

In a dedicated terminal, boot a fresh disposable database (`gelyan_dev`), native Meilisearch CE, `gelyan-server` (port `8090`), and the Angular v22 SSR storefront (port `4200`) with the enriched P1.1 demo fixtures (`KPG-HOODIE-CFG` + 24 variants + procedural swatch texture & color images + `KPG-WORKSHOP-005` virtual product):

```bash
npm run dev -- --fresh
```

- ✅ Expected: Services start cleanly, Meilisearch CE indexes 6 top-level demo products (the 24 `not_visible` variants are excluded as standalone hits and aggregated into `KPG-HOODIE-CFG`), and the storefront is live at `http://127.0.0.1:4200`. *(Note: procedural demo media are uploaded after the catalog SQL commit; if a manual `gelyan-cli demo install` ever fails during media encoding, recreate the disposable database with `npm run dev -- --fresh` since the empty-database guard refuses non-empty databases.)*

---

## 3. Scenarios (CLI & Browser)

### Scenario 1 — Search by Variant SKU (Meilisearch CE)
In a second terminal, query the storefront search API with a concrete variant SKU (`KPG-HOODIE-CFG-NOIR-M`):

```bash
curl -sf "http://127.0.0.1:8090/api/store/v1/search?q=KPG-HOODIE-CFG-NOIR-M" | python3 -m json.tool
```

- ✅ Expected: Returns `Hoodie Essentiel Kopang` (`path: "hoodie-essentiel-kopang"`, `product_type: "configurable"`, `has_price_range: true`, `list_swatches` populated) — never a duplicate hidden child hit.

### Scenario 2 — Category Product Cards with Swatches & « À partir de » (Browser)
1. Open `http://127.0.0.1:4200/c/vetements/hauts-hoodies`.
2. Locate the **Hoodie Essentiel Kopang** card.
3. Observe:
   - `À partir de 69,90 € TTC`, Omnibus badge `−12 %`, and `Prix antérieur (30 j.) : 79,90 €`.
   - At desktop width (`≥ 1024 px`), **4** visual swatches (`Noir profond`, `Vert forêt`, texture `Laine granit`, crossed-out `Sable`) + `+2` link; resize below `1024 px` (e.g. `375 px`) → **2** swatches + `+4` link.
4. Click the **Vert forêt** swatch on the card.
5. Then click the card title **Hoodie Essentiel Kopang**.

- ✅ Expected:
  - Clicking the swatch stays on `/c/vetements/hauts-hoodies`, previews the forest-green variant thumbnail on the card, and updates the title link to `/p/hoodie-essentiel-kopang?color=vert-foret`.
  - Clicking the title opens the product page with **Vert forêt** already selected (black check badge in the bottom-right corner of the swatch + legend `Couleur : Vert forêt`).

### Scenario 3 — Configurable Product Page: 5 States, Cross-Filtering, Gallery Switch & OOS Alternative (Browser)
1. Open `http://127.0.0.1:4200/p/hoodie-essentiel-kopang` (no query params).
   - ✅ Expected: Displays `À partir de 69,90 €`, button `Choisissez vos options`, and size `XL` is **not** crossed out (available in other colors). Hover or keyboard-focus `Laine granit` to see the 80 × 80 enlarged granite texture tooltip.
2. Click **Choisissez vos options** without selecting options.
   - ✅ Expected: Inline error `Sélectionnez une option pour « Couleur ».` (`role="alert"`) appears with a 6 px error rule on the left of the fieldset, and keyboard focus moves to the first color swatch.
3. Select **Noir profond** (first axis).
   - ✅ Expected: Gallery immediately switches to the dark charcoal image (2 thumbnails); URL updates via `replaceState` to `?color=noir`; size `XL` becomes crossed out with a dual-stroke diagonal (`aria-label="XL — Rupture"`).
4. Click **XL** (out of stock in Noir).
   - ✅ Expected: Quantity selector is replaced by `Rupture`, main button reads `Épuisé` (`aria-disabled="true"`), and an info alert suggests `Le XL est disponible en Vert forêt, Laine granit, Écru naturel et Bleu nuit.` with one-click buttons.
5. Click **Voir Vert forêt, XL** inside the alert.
   - ✅ Expected: Switches immediately to `Vert forêt` + `XL`, gallery switches to the forest-green image, SKU updates to `KPG-HOODIE-CFG-VERTFORET-XL`, price shows `79,90 €`, and **Ajouter au panier** is enabled.
6. Select **Écru naturel** (no variant media) to verify gallery fallback to the parent image.
7. Select **Noir profond** + **M**.
   - ✅ Expected: SKU updates to `KPG-HOODIE-CFG-NOIR-M`, Omnibus promo `−12 %` / `69,90 €` / `Prix antérieur (30 j.) : 79,90 €` appears, and gallery shows 2 thumbnails.

### Scenario 4 — Deep-Linking, Parent Canonical & JSON-LD `ProductGroup` (CLI)
Fetch the SSR HTML of a deep-linked variant URL:

```bash
curl -sf "http://127.0.0.1:4200/p/hoodie-essentiel-kopang?color=noir&size=m" | grep -oE '<link rel="canonical"[^>]+>|"@type":"ProductGroup"'
```

- ✅ Expected:
  - `<link rel="canonical" href="http://127.0.0.1:4200/p/hoodie-essentiel-kopang">` (NO query params).
  - `"@type":"ProductGroup"` present inside `<script id="ld-product" type="application/ld+json">`.

### Scenario 5 — Cart, Checkout, Confirmation & Admin Order Detail for a Variant (Browser)
1. From **Noir profond / M** on `/p/hoodie-essentiel-kopang?color=noir&size=m`, click **Ajouter au panier**.
2. On `/cart`, verify the line shows the Noir variant thumbnail, title `Hoodie Essentiel Kopang`, options `Couleur : Noir profond · Taille : M`, SKU `KPG-HOODIE-CFG-NOIR-M`, and `Modifier la couleur ou la taille` linking back to `/p/hoodie-essentiel-kopang?color=noir&size=m`.
3. Click **Passer la commande**, fill the checkout form, select **Colis suivi France** and **Virement bancaire**, accept CGV, and click **Commande avec obligation de paiement**.
4. Verify the confirmation summary shows `Couleur : Noir profond · Taille : M`.
5. Sign in to Admin (`http://127.0.0.1:8090/admin`, `owner@gelyan.local` / `OwnerPassword!2026`), open the new order under **Commandes**, and verify `Noir profond` and `KPG-HOODIE-CFG-NOIR-M` appear on the order line.

### Scenario 6 — 100 % Virtual Product Checkout (Browser)
1. Open `http://127.0.0.1:4200/c/entretien` and observe **Atelier entretien laine & cuir Kopang** showing `Article immatériel · sans livraison`.
2. Open `/p/atelier-entretien-laine-cuir` and click **Ajouter au panier**.
3. Verify `/cart` shows `Article immatériel — aucune livraison requise.` and `Livraison : Sans livraison (article immatériel)`.
4. Click **Passer la commande**.
   - ✅ Expected: Shipping address and shipping method sections are completely hidden; steps are numbered **1 (Coordonnées)**, **2 (Adresse de facturation)**, **3 (Paiement)**; calm note `Article immatériel — aucune livraison requise.` appears between steps 1 and 2; summary shows `Sans livraison (article immatériel)` and VAT 20 % computed from the billing address.
5. Fill coordinates & billing address, choose **Virement bancaire**, accept CGV, and click **Commande avec obligation de paiement**.
   - ✅ Expected: Order succeeds without any shipping step; confirmation shows `Sans livraison (article immatériel)` and step 3 reads `Mise à disposition` (`La boutique vous communiquera les modalités d’accès après confirmation du paiement.`).

---

## 4. Retest after fix (PR #41 review)

Only the scenarios impacted by the PR #41 review fixes need re-verification:

1. **Card swatches keyboard navigation (B1 + `+N` outside `radiogroup`)** — on `/c/vetements/hauts-hoodies`, Tab onto the first color swatch of **Hoodie Essentiel Kopang**, press `ArrowRight` / `ArrowLeft` → focus moves across visible swatches (skipping `.kp-d` swatches hidden below 1024 px), previews the variant image without navigating, and updates the title link query params (`?color=...`).
2. **Configurable PDP gallery preview, Esc tooltip & 3-axis safety (M2, M4, M5)** — on `/p/hoodie-essentiel-kopang`:
   - Select **Noir profond** alone → gallery immediately switches to the richest Noir gallery (**2 thumbnails**).
   - Focus or hover **Laine granit** → 80 × 80 tooltip appears; press `Escape` → tooltip dismisses immediately (WCAG 1.4.13).
   - Select **XL** first → **Noir profond** immediately shows the dual-stroke OOS diagonal (evaluated against `S_other`), while remaining clickable.
3. **100 % Virtual confirmation wording (M1)** — place a virtual order for `/p/atelier-entretien-laine-cuir` → step 3 on `/order-confirmation` reads `Mise à disposition` (no misleading automatic email delivery promise).
4. **SSR hydration smoke test (M3)** — run `npm run test:ssr-smoke` → server-side counters assert `resolveCalls === 1` and `bootstrapCalls === 1` on the configurable deep-link URL `/p/hoodie-essentiel-kopang?color=noir&size=m`.

---

## 5. Cleanup

Press `Ctrl+C` in the `npm run dev -- --fresh` terminal to stop all services cleanly. To remove the disposable database and state directory:

```bash
psql "postgres://gelyan_migrator:gelyan_migrator_dev@127.0.0.1:5432/postgres" -qc "DROP DATABASE IF EXISTS gelyan_dev WITH (FORCE)"
rm -rf .gelyan-dev
```

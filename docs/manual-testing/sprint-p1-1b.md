# Manual Testing Walkthrough — Sprint P1.1b (Admin Angular v22: Swatches, Multi-Type Products, 4-Step Variant Wizard & Variant Management)

> Self-contained local verification guide for **Sprint P1.1b** (`apps/admin` + minimal `AdminOrderItemDto.selected_options` projection). Uses a disposable database (`gelyan_dev` via `npm run dev -- --fresh`) so your working `gelyan` database is never modified.

---

## 1. Prerequisites & Automated Gate

Run the full Definition-of-Done check script (Rust formatting, Clippy, `cargo deny`, `sqlx` offline metadata + `#[sqlx::test]`, OpenAPI/Orval 8 SDKs, npm licenses, Vitest, Angular production builds, SSR hydration smoke test, and Playwright E2E + axe WCAG 2.1 AA at 375 px & 1280 px):

```bash
set -a && source .env && set +a
./scripts/check-all.sh
```

- ✅ Expected: `ALL DEFINITION-OF-DONE CHECKS PASSED.` (including `apps/admin` Vitest **25 files / 151 tests** and `e2e/tests/11-admin-p1-1-configurables.spec.ts` with 0 axe WCAG 2.1 AA violations at 375 px & 1280 px).

---

## 2. Start a Fresh Disposable Environment

In a dedicated terminal, boot a fresh disposable database (`gelyan_dev`), native Meilisearch CE, `gelyan-server` (port `8090`), Admin dev server (port `4201`), and Storefront SSR (port `4200`):

```bash
npm run dev -- --fresh
```

- ✅ Expected: Services start cleanly with the demo dataset installed and an owner admin account (`admin@gelyan.local` / password printed by `dev.sh`).
- Open the Admin in your browser at `http://127.0.0.1:4201/admin` (or `http://127.0.0.1:8090/admin`) and sign in.

---

## 3. Scenarios (Browser)

### Scenario 1 — Attribute Swatch Editor & Texture Image Upload (`/attributes`)
1. Go to **Catalogue › Attributs** (`/admin/attributes`).
2. Click **Nouvel attribut**, create a `Liste` attribute `Couleur P11` (`color_p11`), enable **Axe de variante (produits configurables)**, choose **Pastilles visuelles** under **Mode d'affichage en boutique**, enable **Mettre à jour l'image produit au clic** and **Afficher les pastilles sur les listes produits**.
3. Add two options: `Noir` (`#111111`) and `Granit` (`#5b665a`), then click **Enregistrer**.
4. Re-open `Couleur P11` from the table, switch `Granit` from **Couleur** to **Image**, click **Choisir une image** and upload any PNG/JPEG/WebP image.
5. Create a second `Liste` attribute `Taille P11` (`size_p11`), enable **Axe de variante**, choose **Pastilles texte**, add options `S`, `M`, `L`, and save.
6. Switch to the **Jeux d'attributs** tab, open the default attribute set, check both `Couleur P11` and `Taille P11`, and save.

- ✅ Expected:
  - The attributes table displays `Liste` + `Pastilles visuelles` / `Pastilles texte`, the **Axe** column shows `Oui`, and the **Valeurs** column renders 20 px swatches (color, uploaded texture thumbnail, or text pill).
  - Uploading a swatch texture immediately displays a 32 px preview and a **Remplacer** / **Retirer** button (backed by `POST`/`DELETE /api/admin/v1/attributes/{id}/options/{option_id}/swatch-image`).
  - Attempting to disable **Axe de variante** once used by a configurable product shows the French error message for `409 attribute_used_as_variant_axis`.

### Scenario 2 — Multi-Type Creation & Empty Configurable Product (`/products/new`, `/products/:id`)
1. Go to **Catalogue › Produits** and click **Nouveau produit** (`/admin/products/new`).
2. Observe the 3 radio cards (**Produit simple**, **Produit configurable**, **Produit virtuel**) and the info alert explaining that the type is locked after creation.
3. Select **Produit configurable**: verify that **Prix** and **Stock** sections are hidden and **Poids** is replaced by « Portés par chaque variante ».
4. Fill Name (`Hoodie P11`), SKU (`KPG-P11-HOODIE`), Slug (`hoodie-p11`), and click **Enregistrer**.

- ✅ Expected:
  - Redirects to `/admin/products/:id` with badge `Produit configurable`.
  - Shows the `Aucune variante en ligne` warning alert, `Variantes (0)` in the left section navigation (with warning dot), and the empty state with **Créer des variantes**.

### Scenario 3 — 4-Step Configuration Wizard (Full Page + Inline « + Nouvelle option »)
1. Click **Créer des variantes** (navigates to `/admin/products/:id/variants/wizard` — full page, not a dialog).
2. **Step 1 (Axes)**: verify `Couleur P11` and `Taille P11` are listed, reorder them with **Monter / Descendre**, click **Continuer**.
3. **Step 2 (Valeurs)**: click **+ Nouvelle option** inside `Couleur P11`, create `Marine` (`#1f2a44`) and click **Créer et cocher « Marine »**. Also check `Noir` and sizes `S`, `M`. Click **Continuer**.
4. **Step 3 (Règles)**: set single price `79,90`, stock `10`, weight `600` g, initial status `En ligne`, visibility `Uniquement via le produit parent`. Click **Voir l'aperçu**.
5. **Step 4 (Aperçu)**: verify the 4 editable rows, optionally check **Ignorer** on one row (its SKU strikes through and the button counter decrements), then click **Générer N variantes**.

- ✅ Expected:
  - Returns to `/admin/products/:id#variants` with confirmation snackbar and the generated variants table (thumbnail, monospace SKU link, swatch chips, server `*_display` price, stock, status badge).

### Scenario 4 — Add Mode & « Déjà existante (ignorée) »
1. On the configurable product page, click **Ajouter des variantes**.
2. Notice the existing axes are locked in Step 1. In Step 2, add size `L`, continue through Step 3 to Step 4.

- ✅ Expected:
  - Existing combinations appear in the collapsed group `N combinaison(s) déjà existante(s) — ignorées automatiquement` with the non-blocking badge **Déjà existante (ignorée)**.
  - Only the new combinations are counted in **Générer N variantes**.

### Scenario 5 — Attached Variant Context & GPSR Inheritance
1. On the configurable product's **Conformité** section, fill **Fabricant** (`Kopang SAS`) and save.
2. Click any variant's SKU link in the **Variantes** table.

- ✅ Expected:
  - Top banner displays `Variante de Hoodie P11 (KPG-P11-HOODIE)` with a **Retour au produit parent** link.
  - Under **Publication › Visible dans**, `not_visible` reads **Uniquement via le produit parent** (never « Nulle part (lien direct) »).
  - Under **Conformité (GPSR)**, empty manufacturer fields show the dashed read-only box with badge **Hérité du produit parent**, `Kopang SAS`, and a **Personnaliser pour cette variante** button.

### Scenario 6 — Manual Attach & Dissociate
1. Create a standalone **Produit simple** with the same attribute set, setting `Couleur P11 = Granit` and `Taille P11 = S`.
2. Return to `Hoodie P11` and click **Associer un produit existant**.
3. Search for the standalone product, verify its **Compatible** badge (and that incompatible products show **Combinaison déjà utilisée** or **Axe manquant** with disabled checkboxes), select it, and click **Associer 1 produit**.
4. Open the `⋯` menu on that variant row and click **Dissocier…**, then confirm.

- ✅ Expected:
  - Attaching increments the variant count; dissociating shows the explicit confirmation mentioning the SKU and preserved order history, and removes the variant from the parent without deleting it.

### Scenario 7 — Virtual Product & Multi-Type Product List & Store Swatch Settings
1. Create a **Produit virtuel** via `/admin/products/new`: verify weight is hidden, **Disponibilité** shows **Stock non suivi** by default, and the info alert explains shipping-free checkout.
2. Go to **Catalogue › Produits**: verify type badges (`Simple`, `Configurable`, `Virtuel`), **Type** filter, **Afficher les variantes** toggle, variant counts on configurables, and `À partir de …` when prices vary.
3. Go to **Configuration › Boutiques & canaux** (`/admin/settings/stores`): verify the declarative `core_catalog_swatches` section renders with the scope selector (`Réglages pour :`) so store overrides can be saved.

### Scenario 8 — Order Detail Variant Options Snapshot (`/admin/orders/:id`)
1. Place or inspect an order containing a variant of a configurable product, then open it in **Commandes › Commande** (`/admin/orders/:id`).

- ✅ Expected:
  - Under the ordered line item, the frozen variant options (`selected_options`, e.g. `Couleur : Noir · Taille : M`) render as chips directly below the product name/SKU, even if the product or options are later modified.

---

## Retest after fix

The following checks verify the PR #40 code review fixes:

1. **Preserve unsaved parent edits during variant operations (`B1`)**:
   - Open a configurable product with at least one variant, modify the **Nom** field (the save bar shows `1 modification non enregistrée`), then save axis order or dissociate/attach a variant.
   - ✅ Expected: the **Variantes** section refreshes while the unsaved **Nom** edit and save bar counter remain intact.
2. **Wizard 200-combination cap, add-mode axis locking, Step 3 validation & numeric option codes (`M1`, `M2`, `M4`, `M11`)**:
   - Open **Ajouter des variantes** on a configurable product that already has variants: verify unused axes in Step 1 are disabled with an explanation (`Les variantes existantes n'ont pas de valeur pour cet axe…`).
   - In Step 2, add an inline option with a numeric label (e.g. `38` or `2XL`): verify the generated code is `38` / `2xl` (leading digits preserved).
   - Verify selecting > 200 total combinations (including existing ones) blocks progression with `Plafond dépassé : maximum 200 combinaisons par génération, variantes existantes comprises.`.
   - In Step 3, enter an invalid price (`abc`) or select `En ligne` without a price: verify **Voir l'aperçu** is disabled with a clear French error alert.
3. **Swatch editor safety (`M5`, `M6`, `M7`)**:
   - In **Catalogue › Attributs**, open a `Pastilles visuelles` attribute, switch a color option to **Image** without uploading a file, and click **Enregistrer**: verify save is blocked with `Choisissez une image pour « … » ou revenez à Couleur / Texte.`.
   - Switch display mode to **Pastilles texte** on an attribute containing color options: verify no `#rrggbb` hex value leaks into a short-text input (a **Définir un libellé court** button is shown instead).
4. **Attached variant locked Combination & inherited withdrawal exclusion (`M9`, `M10`)**:
   - Enable **Exclure ce produit du droit de rétractation** with a legal reason on the configurable parent and save, then open an attached variant.
   - ✅ Expected: the **Combinaison** card displays the locked axis values with the dissociate-then-attach guidance, axis attributes are read-only in **Caractéristiques**, and **Conformité › Droit de rétractation** displays the inherited exclusion badge and French reason label.

---

## 4. Cleanup

Stop `npm run dev` with `Ctrl+C`. No changes were made to your working `gelyan` database.

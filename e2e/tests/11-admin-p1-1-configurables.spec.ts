import { type BrowserContext, expect as baseExpect, type Page } from '@playwright/test';

import {
  E2E,
  VIEWPORTS,
  adminApi,
  expectNoAxeViolations,
  adminTest as test,
} from '../support/env';

/**
 * Sprint P1.1b — Admin Configurable Products, Swatches, 4-Step Wizard, Attach/Dissociate & Virtual
 * Products: full business journey + axe WCAG 2.1 AA & reflow checks at 375 px and 1280 px.
 */
test.describe.configure({ mode: 'serial', timeout: 180_000 });
const expect = baseExpect.configure({ timeout: 45_000 });

const admin = (path: string) => `${E2E.apiUrl}/admin${path}`;

// Valid 1x1 PNG (67 bytes) for swatch texture upload test.
const ONE_PX_PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==',
  'base64',
);

const RUN_ID = Date.now().toString(36).slice(-5);
const COLOR_CODE = `p11_color_${RUN_ID}`;
const SIZE_CODE = `p11_size_${RUN_ID}`;
const VESTE_SKU = `KPG-P11-VESTE-${RUN_ID}`;
const VESTE_SLUG = `veste-p11-configurable-${RUN_ID}`;
const STANDALONE_SKU = `KPG-P11-STANDALONE-${RUN_ID}`;
const STANDALONE_SLUG = `veste-granit-s-autonome-${RUN_ID}`;
const VIRT_SKU = `KPG-P11-VIRT-${RUN_ID}`;
const VIRT_SLUG = `atelier-p11-virtuel-${RUN_ID}`;

let signedIn: Awaited<ReturnType<BrowserContext['storageState']>>;
let colorAttrId = '';
let sizeAttrId = '';
let defaultSetId = '';
let configurableId = '';
let attachedVariantId = '';
let virtualProductId = '';

async function expectReflow(page: Page, width: number, label: string): Promise<void> {
  const scrollWidth = await page.evaluate(() => document.documentElement.scrollWidth);
  expect(scrollWidth, `horizontal overflow on ${label}`).toBeLessThanOrEqual(width);
}

async function audit(page: Page, width: number, label: string): Promise<void> {
  await expectNoAxeViolations(page, `${label} at ${width}px`);
  await expectReflow(page, width, `${label} at ${width}px`);
}

async function signedInPage(context: BrowserContext, page: Page, width: number, height: number): Promise<void> {
  await context.addCookies(signedIn.cookies);
  await page.setViewportSize({ width, height });
}

test.beforeAll(async () => {
  const api = await adminApi();
  try {
    signedIn = await api.storageState();

    // Ensure dedicated P1.1b swatch attributes (p11_color & p11_size) exist and belong to the default attribute set.
    const setsRes = await api.get('/api/admin/v1/attribute-sets');
    expect(setsRes.ok()).toBe(true);
    const sets = ((await setsRes.json()) as { items: { id: string; code: string; name: string; items: { attribute_id: string; group_name: string; sort_order: number }[] }[] }).items;
    const defaultSet = sets[0];
    expect(defaultSet).toBeDefined();
    defaultSetId = defaultSet.id;

    const createColor = await api.post('/api/admin/v1/attributes', {
      data: {
        code: COLOR_CODE,
        data_type: 'select',
        label_i18n: { fr: 'Teinte P11', 'fr-FR': 'Teinte P11' },
        is_variant_axis: true,
        is_filterable: true,
        is_searchable: true,
        display_mode: 'visual_swatch',
        update_preview_image: true,
        show_in_product_list: true,
      },
    });
    expect(createColor.ok()).toBe(true);
    colorAttrId = ((await createColor.json()) as { id: string }).id;

    const optNoir = await api.post(`/api/admin/v1/attributes/${colorAttrId}/options`, {
      data: { code: 'noir', label_i18n: { fr: 'Noir', 'fr-FR': 'Noir' }, swatch_type: 'color', swatch_value: '#111111', sort_order: 10 },
    });
    expect(optNoir.ok()).toBe(true);

    const optGranit = await api.post(`/api/admin/v1/attributes/${colorAttrId}/options`, {
      data: { code: 'granit', label_i18n: { fr: 'Granit', 'fr-FR': 'Granit' }, swatch_type: 'color', swatch_value: '#5b665a', sort_order: 20 },
    });
    expect(optGranit.ok()).toBe(true);

    const createSize = await api.post('/api/admin/v1/attributes', {
      data: {
        code: SIZE_CODE,
        data_type: 'select',
        label_i18n: { fr: 'Format P11', 'fr-FR': 'Format P11' },
        is_variant_axis: true,
        is_filterable: true,
        display_mode: 'text_swatch',
      },
    });
    expect(createSize.ok()).toBe(true);
    sizeAttrId = ((await createSize.json()) as { id: string }).id;

    for (const [idx, code] of ['s', 'm', 'l'].entries()) {
      const optRes = await api.post(`/api/admin/v1/attributes/${sizeAttrId}/options`, {
        data: { code, label_i18n: { fr: code.toUpperCase(), 'fr-FR': code.toUpperCase() }, swatch_type: 'text', swatch_value: code.toUpperCase(), sort_order: (idx + 1) * 10 },
      });
      expect(optRes.ok()).toBe(true);
    }

    // Add both axes to the default attribute set
    const existingItems = defaultSet.items.map((item) => ({
      attribute_id: item.attribute_id,
      group_name: item.group_name,
      sort_order: item.sort_order,
    }));
    const patchSet = await api.patch(`/api/admin/v1/attribute-sets/${defaultSetId}`, {
      data: {
        name: defaultSet.name,
        items: [
          ...existingItems,
          { attribute_id: colorAttrId, group_name: 'general', sort_order: 100 },
          { attribute_id: sizeAttrId, group_name: 'general', sort_order: 110 },
        ],
      },
    });
    expect(patchSet.ok()).toBe(true);
  } finally {
    await api.dispose();
  }
});

test('Journey P1.1b — Swatch editor, configurable creation, 4-step wizard (+ Nouvelle option & add mode), attach/dissociate & virtual product', async ({ context, page }) => {
  await signedInPage(context, page, 1280, 900);

  // 1. Swatch editor: open Teinte P11, switch Granit to Image mode and upload a texture image
  await page.goto(admin('/attributes'));
  await expect(page.getByRole('button', { name: /Teinte P11/ })).toBeVisible();
  await page.getByRole('button', { name: /Teinte P11/ }).click();

  const drawer = page.getByRole('region', { name: 'Teinte P11' });
  await expect(drawer.getByText('Mode d\'affichage en boutique')).toBeVisible();
  await expect(drawer.getByText('Mettre à jour l\'image produit au clic')).toBeVisible();

  const granitGroup = drawer.getByRole('group', { name: 'Type de pastille pour Granit' });
  await granitGroup.getByRole('button', { name: 'Image' }).click();
  const fileInput = drawer.locator('input[type="file"]').first();
  await fileInput.setInputFiles({ name: 'granit.png', mimeType: 'image/png', buffer: ONE_PX_PNG });
  await expect(drawer.getByRole('button', { name: /Remplacer.*Granit/ })).toBeVisible();
  await drawer.getByRole('button', { name: 'Fermer le panneau' }).click();

  // 2. Create a configurable product via /products/new
  await page.goto(admin('/products/new'));
  await page.locator('input[name="product_type"][value="configurable"]').check();
  await expect(page.getByText('Le type ne pourra plus être modifié après la création.')).toBeVisible();
  await page.locator('#prod-name').fill('Veste P11 Configurable');
  await page.locator('#prod-sku').fill(VESTE_SKU);
  await page.locator('#prod-slug').fill(VESTE_SLUG);
  await page.locator('gelyan-admin-save-bar').getByRole('button', { name: 'Enregistrer' }).click();
  await expect(page).toHaveURL(/\/admin\/products\/[0-9a-f-]{36}$/);
  configurableId = page.url().split('/').pop()!;

  // Empty configurable shows alert & CTA
  await expect(page.getByText('Aucune variante en ligne')).toBeVisible();
  await page.getByRole('link', { name: 'Créer des variantes' }).first().click();
  await expect(page).toHaveURL(new RegExp(`/admin/products/${configurableId}/variants/wizard$`));

  // 3. Wizard Step 1 (Axes) -> Step 2 (Values + inline "+ Nouvelle option") -> Step 3 -> Step 4
  await expect(page.getByRole('heading', { level: 1, name: 'Créer des variantes' })).toBeVisible();
  // The wizard preselects the first axes of the shop: keep only Teinte P11 & Format P11.
  const axes = page.getByRole('list', { name: 'Axes éligibles' }).getByRole('listitem');
  await expect(axes.filter({ hasText: 'Teinte P11' })).toBeVisible(); // `all()` never waits for the list
  for (const other of await axes.filter({ hasNotText: 'P11' }).getByRole('checkbox').all()) await other.uncheck();
  for (const axisName of ['Teinte P11', 'Format P11']) {
    const cb = page.locator('li', { hasText: axisName }).getByRole('checkbox').first();
    if (!(await cb.isChecked())) await cb.check();
  }
  await page.getByRole('button', { name: 'Continuer' }).click();

  // Step 2: create inline option "Marine" on Teinte P11
  const colorCard = page.locator('section', { hasText: 'Teinte P11' });
  await colorCard.getByRole('button', { name: '+ Nouvelle option' }).click();
  await colorCard.getByLabel('Libellé *').fill('Marine');
  await colorCard.getByRole('button', { name: /Créer et cocher « Marine »/ }).click();
  await expect(colorCard.getByText('Marine')).toBeVisible();

  // Also check Noir & sizes S, M
  await colorCard.locator('label', { hasText: 'Noir' }).locator('input[type="checkbox"]').check();
  const sizeCard = page.locator('section', { hasText: 'Format P11' });
  await sizeCard.locator('label', { hasText: /^S$/ }).locator('input[type="checkbox"]').check();
  await sizeCard.locator('label', { hasText: /^M$/ }).locator('input[type="checkbox"]').check();

  await page.getByRole('button', { name: 'Continuer' }).click();

  // Step 3: single price 89,90 + weight 600g + active status
  await page.getByLabel('Prix de vente TTC').fill('89,90');
  await page.getByLabel("Poids d'expédition").fill('600');
  await page.getByLabel('Statut initial').selectOption('active');
  await page.getByRole('button', { name: "Voir l'aperçu" }).click();

  // Step 4: generate 4 variants
  await expect(page.getByRole('heading', { name: /Aperçu des variantes \(4 à créer\)/ })).toBeVisible();
  await page.getByRole('button', { name: 'Générer 4 variantes' }).click();
  await expect(page).toHaveURL(new RegExp(`/admin/products/${configurableId}#variants$`));
  await expect(page.getByRole('heading', { name: 'Variantes (4)' })).toBeVisible();

  // 4. Add mode: re-open wizard, add size L, verify "Déjà existante (ignorée)" appears
  await page.getByRole('link', { name: 'Ajouter des variantes' }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Ajouter des variantes' })).toBeVisible();
  await page.getByRole('button', { name: 'Continuer' }).click();
  await page.locator('section', { hasText: 'Format P11' }).locator('label', { hasText: /^L$/ }).locator('input[type="checkbox"]').check();
  await page.getByRole('button', { name: 'Continuer' }).click();
  await page.getByLabel('Prix de vente TTC').fill('89,90');
  await page.getByLabel("Poids d'expédition").fill('600');
  await page.getByRole('button', { name: "Voir l'aperçu" }).click();
  await expect(page.getByText('4 combinaison(s) déjà existante(s) — ignorées automatiquement')).toBeVisible();
  await page.locator('details', { hasText: 'déjà existante' }).locator('summary').click();
  await expect(page.getByText('Déjà existante (ignorée)').first()).toBeVisible();
  await page.getByRole('button', { name: 'Générer 2 variantes' }).click();
  await expect(page).toHaveURL(new RegExp(`/admin/products/${configurableId}#variants$`));
  await expect(page.getByRole('heading', { name: 'Variantes (6)' })).toBeVisible();

  // Grab one attached variant ID, verify locked Combinaison card and mark it out-of-stock (Rupture)
  const firstVariantHref = await page.locator('#variants tbody a').first().getAttribute('href');
  attachedVariantId = firstVariantHref!.split('/').pop()!;
  await page.goto(admin(`/products/${attachedVariantId}`));
  await expect(page.locator('#combination')).toBeVisible();
  await expect(page.getByText('Retour au produit parent')).toBeVisible();
  await page.locator('#inv-qty').fill('0');
  await page.locator('gelyan-admin-save-bar').getByRole('button', { name: 'Enregistrer' }).click();
  await expect(page.locator('gelyan-admin-save-bar').getByRole('button', { name: 'Enregistrer' })).toBeHidden();
  await page.getByRole('link', { name: 'Retour au produit parent' }).click();
  await expect(page.locator('#variants')).toContainText('Rupture');

  // 5. Create a standalone simple product with Granit + S, attach it via modal, then dissociate it
  const api = await adminApi();
  try {
    const taxRes = await api.get('/api/admin/v1/tax-classes?class_type=product');
    const taxId = ((await taxRes.json()) as { items: { id: string }[] }).items[0].id;
    const scopesRes = await api.get('/api/admin/v1/scopes');
    const storeId = ((await scopesRes.json()) as { channels: { stores: { id: string }[] }[] }).channels[0].stores[0].id;
    const standaloneRes = await api.post('/api/admin/v1/products', {
      data: {
        product_type: 'simple',
        sku: STANDALONE_SKU,
        attribute_set_id: defaultSetId,
        tax_class_id: taxId,
        status: 'draft',
        visibility: 'not_visible',
        weight_grams: 500,
        attributes: { [COLOR_CODE]: 'granit', [SIZE_CODE]: 's' },
        translations: [{ store_id: storeId, name: 'Veste Granit S Autonome', slug: STANDALONE_SLUG, attributes_i18n: {} }],
      },
    });
    expect(standaloneRes.ok()).toBe(true);
  } finally {
    await api.dispose();
  }

  await page.getByRole('button', { name: 'Associer un produit existant' }).click();
  const attachDialog = page.getByRole('dialog');
  await expect(attachDialog.getByText('Veste Granit S Autonome')).toBeVisible();
  await expect(attachDialog.getByText('Compatible', { exact: true })).toBeVisible();
  await attachDialog.getByRole('checkbox', { name: 'Associer Veste Granit S Autonome' }).check();
  await attachDialog.getByRole('button', { name: 'Associer 1 produit' }).click();
  await expect(page.getByRole('heading', { name: 'Variantes (7)' })).toBeVisible();

  // Dissociate standalone product
  await page.getByRole('button', { name: `Actions pour ${STANDALONE_SKU}` }).click();
  await page.getByRole('menuitem', { name: 'Dissocier…' }).click();
  const confirmDialog = page.getByRole('dialog');
  await expect(confirmDialog).toContainText(STANDALONE_SKU);
  await confirmDialog.getByRole('button', { name: 'Dissocier' }).click();
  await expect(page.getByRole('heading', { name: 'Variantes (6)' })).toBeVisible();

  // 6. Create a virtual product via /products/new
  await page.goto(admin('/products/new'));
  await page.locator('input[name="product_type"][value="virtual"]').check();
  await expect(page.locator('#prod-weight')).toHaveCount(0);
  await expect(page.getByText('Produit immatériel (aucune livraison requise)').first()).toBeVisible();
  await page.locator('#prod-name').fill('Atelier P11 Virtuel');
  await page.locator('#prod-sku').fill(VIRT_SKU);
  await page.locator('#prod-slug').fill(VIRT_SLUG);
  await page.locator('gelyan-admin-save-bar').getByRole('button', { name: 'Enregistrer' }).click();
  await expect(page).toHaveURL(/\/admin\/products\/[0-9a-f-]{36}$/);
  virtualProductId = page.url().split('/').pop()!;
  await expect(page.locator('#stock').getByText('Stock non suivi')).toBeVisible();

  // 7. Verify /settings/stores displays core_catalog_swatches
  await page.goto(admin('/settings/stores'));
  await expect(page.getByText(/pastilles/i).first()).toBeVisible();
});

for (const viewport of VIEWPORTS) {
  test.describe(`Admin P1.1b axe WCAG 2.1 AA + reflow — ${viewport.name}`, () => {
    test('attributes swatch editor, product creation, configurable, wizard, attach dialog, variant & virtual', async ({ context, page }) => {
      await signedInPage(context, page, viewport.width, viewport.height);

      // Attributes with swatch drawer open
      await page.goto(admin('/attributes'));
      await page.getByRole('button', { name: /Teinte P11/ }).click();
      await expect(page.getByRole('region', { name: 'Teinte P11' })).toBeVisible();
      await audit(page, viewport.width, 'attributes swatch drawer');

      // /products/new multi-type selector
      await page.goto(admin('/products/new'));
      await expect(page.getByRole('heading', { name: 'Type de produit' })).toBeVisible();
      await audit(page, viewport.width, 'product new multi-type');

      // Configurable product + attach dialog
      await page.goto(admin(`/products/${configurableId}`));
      await expect(page.getByRole('heading', { name: /Variantes \(6\)/ })).toBeVisible();
      await audit(page, viewport.width, 'product configurable');

      await page.getByRole('button', { name: 'Associer un produit existant' }).click();
      await expect(page.getByRole('dialog')).toBeVisible();
      await audit(page, viewport.width, 'attach variant dialog');
      await page.keyboard.press('Escape');

      // Wizard steps 1-4
      await page.goto(admin(`/products/${configurableId}/variants/wizard`));
      await expect(page.getByRole('heading', { name: /1\. Choisissez les axes/ })).toBeVisible();
      await audit(page, viewport.width, 'wizard step 1');

      await page.getByRole('button', { name: 'Continuer' }).click();
      await page.locator('section', { hasText: 'Teinte P11' }).getByRole('button', { name: '+ Nouvelle option' }).click();
      await audit(page, viewport.width, 'wizard step 2 inline option');

      await page.getByRole('button', { name: 'Continuer' }).click();
      await expect(page.locator('summary', { hasText: 'Images' })).toBeVisible();
      await audit(page, viewport.width, 'wizard step 3');

      await page.getByRole('button', { name: "Voir l'aperçu" }).click();
      await expect(page.getByRole('heading', { name: /Aperçu des variantes/ })).toBeVisible();
      await audit(page, viewport.width, 'wizard step 4');

      // Attached variant page
      await page.goto(admin(`/products/${attachedVariantId}`));
      await expect(page.getByText('Retour au produit parent')).toBeVisible();
      await audit(page, viewport.width, 'attached variant');

      // Virtual product page
      await page.goto(admin(`/products/${virtualProductId}`));
      await expect(page.locator('#stock').getByText('Stock non suivi')).toBeVisible();
      await audit(page, viewport.width, 'virtual product');
    });
  });
}

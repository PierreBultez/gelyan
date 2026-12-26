import { expect as baseExpect, type APIRequestContext, type Page } from '@playwright/test';

import { PLAID } from '../support/catalog';
import { adminApi, E2E, expectNoAxeViolations, adminTest as test, VIEWPORTS } from '../support/env';

test.describe.configure({ timeout: 120_000 });
const expect = baseExpect.configure({ timeout: 65_000 });

let signedIn: Awaited<ReturnType<APIRequestContext['storageState']>>;
let product: { id: string; name: string };

test.beforeAll(async () => {
  const admin = await adminApi();
  try {
    signedIn = await admin.storageState();
    const response = await admin.get(`/api/admin/v1/products?q=${PLAID.sku}`);
    expect(response.ok()).toBe(true);
    const { items } = await response.json() as { items: { id: string; name: string }[] };
    expect(items.length).toBeGreaterThan(0);
    product = items[0];
  } finally {
    await admin.dispose();
  }
});

test.beforeEach(async ({ context }) => {
  await context.addCookies(signedIn.cookies);
});

async function navigateFromSidebar(page: Page, name: string): Promise<void> {
  const open = page.getByRole('button', { name: 'Ouvrir la navigation' });
  if (await open.isVisible()) await open.click();
  await page.getByRole('navigation', { name: /Navigation principale/ }).getByRole('link', { name, exact: true }).click();
}

const catalogBreadcrumb = (page: Page) => page.getByRole('navigation', { name: "Fil d'Ariane" });

async function checkPage(page: Page, path: string, heading: string, width: number): Promise<void> {
  await expect(page).toHaveURL(new RegExp(`/admin/${path}$`));
  await expect(page.getByRole('heading', { level: 1, name: heading })).toBeVisible();
  await expectNoAxeViolations(page, `${path} at ${width}px`);
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width);
}

for (const viewport of VIEWPORTS) {
  test(`Catalog pages reflow and pass axe · ${viewport.name}`, async ({ page }) => {
    await page.setViewportSize({ width: viewport.width, height: viewport.height });
    await page.goto(`${E2E.apiUrl}/admin/products`);
    const productTable = page.getByRole('table', { name: 'Produits' });
    await expect(productTable).toBeVisible();
    await checkPage(page, 'products', 'Produits', viewport.width);

    await page.getByRole('link', { name: 'Nouveau produit' }).click();
    await expect(page.getByText('Enregistrez le brouillon pour ajouter des images')).toBeVisible();
    await checkPage(page, 'products/new', 'Nouveau produit', viewport.width);

    await catalogBreadcrumb(page).getByRole('link', { name: 'Produits' }).click();
    await page.getByRole('searchbox', { name: 'Rechercher un produit' }).fill(PLAID.sku);
    await productTable.getByRole('link', { name: product.name, exact: true }).click();
    await expect(page.getByText('Historique des prix', { exact: true })).toBeVisible();
    await checkPage(page, `products/${product.id}`, product.name, viewport.width);
    await page.locator('#stock').evaluate((section) => section.scrollIntoView({ block: 'start' }));
    await expect(page.getByRole('navigation', { name: 'Sections de la fiche produit' })
      .getByRole('link', { name: 'Stock', exact: true })).toHaveAttribute('aria-current', 'true');

    await navigateFromSidebar(page, 'Catégories');
    await expect(page.getByRole('tree', { name: 'Arborescence' })).toBeVisible();
    await checkPage(page, 'categories', 'Catégories', viewport.width);

    await navigateFromSidebar(page, 'Attributs');
    await expect(page.getByRole('table', { name: 'Attributs' })).toBeVisible();
    await checkPage(page, 'attributes', 'Attributs', viewport.width);
    const create = page.getByRole('button', { name: 'Nouvel attribut' });
    await create.click();
    const editor = page.getByRole('region', { name: 'Nouvel attribut' });
    await expect(editor).toBeVisible();
    await expectNoAxeViolations(page, `attribute editor ${viewport.name}`);
    const close = editor.getByRole('button', { name: 'Fermer le panneau' });
    await close.focus();
    await page.keyboard.press('Shift+Tab');
    await expect(editor.getByRole('button', { name: 'Enregistrer' })).toBeDisabled();
    await expect(editor.getByLabel('Code de la valeur (facultatif)', { exact: true })).toBeFocused();
    await page.keyboard.press('Tab');
    await expect(close).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(create).toBeFocused();
  });
}

test('product filters use URL history and dirty navigation requires confirmation', async ({ page }) => {
  await page.goto(`${E2E.apiUrl}/admin/products`);
  await page.getByRole('tab', { name: /À compléter/ }).click();
  await expect(page).toHaveURL(/view=needs_completion/);
  await page.getByRole('searchbox', { name: 'Rechercher un produit' }).fill('aucun-produit-e2e');
  await expect(page).toHaveURL(/q=aucun-produit-e2e/);
  await expect(page.getByText(/Aucun produit trouvé pour/)).toContainText('aucun-produit-e2e');
  await page.goBack();
  await expect(page.getByRole('searchbox')).toHaveValue('');
  await page.getByRole('link', { name: 'Nouveau produit' }).click();
  await page.getByLabel('Nom', { exact: true }).fill('Brouillon non enregistré');
  await catalogBreadcrumb(page).getByRole('link', { name: 'Produits' }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByText('Quitter sans enregistrer ?')).toBeVisible();
  await dialog.getByRole('button', { name: 'Rester sur la page' }).click();
  await expect(page.getByLabel('Nom', { exact: true })).toHaveValue('Brouillon non enregistré');
});

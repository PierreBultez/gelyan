import { type APIRequestContext, type Page, expect as baseExpect, test } from '@playwright/test';

import { HOODIE, LAUNDRY, PLAID } from '../support/catalog';
import { E2E, VIEWPORTS, adminApi, dismissCookieNotice, expectNoAxeViolations } from '../support/env';

/** Price per litre, kilogram or metre: product cards (category, search, home, « À porter avec ») and search suggestions. */
test.describe.configure({ timeout: 120_000 });
const expect = baseExpect.configure({ timeout: 20_000 });

const SOAP = LAUNDRY.slug;
const PLAID_PATH = `/p/${PLAID.slug}`;

let api: APIRequestContext;

test.beforeAll(async () => {
  api = await adminApi();
});
test.afterAll(async () => {
  await api.dispose();
});

/** By path: other specs create products that share a name. */
const cardOf = (page: Page, path: string) =>
  page.locator('kp-product-card').filter({ has: page.locator(`.kp-card__title a[href^="/p/${path}"]`) });

/** The card shows a price and its unit price, both inside the card. */
async function expectUnitPrice(page: Page, path: string, unit: RegExp): Promise<void> {
  const card = cardOf(page, path);
  const line = card.getByTestId('unit-price');
  await expect(line).toHaveText(unit);
  await line.scrollIntoViewIfNeeded();
  const [inner, outer] = [(await line.boundingBox())!, (await card.boundingBox())!];
  expect(inner.x + inner.width).toBeLessThanOrEqual(outer.x + outer.width);
  expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0);
}

const PER_LITRE = /^soit \d+,\d{2}\s€ \/ l$/;

for (const viewport of VIEWPORTS) {
  test(`cards show the price per litre, not per piece (${viewport.name})`, async ({ page }) => {
    await dismissCookieNotice(page);
    await page.setViewportSize(viewport);

    await page.goto(`/c/${LAUNDRY.category}`, { waitUntil: 'networkidle' });
    await expectUnitPrice(page, SOAP, PER_LITRE);
    await expectNoAxeViolations(page, `category with a unit price ${viewport.name}`);

    await page.goto(`/recherche?q=${LAUNDRY.search}`, { waitUntil: 'networkidle' });
    await expectUnitPrice(page, SOAP, PER_LITRE);

    await page.goto(`/c/${HOODIE.category}`, { waitUntil: 'networkidle' });
    await expect(page.locator('kp-product-card').first()).toBeVisible();
    await expect(page.getByTestId('unit-price')).toHaveCount(0);
  });
}

for (const viewport of VIEWPORTS) {
  test(`search suggestions show the price per litre, not per piece (${viewport.name})`, async ({ page }) => {
    await dismissCookieNotice(page);
    await page.setViewportSize(viewport);
    await page.goto('/', { waitUntil: 'networkidle' });
    const search = page.getByRole('combobox', { name: 'Rechercher un produit' }).filter({ visible: true }).first();

    await search.fill(LAUNDRY.search);
    const soap = page.locator(`[role=option][href="/p/${SOAP}"]`);
    await expect(soap).toContainText(/11,00\s€/);
    const line = soap.getByTestId('suggestion-unit-price');
    await expect(line).toHaveText(/^soit 22,00\s€ \/ l$/);
    // On one line, inside the suggestion, and the page does not scroll sideways.
    const [inner, outer] = [(await line.boundingBox())!, (await soap.boundingBox())!];
    expect(inner.height).toBeLessThan(24);
    expect(inner.x).toBeGreaterThanOrEqual(outer.x);
    expect(inner.x + inner.width).toBeLessThanOrEqual(outer.x + outer.width);
    expect(inner.y + inner.height).toBeLessThanOrEqual(outer.y + outer.height);
    expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0);
    await expectNoAxeViolations(page, `suggestions with a unit price ${viewport.name}`);
    // The highlighted suggestion has another background.
    await search.press('ArrowDown');
    await expect(page.locator('[role=option].is-active')).toHaveCount(1);
    await expectNoAxeViolations(page, `highlighted suggestion ${viewport.name}`);

    await search.fill(PLAID.search);
    await expect(page.locator(`[role=option][href="${PLAID_PATH}"]`)).toBeVisible();
    await expect(page.getByTestId('suggestion-unit-price')).toHaveCount(0);
  });
}

test('the home page and « À porter avec » show it too', async ({ page }) => {
  await dismissCookieNotice(page);
  const home = await (await api.get(`${E2E.apiUrl}/api/store/v1/home`)).json();
  const shown = home.new_products.products.find((product: any) => product.product_type === 'simple');
  const productUrl = `/api/admin/v1/products/${shown.id}`;
  const before = await (await api.get(productUrl)).json();
  const plaid = await (await api.get(`${E2E.apiUrl}/api/store/v1/resolve?path=${PLAID.slug}`)).json();
  const linksUrl = `/api/admin/v1/products/${plaid.product.id}/links`;
  const soap = (await (await api.get(`/api/admin/v1/products?q=${LAUNDRY.sku}`)).json()).items[0];
  try {
    const patch = await api.patch(productUrl, { data: { unit_measure: 'kg', unit_quantity: '0.5' } });
    expect(patch.ok(), await patch.text()).toBe(true);
    const put = await api.put(linksUrl, { data: { linked_product_ids: [soap.id] } });
    expect(put.ok(), await put.text()).toBe(true);
    for (const viewport of VIEWPORTS) {
      await page.setViewportSize(viewport);
      await page.goto('/', { waitUntil: 'networkidle' });
      await expectUnitPrice(page, shown.path, /^soit [\d\s]+,\d{2}\s€ \/ kg$/);
      await page.goto(PLAID_PATH, { waitUntil: 'networkidle' });
      await expectUnitPrice(page, SOAP, PER_LITRE);
    }
  } finally {
    await api.put(linksUrl, { data: { linked_product_ids: [] } });
    await api.patch(productUrl, {
      data: { unit_measure: before.unit_measure ?? null, unit_quantity: before.unit_quantity ?? null },
    });
  }
});

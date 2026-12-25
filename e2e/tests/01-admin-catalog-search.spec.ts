import { expect, test } from '@playwright/test';

import { CAP, SMALL_DEPARTMENT } from '../support/catalog';
import { E2E, dismissCookieNotice } from '../support/env';

test.describe.configure({ mode: 'serial' });

const SKU = 'KPG-E2E-BEANIE';
const SLUG = 'bonnet-torv-e2e';
const NAME = 'Bonnet Torv E2E en mérinos';

test('Admin: create an active product in the Angular back-office', async ({ page }) => {
  await page.goto(`${E2E.apiUrl}/admin/`);
  await page.locator('#admin-email').fill(E2E.owner.email);
  await page.locator('#admin-password').fill(E2E.owner.password);
  await page.getByRole('button', { name: 'Se connecter' }).click();
  await expect(page).not.toHaveURL(/login/);

  await page.goto(`${E2E.apiUrl}/admin/products/new`);
  await page.locator('#prod-sku').fill(SKU);
  await page.locator('#prod-slug').fill(SLUG);
  await page.locator('#prod-name').fill(NAME);
  await page.locator('#prod-short-desc').fill('Bonnet côtelé, laine mérinos.');
  await page.locator('#prod-status').selectOption('active');
  // An active physical product must carry a shipping weight (> 0 g).
  await page.locator('#prod-weight').fill('180');
  await page.getByRole('button', { name: 'Ajouter une catégorie' }).click();
  await page.getByRole('menuitem', { name: SMALL_DEPARTMENT.name, exact: true }).click();

  await page.locator('#init-price').fill('31.90');
  await page.locator('#inv-qty').fill('25');

  await page.getByRole('region', { name: 'Modifications non enregistrées' }).getByRole('button', { name: 'Enregistrer' }).click();
  // On success the editor navigates to the new product (edit mode).
  await expect(page).toHaveURL(/\/admin\/products\/[0-9a-f-]{36}$/);
  await expect(page.getByRole('heading', { level: 1, name: NAME })).toBeVisible();
  await expect(page.getByText(`SKU ${SKU}`, { exact: true })).toBeVisible();
  await expect(page.getByText('En ligne', { exact: true }).first()).toBeVisible();
});

test('Storefront: the new product is server-rendered (SSR) with cache headers and JSON-LD', async ({ request }) => {
  const response = await request.get(`/p/${SLUG}`, { headers: { Accept: 'text/html' } });
  expect(response.status()).toBe(200);
  const html = await response.text();
  expect(html).toContain(NAME);
  expect(html).toContain('31,90 €');
  expect(html).toContain('"@type":"Product"');
  expect(html).toContain('"@type":"BreadcrumbList"');
  expect(response.headers()['cache-control']).toBe('public, max-age=60, s-maxage=300, stale-while-revalidate=600');
  expect(response.headers()['set-cookie']).toBeUndefined();

  const etag = response.headers()['etag'];
  expect(etag).toMatch(/^W\/".+"$/);
  const revalidated = await request.get(`/p/${SLUG}`, { headers: { Accept: 'text/html', 'If-None-Match': etag! } });
  expect(revalidated.status()).toBe(304);

  // Cookieless, cacheable /resolve (never no-store / private / Set-Cookie).
  const resolve = await request.get(`/api/store/v1/resolve?path=${SLUG}`);
  expect(resolve.headers()['cache-control'] ?? '').not.toMatch(/no-store|private/);
  expect(resolve.headers()['set-cookie']).toBeUndefined();
});

test('Storefront: SSR category navigation and Meilisearch CE instant search', async ({ page }) => {
  await dismissCookieNotice(page);
  await page.goto('/');
  await page.getByRole('navigation', { name: 'Navigation principale' }).getByRole('link', { name: SMALL_DEPARTMENT.name }).click();
  await expect(page.getByRole('heading', { level: 1, name: SMALL_DEPARTMENT.name })).toBeVisible();
  // P1.4f freshness contract (spec §9): category membership comes from the asynchronous
  // search index, so the new product appears after its job. This wait is explicit and
  // accepted; if the job never catches up, the product stays absent and the test fails.
  await expect(async () => {
    await page.reload();
    await expect(page.getByRole('link', { name: NAME })).toBeVisible({ timeout: 2_000 });
  }).toPass({ timeout: 30_000 });

  // Typo-tolerant French search through GET /api/store/v1/search (never Meilisearch from the browser).
  const search = page.getByRole('combobox', { name: 'Rechercher un produit' });
  await search.fill(CAP.typo);
  const option = page.getByRole('option', { name: new RegExp(CAP.name) });
  await expect(option).toBeVisible();
  await search.press('ArrowDown');
  await search.press('Enter');
  await expect(page).toHaveURL(new RegExp(`/p/${CAP.slug}$`));
  await expect(page.getByRole('heading', { level: 1 })).toContainText(CAP.name);

  // The product created in the Admin is indexed by the async worker.
  await expect(async () => {
    await search.fill('');
    await search.fill('Torv E2E');
    await expect(page.getByRole('option', { name: new RegExp(NAME) })).toBeVisible({ timeout: 2_000 });
  }).toPass({ timeout: 30_000 });
});

import { expect, test } from '@playwright/test';

import { adminApi, dismissCookieNotice, storeContext } from '../support/env';

test.describe.configure({ mode: 'serial' });

interface TreeNode {
  id: string;
  slug?: string;
  name?: string;
  children?: TreeNode[];
}

function flatten(nodes: TreeNode[], depth = 0, parent: string | null = null): (TreeNode & { depth: number; parent: string | null })[] {
  return nodes.flatMap((n) => [{ ...n, depth, parent }, ...flatten(n.children ?? [], depth + 1, n.id)]);
}

test('Slug rename answers HTTP 301 to the new canonical product URL (SSR + client)', async ({ request, page }) => {
  const admin = await adminApi();
  const { storeId } = await storeContext();
  const list = await (await admin.get('/api/admin/v1/products?q=KPG-E2E-BEANIE')).json();
  const product = (list.items as { id: string; sku: string }[]).find((p) => p.sku === 'KPG-E2E-BEANIE');
  expect(product, 'product created by 01-admin-catalog-search').toBeDefined();
  const patch = await admin.patch(`/api/admin/v1/products/${product!.id}`, {
    data: { translations: [{ store_id: storeId, name: 'Bonnet Torv E2E en mérinos', slug: 'bonnet-torv-merinos-e2e' }] },
  });
  expect(patch.status()).toBe(200);
  await admin.dispose();

  const old = await request.get('/p/bonnet-torv-e2e', { maxRedirects: 0, headers: { Accept: 'text/html' } });
  expect(old.status()).toBe(301);
  expect(old.headers()['location']).toBe('/p/bonnet-torv-merinos-e2e');
  expect(old.headers()['cache-control']).toBe('public, max-age=3600');

  await dismissCookieNotice(page);
  await page.goto('/p/bonnet-torv-e2e');
  await expect(page).toHaveURL(/\/p\/bonnet-torv-merinos-e2e$/);
  await expect(page.getByRole('heading', { level: 1 })).toContainText('Bonnet Torv E2E');
});

test('Category move answers HTTP 301 for the moved category (ltree path rewritten)', async ({ request }) => {
  const admin = await adminApi();
  const { storeId } = await storeContext();
  const tree = await (await admin.get(`/api/admin/v1/categories/tree?store_id=${storeId}`)).json();
  const nodes = flatten((tree.items ?? tree.roots ?? tree) as TreeNode[]);
  const root = nodes.find((n) => n.depth === 0)!;
  const shoes = nodes.find((n) => n.slug === 'chaussures')!;
  expect(shoes.parent).not.toBe(root.id);

  const move = await admin.post(`/api/admin/v1/categories/${shoes.id}/move`, {
    data: { store_id: storeId, new_parent_id: root.id },
  });
  expect(move.status()).toBe(200);
  await admin.dispose();

  const old = await request.get('/c/vetements/chaussures', { maxRedirects: 0, headers: { Accept: 'text/html' } });
  expect(old.status()).toBe(301);
  expect(old.headers()['location']).toBe('/c/chaussures');
  const moved = await request.get('/c/chaussures', { headers: { Accept: 'text/html' } });
  expect(moved.status()).toBe(200);
  expect(await moved.text()).toContain('Chaussure Toile');
});

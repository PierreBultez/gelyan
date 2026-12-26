import { expect, test } from '@playwright/test';

import { CAP, LOOKBOOK } from '../support/catalog';
import { E2E, adminApi, dismissCookieNotice, storeContext } from '../support/env';

const SKU = LOOKBOOK.sku;
const OLD_SLUG = LOOKBOOK.slug;
const NEW_SLUG = `${LOOKBOOK.slug}-e2e`;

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
  // Self-contained: renames a demo product (the lookbook, used by no other spec).
  const admin = await adminApi();
  const { storeId } = await storeContext();
  const resolved = await (await request.get(`${E2E.apiUrl}/api/store/v1/resolve?path=${OLD_SLUG}`)).json();
  const name = resolved.product.name as string;
  const list = await (await admin.get(`/api/admin/v1/products?q=${SKU}`)).json();
  const product = (list.items as { id: string; sku: string }[]).find((p) => p.sku === SKU);
  expect(product, 'demo lookbook').toBeDefined();
  const patch = await admin.patch(`/api/admin/v1/products/${product!.id}`, {
    data: { translations: [{ store_id: storeId, name, slug: NEW_SLUG }] },
  });
  expect(patch.status()).toBe(200);
  await admin.dispose();

  const old = await request.get(`/p/${OLD_SLUG}`, { maxRedirects: 0, headers: { Accept: 'text/html' } });
  expect(old.status()).toBe(301);
  expect(old.headers()['location']).toBe(`/p/${NEW_SLUG}`);
  expect(old.headers()['cache-control']).toBe('public, max-age=3600');

  await dismissCookieNotice(page);
  await page.goto(`/p/${OLD_SLUG}`);
  await expect(page).toHaveURL(new RegExp(`/p/${NEW_SLUG}$`));
  await expect(page.getByRole('heading', { level: 1 })).toContainText(name);
});

test('Category move answers HTTP 301 for the moved category (ltree path rewritten)', async ({ request }) => {
  const admin = await adminApi();
  const { storeId } = await storeContext();
  const tree = await (await admin.get(`/api/admin/v1/categories/tree?store_id=${storeId}`)).json();
  const nodes = flatten((tree.items ?? tree.roots ?? tree) as TreeNode[]);
  const root = nodes.find((n) => n.depth === 0)!;
  const moving = nodes.find((n) => n.slug === CAP.categorySlug)!;
  expect(moving.parent).not.toBe(root.id);

  const move = await admin.post(`/api/admin/v1/categories/${moving.id}/move`, {
    data: { store_id: storeId, new_parent_id: root.id },
  });
  expect(move.status()).toBe(200);
  await admin.dispose();

  const old = await request.get(`/c/${CAP.category}`, { maxRedirects: 0, headers: { Accept: 'text/html' } });
  expect(old.status()).toBe(301);
  expect(old.headers()['location']).toBe(`/c/${CAP.categorySlug}`);
  const moved = await request.get(`/c/${CAP.categorySlug}`, { headers: { Accept: 'text/html' } });
  expect(moved.status()).toBe(200);
  expect(await moved.text()).toContain(CAP.name);
});

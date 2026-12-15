import { readFileSync } from 'node:fs';
import { join } from 'node:path';

import { expect as baseExpect, type APIRequestContext, type Page } from '@playwright/test';

import { adminApi, E2E, expectNoAxeViolations, adminTest as test, VIEWPORTS } from '../support/env';

/**
 * Sprint P1.4d — product CSV import, through the four Admin steps (Fichiers → Correspondances →
 * Vérification → Import), keyboard-driven, with axe on every step at 375 and 1280 px.
 * The CSV and the ZIP are built here from original values: no real export is involved.
 */
test.describe.configure({ mode: 'serial', timeout: 240_000 });
test.use({ actionTimeout: 25_000 });
const expect = baseExpect.configure({ timeout: 60_000 });

const COLUMNS = [
  'sku', 'store_view_code', 'attribute_set_code', 'product_type', 'categories', 'product_websites',
  'name', 'description', 'weight', 'product_online', 'tax_class_name', 'visibility', 'price',
  'url_key', 'base_image', 'qty', 'is_in_stock',
] as const;

type Row = Partial<Record<(typeof COLUMNS)[number], string>>;

function csvCell(value: string): string {
  return /[",\r\n]/.test(value) ? `"${value.replaceAll('"', '""')}"` : value;
}

function csvOf(rows: Row[]): Buffer {
  const lines = [COLUMNS.join(','), ...rows.map((r) => COLUMNS.map((c) => csvCell(r[c] ?? '')).join(','))];
  return Buffer.from(`${lines.join('\n')}\n`, 'utf8');
}

function product(sku: string, name: string, price: string, extra: Row = {}): Row {
  return {
    sku,
    attribute_set_code: 'Accessoires',
    product_type: 'simple',
    categories: 'Racine e2e/Import e2e',
    product_websites: 'base',
    name,
    description: '<p>Coton <strong>épais</strong>, lavable.</p><script>alert(1)</script>',
    weight: '0.3',
    product_online: '1',
    tax_class_name: 'Taxable e2e',
    visibility: 'Catalogue, Recherche',
    price,
    url_key: sku.toLowerCase(),
    qty: '7.0000',
    is_in_stock: '1',
    ...extra,
  };
}

const RUN = Date.now().toString(36).toUpperCase();
const SKUS = [`E2E-IMP-${RUN}-A`, `E2E-IMP-${RUN}-B`, `E2E-IMP-${RUN}-C`];
const CSV = csvOf([
  product(SKUS[0], 'Torchon granit e2e', '12.900000', { base_image: '/e/2/torchon.png' }),
  { sku: SKUS[0], store_view_code: 'fr', name: 'Torchon granit (vue FR)' },
  product(SKUS[1], 'Tablier granit e2e', '29.000000', { base_image: '/e/2/torchon.png' }),
  // Line 5: an image missing from the ZIP → warning with its line number; imported without it.
  product(SKUS[2], 'Sac e2e', '15.000000', { base_image: '/z/z/absente.png' }),
]);

// --- A minimal stored ZIP (no compression), enough for the importer's reader. ---------------------
const CRC_TABLE = Array.from({ length: 256 }, (_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});
function crc32(data: Buffer): number {
  let c = 0xffffffff;
  for (const byte of data) c = CRC_TABLE[(c ^ byte) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}
function storedZip(entries: { name: string; data: Buffer }[]): Buffer {
  const locals: Buffer[] = [];
  const centrals: Buffer[] = [];
  let offset = 0;
  for (const { name, data } of entries) {
    const fileName = Buffer.from(name, 'utf8');
    const crc = crc32(data);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(0x0800, 6); // UTF-8 names
    local.writeUInt16LE(0, 8); // stored
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(data.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(fileName.length, 26);
    locals.push(local, fileName, data);
    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(0x0800, 8);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(data.length, 20);
    central.writeUInt32LE(data.length, 24);
    central.writeUInt16LE(fileName.length, 28);
    central.writeUInt32LE(offset, 42);
    centrals.push(central, fileName);
    offset += 30 + fileName.length + data.length;
  }
  const directory = Buffer.concat(centrals);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(entries.length, 8);
  end.writeUInt16LE(entries.length, 10);
  end.writeUInt32LE(directory.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...locals, directory, end]);
}

const PICTURE = readFileSync(join(__dirname, '../../apps/storefront-angular/public/icon-192.png'));
const ZIP = storedZip([
  { name: 'catalog/product/e/2/torchon.png', data: PICTURE },
  { name: 'catalog/product/cache/1/e/2/torchon.png', data: PICTURE },
]);

let signedIn: Awaited<ReturnType<APIRequestContext['storageState']>>;

test.beforeAll(async () => {
  const admin = await adminApi();
  try {
    signedIn = await admin.storageState();
    // Never leave an earlier open import in the way (one open import at a time).
    const list = (await (await admin.get('/api/admin/v1/catalog-imports?limit=20')).json()) as {
      items: { id: string; status: string }[];
    };
    for (const item of list.items) {
      if (!['completed', 'completed_with_errors', 'failed', 'canceled', 'importing'].includes(item.status)) {
        await admin.post(`/api/admin/v1/catalog-imports/${item.id}/cancel`);
      }
    }
  } finally {
    await admin.dispose();
  }
});

test.beforeEach(async ({ context }) => {
  await context.addCookies(signedIn.cookies);
});

async function press(page: Page, name: string | RegExp): Promise<void> {
  const button = page.getByRole('button', { name });
  await button.focus();
  await page.keyboard.press('Enter');
}

async function checkStep(page: Page, step: string, label: string, width: number): Promise<void> {
  await expect(page.getByRole('heading', { level: 2, name: step, exact: true })).toBeVisible();
  await expect(page.getByRole('list', { name: "Étapes de l'import" }).locator('[aria-current="step"]')).toContainText(step);
  await expectNoAxeViolations(page, `${label} at ${width}px`);
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width);
}

const desktop = VIEWPORTS.find((v) => v.width === 1280)!;
const mobile = VIEWPORTS.find((v) => v.width === 375)!;

test(`I6 — four steps, keyboard only, axe clean · ${desktop.name}`, async ({ page }) => {
  await page.setViewportSize({ width: desktop.width, height: desktop.height });
  await page.goto(`${E2E.apiUrl}/admin/products`);
  await page
    .getByRole('navigation', { name: /Navigation principale/ })
    .getByRole('link', { name: 'Import CSV', exact: true })
    .click();
  await expect(page).toHaveURL(/\/admin\/catalog\/import$/);
  await expect(page.getByRole('heading', { level: 1, name: 'Importer des produits depuis Magento' })).toBeVisible();
  await checkStep(page, 'Fichiers', 'import step 1', desktop.width);

  // Step 1 — files.
  await page.getByLabel('Export produits (CSV)').setInputFiles({ name: 'export.csv', mimeType: 'text/csv', buffer: CSV });
  await page.getByLabel('Images (ZIP, facultatif)').setInputFiles({ name: 'images.zip', mimeType: 'application/zip', buffer: ZIP });
  await press(page, 'Envoyer et analyser');

  // Step 2 — mappings (native selects, driven from the keyboard).
  await checkStep(page, 'Correspondances', 'import step 2', desktop.width);
  const selects = page.locator('select[id^="map-"]');
  await expect(selects).toHaveCount(5);
  for (const id of await selects.evaluateAll((all) => all.map((s) => s.id))) {
    const select = page.locator(`#${id}`);
    await select.focus();
    await page.keyboard.press('ArrowDown'); // first real target after « — Choisir — »
    await expect(select).not.toHaveValue('');
  }
  await expect(page.getByText('à choisir')).toHaveCount(0);
  await page.locator('#opt-prices').focus();
  await page.keyboard.press('ArrowDown'); // HT → still a valid choice, then back to TTC
  await page.keyboard.press('ArrowUp');
  await press(page, 'Vérifier le fichier');

  // Step 3 — dry run.
  await expect(page.getByTestId('check-counts')).toBeVisible();
  await checkStep(page, 'Vérification', 'import step 3', desktop.width);
  const counts = page.getByTestId('check-counts');
  await expect(counts).toContainText('À créer');
  await expect(page.getByRole('table', { name: /Prix importés/ })).toContainText(SKUS[0]);
  const report = page.getByRole('table', { name: "Lignes du rapport d'import" });
  await expect(report).toContainText('absente du ZIP');
  await expect(report).not.toContainText('image_not_found');

  // Step 4 — apply.
  await press(page, /Importer 3 produits/);
  await expect(page.getByText(/Terminé/).first()).toBeVisible();
  await checkStep(page, 'Import', 'import step 4', desktop.width);
  await expect(page.getByTestId('import-counts')).toContainText('3');

  // Report: severity filter and CSV download (BOM, line numbers).
  await press(page, 'Avertissements');
  await expect(page.getByRole('button', { name: 'Avertissements' })).toHaveAttribute('aria-pressed', 'true');
  const warnings = page.getByRole('table', { name: "Lignes du rapport d'import" });
  // Wait for the filtered page: the rows of « Tout » stay until its response arrives.
  await expect(warnings.getByRole('row').filter({ hasText: 'Information' })).toHaveCount(0);
  const missingImage = warnings.getByRole('row').filter({ hasText: SKUS[2] });
  await expect(missingImage).toHaveCount(1);
  await expect(missingImage).toContainText('Avertissement');
  await expect(missingImage).toContainText('absente du ZIP');
  await expect(missingImage.getByRole('cell').first()).toHaveText('5');
  const downloadPromise = page.waitForEvent('download');
  await press(page, 'Télécharger le rapport (CSV)');
  const download = await downloadPromise;
  const text = readFileSync(await download.path(), 'utf8');
  expect(text.startsWith('﻿')).toBe(true);
  expect(text).toContain(SKUS[2]);

  // The created product opens from the summary; its description was sanitized.
  await page.getByText(/Produits créés/).click();
  await page.getByRole('link', { name: SKUS[0] }).click();
  await expect(page).toHaveURL(/\/admin\/products\/[0-9a-f-]+$/);

  const admin = await adminApi();
  try {
    const found = (await (await admin.get(`/api/admin/v1/products?q=${SKUS[0]}`)).json()) as {
      items: { id: string; status: string }[];
    };
    expect(found.items[0]?.status).toBe('active');
  } finally {
    await admin.dispose();
  }
  const storefront = await page.context().newPage();
  await storefront.goto(`${E2E.storeUrl}/p/${SKUS[0].toLowerCase()}`);
  await expect(storefront.getByRole('heading', { level: 1 })).toContainText('Torchon granit');
  expect(await storefront.locator('script', { hasText: 'alert(1)' }).count()).toBe(0);
  await storefront.close();
});

test(`I6 — history and resume entry point stay usable · ${mobile.name}`, async ({ page }) => {
  await page.setViewportSize({ width: mobile.width, height: mobile.height });
  await page.goto(`${E2E.apiUrl}/admin/catalog/import`);
  await checkStep(page, 'Fichiers', 'import step 1', mobile.width);
  const history = page.getByRole('region', { name: 'Imports récents', exact: true });
  await expect(history).toContainText('Terminé');
  // Newest first: open the most recent import (earlier runs may have left others).
  await history.getByRole('button', { name: /Voir.*l’import du/ }).first().focus();
  await page.keyboard.press('Enter');
  await checkStep(page, 'Import', 'finished import', mobile.width);
  await press(page, 'Nouvel import');
  await expect(page.getByRole('heading', { level: 2, name: 'Fichiers', exact: true })).toBeFocused();
});

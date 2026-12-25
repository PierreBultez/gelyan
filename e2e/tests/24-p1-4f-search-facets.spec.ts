import { type ChildProcess, spawn } from 'node:child_process';
import { resolve } from 'node:path';

import { expect as baseExpect, type Locator, type Page, test } from '@playwright/test';

import { CAP, PULLS, ROLL_NECK } from '../support/catalog';
import { E2E, VIEWPORTS, adminApi, adminTest, dismissCookieNotice, expectNoAxeViolations } from '../support/env';

/**
 * Sprint P1.4f — storefront search page and faceted navigation (spec S1–S7 at browser level):
 * - S1 OR inside a filter, AND between filters, disjunctive counts, the configurable listed once;
 * - S2 price bounds from the facet statistics (inclusive), fields linked to the slider;
 * - S3 shared filtered URL rendered by SSR (`noindex, follow`, canonical to the plain category,
 *   canonical 301 of reordered parameters, public cookieless cache);
 * - S4 an Admin synonym changes the search results after the reindex job;
 * - S5 a second API whose Meilisearch is unreachable: the category falls back to SQL without
 *   filters, the search page shows its message, never a 500;
 * - S6 axe WCAG 2.1 AA at 375 and 1280 px, keyboard filtering in the mobile dialog, focus return,
 *   count announced; header instant search keeps working and opens the results page.
 * - S7 hostile parameter values never break the page (proptests and HTTP tests cover the rest).
 */
test.describe.configure({ mode: 'serial', timeout: 180_000 });
test.use({ actionTimeout: 20_000 });
const expect = baseExpect.configure({ timeout: 20_000 });

const LISTING = `/c/${PULLS.category}`;
const { rollNeck: ROLL, vest: VEST, cable: CABLE, cardigan: CARDIGAN, jacquard: JACQUARD, mohair: MOHAIR } = PULLS;
const names = (...products: { name: string }[]) => products.map((product) => product.name).sort();

test.beforeAll(async ({ playwright }) => {
  // Two cases the demo shop does not have: archived variants (no black in XS), and a product
  // listed in its category but never in search results.
  const api = await adminApi();
  const shop = await playwright.request.newContext({ baseURL: E2E.apiUrl });
  try {
    for (const [sku, change] of [
      [`${ROLL.sku}-NOIR-XS`, { status: 'archived' }],
      [`${CARDIGAN.sku}-NOIR-XS`, { status: 'archived' }],
      [JACQUARD.sku, { visibility: 'catalog' }],
    ] as const) {
      const { items } = await (await api.get(`/api/admin/v1/products?q=${sku}&include_variants=true`)).json();
      const { id } = items.find((product: { sku: string }) => product.sku === sku);
      const response = await api.patch(`/api/admin/v1/products/${id}`, { data: change });
      expect(response.ok(), await response.text()).toBe(true);
    }
    // The search index follows after its job.
    await expect(async () => {
      const found = await (await shop.get('/api/store/v1/search?q=jacquard')).json();
      expect(found.items.map((item: { name: string }) => item.name)).not.toContain(JACQUARD.name);
      const black = await (await shop.get('/api/store/v1/search?q=cardigan&f.color=noir&f.size=xs')).json();
      expect(black.items.map((item: { name: string }) => item.name)).not.toContain(CARDIGAN.name);
    }).toPass({ timeout: 60_000 });
  } finally {
    await api.dispose();
    await shop.dispose();
  }
});

function cards(page: Page): Locator {
  return page.locator('main kp-product-card');
}

async function cardNames(page: Page): Promise<string[]> {
  return (await cards(page).locator('.kp-card__title').allTextContents()).map((t) => t.trim()).sort();
}

/** The visible filter panel: the desktop column, or the open mobile dialog. */
function panel(page: Page): Locator {
  return page.locator('aside kp-listing-filters, [role=dialog] kp-listing-filters').filter({ visible: true });
}

function option(page: Page, facet: string, code: string): Locator {
  return panel(page).locator(`fieldset[data-facet="${facet}"] input[data-option="${code}"]`);
}

/** Tick an option the way a pointer user does: on its visible label (the input is `kp-sr`). */
async function tick(page: Page, facet: string, code: string): Promise<void> {
  await panel(page).locator(`fieldset[data-facet="${facet}"] label`, { has: page.locator(`input[data-option="${code}"]`) }).click();
}

test('S1 + S2: OR inside a filter, AND between filters, disjunctive counts, inclusive price bounds (1280 px)', async ({ page }) => {
  await dismissCookieNotice(page);
  await page.goto(LISTING);
  await expect(page.getByRole('heading', { level: 1, name: 'Pulls' })).toBeVisible();
  await expect(page.getByTestId('product-count')).toHaveText('6 produits');
  expect(await cardNames(page)).toEqual(names(ROLL, VEST, CABLE, CARDIGAN, JACQUARD, MOHAIR));

  // Panel order: price, availability, then the merchant attributes; no category filter here.
  const legends = (await panel(page).locator('legend').allTextContents()).map((t) => t.trim());
  expect(legends.slice(0, 2)).toEqual(['Prix', 'Disponibilité']);
  expect(legends).toContain('Couleur');
  await expect(panel(page).locator('fieldset[data-facet="category"]')).toHaveCount(0);

  // The configurable counts once per colour of its ACTIVE variants (two black ones are archived).
  const color = panel(page).locator('fieldset[data-facet="color"]');
  await expect(color.locator('label', { has: page.locator('[data-option="noir"]') })).toContainText('(2)');
  await expect(color.locator('label', { has: page.locator('[data-option="ecru"]') })).toContainText('(2)');
  await expect(color.locator('label', { has: page.locator('[data-option="bleu-nuit"]') })).toContainText('(1)');

  // Focus stays on the box while the URL, list and announcement change (no scroll to the top).
  const noir = option(page, 'color', 'noir');
  await noir.focus();
  await page.keyboard.press('Space');
  await expect(page).toHaveURL(/\?color=noir$/);
  await expect(page.getByTestId('product-count')).toHaveText('2 produits');
  await expect(page.getByTestId('results-announcement')).toHaveText('2 produits trouvés');
  await expect(option(page, 'color', 'noir')).toBeFocused();
  expect(await cardNames(page)).toEqual(names(ROLL, CARDIGAN));
  // Disjunctive: the colour counts ignore the colour selection itself.
  await expect(color.locator('label', { has: page.locator('[data-option="ecru"]') })).toContainText('(2)');

  await tick(page, 'color', 'ecru');
  await expect(page).toHaveURL(/\?color=ecru,noir$/);
  await expect(page.getByTestId('product-count')).toHaveText('3 produits');
  expect(await cardNames(page)).toEqual(names(ROLL, CABLE, CARDIGAN));

  // AND with another attribute; the configurable is still listed once.
  await tick(page, 'size', 'xs');
  await expect(page).toHaveURL(/\?color=ecru,noir&size=xs$/);
  await expect(page.getByTestId('product-count')).toHaveText('2 produits');
  expect(await cardNames(page)).toEqual(names(ROLL, CABLE));
  await expect(cards(page).filter({ hasText: ROLL.name })).toHaveCount(1);

  // Chips: one per value, removable, and « Tout effacer ».
  const chips = page.getByTestId('applied-filters');
  await expect(chips.getByRole('button', { name: /Retirer le filtre/ })).toHaveCount(3);
  await chips.getByRole('button', { name: 'Tout effacer' }).click();
  await expect(page).toHaveURL(new RegExp(`${LISTING}$`));
  await expect(page.getByTestId('product-count')).toHaveText('6 produits');

  // S2: bounds = cheapest and dearest displayed prices (TTC on this B2C store), inclusive.
  const price = panel(page).locator('fieldset[data-facet="price"]');
  await expect(price.getByLabel('Minimum (€)')).toHaveValue('79');
  await expect(price.getByLabel('Maximum (€)')).toHaveValue('149');
  await expect(price).toContainText(/De 79,00\s€ à 149,00\s€/);
  await price.getByLabel('Maximum (€)').fill('99');
  await price.getByLabel('Maximum (€)').press('Enter');
  await price.getByLabel('Maximum (€)').blur();
  await expect(page).toHaveURL(/\?prix=-9900$/);
  await expect(page.getByTestId('product-count')).toHaveText('2 produits');
  expect(await cardNames(page)).toEqual(names(ROLL, VEST));
  // The bounds come from the statistics computed without the price filter.
  await expect(price).toContainText(/De 79,00\s€ à 149,00\s€/);
  await expect(price.getByRole('slider', { name: 'Prix maximum' })).toHaveValue('99');

  // Sort: a native select, French URL slug.
  await page.getByTestId('applied-filters').getByRole('button', { name: 'Tout effacer' }).click();
  await expect(page).toHaveURL(new RegExp(`${LISTING}$`));
  await page.getByLabel('Trier par').selectOption({ label: 'Prix croissant' });
  await expect(page).toHaveURL(/\?tri=prix-croissant$/);
  await expect(cards(page).first()).toContainText(ROLL.name);

  // « En stock uniquement » hides the sold-out mohair pull.
  await panel(page).locator('label', { has: page.getByTestId('in-stock-switch') }).click();
  await expect(page).toHaveURL(/stock=1/);
  await expect(page.getByTestId('product-count')).toHaveText('5 produits');
  expect(await cardNames(page)).not.toContain(MOHAIR.name);
});

test('S3: shared filtered URL rendered by SSR, canonical 301, robots and public cookieless cache', async ({ browser, request }) => {
  const moved = await request.get(`${LISTING}?size=xs&color=noir,ecru&page=1`, {
    maxRedirects: 0,
    headers: { Accept: 'text/html' },
  });
  expect(moved.status()).toBe(301);
  expect(moved.headers()['location']).toBe(`${LISTING}?color=ecru,noir&size=xs`);

  const filtered = await request.get(`${LISTING}?color=ecru,noir&size=xs`, { headers: { Accept: 'text/html' } });
  expect(filtered.status()).toBe(200);
  expect(filtered.headers()['set-cookie']).toBeUndefined();
  expect(filtered.headers()['cache-control']).toMatch(/^public/);
  const html = await filtered.text();
  expect(html).toMatch(/<meta name="robots" content="noindex, follow">/);
  expect(html).toMatch(/<link rel="canonical" href="[^"]*\/c\/femme\/pulls">/);

  // The server-rendered DOM alone (no JavaScript) lists exactly the filtered products.
  const noJs = await browser.newContext({ javaScriptEnabled: false });
  const ssr = await noJs.newPage();
  await ssr.goto(`${LISTING}?color=ecru,noir&size=xs`);
  expect(await cardNames(ssr)).toEqual(names(ROLL, CABLE));
  await expect(ssr.getByTestId('product-count')).toHaveText('2 produits');
  await expect(ssr.getByTestId('applied-filters').getByRole('button', { name: /Retirer le filtre/ })).toHaveCount(3);
  await ssr.goto('/recherche?q=pull');
  const searched = await cardNames(ssr);
  expect(searched).toContain(CABLE.name);
  // `visibility = catalog`: listed in its category, never in search results.
  expect(searched).not.toContain(JACQUARD.name);
  await noJs.close();

  const plain = await (await request.get(LISTING, { headers: { Accept: 'text/html' } })).text();
  // The E2E stack runs in demo mode: every page is noindex, including an otherwise
  // indexable category. The real-store Vitest fixture checks the absence of this meta.
  expect(plain).toMatch(/<meta name="robots" content="noindex">/);
  expect(plain).toMatch(/<link rel="canonical" href="[^"]*\/c\/femme\/pulls">/);

  const search = await request.get('/recherche?q=pull', { headers: { Accept: 'text/html' } });
  expect(search.status()).toBe(200);
  expect(search.headers()['set-cookie']).toBeUndefined();
  const searchHtml = await search.text();
  expect(searchHtml).toMatch(/<meta name="robots" content="noindex, follow">/);

  // The JSON listing is public and cookieless too.
  const json = await request.get('/api/store/v1/search?q=pull&f.color=noir&sort=price_asc');
  expect(json.status()).toBe(200);
  expect(json.headers()['cache-control']).toBe('public, max-age=60');
  expect(json.headers()['set-cookie']).toBeUndefined();
});

test('S7: hostile parameter values never break a listing', async ({ page, request }) => {
  for (const query of [
    `color=${encodeURIComponent('noir" OR 1=1')}`,
    `color=${encodeURIComponent("noir' AND f_size = 'm")}`,
    `prix=${encodeURIComponent('1-2) OR (true')}`,
    `tri=${encodeURIComponent('price_asc; DROP')}`,
    'page=999999999999',
  ]) {
    const res = await request.get(`/api/store/v1/categories/00000000-0000-0000-0000-000000000000/products?${query}`);
    expect(res.status(), query).toBeLessThan(500);
  }
  const bad = await request.get('/api/store/v1/search?q=pull&price=abc');
  expect(bad.status()).toBe(400);
  expect((await bad.json()).type).toBe('urn:gelyan:error:invalid_listing_query');

  await dismissCookieNotice(page);
  await page.goto(`${LISTING}?color=${encodeURIComponent('noir" OR color != "x')}`);
  await expect(page.getByRole('heading', { level: 1, name: 'Pulls' })).toBeVisible();
  // An unknown option code is ignored, never interpreted.
  await expect(page.getByTestId('product-count')).toHaveText('6 produits');
});

for (const viewport of VIEWPORTS) {
  test.describe(`S6 — ${viewport.name}`, () => {
    test.use({ viewport: { width: viewport.width, height: viewport.height } });

    test('category, search, empty states and header search pass axe; the mobile dialog filters by keyboard', async ({ page }) => {
      await dismissCookieNotice(page);
      await page.goto(LISTING);
      await expect(page.getByTestId('product-count')).toHaveText('6 produits');
      await expectNoAxeViolations(page, `pulls ${viewport.name}`);

      if (viewport.width < 768) {
        await expect(page.locator('aside kp-listing-filters')).toBeHidden();
        const open = page.getByTestId('open-filters');
        await open.focus();
        await page.keyboard.press('Enter');
        const dialog = page.getByRole('dialog', { name: 'Filtrer' });
        await expect(dialog).toBeVisible();
        await expectNoAxeViolations(page, `filter dialog ${viewport.name}`);
        const noir = dialog.locator('fieldset[data-facet="color"] input[data-option="noir"]');
        await noir.focus();
        await page.keyboard.press('Space');
        await expect(page).toHaveURL(/\?color=noir$/);
        // The CDK hides the page from assistive technology: the dialog announces on its own.
        const announcement = dialog.getByTestId('dialog-announcement');
        await expect(announcement).toHaveText('2 produits trouvés');
        await expect(announcement).toHaveAttribute('aria-live', 'polite');
        expect(await announcement.evaluate((el) => el.closest('[aria-hidden="true"]') === null)).toBe(true);
        await expect(noir).toBeFocused();
        const show = dialog.getByTestId('dialog-show-results');
        await expect(show).toHaveText(/Afficher 2 produits/);
        await show.focus();
        await page.keyboard.press('Enter');
        await expect(dialog).toBeHidden();
        await expect(open).toBeFocused();
        await expect(open).toContainText('(1)');
        // Escape closes too and still returns focus.
        await page.keyboard.press('Enter');
        await expect(page.getByRole('dialog', { name: 'Filtrer' })).toBeVisible();
        await page.keyboard.press('Escape');
        await expect(page.getByRole('dialog', { name: 'Filtrer' })).toBeHidden();
        await expect(open).toBeFocused();
      } else {
        await expect(page.getByTestId('open-filters')).toBeHidden();
        await expect(page.locator('aside kp-listing-filters')).toBeVisible();
      }

      // Header instant search keeps its suggestions and adds « Voir tous les résultats ».
      const search = page.getByRole('combobox', { name: 'Rechercher un produit' }).filter({ visible: true }).first();
      await search.fill('torsades');
      await expect(page.getByRole('option', { name: new RegExp(CABLE.name) })).toBeVisible();
      await page.getByTestId('search-see-all').filter({ visible: true }).click();
      await expect(page).toHaveURL(/\/recherche\?q=torsades$/);
      await expect(page.getByRole('heading', { level: 1 })).toHaveText('Résultats pour « torsades »');
      await expect(cards(page).filter({ hasText: CABLE.name })).toHaveCount(1);
      // The category filter exists on the search page only.
      if (viewport.width >= 768) {
        await expect(panel(page).locator('fieldset[data-facet="category"]')).toHaveCount(1);
      }
      await expectNoAxeViolations(page, `search results ${viewport.name}`);

      // Enter without a highlighted suggestion opens the results page as well.
      await search.fill(CAP.search);
      await search.press('Enter');
      await expect(page).toHaveURL(new RegExp(`/recherche\\?q=${CAP.search}$`));
      await expect(cards(page).first()).toContainText(CAP.name);

      await page.goto('/recherche?q=zzqxwv');
      await expect(page.getByTestId('search-no-results')).toContainText('« zzqxwv »');
      await expect(page.getByTestId('search-no-results').getByRole('link').first()).toBeVisible();
      await expectNoAxeViolations(page, `no results ${viewport.name}`);

      // XS exists in every colour but black. The displayed price and stock belong to the chosen colour.
      await page.goto(`${LISTING}?color=rouille&size=m`);
      await expect(page.getByTestId('product-count')).toHaveText('1 produit');
      await expect(cards(page).filter({ hasText: ROLL.name })).toContainText(ROLL_NECK.sale);
      await page.goto(`${LISTING}?color=noir&size=m`);
      await expect(page.getByTestId('product-count')).toHaveText('2 produits');
      await expect(cards(page).filter({ hasText: ROLL.name })).toContainText(ROLL_NECK.price);
      await expect(cards(page).filter({ hasText: ROLL.name })).not.toContainText(ROLL_NECK.sale);
      await page.goto(`${LISTING}?color=gris-granit&size=l&stock=1`);
      await expect(page.getByTestId('empty-filtered')).toBeVisible();

      await page.goto(`${LISTING}?color=noir&size=xs`);
      await expect(page.getByTestId('empty-filtered')).toBeVisible();
      await page.getByTestId('empty-filtered').getByRole('button', { name: /Retirer le filtre/ }).click();
      await expect(page).toHaveURL(/\?color=noir$/);
      await expect(page.getByTestId('product-count')).toHaveText('2 produits');
    });
  });
}

adminTest('S4: an Admin synonym changes the search results after the reindex job (axe 375 + 1280)', async ({ page, request }) => {
  const api = await adminApi();
  const state = await api.storageState();
  await page.context().addCookies(state.cookies);

  // Before: « chandail » matches nothing.
  const before = await (await request.get('/api/store/v1/search?q=chandail')).json();
  expect(before.total).toBe(0);

  await page.goto(`${E2E.apiUrl}/admin/dashboard`);
  await page.getByRole('link', { name: 'Recherche', exact: true }).first().click();
  await expect(page).toHaveURL(/\/admin\/catalog\/search$/);
  await expect(page.getByRole('heading', { level: 1, name: 'Recherche en boutique' })).toBeVisible();
  await expect(page.getByTestId('synonyms-empty')).toBeVisible();
  for (const viewport of VIEWPORTS) {
    await page.setViewportSize({ width: viewport.width, height: viewport.height });
    await expectNoAxeViolations(page, `admin search ${viewport.name}`);
  }
  await page.setViewportSize({ width: 1280, height: 800 });

  // Validation in French, then a valid group.
  await page.getByTestId('synonym-terms').fill('chandail');
  await page.getByTestId('synonym-save').click();
  await expect(page.getByTestId('synonym-error')).toContainText('au moins deux termes');
  await page.getByTestId('synonym-terms').fill('Chandail, pull');
  await page.getByTestId('synonym-save').click();
  await expect(page.getByTestId('synonym-list')).toContainText('chandail ↔ pull');
  await expect(page.getByTestId('reindex-status')).toHaveText(/En attente|En cours|Terminé/);

  // After the job: the synonym widens the search.
  await expect(async () => {
    const res = await (await request.get('/api/store/v1/search?q=chandail')).json();
    expect(res.items.map((i: { name: string }) => i.name)).toContain(CABLE.name);
  }).toPass({ timeout: 60_000 });
  await expect(page.getByTestId('reindex-status')).toHaveText('Terminé', { timeout: 30_000 });

  // A stop word round trip, then the confirmed deletion of the synonym.
  await page.getByTestId('stop-word-input').fill('pour');
  await page.getByTestId('stop-word-add').click();
  await expect(page.getByTestId('stop-word-list')).toContainText('pour');
  await page.getByRole('button', { name: 'Supprimer le mot vide pour' }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Supprimer' }).click();
  await expect(page.getByTestId('stop-words-empty')).toBeVisible();

  await page.getByRole('button', { name: 'Supprimer le synonyme chandail ↔ pull' }).click();
  await expect(page.getByRole('dialog')).toContainText('Supprimer ce synonyme ?');
  await page.getByRole('dialog').getByRole('button', { name: 'Supprimer' }).click();
  await expect(page.getByTestId('synonyms-empty')).toBeVisible();
  await expect(async () => {
    const res = await (await request.get('/api/store/v1/search?q=chandail')).json();
    expect(res.total).toBe(0);
  }).toPass({ timeout: 60_000 });
  await api.dispose();
});

test.describe('S5: search engine down', () => {
  // A second API (worker off) on the same disposable database whose Meilisearch is unreachable
  // (port 9, discard), and its own SSR server: the shared E2E stack is never disturbed.
  const DOWN_API_PORT = 8193;
  const DOWN_STORE_PORT = 4393;
  const processes: ChildProcess[] = [];
  const root = resolve(__dirname, '../..');

  test.beforeAll(async () => {
    const pg = process.env['GELYAN_DEV_PG'] ?? '127.0.0.1:5432';
    const appPw = process.env['GELYAN_DEV_APP_PASSWORD'] ?? 'gelyan_app_dev';
    const privacyPw = process.env['GELYAN_DEV_PRIVACY_PASSWORD'] ?? 'gelyan_privacy_dev';
    processes.push(
      spawn(resolve(root, 'target/debug/gelyan-server'), [], {
        cwd: root,
        stdio: 'ignore',
        env: {
          ...process.env,
          DATABASE_URL: `postgres://gelyan_app:${appPw}@${pg}/${E2E.db}`,
          GELYAN_PRIVACY_DATABASE_URL: `postgres://gelyan_privacy:${privacyPw}@${pg}/${E2E.db}`,
          // Same fixed, test-only key as scripts/dev.sh.
          GELYAN_MASTER_KEY: '00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff',
          GELYAN_STOREFRONT_ORIGINS: `http://127.0.0.1:${DOWN_STORE_PORT}`,
          GELYAN_DEMO_MODE: 'true',
          GELYAN_DEMO_MAIL_DIR: '.gelyan-e2e/mail-s5',
          GELYAN_BIND_ADDR: `127.0.0.1:${DOWN_API_PORT}`,
          GELYAN_ADMIN_STATIC_DIR: 'dist/admin/browser',
          GELYAN_MEDIA_DIR: '.gelyan-e2e/media',
          GELYAN_CATALOG_IMPORT_DIR: '.gelyan-e2e/catalog-imports-s5',
          GELYAN_WORKER_ENABLED: 'false',
          // Without a worker, native withdrawal cannot run: this API points to an external page.
          GELYAN_WITHDRAWAL_URL: 'https://retractation.example.test/',
          GELYAN_EXPIRY_SWEEP_SECS: '86400',
          GELYAN_API_RATE_LIMIT_PER_MIN: '5000',
          MEILISEARCH_URL: 'http://127.0.0.1:9',
          MEILISEARCH_API_KEY: 'unreachable_engine_key_32_characters',
        },
      }),
    );
    await expect(async () => {
      const res = await fetch(`http://127.0.0.1:${DOWN_API_PORT}/health`);
      expect(res.ok).toBe(true);
    }).toPass({ timeout: 30_000 });
    processes.push(
      spawn('node', [resolve(root, 'dist/storefront-angular/server/server.mjs')], {
        stdio: 'ignore',
        env: {
          ...process.env,
          PORT: String(DOWN_STORE_PORT),
          GELYAN_API_INTERNAL_URL: `http://127.0.0.1:${DOWN_API_PORT}`,
          GELYAN_PUBLIC_ORIGIN: `http://127.0.0.1:${DOWN_STORE_PORT}`,
        },
      }),
    );
    await expect(async () => {
      const res = await fetch(`http://127.0.0.1:${DOWN_STORE_PORT}/favicon.svg`);
      expect(res.ok).toBe(true);
    }).toPass({ timeout: 20_000 });
  });

  test.afterAll(() => {
    for (const child of processes) child.kill('SIGTERM');
  });

  test('the category falls back to SQL without filters, search says it is unavailable, never a 500', async ({ page, request }) => {
    const store = `http://127.0.0.1:${DOWN_STORE_PORT}`;
    const html = await request.get(`${store}${LISTING}`, { headers: { Accept: 'text/html' } });
    expect(html.status()).toBe(200);
    // Degraded page: short public cache only.
    expect(html.headers()['cache-control']).toBe('public, max-age=15');
    expect(html.headers()['content-type']).toContain('text/html');
    // The internal cache marker never reaches the browser.
    expect(html.headers()['x-gelyan-listing-cache']).toBeUndefined();
    const body = await html.text();
    expect(body).toContain('Filtres momentanément indisponibles');
    expect(body).toContain(CABLE.name);

    const api = await request.get(`http://127.0.0.1:${DOWN_API_PORT}/api/store/v1/search?q=pull`);
    expect(api.status()).toBe(503);
    expect(api.headers()['cache-control']).toBe('no-store');
    expect((await api.json()).type).toBe('urn:gelyan:error:search_unavailable');

    const searchHtml = await request.get(`${store}/recherche?q=pull`, { headers: { Accept: 'text/html' } });
    expect(searchHtml.status()).toBe(200);
    expect(searchHtml.headers()['cache-control']).toBe('no-store');
    expect(searchHtml.headers()['x-gelyan-listing-cache']).toBeUndefined();
    expect(await searchHtml.text()).toContain('Recherche momentanément indisponible');

    await dismissCookieNotice(page);
    for (const viewport of VIEWPORTS) {
      await page.setViewportSize({ width: viewport.width, height: viewport.height });
      await page.goto(`${store}${LISTING}`);
      await expect(page.getByTestId('facets-unavailable')).toBeVisible();
      await expect(page.getByTestId('product-count')).toHaveText('6 produits');
      await expect(page.locator('kp-listing-filters')).toHaveCount(0);
      await expectNoAxeViolations(page, `fallback ${viewport.name}`);
      await page.goto(`${store}/recherche?q=pull`);
      await expect(page.getByTestId('search-unavailable')).toBeVisible();
      await expect(page.getByRole('navigation', { name: 'Rayons' }).getByRole('link').first()).toBeVisible();
      await expectNoAxeViolations(page, `search unavailable ${viewport.name}`);
    }
  });
});

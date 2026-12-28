import { spawnSync } from 'node:child_process';
import { resolve } from 'node:path';

import AxeBuilder from '@axe-core/playwright';
import { type APIRequestContext, type Page, expect, request, test } from '@playwright/test';

import { DEPARTMENT, ENGRAVED_BELT, HOODIE, LAUNDRY, PLAID, WORKSHOP } from '../support/catalog';
import {
  E2E, VIEWPORTS, addToCart, adminApi, choose, dismissCookieNotice, expectNoAxeViolations, fillCheckoutForm,
} from '../support/env';
import {
  attachNoExternalRequestsGuard, fillBillingAndRecipient, mailedMessage, searchPickupPoints, servicesLogWithWitness, tickPickupPoint,
} from '../support/pickup';

/**
 * Sprint P1.5d — finish of the demo storefront (docs/specs/demo-storefront.md §7, D12 and D13).
 *
 * Every page of §7 that opens at an address is walked at 375 and 1280 px; the pages reached by a
 * journey (full cart, checkout with a relay, confirmation, tracking) follow. `axe: true` marks the pages
 * that no other spec scans: home (30), category and 404 (06), search (24), legal notice and contact
 * (25), withdrawal (15), account (19) and maintenance (05) are scanned there.
 */
/** `browser`: private page, drawn by the browser only; its server HTML is an empty shell. */
const PAGES: { path: string; axe?: boolean; status?: number; browser?: boolean }[] = [
  { path: '/' },
  { path: `/c/${DEPARTMENT.slug}` },
  { path: `/c/${HOODIE.category}`, axe: true },
  { path: '/recherche?q=laine' },
  { path: `/p/${PLAID.slug}`, axe: true },
  { path: `/p/${LAUNDRY.slug}` },
  { path: `/p/${HOODIE.slug}` },
  { path: `/p/${ENGRAVED_BELT.slug}`, axe: true },
  { path: `/p/${ENGRAVED_BELT.slug}${ENGRAVED_BELT.variant}`, axe: true },
  { path: `/p/${WORKSHOP.slug}`, axe: true },
  { path: '/cart', browser: true },
  // Empty cart: this address then shows the way back to the shop.
  { path: '/checkout', axe: true, browser: true },
  { path: '/suivi-commande', axe: true, browser: true },
  { path: '/compte/connexion', browser: true },
  { path: '/compte/inscription', browser: true },
  { path: '/legal/mentions-legales' },
  { path: '/legal/cgv' },
  { path: '/confidentialite', axe: true },
  { path: '/legal/donnees-personnelles', axe: true },
  { path: '/legal/cookies', axe: true },
  { path: '/aide/livraison-retours', axe: true },
  { path: '/aide/garanties-legales', axe: true },
  { path: '/aide/contact' },
  { path: '/notre-histoire', axe: true },
  { path: '/guide-des-tailles', axe: true },
  { path: '/retractation' },
  { path: '/page-inexistante', status: 404 },
];

const BANNER = 'Kopang est une marque fictive. Aucune commande n’est expédiée ni débitée.';

let shop: APIRequestContext;
test.beforeAll(async () => {
  shop = await request.newContext({ baseURL: E2E.storeUrl, extraHTTPHeaders: { Accept: 'text/html' } });
});
test.afterAll(() => shop.dispose());

/** What a visitor must never meet: overflow, broken image, technical name, page without banner. */
async function expectFinished(page: Page, label: string): Promise<void> {
  await expect(page.getByRole('note', { name: 'Boutique de démonstration' }), label).toContainText(BANNER);
  await expect(page.locator('meta[name=robots]'), label).toHaveAttribute('content', /noindex/);
  await expect(page.getByRole('heading', { level: 1 }), label).toHaveCount(1);
  const seen = await page.evaluate(async () => {
    for (const img of document.images) img.loading = 'eager';
    await Promise.all([...document.images].map((img) => img.decode().catch(() => undefined)));
    const text = document.querySelector('main')!.innerText.replace(/\S+@\S+|https?:\/\/\S+/g, '')
      // The cookie page has to name each cookie.
      .replace(/gelyan_customer/g, '');
    return {
      overflow: Math.max(0, document.documentElement.scrollWidth - window.innerWidth),
      broken: [...document.images]
        .filter((img) => img.getClientRects().length && !img.naturalWidth).map((img) => img.src),
      technical: text.match(/\{\{|\[object|\bundefined\b|\bnull\b|\bNaN\b|\b[a-z]+_[a-z_]+\b|\d{4}-\d{2}-\d{2}T/g) ?? [],
    };
  });
  expect(seen, label).toEqual({ overflow: 0, broken: [], technical: [] });
}

test('server HTML of every page: demo banner, noindex, title and status', async () => {
  for (const { path, status } of PAGES.filter(({ browser }) => !browser)) {
    const response = await shop.get(path);
    expect(response.status(), path).toBe(status ?? 200);
    const html = await response.text();
    expect(html, path).toContain(BANNER);
    expect(html, path).toMatch(/<meta name="robots" content="[^"]*noindex/);
    expect(response.headers()['x-robots-tag'], path).toBe('noindex');
    expect(/<title>([^<]*)<\/title>/.exec(html)?.[1], path).toContain('Kopang');
  }
});

test('sharing: a product page shows its own photo, a cart is not shared', async () => {
  const product = await (await shop.get(`/p/${HOODIE.slug}`)).text();
  const image = /<meta property="og:image" content="([^"]+)"/.exec(product)?.[1];
  expect(image).toMatch(/^http.*\/media\//);
  expect((await shop.get(new URL(image!).pathname)).status()).toBe(200);
  // The photos are 4:5: their size and a description let a network draw the card at once, uncropped.
  expect(product).toMatch(/<meta property="og:image:width" content="\d+"/);
  expect(product).toMatch(/<meta property="og:image:height" content="\d+"/);
  expect(product).toMatch(/<meta property="og:image:alt" content="[^"]+"/);
  expect(product).toMatch(/<meta name="twitter:card" content="summary"/);
  expect(product).toMatch(/<meta property="og:title" content="Hoodie Kveld"/);
  expect(product).toMatch(/<meta name="description" content="[^"]{20,}"/);
  expect(await (await shop.get('/cart')).text()).not.toContain('og:image');
});

test('the first start keeps the reference prices of the installation', () => {
  // Another set of startup values makes them all wait for a new computation, about a minute.
  expect(servicesLogWithWitness(['gelyan-server started'])).not.toContain('reference prices are computed again');
});

test('the real server refuses to start in demo mode with a live Stripe key', () => {
  const start = (secret: string) => spawnSync(resolve(__dirname, '../../target/debug/gelyan-server'), {
    cwd: resolve(__dirname, '../..'),
    encoding: 'utf8',
    timeout: 15_000,
    env: {
      ...process.env,
      // An unreachable database: with a test key, the server gets that far and stops there.
      DATABASE_URL: 'postgres://nobody:nobody@127.0.0.1:9/nowhere_e2e',
      GELYAN_MASTER_KEY: '00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff',
      GELYAN_DEMO_MODE: 'true',
      GELYAN_BIND_ADDR: '127.0.0.1:0',
      STRIPE_ENABLED: 'true',
      STRIPE_SECRET_KEY: secret,
      STRIPE_WEBHOOK_SECRET: 'whsec_test_e2e',
    },
  });
  const live = start('sk_live_not_a_real_key');
  expect(live.status).toBe(1);
  expect(live.stdout + live.stderr).toContain('GELYAN_DEMO_MODE=true');
  expect(live.stdout + live.stderr).toMatch(/live keys/i);
  expect(live.stdout + live.stderr).not.toContain('sk_live_not_a_real_key');
  // Same settings, test key: the refusal above comes from the key and from nothing else.
  expect(start('sk_test_not_a_real_key').stdout).not.toMatch(/live keys/i);
});

for (const viewport of VIEWPORTS) {
  test.describe(viewport.name, () => {
    test.use({ viewport: { width: viewport.width, height: viewport.height } });

    test('every page is finished, accessible and calls no other host', async ({ page }) => {
      test.setTimeout(120_000);
      await dismissCookieNotice(page);
      const external = attachNoExternalRequestsGuard(page);
      const errors: string[] = [];
      page.on('pageerror', (error) => errors.push(error.message));
      for (const { path, axe } of PAGES) {
        await page.goto(path);
        await expectFinished(page, `${path} ${viewport.name}`);
        if (axe) await expectNoAxeViolations(page, `${path} ${viewport.name}`);
      }
      expect(external).toEqual([]);
      expect(errors).toEqual([]);
    });

    test('product page: composition and care, size guide, « À porter avec » only for clothes', async ({ page }) => {
      await dismissCookieNotice(page);
      await page.goto(`/p/${HOODIE.slug}`);
      await page.getByRole('button', { name: 'Composition et entretien' }).click();
      await expect(page.getByTestId('composition')).toContainText('Entretien');
      await expect(page.getByRole('heading', { name: 'À porter avec' })).toBeVisible();
      await page.getByRole('link', { name: 'Guide des tailles' }).click();
      await expect(page.getByRole('heading', { level: 1, name: 'Guide des tailles' })).toBeVisible();

      await page.goto(`/p/${WORKSHOP.slug}`);
      await expect(page.getByRole('heading', { name: 'Va bien avec' })).toBeVisible();
      await expect(page.getByRole('heading', { name: 'À porter avec' })).toHaveCount(0);
      await expect(page.getByRole('link', { name: 'Guide des tailles' })).toHaveCount(0);
    });

    test('a delivery method chosen while the address is being saved is kept', async ({ page }) => {
      await dismissCookieNotice(page);
      await addToCart(page, PLAID.slug);
      await page.goto('/checkout');
      await expect(page.getByRole('radio', { name: /Colis suivi France/ })).toBeAttached();
      await fillCheckoutForm(page, `course-${viewport.width}@example.test`);
      const order: string[] = [];
      page.on('request', (r) => {
        if (/\/cart\/(destination|shipping)$/.test(r.url())) order.push(r.url().split('/').at(-1)!);
      });
      let release!: () => void;
      const held = new Promise<void>((done) => (release = done));
      await page.route('**/api/store/v1/cart/destination', async (route) => {
        await held;
        await route.continue();
      });
      const saving = page.waitForRequest((r) => r.url().endsWith('/cart/destination'));
      await page.getByLabel('Code postal').fill('69001');
      await saving;
      const saved = page.waitForResponse((r) => r.url().endsWith('/cart/shipping'));
      await choose(page, 'radio', /Colis suivi France/);
      expect(order).toEqual(['destination']);
      release();
      expect((await saved).status()).toBe(200);
      await expect(page.getByTestId('summary-shipping')).toContainText('5,90 €');
      await expect(page.getByRole('radio', { name: /Colis suivi France/ })).toBeChecked();
      await choose(page, 'checkbox', /conditions générales de vente/);
      await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();
      await expect(page.getByTestId('bank-transfer')).toBeVisible();
    });

    test('order with a relay: checkout, confirmation and tracking show names and photos', async ({ page }) => {
      test.setTimeout(120_000);
      const api = await adminApi();
      const { channels } = await (await api.get('/api/admin/v1/scopes')).json();
      const saved = await api.put('/api/admin/v1/config/values', {
        data: {
          scope_type: 'channel',
          scope_id: channels[0].id,
          updates: [
            { module_id: 'shipping_mondial_relay', path: 'enabled', value: true },
            { module_id: 'shipping_mondial_relay', path: 'credentials.enseigne', value: 'BDTEST13' },
            { module_id: 'shipping_mondial_relay', path: 'credentials.private_key', value: 'TestAPI1key' },
          ],
        },
      });
      expect(saved.status()).toBe(200);
      await api.dispose();

      const external = attachNoExternalRequestsGuard(page);
      await dismissCookieNotice(page);
      await addToCart(page, `${HOODIE.slug}?color=vert-foret&size=m`);
      await page.goto('/checkout');
      await choose(page, 'radio', /Point Relais Mondial Relay/);
      await searchPickupPoints(page, '75011');
      await tickPickupPoint(page, 0);
      await page.getByTestId('pickup-confirm-btn').click();
      await expect(page.getByTestId('selected-pickup-point')).toBeVisible();
      await fillBillingAndRecipient(page, `relais-${viewport.width}@example.test`);
      await expectFinished(page, `checkout with a relay ${viewport.name}`);
      await expectNoAxeViolations(page, `checkout with a relay ${viewport.name}`);

      await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();
      await expect(page.getByTestId('bank-transfer')).toBeVisible();
      await expect(page.locator('.kp-thumb img')).toHaveCount(1);
      await expectFinished(page, `confirmation ${viewport.name}`);

      // Without the personal link, the button of the confirmation leads to the request form.
      await page.getByTestId('track-order').click();
      await expect(page.locator('#track-number')).toHaveValue(/\S+/);
      await expect(page.locator('#track-email')).toHaveValue(`relais-${viewport.width}@example.test`);
      expect(page.url()).toMatch(/\/suivi-commande$/);
      await expect(page.getByTestId('tracking-invalid')).toHaveCount(0);
      const link = /\/suivi-commande#t=[A-Za-z0-9_-]+/;
      await page.goto(link.exec(await mailedMessage(`relais-${viewport.width}@example.test`, link))![0]);
      await expect(page.getByTestId('order-steps')).toBeVisible();
      await expect(page.locator('.kp-thumb img')).toHaveCount(1);
      await expect(page.getByTestId('order-steps').locator('li')).toHaveCount(4);
      await expect(page.locator('address').last()).toContainText('France');
      await expectFinished(page, `tracking ${viewport.name}`);
      await expectNoAxeViolations(page, `tracking with steps ${viewport.name}`);
      expect(external).toEqual([]);
    });
  });
}

test('320 px: product pages hold, the size guide never covers the name of the option', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 640 });
  await dismissCookieNotice(page);
  for (const slug of [ENGRAVED_BELT.slug, HOODIE.slug, PLAID.slug]) {
    await page.goto(`/p/${slug}`);
    // Open from the start.
    await expect(page.getByTestId('gpsr')).toBeVisible();
    await expectFinished(page, `${slug} 320 px`);
    // What the browser draws inside a box may still leave it: the page then clips it.
    expect(await page.getByTestId('gpsr').evaluate((el) => el.scrollWidth - el.clientWidth), slug).toBe(0);
  }
  await page.goto(`/p/${ENGRAVED_BELT.slug}`);
  const guide = page.getByRole('link', { name: 'Guide des tailles' });
  await expect(guide).toBeVisible();
  const covered = await guide.evaluate((link) => {
    const box = (node: Node) => {
      const range = document.createRange();
      range.selectNodeContents(node);
      return range.getBoundingClientRect();
    };
    const [a, b] = [box(link), box(link.parentElement!.querySelector('.kp-label, .kp-vs__legend')!)];
    return Math.min(a.right, b.right) - Math.max(a.left, b.left) > 0 && Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top) > 0;
  });
  expect(covered).toBe(false);
});

test('lists: no heading level is skipped', async ({ page }) => {
  await dismissCookieNotice(page);
  for (const path of [`/c/${DEPARTMENT.slug}`, '/recherche?q=laine']) {
    await page.goto(path);
    await expect(page.getByRole('heading', { level: 3 }).first()).toBeVisible();
    const { violations } = await new AxeBuilder({ page }).withRules(['heading-order']).analyze();
    expect(violations, path).toEqual([]);
  }
});

test('an address the shop never answers: a message, then another choice goes through', async ({ page }) => {
  await dismissCookieNotice(page);
  await addToCart(page, PLAID.slug);
  await page.goto('/checkout');
  await expect(page.getByRole('radio', { name: /Colis suivi France/ })).toBeAttached();
  await fillCheckoutForm(page, 'sans-reponse@example.test');
  await expect(page.getByRole('radio', { name: /Colis suivi France/ })).toBeEnabled();
  // The connection drops: the answer never comes.
  await page.route('**/api/store/v1/cart/destination', () => undefined);
  await page.getByLabel('Code postal').fill('69001');
  await expect(page.getByTestId('destination-error')).toContainText('ne répond pas', { timeout: 20_000 });
  const saved = page.waitForResponse((r) => r.url().endsWith('/cart/shipping'));
  await choose(page, 'radio', /Colis suivi France/);
  expect((await saved).status()).toBe(200);
  await page.unroute('**/api/store/v1/cart/destination');
  await page.getByTestId('destination-error').getByRole('button', { name: 'Réessayer' }).click();
  await expect(page.getByTestId('destination-error')).toHaveCount(0);
});

test('1280 px: the departments, the search and the cart badge hold on one line', async ({ page }) => {
  await dismissCookieNotice(page);
  await addToCart(page, PLAID.slug);
  // The four departments of the demo: 04-redirects moves a fifth category to the top level.
  const departments = ['Homme', 'Femme', 'Accessoires', 'Maison et entretien'];
  const items = page.locator('.kp-nav--bar .kp-nav__item');
  await items.evaluateAll((all, names) => {
    for (const item of all) if (!names.some((name) => item.textContent!.includes(name))) item.remove();
  }, departments);
  await expect(items).toHaveCount(departments.length);
  const tops = await items.evaluateAll((all) => all.map((item) => item.getBoundingClientRect().top));
  expect(new Set(tops).size).toBe(1);

  // The field is narrow there: its suggestions are not.
  await page.getByRole('combobox', { name: 'Rechercher un produit' }).fill('hoodie');
  const name = page.getByRole('option').first().locator('span').first();
  await expect(name).toBeVisible();
  expect(await name.evaluate((el) => el.scrollWidth - el.clientWidth)).toBe(0);
});

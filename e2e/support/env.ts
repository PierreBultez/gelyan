import { setTimeout as delay } from 'node:timers/promises';
import AxeBuilder from '@axe-core/playwright';
import { type APIRequestContext, type APIResponse, type Locator, type Page, expect, request, test as baseTest } from '@playwright/test';

/**
 * The E2E stack runs `scripts/dev.sh --fresh`, which DROPS its database: only a disposable `*_e2e`
 * database is accepted, so `E2E_DB=gelyan_dev` can never wipe the development data.
 */
export function e2eDatabaseName(raw: string | undefined): string {
  const db = raw?.trim() || 'gelyan_e2e';
  if (!/^[a-z][a-z0-9_]*_e2e$/.test(db)) {
    throw new Error(`E2E_DB must name a disposable database ending in "_e2e" (got "${db}").`);
  }
  return db;
}

/** Dedicated ports / database: never collide with `npm run dev` (8090 / 4200 / 7700 / 12111). */
export const E2E = {
  db: e2eDatabaseName(process.env['E2E_DB']),
  apiPort: 8190,
  storePort: 4300,
  searchPort: 7790,
  stripePort: 12190,
  mondialRelayPort: 12191,
  chronopostPort: 12192,
  get apiUrl() {
    return `http://127.0.0.1:${this.apiPort}`;
  },
  get storeUrl() {
    return `http://127.0.0.1:${this.storePort}`;
  },
  get stripeUrl() {
    return `http://127.0.0.1:${this.stripePort}`;
  },
  get mondialRelayUrl() {
    return `http://127.0.0.1:${this.mondialRelayPort}`;
  },
  get chronopostUrl() {
    return `http://127.0.0.1:${this.chronopostPort}`;
  },
  owner: { email: 'owner@gelyan.local', password: 'OwnerPassword!2026' },
} as const;

/** Viewports of the mockups (README §4: 375 and 1280 share the same markup). */
export const VIEWPORTS = [
  { name: 'mobile-375', width: 375, height: 812 },
  { name: 'desktop-1280', width: 1280, height: 800 },
] as const;

const ADMIN_HEADERS = { 'X-Gelyan-Client': 'e2e' };

/** Honor the shared native server's IP quota when a preceding spec used the window. */
async function respectApiRateLimit(send: () => Promise<APIResponse>): Promise<APIResponse> {
  const response = await send();
  if (response.status() !== 429) return response;
  const seconds = Number(response.headers()['retry-after']);
  if (!Number.isInteger(seconds) || seconds < 1 || seconds > 60) return response;
  await response.dispose();
  // Retry-After is rounded down by the server, so allow the remainder of that second.
  await delay((seconds + 1) * 1000);
  return send();
}

/** Admin browser tests share one loopback IP and honor the API's Retry-After window. */
export const adminTest = baseTest.extend({
  page: async ({ page }, use) => {
    await page.route('**/api/admin/v1/**', async (route) => {
      const request = route.request();
      const isLogin = request.method() === 'POST'
        && new URL(request.url()).pathname === '/api/admin/v1/auth/login';
      if (request.method() !== 'GET' && !isLogin) return route.continue();
      const response = await respectApiRateLimit(() => route.fetch());
      await route.fulfill({ response });
    });
    try {
      await use(page);
    } finally {
      // Navigation can leave a throttled background read waiting when the test ends.
      await page.unrouteAll({ behavior: 'ignoreErrors' });
    }
  },
});

/** Authenticated Admin API client (session cookie + anti-CSRF header). */
export async function adminApi(): Promise<APIRequestContext> {
  const ctx = await request.newContext({ baseURL: E2E.apiUrl, extraHTTPHeaders: ADMIN_HEADERS });
  const login = await respectApiRateLimit(() => ctx.post('/api/admin/v1/auth/login', { data: E2E.owner }));
  expect(login.status(), 'owner login').toBe(200);
  return ctx;
}

export async function storeContext(): Promise<{ storeId: string; rootCategoryId: string | null }> {
  const ctx = await request.newContext({ baseURL: E2E.apiUrl });
  const bootstrap = await (await ctx.get('/api/store/v1/bootstrap')).json();
  await ctx.dispose();
  return { storeId: bootstrap.store_id as string, rootCategoryId: null };
}

/** Hide the CNIL information notice (tested on its own) so it never covers the controls. */
export async function dismissCookieNotice(page: Page): Promise<void> {
  await page.addInitScript(() => {
    window.localStorage.setItem('kopang_cookie_notice_dismissed_at', String(Date.now()));
  });
}

/** axe-core with the WCAG 2.0 / 2.1 A + AA rule set: zero violation allowed. */
export async function expectNoAxeViolations(page: Page, label: string): Promise<void> {
  // Dialogs and menus fade in: measuring colour contrast mid-transition reports false positives.
  // Endless animations (spinners, indeterminate bars) are ignored.
  await page.waitForFunction(() =>
    document
      .getAnimations()
      .every(
        (animation) =>
          animation.playState !== 'running' ||
          animation.effect?.getComputedTiming().iterations === Infinity,
      ),
  );
  const results = await new AxeBuilder({ page })
    .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'])
    .analyze();
  const summary = results.violations.map((v) => ({
    id: v.id,
    impact: v.impact,
    nodes: v.nodes.slice(0, 3).map((n) => n.target.join(' ')),
  }));
  expect(summary, `axe WCAG 2.1 AA violations on ${label}`).toEqual([]);
}

/**
 * Fill the checkout form with a valid French address (shipping + payment chosen by the caller).
 * Returns once the postcode has updated the cart and its rates: a delivery method chosen during
 * that update would be lost.
 */
export async function fillCheckoutForm(page: Page, email: string): Promise<void> {
  await page.getByLabel('Adresse e-mail').fill(email);
  await page.getByLabel('Prénom').fill('Erik');
  await page.getByLabel('Nom', { exact: true }).fill('Lund');
  await page.getByLabel('Adresse', { exact: true }).fill('12 rue des Fjords');
  const shipped = (await page.getByTestId('shipping-fieldset').count()) > 0;
  const updated = page
    .waitForResponse((r) => r.url().endsWith('/cart/destination') && (r.request().postData() ?? '').includes('35000'))
    .then(() => (shipped ? page.waitForResponse((r) => r.url().endsWith('/cart/shipping-rates')) : null));
  await Promise.all([updated, page.getByLabel('Code postal').fill('35000')]);
  await page.getByLabel('Ville').fill('Rennes');
}

export async function addToCart(page: Page, productPath: string): Promise<void> {
  await page.goto(`/p/${productPath}`);
  await page.getByRole('button', { name: 'Ajouter au panier' }).click();
  await expect(page).toHaveURL(/\/cart$/);
  await expect(page.getByTestId('cart-line').first()).toBeVisible();
}

/**
 * Tick a Kopang radio / checkbox: the native input is visually hidden (`.kp-sr`) and its `<label>`
 * draws the box, so — like a shopper — click the label, then assert the input state.
 */
export async function choose(page: Page, role: 'radio' | 'checkbox', name: RegExp | string): Promise<void> {
  const input: Locator = page.getByRole(role, { name });
  if (!(await input.isChecked())) {
    // Click the drawn box (the CGV label also contains a link that must not be hit).
    await page.locator('label').filter({ has: input }).locator('.kp-check__box').click();
  }
  await expect(input).toBeChecked();
}

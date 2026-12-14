import { existsSync, readFileSync, readdirSync, statSync } from 'node:fs';
import { resolve } from 'node:path';
import { type Page, expect as baseExpect, request, test } from '@playwright/test';

import {
  E2E,
  VIEWPORTS,
  addToCart,
  adminApi,
  adminTest,
  choose,
  dismissCookieNotice,
  expectNoAxeViolations,
} from '../support/env';

/**
 * Sprint P1.4b — Pick-up point delivery & Mondial Relay (R1, R2, R3):
 * - Admin configuration of Mondial Relay (channel scope, write-only secrets never returned,
 *   synthetic « Tester la connexion » against the local mock server);
 * - R1: search for `75011` (sorted list, French hours/closures, keyboard selection, `aria-live`),
 *   15-minute cache hit verified via mock `searchCalls`, 7 s carrier delay showing temporary
 *   unavailability while home delivery stays selectable;
 * - R2: deleted point rejected before PlaceOrder Phase 1; < 24 h timeout proceeds with frozen
 *   snapshot and « Point non revérifié » badge in Admin order detail & shipments; frozen point
 *   shown on Order Confirmation, Customer Area, Guest Tracking, emails, and Admin; relay point
 *   NEVER saved in customer address book;
 * - R3: zero browser requests to any carrier, map, or CDN; zero credentials/PII in service logs;
 *   axe WCAG 2.1 AA passes at 375 px and 1280 px on the open pick-up point selector.
 */
test.describe.configure({ mode: 'serial', timeout: 240_000 });
test.use({ actionTimeout: 25_000 });
const expect = baseExpect.configure({ timeout: 30_000 });

const STATE_DIR = resolve(__dirname, '../../.gelyan-e2e');
const ENSEIGNE = 'BDTEST13';
const PRIVATE_KEY = 'TestAPI1key';
const CUSTOMER_PASSWORD = 'Kopang12';
const RECIPIENT_PHONE = '06 44 55 66 77';
const RECIPIENT_PHONE_E164 = '+33644556677';

async function mrControl(body: Record<string, unknown>): Promise<void> {
  const ctx = await request.newContext({ baseURL: E2E.mondialRelayUrl });
  const res = await ctx.post('/__control', { data: body });
  expect(res.status()).toBe(200);
  await ctx.dispose();
}

async function mrReset(): Promise<void> {
  const ctx = await request.newContext({ baseURL: E2E.mondialRelayUrl });
  const res = await ctx.post('/__reset');
  expect(res.status()).toBe(200);
  await ctx.dispose();
}

async function mrState(): Promise<{ callCount: number; searchCalls: number; lookupCalls: number }> {
  const ctx = await request.newContext({ baseURL: E2E.mondialRelayUrl });
  const res = await ctx.get('/__state');
  expect(res.status()).toBe(200);
  const json = await res.json();
  await ctx.dispose();
  return json;
}

async function enableMondialRelayViaAdminApi(): Promise<string> {
  const api = await adminApi();
  const scopeRes = await api.get('/api/admin/v1/scopes');
  expect(scopeRes.status()).toBe(200);
  const scopes = await scopeRes.json();
  const channelId = scopes.channels[0].id as string;

  const saveRes = await api.put('/api/admin/v1/config/values', {
    data: {
      scope_type: 'channel',
      scope_id: channelId,
      updates: [
        { module_id: 'shipping_mondial_relay', path: 'enabled', value: true },
        { module_id: 'shipping_mondial_relay', path: 'credentials.enseigne', value: ENSEIGNE },
        { module_id: 'shipping_mondial_relay', path: 'credentials.private_key', value: PRIVATE_KEY },
      ],
    },
  });
  expect(saveRes.status(), 'enable Mondial Relay config').toBe(200);

  // R3: write-only secrets must never appear in Admin config GET response
  const readRes = await api.get(`/api/admin/v1/config/values?scope_type=channel&scope_id=${channelId}`);
  expect(readRes.status()).toBe(200);
  const readText = await readRes.text();
  expect(readText.includes(ENSEIGNE)).toBe(false);
  expect(readText.includes(PRIVATE_KEY)).toBe(false);

  await api.dispose();
  return channelId;
}

async function mailedMessage(to: string, pattern: RegExp, after = 0): Promise<string> {
  const dir = resolve(STATE_DIR, 'mail');
  let found = '';
  await expect
    .poll(
      () => {
        if (!existsSync(dir)) return '';
        let newest = 0;
        for (const entry of readdirSync(dir, { withFileTypes: true }).filter((f) => f.isFile())) {
          const file = resolve(dir, entry.name);
          const at = statSync(file).mtimeMs;
          if (at < after || at < newest) continue;
          const text = readFileSync(file, 'utf8');
          const recipient = /^To: (.*)$/m.exec(text)?.[1]?.trim().toLowerCase();
          if (recipient === to.toLowerCase() && pattern.test(text)) {
            newest = at;
            found = text;
          }
        }
        return found;
      },
      { message: `an email to ${to} matching ${pattern}` },
    )
    .not.toBe('');
  return found;
}

function attachNoExternalRequestsGuard(page: Page): string[] {
  const externalUrls: string[] = [];
  page.on('request', (req) => {
    const raw = req.url();
    if (!raw.startsWith('http://') && !raw.startsWith('https://')) return;
    const host = new URL(raw).hostname;
    if (host !== '127.0.0.1' && host !== 'localhost') {
      externalUrls.push(raw);
    }
  });
  return externalUrls;
}

async function fillBillingAndRecipient(page: Page, email?: string): Promise<void> {
  if (email && (await page.locator('#email').count()) > 0) {
    await page.locator('#email').fill(email);
  }
  await page.locator('#firstName').fill('Camille');
  await page.locator('#lastName').fill('Laurent');
  await page.locator('#street1').fill('10 rue de Rivoli');
  await page.locator('#postcode').fill('75001');
  await page.locator('#city').fill('Paris');
  await page.locator('#pickupFirstName').fill('Camille');
  await page.locator('#pickupLastName').fill('Laurent');
  await page.locator('#pickupPhone').fill(RECIPIENT_PHONE);
  await choose(page, 'radio', /Virement bancaire/);
  await choose(page, 'checkbox', /Conditions Générales|conditions générales/i);
}

test.beforeEach(async () => {
  await mrReset();
});

test.afterAll(async () => {
  await mrReset();
});

adminTest('Admin configures Mondial Relay and runs synthetic connection test', async ({ page, context }) => {
  await enableMondialRelayViaAdminApi();
  const api = await adminApi();
  const signedIn = await api.storageState();
  await api.dispose();
  await context.addCookies(signedIn.cookies);

  await page.goto(`${E2E.apiUrl}/admin/settings/shipping`);
  await expect(page.getByRole('heading', { level: 1, name: 'Livraison' })).toBeVisible();
  await expect(page.getByText('Mondial Relay — Point Relais')).toBeVisible();

  // Switch scope selector to Channel so Mondial Relay channel settings & connection status appear
  const scopeSelect = page.getByRole('combobox', { name: /Périmètre|Portée/ }).first();
  if (await scopeSelect.isVisible()) {
    await scopeSelect.click();
    await page.getByRole('option', { name: /Canal|Kopang/ }).first().click();
  }

  const testBtn = page.getByTestId('pickup-carrier-test-btn');
  await expect(testBtn).toBeVisible();
  await expect(testBtn).toBeEnabled();
  await testBtn.click();
  await expect(page.getByTestId('pickup-carrier-test-result')).toContainText('Connexion réussie');
});

test('R1 + R3: search 75011, keyboard selection, 15-min cache hit, 7s outage fallback, zero external requests & axe 375/1280', async ({
  page,
}) => {
  await enableMondialRelayViaAdminApi();
  await dismissCookieNotice(page);
  const externalUrls = attachNoExternalRequestsGuard(page);

  await addToCart(page, 'hoodie-essentiel-kopang-noir');
  await page.goto('/checkout');
  await expect(page.getByRole('heading', { level: 1, name: 'Commande' })).toBeVisible();

  // Select Mondial Relay Point Relais method
  const relayRadio = page.getByRole('radio', { name: /Point Relais Mondial Relay/ });
  await expect(relayRadio).toBeAttached();
  await relayRadio.check({ force: true });

  await expect(page.getByTestId('pickup-picker')).toBeVisible();
  await page.getByTestId('pickup-postcode').fill('75011');
  await page.getByTestId('pickup-search-btn').click();

  // R1: results announced in aria-live="polite", sorted by distance, French hours & closures
  const live = page.getByTestId('pickup-live-status');
  await expect(live).toHaveAttribute('aria-live', 'polite');
  await expect(live).toContainText('3 points relais trouvés près de 75011');

  const cards = page.getByTestId('pickup-point-card');
  await expect(cards).toHaveCount(3);
  await expect(cards.nth(0)).toContainText('LIBRAIRIE VOLTAIRE RELAIS');
  await expect(cards.nth(0)).toContainText('320 m');
  await expect(cards.nth(0)).toContainText('Accessible PMR');
  await expect(cards.nth(0)).toContainText('Fermé du 14 août 2027 au 16 août 2027');
  await expect(cards.nth(1)).toContainText('LOCKER PARMENTIER 24/7');
  await expect(cards.nth(1)).toContainText('950 m');
  await expect(cards.nth(2)).toContainText('ATELIER ROQUETTE COLIS');
  await expect(cards.nth(2)).toContainText('2,4 km');

  // Open hours table and verify French day label
  await cards.nth(0).locator('summary').click();
  await expect(cards.nth(0).getByTestId('pickup-point-hours')).toContainText('Lundi');

  // R3: axe WCAG 2.1 AA at 1280 px and 375 px on open pick-up selector + recipient form
  for (const vp of VIEWPORTS) {
    await page.setViewportSize({ width: vp.width, height: vp.height });
    await expectNoAxeViolations(page, `checkout pickup picker open ${vp.name}`);
  }
  await page.setViewportSize({ width: 1280, height: 800 });

  // R1 + MR-07: browse across all 3 points via keyboard ArrowDown without triggering PUT /cart/shipping,
  // then confirm point #3 via « Valider ce point relais » (1 single PUT call) and verify live status stays mounted (MR-08)
  let putShippingCalls = 0;
  page.on('request', (req) => {
    if (req.method() === 'PUT' && req.url().includes('/api/store/v1/cart/shipping')) {
      putShippingCalls += 1;
    }
  });
  const firstPointRadio = cards.nth(0).locator('input[type="radio"]');
  await firstPointRadio.focus();
  await page.keyboard.press('Space');
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('ArrowDown');
  expect(putShippingCalls, 'ArrowDown browsing must not commit intermediate selections').toBe(0);
  await expect(cards).toHaveCount(3);
  await page.getByTestId('pickup-confirm-btn').click();
  await expect(page.getByTestId('selected-pickup-name')).toContainText('ATELIER ROQUETTE COLIS');
  expect(putShippingCalls).toBe(1);
  await expect(page.getByTestId('pickup-live-status')).toContainText('Point relais sélectionné : ATELIER ROQUETTE COLIS');

  // R1: second search for 75011 within 15 min must hit in-memory cache (mock searchCalls unchanged!)
  const beforeSecondSearch = await mrState();
  await page.getByTestId('change-pickup-point').click();
  await page.getByTestId('pickup-postcode').fill('75011');
  await page.getByTestId('pickup-search-btn').click();
  await expect(page.getByTestId('pickup-point-card')).toHaveCount(3);
  const afterSecondSearch = await mrState();
  expect(
    afterSecondSearch.searchCalls,
    'second identical search within 15 min must hit cache without calling carrier',
  ).toBe(beforeSecondSearch.searchCalls);

  // R1: 7 s carrier delay -> temporary unavailability alert while Standard home delivery stays selectable
  await mrControl({ delayMs: 7000 });
  await page.getByTestId('pickup-postcode').fill('75001');
  await page.getByTestId('pickup-search-btn').click();
  await expect(page.getByTestId('pickup-search-error')).toContainText('momentanément indisponible');
  const homeRadio = page.getByRole('radio', { name: /Colis suivi France/ });
  await expect(homeRadio).toBeEnabled();
  await homeRadio.check({ force: true });
  await expect(homeRadio).toBeChecked();

  // R3: zero browser requests to any carrier, map, or CDN
  expect(externalUrls, `unexpected external browser requests: ${externalUrls.join(', ')}`).toEqual([]);
});

adminTest(
  'R2 + R3: deleted point rejected, <24h timeout succeeds with Admin unverified badge, frozen point everywhere & excluded from address book',
  async ({ page, context, browser }) => {
    await enableMondialRelayViaAdminApi();
    await dismissCookieNotice(page);
    const externalUrls = attachNoExternalRequestsGuard(page);

    // 1. Register & verify a customer account so we can test Customer Area + Address Book exclusion
    const customerEmail = `relay.client.${Date.now()}@example.test`;
    const mailStartedAt = Date.now();
    await page.goto('/compte/inscription');
    await page.locator('#reg-first').fill('Camille');
    await page.locator('#reg-last').fill('Laurent');
    await page.locator('#reg-email').fill(customerEmail);
    await page.locator('#reg-password').fill(CUSTOMER_PASSWORD);
    await page.getByRole('button', { name: 'Créer mon compte' }).click();
    await expect(page.getByTestId('register-done')).toBeVisible();

    const verMail = await mailedMessage(customerEmail, /\/compte\/verification#t=([A-Za-z0-9_-]+)/, mailStartedAt);
    const verPath = /\/compte\/verification#t=[A-Za-z0-9_-]+/.exec(verMail)![0];
    await page.goto(verPath);
    await page.locator('#verify-password').fill(CUSTOMER_PASSWORD);
    await page.getByRole('button', { name: 'Confirmer mon adresse' }).click();
    await expect(page).toHaveURL(/\/compte$/);

    // 2. Add hoodie to cart, pick point 000101, then delete 000101 on mock -> PlaceOrder rejected before Phase 1!
    await addToCart(page, 'hoodie-essentiel-kopang-noir');
    await page.goto('/checkout');
    await page.getByRole('radio', { name: /Point Relais Mondial Relay/ }).check({ force: true });
    await page.getByTestId('pickup-postcode').fill('75011');
    await page.getByTestId('pickup-search-btn').click();
    await page.getByTestId('pickup-point-card').nth(0).locator('input[type="radio"]').check({ force: true });
    await page.getByTestId('pickup-confirm-btn').click();
    await expect(page.getByTestId('selected-pickup-name')).toContainText('LIBRAIRIE VOLTAIRE RELAIS');

    // Address book save checkbox must be hidden for relay delivery
    await expect(page.getByTestId('save-address')).toHaveCount(0);

    await mrControl({ removedPointIds: ['000101'] });
    await fillBillingAndRecipient(page);
    await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();
    await expect(page.getByText(/Ce point relais n’est plus disponible/i)).toBeVisible();
    await expect(page.getByTestId('selected-pickup-point')).toHaveCount(0);

    // 3. Reset mock, re-pick 000101, then inject 7 s delay (< 24 h snapshot!) -> order SUCCEEDS as unverified!
    await mrReset();
    await page.getByTestId('pickup-postcode').fill('75011');
    await page.getByTestId('pickup-search-btn').click();
    await page.getByTestId('pickup-point-card').nth(0).locator('input[type="radio"]').check({ force: true });
    await page.getByTestId('pickup-confirm-btn').click();
    await expect(page.getByTestId('selected-pickup-name')).toContainText('LIBRAIRIE VOLTAIRE RELAIS');

    await mrControl({ delayMs: 7000 });
    const orderMailAfter = Date.now();
    await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();
    await expect(page).toHaveURL(/\/order-confirmation/);
    await expect(page.getByTestId('confirmation-pickup-point')).toContainText('LIBRAIRIE VOLTAIRE RELAIS');
    await expect(page.getByTestId('confirmation-pickup-point')).toContainText('75011 PARIS');

    // Capture order number from confirmation page
    const orderNumberText = await page.getByText(/ORD-\d{4}-\d+/).first().textContent();
    const orderNumber = /ORD-\d{4}-\d+/.exec(orderNumberText ?? '')![0];

    // Verify order confirmation email carries frozen pick-up point
    const confMail = await mailedMessage(customerEmail, new RegExp(orderNumber), orderMailAfter);
    expect(confMail).toContain('LIBRAIRIE VOLTAIRE RELAIS');
    expect(confMail).toContain('75011 PARIS');

    // Verify Customer Area displays frozen pick-up point AND Address Book NEVER contains relay address!
    await page.goto('/compte/commandes');
    await page.getByRole('link', { name: new RegExp(orderNumber) }).click();
    await expect(page.getByTestId('order-pickup-point')).toContainText('LIBRAIRIE VOLTAIRE RELAIS');
    await expect(page.getByTestId('order-pickup-point')).toContainText('75011 PARIS');

    await page.goto('/compte/adresses');
    await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
    await expect(page.locator('body')).not.toContainText('LIBRAIRIE VOLTAIRE RELAIS');
    await expect(page.locator('body')).not.toContainText('14 BOULEVARD VOLTAIRE');

    // 4. Guest order -> verify Guest Tracking link & page display frozen pick-up point
    await mrReset();
    const guestContext = await browser.newContext();
    const guestPage = await guestContext.newPage();
    await dismissCookieNotice(guestPage);
    const guestEmail = `relay.guest.${Date.now()}@example.test`;
    const guestAfter = Date.now();
    await addToCart(guestPage, 'hoodie-essentiel-kopang-noir');
    await guestPage.goto('/checkout');
    await guestPage.getByRole('radio', { name: /Point Relais Mondial Relay/ }).check({ force: true });
    await guestPage.getByTestId('pickup-postcode').fill('75011');
    await guestPage.getByTestId('pickup-search-btn').click();
    await guestPage.getByTestId('pickup-point-card').nth(0).locator('input[type="radio"]').check({ force: true });
    await guestPage.getByTestId('pickup-confirm-btn').click();
    await fillBillingAndRecipient(guestPage, guestEmail);
    await guestPage.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();
    await expect(guestPage).toHaveURL(/\/order-confirmation/);

    const trackMail = await mailedMessage(guestEmail, /\/suivi-commande#t=([A-Za-z0-9_-]+)/, guestAfter);
    expect(trackMail).toContain('LIBRAIRIE VOLTAIRE RELAIS');
    const trackPath = /\/suivi-commande#t=[A-Za-z0-9_-]+/.exec(trackMail)![0];
    await guestPage.goto(trackPath);
    await expect(guestPage.getByTestId('order-pickup-point')).toContainText('LIBRAIRIE VOLTAIRE RELAIS');
    await guestContext.close();

    // 5. Admin order detail & shipment panel show frozen point, ID 000101, and « Point non revérifié » badge!
    const api = await adminApi();
    const listRes = await api.get(`/api/admin/v1/orders?q=${encodeURIComponent(orderNumber)}`);
    expect(listRes.status()).toBe(200);
    const orderId = (await listRes.json()).items[0].id as string;
    const detailRes = await api.get(`/api/admin/v1/orders/${orderId}`);
    const orderDetail = await detailRes.json();

    // Confirm bank transfer + create shipment via Admin API so we verify shipment pickup display too
    const payRes = await api.post(`/api/admin/v1/orders/${orderId}/confirm-bank-transfer`, {
      data: { received_amount: orderDetail.grand_total, bank_reference: 'VIR-RELAY-E2E' },
    });
    expect(payRes.status()).toBe(200);
    const shipRes = await api.post(`/api/admin/v1/orders/${orderId}/shipments`, {
      data: {
        carrier_code: 'mondial_relay',
        method_code: 'relay',
        mark_as_shipped: true,
        tracks: [{ carrier_code: 'mondial_relay', tracking_number: 'MR000101E2E' }],
      },
    });
    expect(shipRes.status()).toBe(201);
    const signedIn = await api.storageState();
    await api.dispose();

    // Open Admin order detail in browser and inspect order + shipment frozen pick-up point & unverified badge
    await context.addCookies(signedIn.cookies);
    await page.goto(`${E2E.apiUrl}/admin/orders/${orderId}`);

    await expect(page.getByTestId('admin-order-pickup-point')).toContainText('LIBRAIRIE VOLTAIRE RELAIS');
    await expect(page.getByTestId('admin-order-pickup-point')).toContainText('000101');
    await expect(page.getByTestId('pickup-unverified-badge')).toContainText('Point non revérifié');
    await expect(page.getByTestId('admin-shipment-pickup-point')).toContainText('LIBRAIRIE VOLTAIRE RELAIS');
    await expect(page.getByTestId('shipment-pickup-unverified-badge')).toContainText('Point non revérifié');

    // R3: zero external requests & zero secrets/phone in services.log
    expect(externalUrls).toEqual([]);
    const logs = readFileSync(resolve(STATE_DIR, 'services.log'), 'utf8');
    expect(logs.includes(ENSEIGNE), 'enseigne must never appear in services.log').toBe(false);
    expect(logs.includes(PRIVATE_KEY), 'private_key must never appear in services.log').toBe(false);
    expect(logs.includes(RECIPIENT_PHONE_E164), 'recipient phone must never appear in services.log').toBe(false);
  },
);

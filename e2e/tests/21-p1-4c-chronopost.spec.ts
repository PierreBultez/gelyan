import { type Page, expect as baseExpect, request, test } from '@playwright/test';

import { PLAID } from '../support/catalog';
import {
  E2E,
  VIEWPORTS,
  addToCart,
  adminApi,
  adminTest,
  dismissCookieNotice,
  expectNoAxeViolations,
} from '../support/env';
import {
  RECIPIENT_PHONE_E164,
  attachNoExternalRequestsGuard,
  fillBillingAndRecipient,
  searchPickupPoints,
  tickPickupPoint,
  mailedMessage,
  servicesLogWithWitness,
} from '../support/pickup';

/**
 * Sprint P1.4c — Chronopost Pickup next to Mondial Relay (R1–R4), on the two local mocks.
 * The mocks share the point id `000101` on purpose. These results prove nothing about the real
 * Chronopost service.
 */
test.describe.configure({ mode: 'serial', timeout: 240_000 });
test.use({ actionTimeout: 25_000 });
const expect = baseExpect.configure({ timeout: 30_000 });

const ACCOUNT = '10203040';
const PASSWORD = '505152';
const PRODUCT = PLAID.slug;
const CHRONOPOST = /Chronopost Pickup/;
const MONDIAL_RELAY = /Point Relais Mondial Relay/;
const HOME = /Colis suivi France/;
const PAY = 'Commande avec obligation de paiement';

interface MockState {
  searchCalls: number;
  lookupCalls: number;
  calls: { kind: string; postcode?: string; withAccount?: boolean }[];
  fixtureClosures: Record<string, [string, string][]>;
}

async function mock<T = unknown>(baseURL: string, path: string, data?: unknown): Promise<T> {
  const ctx = await request.newContext({ baseURL });
  const res = path === '/__state' ? await ctx.get(path) : await ctx.post(path, { data });
  expect(res.status()).toBe(200);
  const json = (await res.json()) as T;
  await ctx.dispose();
  return json;
}
const control = (data: Record<string, unknown>) => mock(E2E.chronopostUrl, '/__control', data);
const state = () => mock<MockState>(E2E.chronopostUrl, '/__state');

/** Both carriers on, with valid accounts. */
async function enableBothCarriers(): Promise<string> {
  const api = await adminApi();
  const channelId = (await (await api.get('/api/admin/v1/scopes')).json()).channels[0].id as string;
  const chronopost = (path: string, value: unknown) => ({ module_id: 'shipping_chronopost', path, value });
  const relay = (path: string, value: unknown) => ({ module_id: 'shipping_mondial_relay', path, value });
  const saved = await api.put('/api/admin/v1/config/values', {
    data: {
      scope_type: 'channel',
      scope_id: channelId,
      updates: [
        relay('enabled', true),
        relay('credentials.enseigne', 'BDTEST13'),
        relay('credentials.private_key', 'TestAPI1key'),
        chronopost('enabled', true),
        chronopost('credentials.account_number', ACCOUNT),
        chronopost('credentials.password', PASSWORD),
        chronopost('product_code', 'T1'),
      ],
    },
  });
  expect(saved.status(), 'both carriers configured').toBe(200);
  const values = await (
    await api.get(`/api/admin/v1/config/values?scope_type=channel&scope_id=${channelId}`)
  ).text();
  expect(values.includes(ACCOUNT) || values.includes(PASSWORD), 'secrets are write-only').toBe(false);
  await api.dispose();
  return channelId;
}

/** One successful connection test lifts a remembered refusal (an administrator has 10 per 10 min). */
async function acceptChronopostAgain(channelId: string): Promise<void> {
  const api = await adminApi();
  const tested = await api.post(
    `/api/admin/v1/shipping/pickup-carriers/chronopost/test?channel_id=${channelId}`,
  );
  expect((await tested.json()).ok).toBe(true);
  await api.dispose();
}

async function switchTo(page: Page, name: RegExp): Promise<void> {
  const radio = page.getByRole('radio', { name });
  await expect(radio).toBeEnabled();
  await radio.check({ force: true });
  await expect(radio).toBeChecked();
  // The radios are enabled again once the API has applied the new method.
  await expect(radio).toBeEnabled();
}

async function searchPoints(page: Page, postcode: string): Promise<void> {
  await searchPickupPoints(page, postcode);
}

async function pickFirstPoint(page: Page, name: string): Promise<void> {
  await searchPoints(page, '75011');
  await tickPickupPoint(page, 0);
  await page.getByTestId('pickup-confirm-btn').click();
  await expect(page.getByTestId('selected-pickup-name')).toContainText(name);
}

async function openCheckout(page: Page): Promise<void> {
  await dismissCookieNotice(page);
  await addToCart(page, PRODUCT);
  await page.goto('/checkout');
  await expect(page.getByRole('heading', { level: 1, name: 'Commande' })).toBeVisible();
}

const resetMocks = async () => {
  await mock(E2E.chronopostUrl, '/__reset');
  await mock(E2E.mondialRelayUrl, '/__reset');
};
test.beforeEach(resetMocks);
test.afterAll(resetMocks);

adminTest('R4: Admin explains the account problem and the connection test outcome', async ({ page, context }) => {
  const channelId = await enableBothCarriers();
  const api = await adminApi();
  await context.addCookies((await api.storageState()).cookies);
  await api.dispose();

  await page.goto(`${E2E.apiUrl}/admin/settings/shipping`);
  await expect(page.getByRole('heading', { level: 1, name: 'Livraison' })).toBeVisible();
  await page.getByLabel('Réglages pour').selectOption(`channel:${channelId}`);

  const panel = (carrier: string) =>
    page.locator(`[data-testid="pickup-carrier-status-panel"][data-carrier="${carrier}"]`);
  await expect(panel('mondial_relay')).toBeVisible();
  const chronopost = panel('chronopost');
  await expect(chronopost).toContainText('État de la connexion Chronopost');
  const run = async (expected: string) => {
    await chronopost.getByTestId('pickup-carrier-test-btn').click();
    await expect(chronopost.getByTestId('pickup-carrier-test-result')).toContainText(expected);
  };

  await run('a accepté la recherche de test');
  const probe = (await state()).calls.at(-1);
  expect(probe, 'fixed public postcode, no customer data').toMatchObject({ kind: 'search', postcode: '75001' });

  await control({ account: '00000001' });
  await run('Identifiants refusés');
  await expect(chronopost.getByTestId('pickup-carrier-status-badge')).toContainText('Identifiants refusés');
  await expect(chronopost.getByTestId('pickup-carrier-credentials-alert')).toContainText('n’est plus proposé');
  for (const vp of VIEWPORTS) {
    await page.setViewportSize({ width: vp.width, height: vp.height });
    await expectNoAxeViolations(page, `shipping settings, refused account ${vp.name}`);
  }
  await page.setViewportSize({ width: 1280, height: 800 });

  await control({ account: ACCOUNT, productCode: 'ZZ' });
  await run('Code produit refusé');
  await control({ productCode: 'T1', failStatus: 503 });
  await run('Service indisponible');
  await control({ failStatus: null });
  await run('a accepté la recherche de test');
  await expect(chronopost.getByTestId('pickup-carrier-status-badge')).toContainText('Prêt');
});

test('R1 + R3: Chronopost search, keyboard, cache, 7 s delay with the other modes available', async ({ page }) => {
  await enableBothCarriers();
  const externalUrls = attachNoExternalRequestsGuard(page);
  await openCheckout(page);
  await switchTo(page, CHRONOPOST);
  await searchPoints(page, '75011');

  const live = page.getByTestId('pickup-live-status');
  await expect(live).toHaveAttribute('aria-live', 'polite');
  await expect(live).toContainText('3 points relais trouvés près de 75011');
  const cards = page.getByTestId('pickup-point-card');
  await expect(cards).toHaveCount(3);
  for (const [i, name, distance] of [
    [0, 'EPICERIE OBERKAMPF PICKUP', '280 m'],
    [1, 'CONSIGNE PICKUP REPUBLIQUE', '890 m'],
    [2, 'PRESSING CHARONNE PICKUP', '1,9 km'],
  ] as const) {
    await expect(cards.nth(i)).toContainText(name);
    await expect(cards.nth(i)).toContainText(distance);
  }
  await expect(cards.nth(0)).toContainText('Accessible PMR');
  const [from, to] = (await state()).fixtureClosures['000101'][0].map((iso) =>
    new Intl.DateTimeFormat('fr-FR', { dateStyle: 'long', timeZone: 'UTC' }).format(new Date(iso)),
  );
  await expect(cards.nth(0)).toContainText(`Fermé du ${from} au ${to}`);
  await cards.nth(0).locator('summary').click();
  const hours = cards.nth(0).getByTestId('pickup-point-hours');
  await expect(hours.getByRole('row', { name: /Lundi/ })).toContainText('09:00 – 12:30, 14:00 – 19:00');
  await expect(hours.getByRole('row', { name: /Dimanche/ })).toContainText('Fermé');

  for (const vp of VIEWPORTS) {
    await page.setViewportSize({ width: vp.width, height: vp.height });
    await expectNoAxeViolations(page, `checkout Chronopost picker ${vp.name}`);
  }
  await page.setViewportSize({ width: 1280, height: 800 });

  // Keyboard only: Enter searches, the results heading takes focus, arrows browse, Enter confirms.
  // This second identical search is answered by the cache.
  const before = (await state()).searchCalls;
  const focused = () =>
    page.evaluate(() => {
      const el = document.activeElement as HTMLInputElement | null;
      return el?.type === 'radio' ? el.value : (el?.getAttribute('data-testid') ?? '');
    });
  await page.getByTestId('pickup-postcode').focus();
  await page.keyboard.press('Enter');
  await expect.poll(focused).toBe('pickup-results-heading');
  expect((await state()).searchCalls, 'no carrier call within 15 minutes').toBe(before);
  await page.keyboard.press('Tab');
  await expect.poll(focused).toBe('000101');
  await page.keyboard.press('Space');
  await page.keyboard.press('ArrowDown');
  await expect.poll(focused).toBe('CHR202');
  await page.keyboard.press('Enter');
  await expect(page.getByTestId('selected-pickup-name')).toContainText('CONSIGNE PICKUP REPUBLIQUE');
  await expect(live).toContainText('Point relais sélectionné : CONSIGNE PICKUP REPUBLIQUE');

  // Slow Chronopost: a clear message, and the two other modes still work.
  await control({ delayMs: 7000 });
  await page.getByTestId('change-pickup-point').click();
  await searchPoints(page, '75001');
  await expect(page.getByTestId('pickup-search-error')).toContainText('momentanément indisponible');
  await switchTo(page, MONDIAL_RELAY);
  await searchPoints(page, '75001');
  await expect(page.getByTestId('pickup-point-card')).toContainText(['RELAIS RIVOLI CENTRE']);
  await switchTo(page, HOME);
  expect(externalUrls).toEqual([]);
});

test('R3: no search reaches the carrier just left while the new one is being saved', async ({ page }) => {
  await enableBothCarriers();
  await openCheckout(page);
  await switchTo(page, CHRONOPOST);
  await page.getByTestId('pickup-postcode').fill('75001');

  // Hold the answer of the next method change for as long as the pending state is checked.
  let release = () => {};
  const held = new Promise<void>((resolve) => (release = resolve));
  await page.route('**/api/store/v1/cart/shipping', async (route) => {
    await held;
    await route.continue();
  });
  const searched: (string | null)[] = [];
  page.on('request', (r) => {
    const url = new URL(r.url());
    if (url.pathname.endsWith('/pickup-points')) searched.push(url.searchParams.get('carrier'));
  });
  await page.getByRole('radio', { name: MONDIAL_RELAY }).check({ force: true });

  const button = page.getByTestId('pickup-search-btn');
  await expect(button).toHaveAttribute('aria-disabled', 'true');
  await expect(page.getByTestId('pickup-live-status')).toContainText('Changement de mode de livraison en cours');
  await button.click({ force: true });
  await page.getByTestId('pickup-postcode').press('Enter');
  for (const vp of VIEWPORTS) {
    await page.setViewportSize({ width: vp.width, height: vp.height });
    await expectNoAxeViolations(page, `checkout method change pending ${vp.name}`);
  }
  expect(searched).toEqual([]);

  release();
  await expect(button).not.toHaveAttribute('aria-disabled', 'true');
  await searchPoints(page, '75001');
  await expect(page.getByTestId('pickup-point-card')).toContainText(['RELAIS RIVOLI CENTRE']);
  expect(searched).toEqual(['mondial_relay']);
});

adminTest(
  'R2 + R3: no ghost point between carriers, removed point refused, outage tolerated, frozen point everywhere',
  async ({ page, context }) => {
    await enableBothCarriers();
    const externalUrls = attachNoExternalRequestsGuard(page);
    const email = `chronopost.${Date.now()}@example.test`;
    const startedAt = Date.now();
    await openCheckout(page);

    // Same id 000101 at both carriers.
    await switchTo(page, MONDIAL_RELAY);
    await pickFirstPoint(page, 'LIBRAIRIE VOLTAIRE RELAIS');
    await switchTo(page, CHRONOPOST);
    await expect(page.getByTestId('selected-pickup-point')).toHaveCount(0);
    await expect(page.getByTestId('pickup-picker')).not.toContainText('LIBRAIRIE VOLTAIRE RELAIS');
    await searchPoints(page, '75011');
    await expect(page.getByTestId('pickup-point-card')).toHaveCount(3);
    await expect(page.locator('input[name="pickupPointChoice"]:checked')).toHaveCount(0);
    await pickFirstPoint(page, 'EPICERIE OBERKAMPF PICKUP');

    await control({ removedPointIds: ['000101'] });
    await fillBillingAndRecipient(page, email);
    await page.getByRole('button', { name: PAY }).click();
    await expect(page.getByText(/Ce point relais n’est plus disponible/i)).toBeVisible();
    await expect(page.getByTestId('selected-pickup-point')).toHaveCount(0);

    await control({ removedPointIds: [] });
    await pickFirstPoint(page, 'EPICERIE OBERKAMPF PICKUP');
    await control({ delayMs: 7000 });
    await page.getByRole('button', { name: PAY }).click();
    await expect(page).toHaveURL(/\/order-confirmation/);
    await expect(page.getByTestId('confirmation-pickup-point')).toContainText('EPICERIE OBERKAMPF PICKUP');
    await control({ delayMs: 0 });
    const orderNumber = /ORD-\d{4}-\d+/.exec(
      (await page.getByText(/ORD-\d{4}-\d+/).first().textContent()) ?? '',
    )![0];

    const confirmation = await mailedMessage(email, new RegExp(orderNumber), startedAt);
    expect(confirmation).toContain('EPICERIE OBERKAMPF PICKUP');
    const tracking = await mailedMessage(email, /\/suivi-commande#t=/, startedAt);
    await page.goto(/\/suivi-commande#t=[A-Za-z0-9_-]+/.exec(tracking)![0]);
    await expect(page.getByTestId('order-pickup-point')).toContainText('EPICERIE OBERKAMPF PICKUP');

    const api = await adminApi();
    const orders = await (await api.get(`/api/admin/v1/orders?q=${orderNumber}`)).json();
    const orderId = orders.items[0].id as string;
    const order = await (await api.get(`/api/admin/v1/orders/${orderId}`)).json();
    const paid = await api.post(`/api/admin/v1/orders/${orderId}/confirm-bank-transfer`, {
      data: { received_amount: order.grand_total, bank_reference: 'VIR-CHR-E2E' },
    });
    expect(paid.status()).toBe(200);
    const shipped = await api.post(`/api/admin/v1/orders/${orderId}/shipments`, {
      data: {
        carrier_code: 'chronopost',
        method_code: 'pickup',
        mark_as_shipped: true,
        tracks: [{ carrier_code: 'chronopost', tracking_number: 'XX000000000FR' }],
      },
    });
    expect(shipped.status()).toBe(201);
    await context.addCookies((await api.storageState()).cookies);
    await api.dispose();

    await page.goto(`${E2E.apiUrl}/admin/orders/${orderId}`);
    const point = page.getByTestId('admin-order-pickup-point');
    await expect(point).toContainText('EPICERIE OBERKAMPF PICKUP');
    await expect(point).toContainText('000101');
    await expect(page.getByTestId('pickup-unverified-badge')).toContainText('Point non revérifié');
    await expect(page.getByTestId('admin-shipment-pickup-point')).toContainText('EPICERIE OBERKAMPF PICKUP');
    await expect(page.getByTestId('shipment-pickup-unverified-badge')).toContainText('Point non revérifié');

    expect(externalUrls).toEqual([]);
    const logs = servicesLogWithWitness([
      'chronopost PointRelaisServiceWS request failed',
      'pickup point re-verification unavailable; outage tolerance applied',
    ]);
    for (const secret of [ACCOUNT, PASSWORD, 'accountNumber', RECIPIENT_PHONE_E164]) {
      expect(logs.includes(secret), 'secret or SOAP body in services.log').toBe(false);
    }
  },
);

test('R4: a refused account withdraws only Chronopost during checkout', async ({ page }) => {
  const channelId = await enableBothCarriers();
  await openCheckout(page);
  await switchTo(page, CHRONOPOST);
  await control({ account: '00000001' });
  await searchPoints(page, '69001');

  await expect(page.getByRole('radio', { name: CHRONOPOST })).toHaveCount(0);
  await expect(page.getByText('Ce mode de livraison n’est plus proposé. Choisissez-en un autre.')).toBeVisible();
  await expectNoAxeViolations(page, 'checkout after Chronopost withdrawal');
  await switchTo(page, MONDIAL_RELAY);
  await pickFirstPoint(page, 'LIBRAIRIE VOLTAIRE RELAIS');
  await switchTo(page, HOME);

  // Accepted again: one successful connection test brings the method back.
  await control({ account: ACCOUNT });
  await acceptChronopostAgain(channelId);
  await page.reload();
  await expect(page.getByRole('radio', { name: CHRONOPOST })).toBeAttached();
});

test('Signed-in customer orders to a Pickup point while Chronopost is the only relay carrier', async ({ page }) => {
  const channelId = await enableBothCarriers();
  const relay = async (enabled: boolean) => {
    const api = await adminApi();
    const saved = await api.put('/api/admin/v1/config/values', {
      data: {
        scope_type: 'channel',
        scope_id: channelId,
        updates: [{ module_id: 'shipping_mondial_relay', path: 'enabled', value: enabled }],
      },
    });
    expect(saved.status()).toBe(200);
    await api.dispose();
  };
  await relay(false);
  try {
    const email = `chronopost-compte.${Date.now()}@example.test`;
    const password = 'Kopang12';
    await dismissCookieNotice(page);
    await page.goto('/compte/inscription');
    await page.locator('#reg-first').fill('Inès');
    await page.locator('#reg-last').fill('Moreau');
    await page.locator('#reg-email').fill(email);
    await page.locator('#reg-password').fill(password);
    await page.getByRole('button', { name: 'Créer mon compte' }).click();
    await expect(page.getByTestId('register-done')).toBeVisible();
    const mail = await mailedMessage(email, /\/compte\/verification#t=/);
    await page.goto(/\/compte\/verification#t=[A-Za-z0-9_-]+/.exec(mail)![0]);
    await page.locator('#verify-password').fill(password);
    await page.getByRole('button', { name: 'Confirmer mon adresse' }).click();
    await expect(page).toHaveURL(/\/compte$/);

    await openCheckout(page);
    await expect(page.getByRole('radio', { name: HOME })).toBeAttached();
    await expect(page.getByRole('radio', { name: MONDIAL_RELAY })).toHaveCount(0);
    await switchTo(page, CHRONOPOST);
    await pickFirstPoint(page, 'EPICERIE OBERKAMPF PICKUP');
    await fillBillingAndRecipient(page);
    await page.getByRole('button', { name: PAY }).click();
    await expect(page).toHaveURL(/\/order-confirmation/);
    await expect(page.getByTestId('confirmation-pickup-point')).toContainText('EPICERIE OBERKAMPF PICKUP');
    await page.goto('/compte/commandes');
    await page.getByRole('link', { name: /ORD-/ }).first().click();
    await expect(page.getByTestId('order-pickup-point')).toContainText('EPICERIE OBERKAMPF PICKUP');
  } finally {
    await relay(true);
  }
});

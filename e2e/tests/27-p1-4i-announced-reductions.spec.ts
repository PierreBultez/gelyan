import { expect as baseExpect, type Page, test } from '@playwright/test';

import { CAP, LOOKBOOK, PLAID } from '../support/catalog';
import {
  E2E,
  VIEWPORTS,
  addToCart,
  adminApi,
  adminTest,
  choose,
  dismissCookieNotice,
  expectNoAxeViolations,
  fillCheckoutForm,
} from '../support/env';
import { historyCaughtUp, ownerSql } from '../support/history';

/**
 * Sprint P1.4i — announced cart reductions (`docs/specs/cart-announced-reductions.md`, A4, A28):
 * - Admin Marketing: a public −20 % code is classified as an announced reduction, published after
 *   an explicit confirmation, and its frozen 30-day references are listed product by product;
 * - Storefront: the cart keeps the code pending until the postcode is known; the checkout recap and
 *   the Admin order show the label, the 30-day
 *   reference per unit, the reduction and the line amount, all as server display strings; the
 *   product page still shows no coupon price (P2);
 * - axe WCAG 2.1 AA and reflow at 375 px and 1280 px on the cart, the checkout and the rule editor.
 *
 * The history clock: a fresh shop has less than 30 days of recorded prices, so the test moves the
 * history clock of this disposable database 32 days ahead, as the schema owner. `gelyan_app`
 * cannot replace this function, so no production setting can do the same. A later file must not
 * depend on recorded prices.
 */
test.describe.configure({ mode: 'serial', timeout: 480_000 });
test.use({ actionTimeout: 25_000 });
const expect = baseExpect.configure({ timeout: 30_000 });

const CODE = 'E2E-NOEL20';
/** A few products: the reference list of a rule on the whole demo shop takes too long to answer. */
const RULE_SKUS = [PLAID.sku, CAP.sku, LOOKBOOK.sku];
let ruleId = '';
let orderNumber = '';
let batchRuleId = '';

async function adminSignInContext(page: Page): Promise<void> {
  const api = await adminApi();
  const state = await api.storageState();
  await api.dispose();
  await page.context().addCookies(state.cookies);
}

async function expectAdminReflow(page: Page): Promise<void> {
  const overflow = await page
    .locator('mat-sidenav-content')
    .evaluate((el) => el.scrollWidth > el.clientWidth);
  expect(overflow).toBe(false);
}

/**
 * Cart with the code, then the checkout once the address is known. France without a postcode may
 * still be an overseas department (outside EU VAT, other prices), so the cart keeps the code
 * pending and the checkout shows the reduction after the postcode (decision 17).
 */
async function checkoutWithCode(page: Page, code: string): Promise<void> {
  await dismissCookieNotice(page);
  await addToCart(page, PLAID.slug);
  await page.getByTestId('coupon-input').fill(code);
  await page.getByTestId('coupon-apply-btn').click();
  await expect(page.getByTestId('coupon-not-applicable')).toContainText('en attente');
  await expect(page.getByTestId('coupon-not-applicable')).toContainText('pays de livraison');
  await page.getByRole('link', { name: /Passer la commande/ }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Commande' })).toBeVisible();
  await fillCheckoutForm(page, 'annonce-e2e@example.test');
  await expect(page.getByTestId('cart-reduction')).toBeVisible();
}

test.beforeAll(async () => {
  // Earlier files reprice the plaid and leave its units reserved by unpaid orders. Set the price
  // and the stock this file relies on through the Admin, before the history clock moves, so the
  // whole 30-day window sees 89,90 € and a sellable product.
  const plaidId = ownerSql(`SELECT id FROM products WHERE sku = '${PLAID.sku}'`);
  const channelId = ownerSql(
    `SELECT channel_id FROM product_channels WHERE product_id = '${plaidId}' ORDER BY channel_id LIMIT 1`,
  );
  const api = await adminApi();
  try {
    const price = await api.post(`/api/admin/v1/products/${plaidId}/prices`, {
      data: {
        channel_id: channelId,
        currency_code: 'EUR',
        price: '89.90',
        tax_included: true,
        close_overlapping_open: true,
      },
    });
    expect(price.status(), await price.text()).toBe(201);
    const stock = await api.patch(`/api/admin/v1/products/${plaidId}`, {
      data: { inventory: { quantity: '500' } },
    });
    expect(stock.status(), await stock.text()).toBe(200);
  } finally {
    await api.dispose();
  }
  ownerSql(`CREATE OR REPLACE FUNCTION cart_offer_clock() RETURNS TIMESTAMPTZ
       LANGUAGE sql VOLATILE SET search_path = pg_catalog, pg_temp
       AS $$ SELECT clock_timestamp() + interval '32 days' $$`);
  // 32 days of history for the whole catalogue.
  test.setTimeout(360_000);
  await historyCaughtUp();
});

test.afterAll(async () => {
  try {
    const api = await adminApi();
    for (const id of [ruleId, batchRuleId].filter(Boolean)) {
      await api.post(`/api/admin/v1/marketing/sales-rules/${id}/deactivate`);
    }
    await api.dispose();
  } catch {
    // Best-effort cleanup.
  }
});

adminTest('Admin publishes an announced reduction and lists its 30-day references', async ({ page }) => {
  await adminSignInContext(page);
  await page.goto(`${E2E.apiUrl}/admin/marketing/sales-rules/new`);
  await page.getByTestId('rule-name-input').fill('E2E Noël −20 %');
  await page.getByTestId('rule-label-input').fill('Code NOEL20 (−20 %)');
  await page.getByTestId('rule-priority-input').fill('510');
  await page.getByTestId('action-value-input').fill('20');
  await page.getByLabel('SKU inclus').fill(RULE_SKUS.join(', '));
  await page.getByTestId('single-coupon-code-input').fill(CODE);
  await expect(page.getByTestId('announced-qualification-callout')).toContainText(
    'Réduction annoncée : prix de référence sur 30 jours',
  );
  await expect(page.getByTestId('progressive-steps')).toBeVisible();

  await page.getByTestId('save-sales-rule-btn').click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('Publier une réduction annoncée ?');
  await expect(dialog).toContainText('prix de référence figé');
  await page.getByRole('button', { name: 'Publier la réduction' }).click();
  await expect(page.getByTestId('rule-save-success')).toContainText('créée');
  await expect(page).toHaveURL(/\/admin\/marketing\/sales-rules\/[0-9a-f-]+$/);
  ruleId = page.url().split('/').pop()!;

  await expect(page.getByTestId('rule-classification-badge')).toContainText('Réduction annoncée');
  await expect(page.getByTestId('rule-publication')).toBeVisible();

  // The projector publishes in the background: the references appear without any manual step.
  // It goes through the 600 variants of the catalogue again: about a minute in a debug build.
  await historyCaughtUp();
  await page.getByRole('tab', { name: 'Prix de référence' }).click();
  await page.getByTestId('rule-references-search').fill(PLAID.sku);
  await expect
    .poll(
      async () => {
        await page.getByTestId('rule-references-search').press('Enter');
        return page.getByTestId('rule-reference-row').filter({ hasText: '89,90' }).count();
      },
      { timeout: 60_000 },
    )
    .toBeGreaterThan(0);
  const references = page.getByTestId('rule-references');
  await expect(references).toContainText('Prix de référence figé');
  await expect(references).not.toContainText(/launch|market_id|[0-9a-f]{8}-[0-9a-f]{4}-/);
});

test('Storefront shows the 30-day reference in the cart, the checkout and the order', async ({ page }) => {
  expect(ruleId).not.toBe('');
  await dismissCookieNotice(page);

  // P2: the product page never shows a coupon price.
  await page.goto(`${E2E.storeUrl}/p/${PLAID.slug}`);
  await expect(page.getByRole('heading', { level: 1 })).toContainText(PLAID.name);
  await expect(page.locator('del')).toHaveCount(0);
  await expect(page.locator('body')).not.toContainText(CODE);

  await checkoutWithCode(page, CODE);
  const reduction = page.getByTestId('cart-reduction');
  await expect(reduction).toContainText('Code NOEL20 (−20 %)');
  await expect(reduction).toContainText('Prix de référence (30 jours) par article');
  await expect(page.getByTestId('cart-reduction-reference')).toHaveText(/89,90\s€/);
  await expect(reduction).toContainText(/−\s?17,98\s€/);
  await expect(reduction).toContainText(/71,92\s€/);

  await choose(page, 'checkbox', /conditions générales de vente/);
  await choose(page, 'radio', /Colis suivi France/);
  await choose(page, 'radio', /Virement bancaire/);
  await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();
  await expect(page).toHaveURL(/\/order-confirmation\?order=ORD-\d{4}-\d{6}$/);
  orderNumber = (await page.getByTestId('order-number').textContent())!.trim();
});

adminTest('Admin order keeps the frozen reduction after the campaign ends', async ({ page }) => {
  expect(orderNumber).not.toBe('');
  await adminSignInContext(page);
  const api = await adminApi();
  expect((await api.post(`/api/admin/v1/marketing/sales-rules/${ruleId}/deactivate`)).ok()).toBe(true);
  await api.dispose();

  await page.goto(`${E2E.apiUrl}/admin/orders`);
  const row = page.getByRole('row', { name: new RegExp(orderNumber) });
  await row.getByRole('link', { name: orderNumber }).click();
  const frozen = page.getByTestId('order-item-cart-reduction');
  await expect(frozen).toContainText('Code NOEL20 (−20 %)');
  await expect(frozen).toContainText(/89,90\s€/);
  await expect(frozen).toContainText(/71,92\s€/);

  const again = await adminApi();
  const detail = await (await again.get(`/api/admin/v1/marketing/sales-rules/${ruleId}`)).json();
  expect(detail.classification).toBe('announced');
  await again.dispose();
});

for (const viewport of VIEWPORTS) {
  adminTest(
    `Accessibility: announced reduction rule editor passes axe WCAG 2.1 AA at ${viewport.width}px`,
    async ({ page }) => {
      await page.setViewportSize(viewport);
      await adminSignInContext(page);
      await page.goto(`${E2E.apiUrl}/admin/marketing/sales-rules/${ruleId}`);
      await expect(page.getByTestId('rule-classification-badge')).toBeVisible();
      await expectNoAxeViolations(page, `Admin announced rule ${viewport.width}px`);
      await expectAdminReflow(page);
      await page.getByRole('tab', { name: 'Prix de référence' }).click();
      await expect(page.getByTestId('rule-references')).toBeVisible();
      await expectNoAxeViolations(page, `Admin rule references ${viewport.width}px`);
      await expectAdminReflow(page);
    },
  );
}

test.describe('with the campaign live again', () => {
  test.beforeAll(async () => {
    // A new campaign: same code, new rule, starting from the prices the first one made public.
    const api = await adminApi();
    const detail = await (await api.get(`/api/admin/v1/marketing/sales-rules/${ruleId}`)).json();
    const created = await api.post('/api/admin/v1/marketing/sales-rules', {
      data: {
        channel_id: detail.channel_id,
        name: 'E2E Noël bis −20 %',
        label_i18n: { 'fr-FR': 'Code NOEL20 (−20 %)' },
        is_active: true,
        valid_from_local: detail.valid_from_local,
        valid_to_local: null,
        coupon_mode: 'single_code',
        announcement: 'public',
        priority: 520,
        stop_further_rules: false,
        action_type: 'percent',
        action_value: '20',
        applies_to_shipping: false,
        free_shipping_methods: [],
        conditions: { include_skus: RULE_SKUS },
        customer_group_ids: detail.customer_group_ids,
        single_coupon_code: `${CODE}-BIS`,
      },
    });
    expect(created.status(), await created.text()).toBe(201);
    ruleId = (await created.json()).id;
    await api.dispose();
  });

  for (const viewport of VIEWPORTS) {
    test(`Accessibility: cart and checkout with a reduction pass axe WCAG 2.1 AA at ${viewport.width}px`, async ({
      page,
    }) => {
      await page.setViewportSize(viewport);
      await dismissCookieNotice(page);
      await addToCart(page, PLAID.slug);
      await page.getByTestId('coupon-input').fill(`${CODE}-BIS`);
      await page.getByTestId('coupon-apply-btn').click();
      await expect(page.getByTestId('coupon-not-applicable')).toContainText('en attente');
      await expectNoAxeViolations(page, `Storefront cart pending code ${viewport.width}px`);
      await page.getByRole('link', { name: /Passer la commande/ }).click();
      await fillCheckoutForm(page, 'annonce-e2e@example.test');
      await expect(page.getByTestId('cart-reduction')).toBeVisible();
      await expectNoAxeViolations(page, `Storefront checkout reduction ${viewport.width}px`);
    });
  }
});

adminTest('Admin confirms the campaign its first codes start, not the codes that follow', async ({ page }) => {
  await adminSignInContext(page);
  await page.goto(`${E2E.apiUrl}/admin/marketing/sales-rules/new`);
  await page.getByTestId('rule-name-input').fill('E2E Lot public');
  await page.getByTestId('rule-label-input').fill('Lot public (−10 %)');
  await page.getByTestId('rule-priority-input').fill('530');
  await page.getByTestId('action-value-input').fill('10');
  await page.getByLabel('SKU inclus').fill(RULE_SKUS.join(', '));
  await page.getByTestId('coupon-mode-select').click();
  await page.getByRole('option', { name: 'Codes générés' }).click();
  await historyCaughtUp();
  await page.getByTestId('save-sales-rule-btn').click();
  await page.getByRole('button', { name: 'Publier la réduction' }).click();
  await expect(page.getByTestId('rule-save-success')).toContainText('créée');
  batchRuleId = page.url().split('/').pop()!;

  await page.getByRole('tab', { name: 'Codes' }).click();
  await page.getByTestId('batch-qty-input').fill('2');
  await historyCaughtUp();
  await page.getByTestId('generate-batch-btn').click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('Lancer la réduction annoncée ?');
  await expect(dialog).toContainText('Ces codes lancent la campagne.');
  await page.getByRole('button', { name: 'Générer et lancer' }).click();
  const batches = page.getByTestId('coupon-batches-table');
  await expect(batches).toContainText('2 / 2');

  await page.getByTestId('generate-batch-btn').click();
  await expect(batches.getByRole('row').filter({ hasText: 'Terminé' })).toHaveCount(2);
  await expect(dialog).toHaveCount(0);
});

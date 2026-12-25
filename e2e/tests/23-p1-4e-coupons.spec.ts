import { expect as baseExpect, type Page, test } from '@playwright/test';

import { PLAID } from '../support/catalog';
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

/**
 * Sprint P1.4e — Cart Price Rules & Coupon Codes (P5 + Admin Marketing + axe 375 / 1280 px):
 * - Admin Marketing › Règles panier: create single-code rules, verify the announced-reduction notice
 *   and its refusal while the history is shorter than 30 days (P1.4i), a personal generated rule,
 *   guest-email weak-check warning, inline priority conflict error (`409`), read-only Simulation
 *   panel, batch code generation & CSV export, and used-rule delete protection (deactivate only);
 * - Storefront (P5): apply, replace (incl. `not_applicable` French reason with missing amount),
 *   and remove a coupon code with keyboard support, focus management, and `aria-live` announcements;
 *   confirm no product page shows a coupon-derived strikethrough (P2); checkout & order confirmation
 *   plus Admin order detail show the applied discount rule verbatim;
 * - Brute-force throttle (P5): 11th wrong code in an hour displays « Trop de tentatives » (`429`);
 * - axe WCAG 2.1 AA + reflow at 375 px and 1280 px across Storefront Cart/Checkout and Admin Marketing.
 */
test.describe.configure({ mode: 'serial', timeout: 240_000 });
test.use({ actionTimeout: 25_000 });
const expect = baseExpect.configure({ timeout: 30_000 });

const CODE_WELCOME = 'E2E-BIENVENUE10';
const CODE_THRESHOLD = 'E2E-SEUIL500';
const CREATED_RULE_IDS: string[] = [];

let placedOrderNumber = '';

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

test.afterAll(async () => {
  // Clean up test rules (deactivate used ones, delete unused ones) to keep shared E2E state clean.
  try {
    const api = await adminApi();
    for (const id of CREATED_RULE_IDS) {
      const del = await api.delete(`/api/admin/v1/marketing/sales-rules/${id}`);
      if (del.status() === 409) {
        await api.post(`/api/admin/v1/marketing/sales-rules/${id}/deactivate`);
      }
    }
    await api.dispose();
  } catch {
    // Best-effort cleanup.
  }
});

adminTest(
  'Admin Marketing: create rule, priority conflict inline, simulation, batch generation & CSV export',
  async ({ page }) => {
    await adminSignInContext(page);

    // Navigate through sidebar Marketing › Règles panier
    await page.goto(`${E2E.apiUrl}/admin/dashboard`);
    await expect(page.getByRole('link', { name: 'Règles panier' })).toBeVisible();
    await page.getByRole('link', { name: 'Règles panier' }).click();
    await expect(page).toHaveURL(/\/admin\/marketing\/sales-rules$/);
    await expect(page.getByRole('heading', { level: 1, name: 'Règles panier' })).toBeVisible();

    // 1. Create a public single-code rule via the Admin form
    await page.getByTestId('new-sales-rule-btn').click();
    await expect(page).toHaveURL(/\/admin\/marketing\/sales-rules\/new$/);

    await page.getByTestId('rule-name-input').fill('E2E Bienvenue -10 €');
    await page.getByTestId('rule-label-input').fill('Offre bienvenue -10 €');
    await page.getByTestId('rule-priority-input').fill('410');
    await page.getByTestId('action-value-input').fill('10');
    await page.getByTestId('single-coupon-code-input').fill(CODE_WELCOME);

    // A public -10 % without threshold is an announced reduction (P1.4i): the form explains the
    // 30-day reference and asks before publishing. This fresh shop has less than 30 days of
    // recorded prices, so the database refuses it on the start date.
    await expect(page.getByTestId('announced-qualification-callout')).toContainText(
      'Réduction annoncée : prix de référence sur 30 jours',
    );
    await page.getByTestId('save-sales-rule-btn').click();
    await expect(page.getByRole('dialog')).toContainText('Publier une réduction annoncée ?');
    await page.getByRole('button', { name: 'Publier la réduction' }).click();
    await expect(page.getByText(/Historique incomplet/).first()).toBeVisible();
    // The form moves the focus to the field to correct, the start date, before anything else.
    await expect(page.locator('.mat-form-field-invalid input').first()).toBeFocused();
    await expect(page).toHaveURL(/\/admin\/marketing\/sales-rules\/new$/);

    // Submitting the same draft again asks the server again (the history may be complete by now).
    const retried = page.waitForResponse(
      (r) => r.request().method() === 'POST' && r.url().endsWith('/api/admin/v1/marketing/sales-rules'),
    );
    await page.getByTestId('save-sales-rule-btn').click();
    await page.getByRole('button', { name: 'Publier la réduction' }).click();
    expect((await retried).status()).toBe(422);
    await expect(page.getByText(/Historique incomplet/).first()).toBeVisible();

    // A whole-cart amount is not an announced per-item reduction.
    await page.getByTestId('action-type-select').click();
    await page.getByRole('option', { name: 'Montant fixe sur le panier' }).click();
    await page.getByTestId('action-value-input').fill('10');
    await expect(page.getByTestId('announced-qualification-callout')).toContainText(
      'Calcul sur le prix courant',
    );

    // Verify guest-email weak-check notice appears when a guest-email limit is entered, then clear it
    await page.getByTestId('rule-uses-per-guest-email').fill('2');
    await expect(page.getByTestId('guest-email-warning')).toContainText('Contrôle faible');
    await page.getByTestId('rule-uses-per-guest-email').fill('');
    await expect(page.getByTestId('guest-email-warning')).toHaveCount(0);

    // Run read-only Simulation tab BEFORE saving (draft rule preview)
    await page.getByRole('tab', { name: 'Simulation' }).click();
    await expect(page.getByTestId('simulation-panel')).toBeVisible();
    await page.getByTestId('sim-coupon-input').fill(CODE_WELCOME);
    await page.getByTestId('run-simulation-btn').click();
    await expect(page.getByTestId('sim-result')).toBeVisible();
    await expect(page.getByTestId('sim-applied-rule').first()).toContainText('Offre bienvenue -10 €');
    await expect(page.getByTestId('sim-grand-total')).toContainText('€');

    // Return to Configuration tab and save
    await page.getByRole('tab', { name: 'Configuration' }).click();
    await page.getByTestId('save-sales-rule-btn').click();
    await expect(page.getByTestId('rule-save-success')).toContainText('créée');
    await expect(page).toHaveURL(/\/admin\/marketing\/sales-rules\/[0-9a-f-]+$/);
    const welcomeRuleId = page.url().split('/').pop()!;
    CREATED_RULE_IDS.push(welcomeRuleId);

    // 2. Verify inline priority conflict error (`409 sales_rule_priority_conflict`) on priority field
    await page.goto(`${E2E.apiUrl}/admin/marketing/sales-rules/new`);
    await page.getByTestId('rule-name-input').fill('E2E Conflit Priorité');
    await page.getByTestId('rule-label-input').fill('Remise -25 € dès 500 €');
    await page.getByTestId('rule-priority-input').fill('410'); // Same active priority -> 409!
    await page.getByTestId('cond-min-subtotal').fill('500');
    // A minimum subtotal is decided by the server against the products' prices (P14I-015): the
    // editor never calls it conditional on its own.
    await expect(page.getByTestId('announced-qualification-callout')).toContainText(
      'vous demandera de confirmer la portée',
    );
    await expect(page.getByTestId('announced-qualification-callout')).not.toContainText(
      'Offre conditionnelle',
    );
    await page.getByTestId('action-type-select').click();
    await page.getByRole('option', { name: 'Montant fixe sur le panier' }).click();
    await page.getByTestId('action-value-input').fill('25');
    await page.getByTestId('single-coupon-code-input').fill(CODE_THRESHOLD);
    await page.getByTestId('save-sales-rule-btn').click();

    await expect(page.getByTestId('rule-priority-conflict-error')).toContainText('priorité');
    await expect(page.getByTestId('rule-priority-input')).toHaveAttribute('aria-invalid', 'true');

    // Fix priority to 420 and save the threshold rule
    await page.getByTestId('rule-priority-input').fill('420');
    await page.getByTestId('save-sales-rule-btn').click();
    await expect(page.getByTestId('rule-save-success')).toContainText('créée');
    CREATED_RULE_IDS.push(page.url().split('/').pop()!);

    // 3. Create a generated-codes rule, generate a batch, wait for completion, and export CSV
    await page.goto(`${E2E.apiUrl}/admin/marketing/sales-rules/new`);
    await page.getByTestId('rule-name-input').fill('E2E Codes Générés');
    await page.getByTestId('rule-label-input').fill('Bon personnel -5 €');
    await page.getByTestId('rule-priority-input').fill('430');
    await page.getByTestId('action-type-select').click();
    await page.getByRole('option', { name: 'Montant fixe sur le panier' }).click();
    await page.getByTestId('action-value-input').fill('5');
    await page.getByTestId('coupon-mode-select').click();
    await page.getByRole('option', { name: 'Codes générés' }).click();
    // Personal is an explicit choice for generated codes, with its reason and attestation.
    await page.getByTestId('rule-announcement-select').click();
    await page.getByRole('option', { name: 'Personnelle (geste individuel)' }).click();
    await expect(page.getByTestId('announced-qualification-callout')).toContainText(
      'Offre personnelle',
    );
    await page.getByTestId('rule-personal-reason-select').click();
    await page.getByRole('option', { name: 'Anniversaire du client' }).click();
    await page.getByTestId('rule-individual-distribution-checkbox').getByRole('checkbox').check();
    await page.getByTestId('save-sales-rule-btn').click();
    await expect(page.getByTestId('rule-save-success')).toContainText('créée');
    const genRuleId = page.url().split('/').pop()!;
    CREATED_RULE_IDS.push(genRuleId);

    await page.getByRole('tab', { name: 'Codes' }).click();
    await page.getByTestId('batch-qty-input').fill('5');
    await page.getByTestId('generate-batch-btn').click();
    await expect(page.getByTestId('batch-feedback')).toContainText('Génération');

    // Wait for worker polling to finish the 5-code batch
    const batchTable = page.getByTestId('coupon-batches-table');
    await expect(batchTable).toContainText('Terminé', { timeout: 30_000 });
    await expect(batchTable).toContainText('5 / 5');
    await expect(page.getByTestId('rule-coupons-table')).toBeVisible();

    // Verify CSV download succeeds via Admin API
    const exportBtn = page.getByTestId('export-batch-csv-btn').first();
    await expect(exportBtn).toBeEnabled();
    const downloadPromise = page.waitForEvent('download');
    await exportBtn.click();
    const download = await downloadPromise;
    expect(download.suggestedFilename()).toMatch(/^coupons-.*\.csv$/);
  },
);

test('P5 + P2: storefront coupon apply, replace (not_applicable reason), remove, keyboard/aria-live, checkout & Admin order detail', async ({
  page,
}) => {
  await dismissCookieNotice(page);

  // P2: Product page must NEVER show a coupon-derived strikethrough or percentage
  await page.goto(`${E2E.storeUrl}/p/${PLAID.slug}`);
  await expect(page.getByRole('heading', { level: 1 })).toContainText(PLAID.name);
  await expect(page.locator('del')).toHaveCount(0);
  await expect(page.locator('body')).not.toContainText(CODE_WELCOME);
  await expect(page.locator('body')).not.toContainText('Offre bienvenue');

  // Add hoodie to cart and go to Cart
  await addToCart(page, PLAID.slug);
  const initialTotal = (await page.getByTestId('grand-total').textContent())!.trim();

  // 1. Apply CODE_WELCOME via keyboard (fill + Enter)
  const couponInput = page.getByTestId('coupon-input');
  await couponInput.focus();
  await couponInput.fill(CODE_WELCOME.toLowerCase());
  // Enter does nothing while the cart is still loading, like the button.
  await expect(page.getByTestId('coupon-apply-btn')).toBeEnabled();
  await page.keyboard.press('Enter');

  await expect(page.getByTestId('cart-discount-line')).toContainText('Offre bienvenue -10 €');
  await expect(page.getByTestId('cart-discount-line')).toContainText(CODE_WELCOME);
  await expect(page.getByTestId('cart-discount-line')).toContainText('−');
  // Review CR-01: line totals and the subtotal are already net, so discounts are listed as
  // amounts already deducted (never subtracted a second time) and each line shows its own share.
  await expect(page.getByTestId('cart-discounts')).toContainText('Remises déjà déduites');
  await expect(page.getByTestId('line-discount')).toContainText('dont remise −');
  await expect(page.getByTestId('coupon-active-bar')).toContainText(CODE_WELCOME);
  await expect(page.getByTestId('coupon-live')).toContainText('appliqué');
  const discountedTotal = (await page.getByTestId('grand-total').textContent())!.trim();
  expect(discountedTotal).not.toBe(initialTotal);

  // 2. Replace with CODE_THRESHOLD (min 500 €) -> stays on cart with French `not_applicable` reason
  await couponInput.fill(CODE_THRESHOLD);
  await page.getByTestId('coupon-apply-btn').click();
  await expect(page.getByTestId('coupon-not-applicable')).toContainText(CODE_THRESHOLD);
  await expect(page.getByTestId('coupon-not-applicable')).toContainText('il manque');
  await expect(page.getByTestId('coupon-not-applicable')).toContainText('€');
  await expect(page.getByTestId('coupon-live')).toContainText('il manque');
  await expect(page.getByTestId('cart-discount-line')).toHaveCount(0);

  // 3. Remove coupon -> clears active bar, announces removal, restores focus to input
  await page.getByTestId('coupon-remove-btn').click();
  await expect(page.getByTestId('coupon-active-bar')).toHaveCount(0);
  await expect(page.getByTestId('coupon-not-applicable')).toHaveCount(0);
  await expect(page.getByTestId('coupon-live')).toContainText('retiré');
  await expect(couponInput).toBeFocused();
  await expect(page.getByTestId('grand-total')).toHaveText(initialTotal);

  // 4. Re-apply CODE_WELCOME and complete Bank Transfer checkout
  await couponInput.fill(CODE_WELCOME);
  await page.getByTestId('coupon-apply-btn').click();
  await expect(page.getByTestId('cart-discount-line')).toContainText('Offre bienvenue -10 €');

  await page.getByRole('link', { name: /Passer la commande/ }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Commande' })).toBeVisible();
  await expect(page.getByTestId('checkout-discount-line')).toContainText('Offre bienvenue -10 €');
  await expect(page.getByTestId('checkout-discount-line')).toContainText(CODE_WELCOME);
  await expect(page.getByTestId('checkout-discounts')).toContainText('Remises déjà déduites');

  // A delivery method chosen while the postcode still updates the rates would be lost.
  const rates = page
    .waitForResponse((r) => r.url().endsWith('/cart/destination') && (r.request().postData() ?? '').includes('35000'))
    .then(() => page.waitForResponse((r) => r.url().endsWith('/cart/shipping-rates')));
  await fillCheckoutForm(page, 'coupon-e2e@example.test');
  await rates;
  await choose(page, 'checkbox', /conditions générales de vente/);
  await choose(page, 'radio', /Colis suivi France/);
  await choose(page, 'radio', /Virement bancaire/);
  await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();

  await expect(page).toHaveURL(/\/order-confirmation\?order=ORD-\d{4}-\d{6}$/);
  placedOrderNumber = (await page.getByTestId('order-number').textContent())!.trim();
  await expect(page.getByTestId('summary-discount-line')).toContainText('Offre bienvenue -10 €');
});

adminTest(
  'Admin Order Detail shows applied rule & used rule can only be deactivated (not deleted)',
  async ({ page }) => {
    expect(placedOrderNumber).not.toBe('');
    await adminSignInContext(page);

    // Admin Order Detail shows the applied discount line verbatim
    await page.goto(`${E2E.apiUrl}/admin/orders`);
    const orderRow = page.getByRole('row', { name: new RegExp(placedOrderNumber) });
    await expect(orderRow).toBeVisible();
    await orderRow.getByRole('link', { name: placedOrderNumber }).click();
    await expect(page.getByTestId('admin-order-discount-line')).toContainText(
      'Offre bienvenue -10 €',
    );
    await expect(page.getByTestId('admin-order-discount-line')).toContainText(CODE_WELCOME);

    // Used rule in Marketing list shows 1 use and hides Delete button (only Deactivate offered)
    await page.goto(`${E2E.apiUrl}/admin/marketing/sales-rules`);
    const usedRow = page.getByRole('row', { name: /E2E Bienvenue -10 €/ });
    await expect(usedRow).toBeVisible();
    await expect(usedRow.getByTestId('delete-rule-btn')).toHaveCount(0);
    await expect(usedRow.getByTestId('deactivate-rule-btn')).toBeVisible();
  },
);

for (const viewport of VIEWPORTS) {
  test(`P5 Accessibility: Storefront Cart (with coupon) & Checkout pass axe WCAG 2.1 AA at ${viewport.width}px`, async ({
    page,
  }) => {
    await page.setViewportSize(viewport);
    await dismissCookieNotice(page);
    await addToCart(page, PLAID.slug);

    // Apply CODE_THRESHOLD so the warning banner is visible, then inspect axe
    await page.getByTestId('coupon-input').fill(CODE_THRESHOLD);
    await page.getByTestId('coupon-apply-btn').click();
    await expect(page.getByTestId('coupon-not-applicable')).toBeVisible();
    await expectNoAxeViolations(page, `Storefront Cart coupon not_applicable ${viewport.width}px`);

    // Replace with valid CODE_WELCOME so discount line is visible, then inspect axe
    await page.getByTestId('coupon-input').fill(CODE_WELCOME);
    await page.getByTestId('coupon-apply-btn').click();
    await expect(page.getByTestId('cart-discount-line')).toBeVisible();
    await expectNoAxeViolations(page, `Storefront Cart coupon applied ${viewport.width}px`);

    await page.getByRole('link', { name: /Passer la commande/ }).click();
    await expect(page.getByTestId('checkout-discount-line')).toBeVisible();
    await expectNoAxeViolations(page, `Storefront Checkout coupon applied ${viewport.width}px`);
  });

  adminTest(
    `P5 Accessibility: Admin Marketing list & rule editor pass axe WCAG 2.1 AA at ${viewport.width}px`,
    async ({ page }) => {
      await page.setViewportSize(viewport);
      await adminSignInContext(page);

      await page.goto(`${E2E.apiUrl}/admin/marketing/sales-rules`);
      await expect(page.getByTestId('sales-rules-table')).toBeVisible();
      await expectNoAxeViolations(page, `Admin Marketing list ${viewport.width}px`);
      await expectAdminReflow(page);

      const firstRuleId = CREATED_RULE_IDS[0];
      expect(firstRuleId).toBeTruthy();
      await page.goto(`${E2E.apiUrl}/admin/marketing/sales-rules/${firstRuleId}`);
      await expect(page.getByTestId('announced-qualification-callout')).toBeVisible();
      await expectNoAxeViolations(page, `Admin Marketing edit ${viewport.width}px`);
      await expectAdminReflow(page);
    },
  );
}

// Destructive brute-force throttle check runs LAST (10 failed codes -> 11th returns 429 too_many_attempts).
test('P5 Brute-force throttle: 11th wrong code in an hour shows « Trop de tentatives »', async ({
  page,
}) => {
  await dismissCookieNotice(page);
  await addToCart(page, PLAID.slug);

  const input = page.getByTestId('coupon-input');
  const applyBtn = page.getByTestId('coupon-apply-btn');

  for (let i = 1; i <= 10; i += 1) {
    await input.fill(`E2E-WRONG-${i}`);
    await applyBtn.click();
    await expect(page.getByTestId('coupon-error')).toContainText('n’est pas valide');
  }

  // 11th attempt must trigger 429 too_many_attempts
  await input.fill('E2E-WRONG-11');
  await applyBtn.click();
  await expect(page.getByTestId('coupon-error')).toContainText(/Trop de tentatives/i);
  await expect(page.getByTestId('coupon-live')).toContainText(/Trop de tentatives/i);
});

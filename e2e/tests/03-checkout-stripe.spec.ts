import { expect, test } from '@playwright/test';

import { CAP } from '../support/catalog';
import {
  E2E,
  addToCart,
  adminApi,
  choose,
  dismissCookieNotice,
  expectNoAxeViolations,
  fillCheckoutForm,
} from '../support/env';

/**
 * Stripe Checkout Sessions against the LOCAL mock (`STRIPE_API_BASE_URL`): cancel on the hosted
 * page → cancel return `/checkout?retry_order=…&payment=stripe_canceled` → retry through
 * `POST /orders/{id}/payment-attempts` (prior session expired, attempt 2) → pay → signed
 * `checkout.session.completed` webhook → success return `?payment=stripe_success`. The webhook is
 * then re-delivered (Stripe is at-least-once): the order and its payment attempts do not change.
 * A second scenario leaves the Stripe page with the browser « Précédent » button: the checkout
 * offers to resume the payment of the pending order instead of an empty cart.
 */
test('Stripe: cancel, retry with a new attempt, pay; the signed webhook marks the order paid', async ({ page }) => {
  await dismissCookieNotice(page);
  await addToCart(page, CAP.slug);
  await page.goto('/checkout');
  await fillCheckoutForm(page, 'stripe-e2e@example.test');
  await choose(page, 'radio', /Colis suivi France/);
  await expect(page.getByTestId('summary-shipping')).toContainText('5,90 €');
  await choose(page, 'radio', /Carte bancaire/);
  await choose(page, 'checkbox', /conditions générales de vente/);
  await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();

  // Hosted page of the local mock (never api.stripe.com, never a live key).
  await expect(page).toHaveURL(new RegExp(`^${E2E.stripeUrl}/pay/cs_test_mock_`));
  await page.getByRole('button', { name: 'Annuler' }).click();

  await expect(page).toHaveURL(/\/checkout\?retry_order=[0-9a-f-]{36}&payment=stripe_canceled$/);
  await expect(page.getByRole('heading', { level: 1, name: 'Paiement non finalisé' })).toBeVisible();
  await expect(page.getByText('Le paiement par carte a été interrompu')).toBeVisible();
  await expectNoAxeViolations(page, 'Stripe retry screen');
  const orderNumber = (await page.locator('strong.num').first().textContent())!.trim();

  await page.getByRole('button', { name: 'Reprendre le paiement par carte' }).click();
  await expect(page).toHaveURL(new RegExp(`^${E2E.stripeUrl}/pay/cs_test_mock_`));
  await page.getByRole('button', { name: 'Payer' }).click();

  await expect(page).toHaveURL(new RegExp(`/order-confirmation\\?order=${orderNumber}&payment=stripe_success$`));
  await expect(page.getByTestId('payment-badge')).toContainText('Paiement en cours de confirmation');
  await expectNoAxeViolations(page, 'Stripe success return');

  const admin = await adminApi();
  await expect(async () => {
    const list = await (await admin.get('/api/admin/v1/orders?limit=50')).json();
    const order = (list.items as { order_number: string; id: string }[]).find((o) => o.order_number === orderNumber);
    expect(order).toBeDefined();
    const detail = await (await admin.get(`/api/admin/v1/orders/${order!.id}`)).json();
    expect([detail.order_status, detail.payment_status, detail.fulfillment_status]).toEqual(['confirmed', 'paid', 'unfulfilled']);
    const attempts = (detail.payments as { attempt_number: number; status: string }[])
      .map((p) => `${p.attempt_number}:${p.status}`)
      .sort();
    expect(attempts).toEqual(['1:voided', '2:captured']);
  }).toPass({ timeout: 15_000 });

  // At-least-once delivery: the same signed event again is acknowledged and changes nothing.
  const replay = await (await fetch(`${E2E.stripeUrl}/__webhooks/replay`, { method: 'POST' })).json();
  expect(replay.status).toBe(200);
  const list = await (await admin.get('/api/admin/v1/orders?limit=50')).json();
  const order = (list.items as { order_number: string; id: string }[]).find((o) => o.order_number === orderNumber)!;
  const detail = await (await admin.get(`/api/admin/v1/orders/${order.id}`)).json();
  expect([detail.order_status, detail.payment_status]).toEqual(['confirmed', 'paid']);
  expect((detail.payments as unknown[]).length).toBe(2);
  await admin.dispose();
});

test('Stripe: browser « Précédent » from the payment page offers to resume the pending order', async ({ page }) => {
  await dismissCookieNotice(page);
  await addToCart(page, CAP.slug);
  await page.goto('/checkout');
  await fillCheckoutForm(page, 'stripe-back-e2e@example.test');
  await choose(page, 'radio', /Colis suivi France/);
  await expect(page.getByTestId('summary-shipping')).toContainText('5,90 €');
  await choose(page, 'radio', /Carte bancaire/);
  await choose(page, 'checkbox', /conditions générales de vente/);
  await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();
  await expect(page).toHaveURL(new RegExp(`^${E2E.stripeUrl}/pay/cs_test_mock_`));

  await page.goBack();
  await expect(page).toHaveURL(/\/checkout$/);
  await expect(page.getByRole('heading', { level: 1, name: 'Paiement non finalisé' })).toBeVisible();
  await expect(page.getByText('Le paiement par carte n’a pas été finalisé')).toBeVisible();
  await page.getByRole('button', { name: 'Reprendre le paiement par carte' }).click();
  await expect(page).toHaveURL(new RegExp(`^${E2E.stripeUrl}/pay/cs_test_mock_`));
  await page.getByRole('button', { name: 'Payer' }).click();
  await expect(page).toHaveURL(/\/order-confirmation\?order=ORD-\d{4}-\d{6}&payment=stripe_success$/);
});

import { expect, test } from '@playwright/test';

import { E2E, addToCart, dismissCookieNotice, choose, fillCheckoutForm } from '../support/env';

test.describe.configure({ mode: 'serial' });

let orderNumber = '';

test('Checkout: shipping is mandatory, then a bank transfer order is placed', async ({ page }) => {
  await dismissCookieNotice(page);
  await addToCart(page, 'hoodie-essentiel-kopang-noir');
  await expect(page.getByTestId('shipping-line')).toContainText('Choix à l’étape suivante');
  await expect(page.getByTestId('vat-line')).toContainText('dont TVA 20 %');

  await page.getByRole('link', { name: /Passer la commande/ }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Commande' })).toBeVisible();
  await expect(page.getByRole('banner').getByText('Paiement sécurisé')).toBeVisible();

  await fillCheckoutForm(page, 'virement-e2e@example.test');
  await choose(page, 'checkbox', /conditions générales de vente/);

  // Art. L221-14 wording; no shipping chosen yet → blocked client-side, no order created.
  const submit = page.getByRole('button', { name: 'Commande avec obligation de paiement' });
  await submit.click();
  await expect(page.locator('#shipping-error')).toContainText('Choisissez un mode de livraison');

  await choose(page, 'radio', /Colis suivi France/);
  await expect(page.getByTestId('summary-shipping')).toContainText('5,90 €');
  await choose(page, 'radio', /Virement bancaire/);
  await submit.click();

  await expect(page).toHaveURL(/\/order-confirmation\?order=ORD-\d{4}-\d{6}$/);
  await expect(page.getByRole('heading', { level: 1 })).toHaveText(/Merci, Erik/i);
  orderNumber = (await page.getByTestId('order-number').textContent())!.trim();
  await expect(page.getByTestId('reference')).toHaveText(orderNumber);
  await expect(page.getByTestId('bank-transfer')).toContainText('Payer par virement bancaire');
  await expect(page.getByText(`Indiquez la référence ${orderNumber} dans le libellé du virement.`)).toBeVisible();
});

test('Admin: the order is visible with its 3 orthogonal axes (pending / pending / unfulfilled)', async ({ page }) => {
  expect(orderNumber).not.toBe('');
  await page.goto(`${E2E.apiUrl}/admin/`);
  await page.locator('#admin-email').fill(E2E.owner.email);
  await page.locator('#admin-password').fill(E2E.owner.password);
  await page.getByRole('button', { name: 'Se connecter' }).click();
  await expect(page).not.toHaveURL(/login/);
  await page.goto(`${E2E.apiUrl}/admin/orders`);
  const row = page.getByRole('row', { name: new RegExp(orderNumber) });
  await expect(row).toBeVisible();
  await row.getByRole('link').first().click();
  await expect(page.getByRole('heading', { level: 1 })).toContainText(orderNumber);
  await expect(page.getByText('Commande : pending')).toBeVisible();
  await expect(page.getByText('Paiement : pending')).toBeVisible();
  await expect(page.getByText('Expédition : unfulfilled')).toBeVisible();
});

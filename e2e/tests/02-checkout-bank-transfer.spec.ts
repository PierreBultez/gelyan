import { expect, type Page, test } from '@playwright/test';

import { PLAID } from '../support/catalog';
import {
  E2E,
  VIEWPORTS,
  addToCart,
  dismissCookieNotice,
  choose,
  expectNoAxeViolations,
  fillCheckoutForm,
} from '../support/env';

test.describe.configure({ mode: 'serial' });

let orderNumber = '';

test('Checkout: shipping is mandatory, then a bank transfer order is placed', async ({ page }) => {
  await dismissCookieNotice(page);
  await addToCart(page, PLAID.slug);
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
  await expect(
    page.getByText(`Indiquez la référence ${orderNumber} dans le libellé du virement.`),
  ).toBeVisible();
});

test('Admin: the order is visible with its 3 orthogonal axes (pending / pending / unfulfilled)', async ({
  page,
}) => {
  expect(orderNumber).not.toBe('');
  await signIn(page);
  await page.goto(`${E2E.apiUrl}/admin/orders`);
  const row = page.getByRole('row', { name: new RegExp(orderNumber) });
  await expect(row).toBeVisible();
  await row.getByRole('link', { name: orderNumber }).click();
  await expect(page.getByRole('heading', { level: 1 })).toContainText(orderNumber);
  const statuses = page.getByRole('list', { name: 'États de la commande' });
  await expect(statuses.getByText('En attente', { exact: true })).toBeVisible();
  await expect(statuses.getByText('Virement attendu', { exact: true })).toBeVisible();
  await expect(statuses.getByText('Non expédiée', { exact: true })).toBeVisible();
});

async function signIn(page: Page): Promise<void> {
  await page.goto(`${E2E.apiUrl}/admin/`);
  await page.locator('#admin-email').fill(E2E.owner.email);
  await page.locator('#admin-password').fill(E2E.owner.password);
  await page.getByRole('button', { name: 'Se connecter' }).click();
  await expect(page).not.toHaveURL(/login/);
}

async function expectPageReflow(page: Page): Promise<void> {
  const horizontalOverflow = await page
    .locator('mat-sidenav-content')
    .evaluate((element) => element.scrollWidth > element.clientWidth);
  expect(horizontalOverflow).toBe(false);
}

for (const viewport of VIEWPORTS) {
  test(`Admin Sales passes axe WCAG 2.1 AA at ${viewport.width}px`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await signIn(page);
    await expect(page.getByRole('heading', { name: 'Dernières commandes' })).toBeVisible();
    await expect(page.getByRole('heading', { name: /Seuil OSS UE/ })).toBeVisible();
    await expectNoAxeViolations(page, 'Admin Dashboard');
    await expectPageReflow(page);

    const main = page.getByRole('main');
    await main
      .getByRole('link', { name: /Confirmer la réception.*ORD/ })
      .first()
      .click();
    await expect(page).toHaveURL(/#payment-panel$/);
    await expect(page.locator('#wireAmount')).toBeFocused();
    await main.getByText('Détail de la TVA par taux', { exact: true }).click();
    await expect(main.getByRole('columnheader', { name: 'Base HT' })).toBeVisible();
    await expectNoAxeViolations(page, 'Admin Order Detail');
    await expectPageReflow(page);

    await main.getByRole('button', { name: "Voir l'instantané contractuel" }).click();
    const dialog = page.getByRole('dialog', { name: 'Instantané contractuel' });
    await expect(dialog.locator('dl')).toContainText('Total TTC');
    await expect(dialog.locator('pre')).toHaveCount(0);
    await page.keyboard.press('Escape');
    await expect(dialog).toHaveCount(0);
    await expect(main.getByRole('button', { name: "Voir l'instantané contractuel" })).toBeFocused();

    await main.getByRole('link', { name: 'Commandes', exact: true }).click();
    const row = main.getByRole('row', { name: new RegExp(orderNumber) });
    await expect(row).toBeVisible();
    await main.getByRole('searchbox').fill('virement-e2e@example.test');
    await expect(page).toHaveURL(/q=virement-e2e/);
    await expect(row).toBeVisible();
    await expectNoAxeViolations(page, 'Admin Orders List');
    await expectPageReflow(page);

    await main.getByRole('button', { name: 'Effacer les filtres' }).click();
    await expect(main.getByRole('searchbox')).toHaveValue('');
    await expect(page).not.toHaveURL(/q=/);
  });
}

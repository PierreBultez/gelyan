import { expect, type Page, test } from '@playwright/test';

import {
  E2E,
  VIEWPORTS,
  adminTest,
  choose,
  dismissCookieNotice,
  expectNoAxeViolations,
  fillCheckoutForm,
} from '../support/env';

test.describe.configure({ mode: 'serial' });

let variantOrderNumber = '';

test('Storefront P1.1: category card swatches preview & deep-link, cross-filtering, OOS alternative switch, cart & checkout', async ({
  page,
}) => {
  await dismissCookieNotice(page);

  // 1. Category page with configurable product card swatches & "À partir de"
  await page.goto(`${E2E.storeUrl}/c/vetements/hauts-hoodies`);
  const card = page.locator('kp-product-card', { hasText: 'Hoodie Essentiel Kopang' }).filter({
    hasText: 'À partir de',
  });
  await expect(card).toBeVisible();
  await expect(card.getByTestId('card-swatches')).toBeVisible();

  // Click Vert forêt swatch on card -> previews thumbnail without leaving category page & updates title href
  const firstCardSwatch = card.locator('[data-card-swatch]').first();
  await firstCardSwatch.focus();
  await page.keyboard.press('ArrowRight');
  await expect(card.locator('[data-card-swatch="vert-foret"]')).toHaveAttribute('aria-checked', 'true');
  await expect(page).toHaveURL(/\/c\/vetements\/hauts-hoodies$/);
  await expect(card.locator('.kp-card__title a')).toHaveAttribute(
    'href',
    /\/p\/hoodie-essentiel-kopang\?color=vert-foret/,
  );

  // Open PDP via deep-linked card title -> Vert forêt is pre-selected!
  await card.locator('.kp-card__title a').click();
  await expect(page).toHaveURL(/\/p\/hoodie-essentiel-kopang\?color=vert-foret/);
  await expect(page.locator('[data-axis="color"][data-option="vert-foret"]')).toHaveAttribute(
    'aria-checked',
    'true',
  );

  // Canonical URL points to parent WITHOUT query params, and JSON-LD is ProductGroup
  const canonicalHref = await page.locator('link[rel="canonical"]').getAttribute('href');
  expect(canonicalHref).toMatch(/\/p\/hoodie-essentiel-kopang$/);
  const jsonLd = await page.locator('#ld-product').textContent();
  const parsedLd = JSON.parse(jsonLd ?? '{}');
  expect(parsedLd['@type']).toBe('ProductGroup');
  expect(parsedLd.productGroupID).toBe('KPG-HOODIE-CFG');
  expect(Array.isArray(parsedLd.hasVariant)).toBe(true);
  expect(parsedLd.hasVariant.length).toBeGreaterThanOrEqual(4);

  // 2. Incomplete click before choosing Size -> inline alert on Taille
  await page.getByTestId('add-to-cart-incomplete').click();
  await expect(page.locator('#err-size')).toContainText('Sélectionnez une option pour « Taille ».');

  // 3. Cross-filtering: switch to Noir -> XL becomes barred (is-oos)
  await page.locator('[data-axis="color"][data-option="noir"]').click();
  const xlBtn = page.locator('[data-axis="size"][data-option="xl"]');
  await expect(xlBtn).toHaveClass(/is-oos/);
  await expect(xlBtn).toHaveAttribute('aria-label', 'XL — Rupture');

  // 4. Select OOS variant Noir / XL -> "Épuisé", qty replaced by "Rupture", alternative suggestion alert
  await xlBtn.click();
  await expect(page.getByTestId('oos-qty-replacement')).toContainText('Rupture');
  await expect(page.getByTestId('add-to-cart-oos')).toHaveAttribute('aria-disabled', 'true');
  await expect(page.getByTestId('oos-alternatives')).toContainText('Le XL est disponible en');

  // One-click switch to Vert forêt, XL -> back in stock
  await page.getByTestId('oos-alt-vert-foret').click();
  await expect(page.getByTestId('product-sku')).toContainText('KPG-HOODIE-CFG-VERTFORET-XL');
  await expect(page.getByTestId('add-to-cart')).toBeVisible();

  // 5. Switch to Noir / M -> Omnibus -12%, 2 gallery thumbnails, add to cart
  await page.locator('[data-axis="color"][data-option="noir"]').click();
  await page.locator('[data-axis="size"][data-option="m"]').click();
  await expect(page.getByTestId('product-sku')).toContainText('KPG-HOODIE-CFG-NOIR-M');
  await expect(page.getByTestId('omnibus-ref')).toContainText('79,90');
  await expect(page.getByTestId('product-gallery-thumbs').locator('button')).toHaveCount(2);

  await page.getByTestId('add-to-cart').click();
  await expect(page).toHaveURL(/\/cart$/);

  // 6. Cart shows variant options & parent deep-link
  await expect(page.getByTestId('line-variant-options')).toContainText('Couleur : Noir profond · Taille : M');
  await expect(page.getByTestId('cart-edit-variant')).toHaveAttribute(
    'href',
    /\/p\/hoodie-essentiel-kopang\?color=noir&size=m/,
  );

  // 7. Checkout & order confirmation carry selected options
  await page.getByRole('link', { name: /Passer la commande/ }).click();
  await expect(page.getByTestId('checkout-line-options')).toContainText('Couleur : Noir profond · Taille : M');

  await fillCheckoutForm(page, 'variant-e2e@example.test');
  await choose(page, 'radio', /Colis suivi France/);
  await choose(page, 'radio', /Virement bancaire/);
  await choose(page, 'checkbox', /conditions générales de vente/);
  await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();

  await expect(page).toHaveURL(/\/order-confirmation\?order=ORD-\d{4}-\d{6}$/);
  variantOrderNumber = (await page.getByTestId('order-number').textContent())!.trim();
  await expect(page.getByTestId('summary-line-options')).toContainText('Couleur : Noir profond · Taille : M');
});

// The Admin step shares the loopback IP quota with the preceding specs: `adminTest` holds any
// throttled admin API call (sign-in or read) until Retry-After, up to a full 60 s window, then
// retries it. Every assertion that waits on the Admin API must therefore outlast that window.
const ADMIN_RATE_LIMIT_WAIT = 75_000;

adminTest('Admin order detail displays configurable variant selected options', async ({ page }) => {
  adminTest.setTimeout(240_000);
  const adminExpect = expect.configure({ timeout: ADMIN_RATE_LIMIT_WAIT });
  expect(variantOrderNumber).not.toBe('');
  await page.goto(`${E2E.apiUrl}/admin/`);
  await page.locator('#admin-email').fill(E2E.owner.email);
  await page.locator('#admin-password').fill(E2E.owner.password);
  await page.getByRole('button', { name: 'Se connecter' }).click();
  await adminExpect(page).not.toHaveURL(/login/);

  await page.goto(`${E2E.apiUrl}/admin/orders`);
  const row = page.getByRole('row', { name: new RegExp(variantOrderNumber) });
  await adminExpect(row).toBeVisible();
  await row.getByRole('link', { name: variantOrderNumber }).click();
  await adminExpect(page.getByRole('main')).toContainText('Noir profond');
  await adminExpect(page.getByRole('main')).toContainText('KPG-HOODIE-CFG-NOIR-M');
});

test('Storefront P1.1: 100% virtual product checkout skips shipping sections and places order', async ({
  page,
}) => {
  await dismissCookieNotice(page);
  await page.goto(`${E2E.storeUrl}/p/atelier-entretien-laine-cuir`);
  await expect(page.getByTestId('pdp-virtual-note')).toContainText(
    'Article immatériel — aucune livraison requise.',
  );

  await page.getByTestId('add-to-cart').click();
  await expect(page).toHaveURL(/\/cart$/);
  await expect(page.getByTestId('cart-virtual-note')).toContainText(
    'Article immatériel — aucune livraison requise.',
  );
  await expect(page.getByTestId('shipping-line')).toContainText('Sans livraison (article immatériel)');

  await page.getByRole('link', { name: /Passer la commande/ }).click();
  await expect(page.getByTestId('shipping-fieldset')).toHaveCount(0);
  await expect(page.getByTestId('virtual-checkout-note')).toContainText(
    'Article immatériel — aucune livraison requise.',
  );
  await expect(page.getByTestId('address-fieldset').locator('legend')).toContainText(
    'Adresse de facturation',
  );
  await expect(page.getByTestId('summary-shipping')).toContainText('Sans livraison (article immatériel)');

  // Fill billing address & place order with Bank Transfer (no shipping method needed!)
  await fillCheckoutForm(page, 'virtual-e2e@example.test');
  await choose(page, 'radio', /Virement bancaire/);
  await choose(page, 'checkbox', /conditions générales de vente/);
  await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();

  await expect(page).toHaveURL(/\/order-confirmation\?order=ORD-\d{4}-\d{6}$/);
  await expect(page.getByTestId('summary-virtual-shipping')).toContainText(
    'Sans livraison (article immatériel)',
  );
  await expect(page.getByText('Mise à disposition')).toBeVisible();
});

for (const viewport of VIEWPORTS) {
  test(`Storefront P1.1 screens pass axe WCAG 2.1 AA at ${viewport.width}px`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await dismissCookieNotice(page);

    // Category with card swatches
    await page.goto(`${E2E.storeUrl}/c/vetements/hauts-hoodies`);
    await expectNoAxeViolations(page, `Category swatches ${viewport.width}px`);

    // Configurable PDP: initial state
    await page.goto(`${E2E.storeUrl}/p/hoodie-essentiel-kopang`);
    await expectNoAxeViolations(page, `Configurable PDP initial ${viewport.width}px`);

    // Configurable PDP: incomplete error state
    await page.getByTestId('add-to-cart-incomplete').click();
    await expectNoAxeViolations(page, `Configurable PDP error ${viewport.width}px`);

    // Configurable PDP: OOS variant with alternative suggestion alert
    await page.locator('[data-axis="color"][data-option="noir"]').click();
    await page.locator('[data-axis="size"][data-option="xl"]').click();
    await expect(page.getByTestId('oos-alternatives')).toBeVisible();
    await expectNoAxeViolations(page, `Configurable PDP OOS ${viewport.width}px`);

    // Configurable PDP: in-stock variant
    await page.locator('[data-axis="size"][data-option="m"]').click();
    await expect(page.getByTestId('add-to-cart')).toBeVisible();
    await expectNoAxeViolations(page, `Configurable PDP in-stock ${viewport.width}px`);

    // Virtual product -> Cart -> 100% Virtual Checkout
    await page.goto(`${E2E.storeUrl}/p/atelier-entretien-laine-cuir`);
    await page.getByTestId('add-to-cart').click();
    await expect(page).toHaveURL(/\/cart$/);
    await expectNoAxeViolations(page, `Virtual Cart ${viewport.width}px`);

    await page.getByRole('link', { name: /Passer la commande/ }).click();
    await expect(page.getByTestId('virtual-checkout-note')).toBeVisible();
    await expectNoAxeViolations(page, `Virtual Checkout ${viewport.width}px`);
  });
}

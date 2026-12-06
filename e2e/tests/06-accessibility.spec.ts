import { expect, test } from '@playwright/test';

import { VIEWPORTS, addToCart, dismissCookieNotice, expectNoAxeViolations, choose, fillCheckoutForm } from '../support/env';

/** axe-core WCAG 2.1 AA on every storefront page of the Sprint 4 scope, at 375 and 1280 px. */
for (const viewport of VIEWPORTS) {
  test.describe(`axe WCAG 2.1 AA — ${viewport.name}`, () => {
    test.use({ viewport: { width: viewport.width, height: viewport.height } });

    test('home with the CNIL cookie notice, category, product, 404', async ({ page }) => {
      await page.goto('/');
      await expect(page.getByRole('button', { name: 'J’ai compris' })).toBeVisible();
      await expectNoAxeViolations(page, `home ${viewport.name}`);
      await page.getByRole('button', { name: 'J’ai compris' }).click();
      await expect(page.getByRole('button', { name: 'J’ai compris' })).toBeHidden();

      for (const path of ['/c/vetements', '/p/chaussure-toile-ete-ecru', '/p/lessive-delicate-bio-500ml', '/page-inexistante']) {
        await page.goto(path);
        await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
        await expectNoAxeViolations(page, `${path} ${viewport.name}`);
      }
    });

    test('cart, checkout (with validation errors) and bank transfer confirmation', async ({ page }) => {
      await dismissCookieNotice(page);
      await addToCart(page, 'hoodie-essentiel-kopang-noir');
      await expectNoAxeViolations(page, `cart ${viewport.name}`);

      await page.goto('/checkout');
      await expect(page.getByRole('heading', { level: 1, name: 'Commande' })).toBeVisible();
      await expect(page.getByRole('radio', { name: /Colis suivi France/ })).toBeAttached();
      await expectNoAxeViolations(page, `checkout ${viewport.name}`);

      // Error summary + inline errors must stay accessible too.
      await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();
      await expect(page.getByText('Corrigez les champs signalés')).toBeVisible();
      await expectNoAxeViolations(page, `checkout errors ${viewport.name}`);

      await fillCheckoutForm(page, `a11y-${viewport.width}@example.test`);
      await choose(page, 'radio', /Colis suivi France/);
      await expect(page.getByTestId('summary-shipping')).toContainText('5,90 €');
      await choose(page, 'checkbox', /conditions générales de vente/);
      await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();
      await expect(page.getByTestId('bank-transfer')).toBeVisible();
      await expectNoAxeViolations(page, `confirmation ${viewport.name}`);
    });
  });
}

import { expect, test } from '@playwright/test';

import { CAP, DEPARTMENT, ENGRAVED_BELT, LAUNDRY, PLAID } from '../support/catalog';
import { VIEWPORTS, addToCart, dismissCookieNotice, expectNoAxeViolations, choose, fillCheckoutForm } from '../support/env';

/**
 * axe-core WCAG 2.1 AA at 375 and 1280 px on every storefront page of the Sprint 4 scope, their error
 * and open states (checkout errors, search suggestions, mobile menu), the « en préparation » and
 * « Aucune commande récente » pages and the Art. D221-5 `/retractation` notice. The Stripe retry
 * screen and the Stripe return are checked in 03-checkout-stripe, the 503 page in
 * 05-maintenance-503.
 */
for (const viewport of VIEWPORTS) {
  test.describe(`axe WCAG 2.1 AA — ${viewport.name}`, () => {
    test.use({ viewport: { width: viewport.width, height: viewport.height } });

    test('home with the CNIL cookie notice, category, product, 404', async ({ page }) => {
      await page.goto('/');
      await expect(page.getByRole('button', { name: 'J’ai compris' })).toBeVisible();
      await expectNoAxeViolations(page, `home ${viewport.name}`);
      await page.getByRole('button', { name: 'J’ai compris' }).click();
      await expect(page.getByRole('button', { name: 'J’ai compris' })).toBeHidden();

      for (const path of [
        `/c/${DEPARTMENT.slug}`,
        `/p/${CAP.slug}`,
        `/p/${LAUNDRY.slug}`,
        '/page-inexistante',
        '/legal/cgv',
        '/retractation',
        '/order-confirmation',
      ]) {
        await page.goto(path);
        await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
        await expectNoAxeViolations(page, `${path} ${viewport.name}`);
      }
    });

    test('open states: instant search suggestions and the mobile menu', async ({ page }) => {
      await dismissCookieNotice(page);
      await page.goto('/');
      const search = page.getByRole('combobox', { name: 'Rechercher un produit' });
      // WCAG 2.4.7: the wrapper of the search field shows the 3 px focus ring (axe cannot see it).
      await search.focus();
      await page.keyboard.press('Shift+Tab');
      await page.keyboard.press('Tab');
      const ring = await search.evaluate((el) => getComputedStyle(el.closest('.kp-input')!).outlineWidth);
      expect(ring).toBe('3px');
      await search.fill(CAP.typo);
      await expect(page.getByRole('option', { name: new RegExp(CAP.name) })).toBeVisible();
      await expectNoAxeViolations(page, `search open ${viewport.name}`);
      await search.press('Escape');
      await expect(page.getByRole('option')).toHaveCount(0);

      if (viewport.width < 1024) {
        await page.getByRole('button', { name: 'Ouvrir le menu' }).click();
        await expect(page.getByRole('navigation', { name: 'Navigation principale (mobile)' })).toBeVisible();
        await expectNoAxeViolations(page, `mobile menu ${viewport.name}`);
        await page.keyboard.press('Escape');
        await expect(page.getByRole('button', { name: 'Ouvrir le menu' })).toBeFocused();
      }
    });

    test('cart, checkout (with validation errors) and bank transfer confirmation', async ({ page }) => {
      await dismissCookieNotice(page);
      // An Art. L221-28 excluded line (notice per line) next to a regular one.
      await addToCart(page, ENGRAVED_BELT.slug + ENGRAVED_BELT.variant);
      await addToCart(page, PLAID.slug);
      await expect(page.getByText('Pas de droit de rétractation pour cet article')).toBeVisible();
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

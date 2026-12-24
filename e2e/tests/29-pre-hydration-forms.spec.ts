import { type Page, expect, test } from '@playwright/test';

import { VIEWPORTS, dismissCookieNotice } from '../support/env';

/** Every address the browser asks for or shows, to prove that no typed text reaches one. */
function recordAddresses(page: Page): string[] {
  const seen: string[] = [];
  page.on('request', (request) => seen.push(request.url()));
  page.on('framenavigated', (frame) => seen.push(frame.url()));
  return seen;
}

/** Open a page with its JavaScript bundles held back; the returned function lets them through. */
async function openBeforeHydration(page: Page, path: string): Promise<() => void> {
  await dismissCookieNotice(page);
  let release!: () => void;
  const held = new Promise<void>((resolve) => (release = resolve));
  await page.route('**/*.js', async (route) => {
    await held;
    await route.continue();
  });
  // DOMContentLoaded waits for the module scripts: stop at the first byte.
  await page.goto(path, { waitUntil: 'commit' });
  return release;
}

/** A native submission would start within this delay; the page must stay where it is. */
async function expectNoNativeSubmission(page: Page, path: string): Promise<void> {
  await page.waitForTimeout(500);
  expect(new URL(page.url()).pathname + new URL(page.url()).search).toBe(path);
}

for (const viewport of VIEWPORTS) {
  test.describe(`Forms used before hydration at ${viewport.name}`, () => {
    test.use({ viewport: { width: viewport.width, height: viewport.height } });

    test('withdrawal: nothing in the URL, the text stays and the review opens', async ({ page }) => {
      const addresses = recordAddresses(page);
      const release = await openBeforeHydration(page, '/retractation');
      await page.getByLabel('Prénom', { exact: true }).fill('Léa');
      await page.getByLabel('Nom', { exact: true }).fill('Avanthydratation');
      await page.getByLabel(/Référence de commande ou autres éléments/).fill('CONTRAT-PRECOCE');
      await page.getByLabel('Motif (facultatif)').fill('Motif précoce');
      const email = page.getByLabel('Adresse e-mail de l’accusé de réception');
      await email.fill('precoce@example.invalid');
      await email.press('Enter');
      await expectNoNativeSubmission(page, '/retractation');
      await expect(email).toHaveValue('precoce@example.invalid');

      release();
      await expect(page.getByRole('heading', { name: 'Relire votre déclaration' })).toBeVisible();
      for (const text of ['Léa Avanthydratation', 'CONTRAT-PRECOCE', 'precoce@example.invalid', 'Motif précoce']) {
        await expect(page.getByText(text, { exact: true })).toBeVisible();
      }
      expect(addresses.filter((url) => /ng\.form|Avanthydratation|PRECOCE|precoce/i.test(url))).toEqual([]);
    });

    test('privacy request: an incomplete early submission keeps text and choices', async ({ page }) => {
      const addresses = recordAddresses(page);
      const release = await openBeforeHydration(page, '/confidentialite');
      await page.getByRole('checkbox').first().check();
      const lastName = page.getByLabel('Nom', { exact: true });
      await lastName.fill('Avanthydratation');
      await lastName.press('Enter');
      await expectNoNativeSubmission(page, '/confidentialite');

      release();
      await expect(page.getByRole('alert')).toContainText('Vérifiez les champs signalés');
      await expect(lastName).toHaveValue('Avanthydratation');
      await expect(page.getByRole('checkbox').first()).toBeChecked();
      expect(addresses.filter((url) => /ng\.form|Avanthydratation/i.test(url))).toEqual([]);
    });

    test('contact: an incomplete early submission keeps text and subject', async ({ page }) => {
      const addresses = recordAddresses(page);
      const release = await openBeforeHydration(page, '/aide/contact');
      await page.getByLabel('Sujet').selectOption('product');
      await page.getByLabel('Message', { exact: true }).fill('Message précoce');
      const name = page.getByLabel('Nom', { exact: true });
      await name.fill('Avanthydratation');
      await name.press('Enter');
      await expectNoNativeSubmission(page, '/aide/contact');

      release();
      await expect(page.getByRole('alert')).toContainText('Vérifiez les champs signalés');
      await expect(name).toHaveValue('Avanthydratation');
      await expect(page.getByLabel('Message', { exact: true })).toHaveValue('Message précoce');
      await expect(page.getByLabel('Sujet')).toHaveValue('product');
      expect(addresses.filter((url) => /ng\.form|Avanthydratation|pr%C3%A9coce/i.test(url))).toEqual([]);
    });

    test('search: the early search opens the results page', async ({ page }) => {
      const release = await openBeforeHydration(page, '/');
      const search = page.getByRole('combobox', { name: 'Rechercher un produit' });
      await search.fill('hoodie');
      await search.press('Enter');
      await expectNoNativeSubmission(page, '/');

      release();
      await expect(page).toHaveURL(/\/recherche\?q=hoodie$/);
    });
  });
}

// Pages with passwords, addresses or an order: rendered in the browser only, so that no form
// exists before its code runs.
for (const path of [
  '/compte/connexion',
  '/compte/inscription',
  '/compte/mot-de-passe-oublie',
  '/compte/reinitialiser',
  '/compte/verification',
  '/compte/confirmer-email',
  '/compte/adresses',
  '/compte/informations',
  '/suivi-commande',
  '/cart',
  '/checkout',
]) {
  test(`${path} is served without any form`, async ({ request }) => {
    const response = await request.get(path);
    expect(response.status()).toBe(200);
    expect(await response.text()).not.toMatch(/<form|<input/);
  });
}

test.describe('Without JavaScript', () => {
  test.use({ javaScriptEnabled: false });

  test('the browser refuses the native submission', async ({ page }) => {
    const addresses = recordAddresses(page);
    await page.goto('/retractation');
    const email = page.getByLabel('Adresse e-mail de l’accusé de réception');
    await email.fill('precoce@example.invalid');
    // Playwright would wait forever for the navigation that the policy refuses.
    await email.press('Enter', { noWaitAfter: true });
    await expectNoNativeSubmission(page, '/retractation');
    expect(addresses.filter((url) => /ng\.form|precoce/i.test(url))).toEqual([]);
  });
});

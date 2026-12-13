import { expect } from '@playwright/test';

import { E2E, VIEWPORTS, adminTest as test, dismissCookieNotice, expectNoAxeViolations } from '../support/env';

for (const viewport of VIEWPORTS) {
  test(`Guest withdrawal and merchant review at ${viewport.width}px`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await page.goto('/');
    await dismissCookieNotice(page);
    await page.getByRole('link', { name: 'Renoncer au contrat ici' }).click();
    await expect(page).toHaveURL(/\/retractation$/);
    let posts = 0;
    page.on('request', request => {
      if (request.method() === 'POST' && request.url().endsWith('/api/store/v1/withdrawals')) posts++;
    });

    const review = page.getByRole('button', { name: 'Relire ma déclaration' });
    await review.focus();
    await page.keyboard.press('Enter');
    await expect(page.getByRole('alert')).toContainText('Vérifiez les champs');
    await page.getByLabel('Prénom', { exact: true }).fill('Léa');
    await page.getByLabel('Nom', { exact: true }).fill('Martin');
    const contract = page.getByLabel(/Référence de commande ou autres éléments/);
    await contract.fill(`CONTRAT-INCONNU-${viewport.width}`);
    const address = `boite-${viewport.width}@example.invalid`;
    await page.getByLabel('Adresse e-mail de l’accusé de réception').fill(address);
    if (viewport.width === 1280) {
      await page.getByRole('button', { name: 'Préciser un article' }).click();
      await page.getByLabel('Description').fill('Pull bleu');
      await page.getByLabel('Quantité').fill('2');
    }
    await expectNoAxeViolations(page, `formulaire ${viewport.width}`);
    await review.click();
    await expect(page.getByRole('heading', { name: 'Relire votre déclaration' })).toBeFocused();
    await page.getByRole('button', { name: 'Modifier la déclaration' }).click();
    await page.getByLabel('Motif (facultatif)').fill('Motif choisi');
    await review.click();
    expect(posts).toBe(0);
    const confirm = page.getByRole('button', { name: 'Confirmer la rétractation' });
    let retryKey: string | undefined;
    if (viewport.width === 375) {
      await page.route('**/api/store/v1/withdrawals', async route => {
        retryKey = route.request().headers()['idempotency-key'];
        await route.fulfill({ status: 503, body: '' });
      }, { times: 1 });
      await confirm.click();
      await expect(page.getByRole('alert')).toContainText('Nous n’avons pas pu confirmer l’enregistrement');
      await expect(page.getByText(address)).toBeVisible();
      await expect(page.getByRole('heading', { name: 'Rétractation enregistrée' })).toHaveCount(0);
    }
    const responsePromise = page.waitForResponse(response =>
      response.request().method() === 'POST' && response.url().endsWith('/api/store/v1/withdrawals'),
    );
    await confirm.focus();
    await page.keyboard.press('Enter');
    const response = await responsePromise;
    expect(response.status()).toBe(201);
    if (retryKey) expect(response.request().headers()['idempotency-key']).toBe(retryKey);
    expect(response.headers()['cache-control']).toContain('no-store');
    const receipt = await response.json() as { case_reference: string; confirmed_at_display: string };
    expect(receipt.confirmed_at_display).toMatch(/UTC\+0[12]:00/);
    await expect(page.getByRole('heading', { name: 'Rétractation enregistrée' })).toBeFocused();
    await expect(page.getByText(address)).toBeVisible();
    await expect(page.getByRole('button', { name: 'Imprimer la déclaration' })).toBeVisible();
    await expectNoAxeViolations(page, `copie imprimable ${viewport.width}`);
    expect(new URL(page.url()).search).toBe('');
    await page.emulateMedia({ media: 'print' });
    await expect(page.getByText(address)).toBeVisible();
    await expect(page.getByRole('button', { name: 'Imprimer la déclaration' })).toBeHidden();
    await page.emulateMedia({ media: 'screen' });

    await page.goto(`${E2E.apiUrl}/admin/login`);
    await page.locator('#admin-email').fill(E2E.owner.email);
    await page.locator('#admin-password').fill(E2E.owner.password);
    await page.getByRole('button', { name: 'Se connecter' }).click();
    await expect(page).toHaveURL(/\/admin\/dashboard$/);
    await page.goto(`${E2E.apiUrl}/admin/withdrawals`);
    await page.getByLabel('Non rapprochées').check();
    await expect(page.getByText(address)).toHaveCount(0);
    await page.getByRole('link', { name: receipt.case_reference }).click();
    await expect(page.getByRole('heading', { name: 'Dossier de rétractation' })).toBeVisible();
    await expect(page.getByText(address, { exact: true })).toBeVisible();
    await expect(page.getByText('Motif choisi', { exact: true })).toBeVisible();
    await expectNoAxeViolations(page, `examen Admin ${viewport.width}`);
    await page.getByRole('button', { name: 'Noter une tentative' }).click();
    await page.getByLabel('Motif de l’action').fill('Référence inconnue');
    await page.getByLabel('Détails de la tentative').fill('Recherche dans les commandes et demande de précision');
    await page.getByRole('button', { name: 'Enregistrer dans le dossier' }).click();
    await expect(page.getByText('Action enregistrée.', { exact: true })).toBeVisible();
    await expect(page.getByText('Recherche dans les commandes et demande de précision')).toBeVisible();
  });
}

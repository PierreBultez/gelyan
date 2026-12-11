import { expect as baseExpect } from '@playwright/test';

import { E2E, VIEWPORTS, adminTest as test, dismissCookieNotice, expectNoAxeViolations } from '../support/env';

/**
 * Sprint P1.3c — privacy rights on the demo stack: guest filing answers generically and never
 * caches, a link page consumes nothing until the explicit button and drops the fragment from the
 * address bar, and an Admin handler (granted by the deployment owner) verifies the identity by
 * another channel, freezes the export, executes the erasure and closes with the retained-data
 * answer. axe WCAG 2.1 AA at 375 and 1280 px. The e-mailed link itself is covered by the Rust
 * acceptance tests: the demo capture transport keeps no message content by design.
 */
test.describe.configure({ mode: 'serial', timeout: 180_000 });
test.use({ actionTimeout: 20_000 });
const expect = baseExpect.configure({ timeout: 30_000 });
const admin = (path: string) => `${E2E.apiUrl}/admin${path}`;

for (const viewport of VIEWPORTS) {
  test(`Privacy request filing and Admin processing at ${viewport.width}px`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await dismissCookieNotice(page);
    await page.goto('/');
    await page.getByRole('link', { name: 'Exercer mes droits sur mes données' }).click();
    await expect(page).toHaveURL(/\/confidentialite$/);

    const send = page.getByRole('button', { name: 'Envoyer ma demande' });
    await send.click();
    await expect(page.getByRole('alert')).toContainText('Vérifiez les champs');
    await page.getByLabel(/Accéder à mes données/).check();
    await page.getByLabel(/Effacer mes données/).check();
    await page.getByLabel('Prénom', { exact: true }).fill('Léa');
    await page.getByLabel('Nom', { exact: true }).fill('Martin');
    const address = `${viewport.width === 375 ? 'm' : 'd'}${viewport.width}-droits@example.invalid`;
    await page.getByLabel('Adresse e-mail pour la réponse').fill(address);
    await expectNoAxeViolations(page, `formulaire RGPD ${viewport.width}`);
    const responsePromise = page.waitForResponse(r =>
      r.request().method() === 'POST' && r.url().endsWith('/api/store/v1/privacy/requests'));
    await send.click();
    const response = await responsePromise;
    expect(response.status()).toBe(202);
    expect(response.headers()['cache-control']).toBe('no-store');
    expect(response.headers()['referrer-policy']).toBe('no-referrer');
    const ack = await response.json() as Record<string, unknown>;
    expect(Object.keys(ack).sort()).toEqual(
      ['received_at', 'received_at_display', 'response_due_at', 'response_due_display', 'verification_minutes']);
    await expect(page.getByTestId('privacy-ack')).toContainText('30 minutes');
    await expectNoAxeViolations(page, `accusé RGPD ${viewport.width}`);

    // A link page consumes nothing on opening and removes its fragment from the address bar.
    let posts = 0;
    page.on('request', request => {
      if (request.method() === 'POST' && request.url().includes('/privacy/verifications')) posts++;
    });
    await page.goto('/confidentialite/verification#jeton-invalide');
    await expect(page.getByRole('button', { name: 'Confirmer ma demande' })).toBeVisible();
    await expect.poll(() => new URL(page.url()).hash).toBe('');
    expect(posts).toBe(0);
    await expectNoAxeViolations(page, `lien RGPD ${viewport.width}`);
    await page.getByRole('button', { name: 'Confirmer ma demande' }).click();
    await expect(page.getByTestId('privacy-unavailable')).toContainText('n’est plus valable');
    expect(posts).toBe(1);

    // Admin: the owner grants the privacy role (once), then processes the request.
    await page.goto(admin('/login'));
    await page.locator('#admin-email').fill(E2E.owner.email);
    await page.locator('#admin-password').fill(E2E.owner.password);
    await page.getByRole('button', { name: 'Se connecter' }).click();
    await expect(page).toHaveURL(/\/admin\/dashboard$/);
    if (viewport.width === 1280) {
      await page.getByRole('link', { name: 'Demandes RGPD' }).first().click();
    } else {
      await page.goto(admin('/privacy'));
    }
    await expect(page.getByRole('heading', { name: 'Demandes RGPD' })).toBeVisible();
    if (await page.getByTestId('privacy-no-grant').isVisible()) {
      await page.goto(admin('/privacy/archive'));
      await page.getByLabel('Adresse e-mail du compte Admin').fill(E2E.owner.email);
      await page.getByLabel('Motif').last().fill('Délégué à la protection des données');
      await page.getByRole('button', { name: 'Accorder' }).click();
      await expect(page.getByText('Habilitation accordée.')).toBeVisible();
      await expect(page.getByRole('heading', { name: 'Purge et anonymisation' })).toBeVisible();
      await expectNoAxeViolations(page, `archive restreinte ${viewport.width}`);
      await page.goto(admin('/privacy'));
    }
    const masked = `${address[0]}•••@example.invalid`;
    await expect(page.getByText(masked)).toBeVisible();
    await expect(page.getByText(address)).toHaveCount(0);
    await expectNoAxeViolations(page, `file RGPD ${viewport.width}`);
    await page.locator('li', { hasText: masked }).getByRole('link').click();
    await expect(page.getByRole('heading', { name: 'Demande sur les données personnelles' })).toBeVisible();
    await expect(page.getByText(address)).toBeVisible();
    await expectNoAxeViolations(page, `fiche RGPD ${viewport.width}`);

    await page.getByRole('button', { name: 'Vérifier l’identité par un autre moyen' }).click();
    await page.getByLabel('Comment l’identité a-t-elle été vérifiée ?').fill('Rappel au numéro connu, code reçu');
    await page.getByRole('button', { name: 'Enregistrer' }).click();
    await expect(page.getByText('Action enregistrée.', { exact: true })).toBeVisible();
    await page.getByRole('button', { name: 'Exécuter l’effacement' }).click();
    await page.getByRole('button', { name: 'Effacer définitivement' }).click();
    await expect(page.getByRole('alert')).toContainText('Préparez d’abord l’export');
    await page.getByRole('button', { name: 'Préparer l’export' }).click();
    await expect(page.getByText(/Export Accès du/)).toBeVisible();
    await page.getByRole('button', { name: 'Exécuter l’effacement' }).click();
    await page.getByRole('button', { name: 'Effacer définitivement' }).click();
    await expect(page.getByRole('heading', { name: 'Effacement exécuté' })).toBeVisible();
    await page.getByRole('button', { name: 'Clôturer et répondre' }).click();
    await page.getByLabel('Réponse envoyée à la personne').fill('Aucune donnée vous concernant n’était conservée ; votre demande est close.');
    await page.getByRole('button', { name: 'Enregistrer' }).click();
    await expect(page.getByText('Traitée', { exact: true })).toBeVisible();
    await expect(page.getByText('Réponse finale ·')).toBeVisible();
    await expectNoAxeViolations(page, `demande close ${viewport.width}`);
  });
}

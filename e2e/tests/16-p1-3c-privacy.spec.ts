import { execFileSync } from 'node:child_process';
import { createHmac } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { expect as baseExpect, type Locator, type Page } from '@playwright/test';

import { E2E, VIEWPORTS, adminTest as test, dismissCookieNotice, expectNoAxeViolations } from '../support/env';

/**
 * Sprint P1.3c — privacy rights on the demo stack: guest filing answers generically and never
 * caches, a link page consumes nothing until the explicit button and drops the fragment from the
 * address bar, and an Admin handler (granted by the deployment owner) verifies the identity by
 * another channel, freezes the export, executes the erasure and closes with the retained-data
 * answer. axe WCAG 2.1 AA at 375 and 1280 px. Capture retains only its delivery result.
 * The browser opens capabilities for those delivered intents using the disposable stack's
 * fixed test key. The Rust suite independently tests the links produced by the mail renderer.
 */
test.describe.configure({ timeout: 180_000 });
test.use({ actionTimeout: 20_000 });
const expect = baseExpect.configure({ timeout: 30_000 });
const admin = (path: string) => `${E2E.apiUrl}/admin${path}`;

function deliveredTarget(sql: string): string {
  const password = process.env['GELYAN_DEV_MIGRATOR_PASSWORD'] ?? 'gelyan_migrator_dev';
  const host = process.env['GELYAN_DEV_PG'] ?? '127.0.0.1:5432';
  const db = `postgres://gelyan_migrator:${encodeURIComponent(password)}@${host}/${E2E.db}`;
  return execFileSync('psql', [db, '-v', 'ON_ERROR_STOP=1', '-qAtc', sql], { encoding: 'utf8' }).trim();
}

function demoCapability(purpose: 'verify' | 'download', id: string): string {
  expect(id).toMatch(/^[\da-f-]{36}$/);
  const demoKey = Buffer.from('00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff', 'hex');
  const key = createHmac('sha256', demoKey).update('gelyan/privacy-capability/v1').digest();
  const data = Buffer.concat([Buffer.from([purpose === 'verify' ? 1 : 2]), Buffer.from(id.replaceAll('-', ''), 'hex')]);
  return Buffer.concat([data, createHmac('sha256', key).update(data).digest()]).toString('base64url');
}

async function tabTo(page: Page, target: Locator) {
  for (let step = 0; step < 50; step++) {
    await page.keyboard.press('Tab');
    if (await target.evaluate(element => element === document.activeElement)) return;
  }
  await expect(target).toBeFocused();
}

for (const viewport of VIEWPORTS) {
  test(`Privacy request filing and Admin processing at ${viewport.width}px`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await dismissCookieNotice(page);
    await page.goto('/');
    await page.getByRole('link', { name: 'Exercer mes droits sur mes données' }).click();
    await expect(page).toHaveURL(/\/confidentialite$/);

    const send = page.getByRole('button', { name: 'Envoyer ma demande' });
    await send.focus();
    await page.keyboard.press('Enter');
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
    const landing = await page.goto('/confidentialite/verification#jeton-invalide');
    expect(landing?.headers()['cache-control']).toBe('no-store');
    expect(landing?.headers()['referrer-policy']).toBe('no-referrer');
    await expect(page.getByRole('button', { name: 'Confirmer ma demande' })).toBeVisible();
    await expect.poll(() => new URL(page.url()).hash).toBe('');
    expect(posts).toBe(0);
    await expectNoAxeViolations(page, `lien RGPD ${viewport.width}`);
    await page.getByRole('button', { name: 'Confirmer ma demande' }).focus();
    await page.keyboard.press('Enter');
    await expect(page.getByTestId('privacy-unavailable')).toContainText('n’est plus valable');
    await expect(page.getByTestId('privacy-unavailable')).toBeFocused();
    expect(posts).toBe(1);

    const verificationEmail = `r${viewport.width}-browser@example.invalid`;
    const filing = await page.request.post(`${E2E.apiUrl}/api/store/v1/privacy/requests`, {
      data: { rights: ['access'], given_name: 'Rémi', family_name: 'Test', reply_email: verificationEmail },
    });
    expect(filing.status()).toBe(202);
    const challenge = () => deliveredTarget(`
      SELECT e.payload->>'challenge_id' FROM email_outbox e
      JOIN email_outbox_recipients r ON r.email_id = e.id
      WHERE e.template_id = 'privacy_verification' AND e.status = 'sent' AND r.recipient_email = '${verificationEmail}'
      ORDER BY e.created_at DESC LIMIT 1`);
    await expect.poll(challenge).toMatch(/^[\da-f-]{36}$/);
    await page.goto(`/confidentialite/verification#${demoCapability('verify', challenge())}`);
    await expect.poll(() => new URL(page.url()).hash).toBe('');
    expect(posts).toBe(1);
    await tabTo(page, page.getByRole('button', { name: 'Confirmer ma demande' }));
    await page.keyboard.press('Enter');
    await expect(page.getByTestId('privacy-verified')).toBeFocused();
    await expect(page.getByTestId('privacy-verified')).toContainText('votre demande est confirmée');
    await expectNoAxeViolations(page, `confirmation RGPD ${viewport.width}`);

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
    const noGrant = page.getByTestId('privacy-no-grant');
    const queueFilters = page.getByRole('checkbox', { name: 'En cours uniquement' });
    // The title renders before the asynchronous access check. Both branches here are resolved states.
    await expect(noGrant.or(queueFilters), 'privacy access check completes').toBeVisible();
    if (await noGrant.isVisible()) {
      await page.goto(admin('/privacy/archive'));
      await page.getByLabel('Adresse e-mail du compte Admin').fill(E2E.owner.email);
      await page.getByLabel('Motif').last().fill('Délégué à la protection des données');
      await page.getByLabel('Périmètre de l’habilitation').selectOption('global');
      await page.getByRole('button', { name: 'Accorder' }).click();
      await expect(page.getByText('Habilitation accordée.')).toBeVisible();
      await expect(page.getByRole('heading', { name: 'Purge et anonymisation' })).toBeVisible();
      await expectNoAxeViolations(page, `archive restreinte ${viewport.width}`);
      await page.goto(admin('/privacy'));
    }
    await expect(queueFilters).toBeVisible();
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
    await expect(page.getByRole('button', { name: 'Préparer l’export' })).toHaveCount(0);
    await page.getByRole('button', { name: 'Vérifier l’adresse de remise' }).click();
    await page.getByLabel(/Comment la personne a-t-elle prouvé/).fill('Code de remise confirmé sur la boîte synthétique.');
    await page.getByRole('button', { name: 'Enregistrer' }).click();
    await expect(page.getByRole('button', { name: 'Préparer l’export' })).toBeVisible();
    await page.getByRole('button', { name: 'Exécuter l’effacement' }).click();
    await page.getByRole('button', { name: 'Effacer définitivement' }).click();
    await expect(page.getByRole('alert')).toContainText('La personne doit d’abord recevoir sa copie');
    await page.getByRole('button', { name: 'Préparer l’export' }).click();
    await expect(page.getByText(/Export Accès du/)).toBeVisible();
    await expect.poll(async () => {
      const requestId = page.url().split('/').at(-1);
      const reply = await page.request.get(`${E2E.apiUrl}/api/admin/v1/privacy/requests/${requestId}`, {
        headers: { 'X-Gelyan-Client': 'e2e' },
      });
      if (!reply.ok()) return false;
      const { messages } = await reply.json();
      return messages.some((message: { kind: string; delivery_status: string }) =>
        message.kind === 'export_ready' && message.delivery_status === 'captured');
    }).toBe(true);
    const requestUrl = page.url();
    const requestId = requestUrl.split('/').at(-1) ?? '';
    expect(requestId).toMatch(/^[\da-f-]{36}$/);
    const exportId = deliveredTarget(`
      SELECT payload->>'export_id' FROM email_outbox
      WHERE template_id = 'privacy_export_ready' AND status = 'sent'
        AND payload->>'privacy_request_id' = '${requestId}'
      ORDER BY created_at DESC LIMIT 1`);
    const downloadPage = await page.goto(`/confidentialite/telechargement#${demoCapability('download', exportId)}`);
    expect(downloadPage?.headers()['cache-control']).toBe('no-store');
    expect(downloadPage?.headers()['referrer-policy']).toBe('no-referrer');
    await expect.poll(() => new URL(page.url()).hash).toBe('');
    await tabTo(page, page.getByRole('button', { name: 'Télécharger mes données' }));
    const downloaded = page.waitForEvent('download');
    await page.keyboard.press('Enter');
    const file = await downloaded;
    expect(file.suggestedFilename()).toBe('mes-donnees.json');
    expect(JSON.parse(await readFile(await file.path(), 'utf8'))).toMatchObject({
      format: 'gelyan.privacy-export', scope: 'access', request: { reference: requestId },
    });
    await expect(page.getByTestId('privacy-downloaded')).toBeFocused();
    await expectNoAxeViolations(page, `téléchargement RGPD ${viewport.width}`);
    await page.goto(requestUrl);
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

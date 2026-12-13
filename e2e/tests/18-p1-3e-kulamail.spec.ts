import { type ChildProcess, spawn } from 'node:child_process';
import { once } from 'node:events';
import { type Page, expect as baseExpect, request, test } from '@playwright/test';

import { E2E, VIEWPORTS, expectNoAxeViolations } from '../support/env';

/**
 * Sprint P1.3e — the whole KulaMail journey on a second disposable stack outside demo mode: real
 * server, worker and database, local KulaMail mock with signed callbacks. No external e-mail.
 */
test.describe.configure({ mode: 'serial', timeout: 240_000 });
const expect = baseExpect.configure({ timeout: 30_000 });

const api = 'http://127.0.0.1:8290';
const mock = 'http://127.0.0.1:12290';
let stack: ChildProcess | undefined;

async function start(fresh: boolean): Promise<void> {
  stack = spawn('bash', ['scripts/dev.sh', '--no-build', '--kulamail-mock', ...(fresh ? ['--fresh'] : [])], {
    env: {
      ...process.env,
      GELYAN_DEV_DB: 'gelyan_kulamail_e2e',
      GELYAN_DEV_API_PORT: '8290',
      GELYAN_DEV_STORE_PORT: '4390',
      GELYAN_DEV_SEARCH_PORT: '7890',
      GELYAN_DEV_KULAMAIL_MOCK_PORT: '12290',
      GELYAN_DEV_STATE_DIR: '.gelyan-e2e/kulamail',
      GELYAN_DEV_API_RATE_LIMIT_PER_MIN: '5000',
      GELYAN_DEV_ADMIN_LOGIN_RATE_LIMIT_PER_MIN: '500',
    },
    stdio: process.env['E2E_VERBOSE'] ? 'inherit' : 'ignore',
  });
  const probe = await request.newContext();
  await expect(async () => {
    expect(stack?.exitCode, 'the disposable stack stopped').toBeNull();
    expect((await probe.get(`${api}/health`)).ok()).toBe(true);
  }).toPass({ timeout: 120_000 });
  await probe.dispose();
}

async function stop(): Promise<void> {
  if (!stack || stack.exitCode !== null) return;
  stack.kill('SIGTERM');
  await once(stack, 'exit');
  // The services release their ports just after the runner.
  await expect(async () => {
    await baseExpect(fetch(`${api}/health`)).rejects.toThrow();
  }).toPass();
}

async function signIn(page: Page, email: string = E2E.owner.email, password: string = E2E.owner.password) {
  await page.goto(`${api}/admin/login`);
  await page.locator('#admin-email').fill(email);
  await page.locator('#admin-password').fill(password);
  await page.getByRole('button', { name: 'Se connecter' }).click();
  await expect(page).toHaveURL(/\/admin\/dashboard$/);
}

async function audit(page: Page, label: string): Promise<void> {
  for (const viewport of VIEWPORTS) {
    await page.setViewportSize(viewport);
    await expectNoAxeViolations(page, `${label} at ${viewport.width}px`);
    expect(
      await page.evaluate(() => document.documentElement.scrollWidth),
      `horizontal overflow on ${label} at ${viewport.width}px`,
    ).toBeLessThanOrEqual(viewport.width);
  }
}

async function secret(page: Page, button: string, value: string): Promise<void> {
  await page.getByRole('button', { name: button }).click();
  const dialog = page.getByRole('dialog');
  await dialog.getByLabel('Nouveau secret').fill(value);
  await dialog.getByRole('button', { name: 'Appliquer' }).click();
  await expect(dialog).toBeHidden();
}

async function state() {
  return (await (await fetch(`${mock}/__state`)).json()) as {
    calls: string[];
    messages: { to: string; tracked: unknown; status: string; posts: string[] }[];
  };
}

test.beforeAll(async () => {
  test.setTimeout(180_000);
  await start(true);
});
test.afterAll(stop);

test('K1: connect, test, verify the signed callback, then activate', async ({ page }) => {
  await signIn(page);
  await page.goto(`${api}/admin/settings/mail`);
  await page.getByLabel('E-mail de l’expéditeur').or(page.locator('#cfg-core_mail-sender_email')).first()
    .fill('boutique@exemple.test');
  await page.getByRole('button', { name: /Enregistrer/ }).click();
  await expect(page.getByText(/Réglages enregistrés/)).toBeVisible();

  const section = page.getByRole('region', { name: 'Connexion KulaMail' });
  await expect(section.getByText('Aucune connexion')).toBeVisible();
  await section.getByRole('button', { name: 'Ajouter une connexion' }).click();
  await section.getByLabel('Clé d’envoi').fill('ml_live_mock_full');
  await section.getByRole('button', { name: 'Vérifier et enregistrer' }).click();
  await expect(section.getByRole('alert')).toContainText('clé limitée à l’envoi');
  await audit(page, 'KulaMail key refused');
  await section.getByLabel('Clé d’envoi').fill('ml_live_mock_send');
  await section.getByRole('button', { name: 'Vérifier et enregistrer' }).click();
  await expect(section.getByRole('heading', { name: 'Espace local (production)' })).toBeVisible();
  await expect(section.getByRole('button', { name: 'Activer la connexion' })).toBeDisabled();

  await secret(page, 'Ajouter une clé à droits étendus', 'ml_live_mock_full');
  await section.getByRole('button', { name: 'Consulter l’état du domaine' }).click();
  await expect(section.getByText('Vérification en attente')).toBeVisible();
  await section.getByRole('button', { name: 'Relancer la vérification DNS' }).click();
  await expect(section.getByText('Vérifié', { exact: true })).toBeVisible();
  await section.getByLabel('Adresse publique de la boutique (API)').fill('https://boutique.exemple.org');
  await section.getByRole('button', { name: 'Créer le webhook dans KulaMail' }).click();
  await expect(section.getByRole('button', { name: 'Réparer le webhook' })).toBeVisible();

  await section.getByLabel('Votre boîte de contrôle').fill('controle@example.test');
  await section.getByRole('button', { name: 'Envoyer un test' }).click();
  await expect(section.getByTestId('kulamail-last-test')).toContainText('Envoi accepté par KulaMail');
  await expect(async () => {
    await page.reload();
    await baseExpect(section.getByTestId('kulamail-last-callback')).toContainText('Reçu pour le dernier test.');
  }).toPass();
  await audit(page, 'KulaMail connection tested');
  expect((await state()).messages.map((message) => message.tracked)).toEqual([{ opens: false, clicks: false }]);

  await section.getByRole('button', { name: 'Activer la connexion' }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Activer' }).click();
  await expect(section.getByText('Active', { exact: true })).toBeVisible();
  await page.locator('#cfg-core_mail-transport').selectOption('kulamail');
  await page.getByRole('button', { name: /Enregistrer les/ }).or(page.getByRole('button', { name: 'Enregistrer', exact: true })).first().click();
  await expect(page.getByText(/Réglages enregistrés/)).toBeVisible();
  expect(await page.content()).not.toMatch(/ml_live_mock|whsec_/);

  // A new sender is proved first, then saved without leaving KulaMail.
  const sender = page.locator('#cfg-core_mail-sender_email');
  await sender.fill('nouvelle@exemple.test');
  await page.getByRole('button', { name: /Enregistrer/ }).first().click();
  await expect(page.getByRole('alert').filter({ hasText: 'testez cet expéditeur' }).first()).toBeVisible();
  await section.getByLabel('Nouvel expéditeur à tester').fill('nouvelle@exemple.test');
  await section.getByLabel('Votre boîte de contrôle').fill('controle@example.test');
  await section.getByRole('button', { name: 'Envoyer un test' }).click();
  await expect(section.getByTestId('kulamail-last-test')).toContainText('nouvelle@exemple.test');
  await audit(page, 'KulaMail new sender tested');
  await page.reload();
  await sender.fill('nouvelle@exemple.test');
  await page.getByRole('button', { name: /Enregistrer/ }).first().click();
  await expect(page.getByText(/Réglages enregistrés/)).toBeVisible();
});

test('K2 and K3: follow each outcome, decide, and keep the original proof', async ({ page }) => {
  // The guest function opens at startup, once a tested transport is active.
  await stop();
  await start(false);
  const store = await request.newContext({ baseURL: api });
  const cases: Record<string, string> = {};
  for (const outcome of ['delivered', 'bounced', 'suppressed', 'lost', 'unheard']) {
    const filed = await store.post('/api/store/v1/withdrawals', {
      headers: { 'Idempotency-Key': crypto.randomUUID() },
      data: {
        given_name: 'Léa',
        family_name: 'Martin',
        submitted_order_reference: `CONTRAT-${outcome}`,
        receipt_email: `${outcome}@example.test`,
      },
    });
    expect(filed.status()).toBe(201);
    cases[outcome] = ((await filed.json()) as { case_reference: string }).case_reference;
  }
  await store.dispose();

  await signIn(page);
  await page.goto(`${api}/admin/mail`);
  const row = (outcome: string) => page.getByRole('row').filter({ hasText: `${outcome}@example.test` });
  const refreshed = async (outcome: string, label: string) =>
    expect(async () => {
      await page.reload();
      await baseExpect(row(outcome)).toContainText(label);
    }).toPass({ timeout: 90_000 });
  await refreshed('delivered', 'Accepté par la messagerie destinataire');
  await refreshed('bounced', 'Rejeté par la messagerie');
  await refreshed('suppressed', 'Envoi bloqué');
  // The answer never arrived, but the signed callback did: nothing is sent again.
  await refreshed('unheard', 'Accepté par la messagerie destinataire');
  const requests = async (outcome: string) =>
    (await state()).messages.filter((message) => message.to === `${outcome}@example.test`).map((message) => message.posts);
  expect((await requests('unheard')).map((posts) => posts.length)).toEqual([1]);
  // Neither arrived: the very same request is repeated, and the provider holds one message.
  await refreshed('lost', 'Accepté par la messagerie destinataire');
  const [posts, ...others] = await requests('lost');
  expect(others).toEqual([]);
  expect(posts).toEqual([posts[0], posts[0]]);

  await page.getByLabel('À traiter').check();
  await expect(page).toHaveURL(/attention=1/);
  await expect(row('delivered')).toHaveCount(0);
  await expect(row('bounced')).toBeVisible();
  await row('suppressed').getByRole('button', { name: 'Décider' }).click();
  const detail = page.getByTestId('mail-detail');
  await expect(detail.getByTestId('mail-timeline')).toContainText('Envoi bloqué par KulaMail');
  await audit(page, 'mail queue with a pending decision');
  await expect(detail).toContainText('ce blocage ne peut pas être levé');
  await expect(detail.getByRole('button', { name: 'Relancer…' })).toHaveCount(0);
  await row('bounced').getByRole('button', { name: 'Décider' }).click();
  await expect(detail).toContainText('Refus définitif');
  await expect(detail.getByRole('button', { name: 'Relancer…' })).toHaveCount(0);

  // The receipt reached the customer by post: its filing time and original text stay unchanged.
  await page.goto(`${api}/admin/withdrawals/${cases['bounced']}`);
  await expect(page.getByText('L’accusé demande une intervention')).toBeVisible();
  await page.getByText('Texte de l’accusé d’origine').click();
  await expect(page.getByTestId('receipt-text')).toContainText(cases['bounced']);
  await page.getByRole('button', { name: 'Consigner une remise par un autre moyen' }).click();
  const now = await page.evaluate(() => {
    const date = new Date();
    return new Date(date.getTime() - date.getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
  });
  await page.getByLabel('Date et heure réelles de la remise').fill(now);
  await page.getByLabel('Preuve conservée').fill('Recommandé 1A 000 000');
  await audit(page, 'receipt handoff form');
  await page.getByRole('button', { name: 'Consigner la remise' }).click();
  await expect(page.getByTestId('mail-timeline')).toContainText('Remis au client par un autre moyen');
  await expect(page.getByText('L’accusé demande une intervention')).toHaveCount(0);
  await audit(page, 'withdrawal receipt followed');
});

test('operators see neither the connection nor the messages', async ({ page }) => {
  await signIn(page, 'ops@gelyan.local', 'OperatorPassword!2026');
  const asked: string[] = [];
  page.on('request', (sent) => asked.push(sent.url()));
  await page.goto(`${api}/admin/settings/mail`);
  await expect(page.getByTestId('settings-read-only')).toBeVisible();
  await expect(page.getByRole('region', { name: 'Connexion KulaMail' })).toHaveCount(0);
  expect(asked.filter((url) => url.includes('/mail/kulamail'))).toEqual([]);
  expect((await page.request.get(`${api}/api/admin/v1/mail/kulamail`)).status()).toBe(403);
  // A case opened by its address is refused as a whole: no receipt, no reserved form.
  const list = await page.request.get(`${api}/api/admin/v1/withdrawals?receipt_failed=true`);
  const [file] = (await list.json()) as { id: string }[];
  await page.goto(`${api}/admin/withdrawals/${file.id}`);
  await expect(page.getByRole('alert')).toContainText('réservée aux gestionnaires de dossiers');
  await expect(page.getByRole('button', { name: /Consigner une remise/ })).toHaveCount(0);
  expect(asked.filter((url) => url.includes('/mail/outbox'))).toEqual([]);
});

test('the local double keeps the first request and separates the spaces', async () => {
  const call = (path: string, key: string, init: RequestInit = {}) =>
    fetch(`${mock}${path}`, { ...init, headers: { authorization: `Bearer ml_${key}`, 'idempotency-key': 'double-1' } });
  const send = async (to: string) =>
    (await (await call('/v1/emails', 'live_mock_send', { method: 'POST', body: JSON.stringify({ to }) })).json()) as {
      id: string;
      to: string;
    };
  const first = await send('silent+1@example.test');
  expect(await send('silent+2@example.test')).toMatchObject({ id: first.id, to: 'silent+1@example.test' });

  const hooks = async () => (await (await call('/v1/webhooks', 'live_mock_full')).json()) as { id: string }[];
  const [hook] = await hooks();
  expect((await call(`/v1/webhooks/${hook.id}`, 'test_mock_full', { method: 'DELETE' })).status).toBe(404);
  expect(await hooks()).toContainEqual(hook);
  expect((await call(`/v1/webhooks/${hook.id}`, 'live_mock_full', { method: 'DELETE' })).status).toBe(204);
  expect(await hooks()).not.toContainEqual(hook);
});

test('demo mode keeps KulaMail closed', async ({ page }) => {
  await page.goto(`${E2E.apiUrl}/admin/login`);
  await page.locator('#admin-email').fill(E2E.owner.email);
  await page.locator('#admin-password').fill(E2E.owner.password);
  await page.getByRole('button', { name: 'Se connecter' }).click();
  await expect(page).toHaveURL(/\/admin\/dashboard$/);
  await page.goto(`${E2E.apiUrl}/admin/settings/mail`);
  await expect(page.getByTestId('kulamail-demo')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Ajouter une connexion' })).toHaveCount(0);
  await audit(page, 'KulaMail in demo mode');
});

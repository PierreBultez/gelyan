import { spawnSync } from 'node:child_process';
import { type BrowserContext, expect as baseExpect, type Page } from '@playwright/test';

import { PLAID } from '../support/catalog';
import {
  E2E,
  VIEWPORTS,
  addToCart,
  adminApi,
  choose,
  dismissCookieNotice,
  expectNoAxeViolations,
  fillCheckoutForm,
  adminTest as test,
} from '../support/env';

/**
 * Sprint P1.3a (review of PR #52) — the transactional e-mail queue on the real demo stack: a bank
 * transfer order queues its confirmation, the demo capture transport delivers it as « simulation »,
 * a delivery forced into « échec » on the disposable database is retried once from the Admin and
 * delivered again with the same Message-ID. The search term never reaches the URL, operators cannot
 * see the queue, and the queue + mail settings pass axe WCAG 2.1 AA and reflow at 375 and 1280 px.
 */
test.describe.configure({ mode: 'serial', timeout: 180_000 });
const expect = baseExpect.configure({ timeout: 65_000 });

const CUSTOMER_EMAIL = 'courriel-p13a@example.test';
const PRODUCT_PATH = PLAID.slug;
const admin = (path: string) => `${E2E.apiUrl}/admin${path}`;

let orderNumber = '';
let emailId = '';
let messageId = '';
let storageState: Awaited<ReturnType<BrowserContext['storageState']>>;

/** Owner-side fixture on the DISPOSABLE e2e database only (never `gelyan` / `gelyan_dev`). */
function ownerSql(sql: string): string {
  const password = process.env['GELYAN_DEV_MIGRATOR_PASSWORD'] ?? 'gelyan_migrator_dev';
  const host = process.env['GELYAN_DEV_PG'] ?? '127.0.0.1:5432';
  const url = `postgres://gelyan_migrator:${encodeURIComponent(password)}@${host}/${E2E.db}`;
  const run = spawnSync('psql', [url, '-v', 'ON_ERROR_STOP=1', '-qAtc', sql], { encoding: 'utf8' });
  if (run.status !== 0) throw new Error(`psql failed: ${run.stderr}`);
  return run.stdout.trim();
}

async function searchOutbox(q: string): Promise<{ items: Record<string, unknown>[]; total: number }> {
  const api = await adminApi();
  try {
    const res = await api.post('/api/admin/v1/mail/outbox/search', { data: { q, limit: 10 } });
    expect(res.status()).toBe(200);
    return await res.json();
  } finally {
    await api.dispose();
  }
}

async function until(predicate: () => Promise<boolean>, label: string): Promise<void> {
  await expect(async () => {
    expect(await predicate(), label).toBe(true);
  }).toPass({ timeout: 30_000, intervals: [500, 1000, 2000] });
}

async function audit(page: Page, width: number, label: string): Promise<void> {
  await expectNoAxeViolations(page, `${label} at ${width}px`);
  const scrollWidth = await page.evaluate(() => document.documentElement.scrollWidth);
  expect(scrollWidth, `horizontal overflow on ${label} at ${width}px`).toBeLessThanOrEqual(width);
}

test('Storefront: a bank transfer order queues its confirmation e-mail', async ({ page }) => {
  await dismissCookieNotice(page);
  await addToCart(page, PRODUCT_PATH);
  await page.goto('/checkout');
  await fillCheckoutForm(page, CUSTOMER_EMAIL);
  await choose(page, 'radio', /Colis suivi France/);
  await choose(page, 'radio', /Virement bancaire/);
  await choose(page, 'checkbox', /conditions générales de vente/);
  await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();
  await expect(page).toHaveURL(/\/order-confirmation\?order=ORD-\d{4}-\d{6}$/);
  orderNumber = (await page.getByTestId('order-number').textContent())!.trim();

  // Demo mode: the capture transport « delivers » it, labelled simulated.
  await until(async () => {
    const list = await searchOutbox(orderNumber);
    const item = list.items.find((i) => i['template_id'] === 'order_confirmation');
    if (!item) return false;
    emailId = String(item['id']);
    messageId = String(item['message_id']);
    return item['status'] === 'sent' && item['transport_code'] === 'capture';
  }, 'order confirmation captured');
});

test('Admin: the queue searches privately, shows French labels and no retry on a sent row', async ({ page }) => {
  await page.goto(admin('/login'));
  await page.locator('#admin-email').fill(E2E.owner.email);
  await page.locator('#admin-password').fill(E2E.owner.password);
  await page.getByRole('button', { name: 'Se connecter' }).click();
  await expect(page).toHaveURL(/\/admin\/dashboard$/);
  storageState = await page.context().storageState();

  const searchRequests: string[] = [];
  page.on('request', (request) => {
    if (request.url().includes('/api/admin/v1/mail/outbox')) {
      searchRequests.push(`${request.method()} ${request.url()} ${request.postData() ?? ''}`);
    }
  });
  await page.getByRole('link', { name: 'E-mails' }).first().click();
  await expect(page.getByRole('heading', { level: 1, name: 'File d’envoi des e-mails' })).toBeVisible();

  const searched = page.waitForResponse(
    (response) =>
      response.url().endsWith('/api/admin/v1/mail/outbox/search') &&
      (response.request().postData() ?? '').includes(CUSTOMER_EMAIL),
  );
  await page.getByTestId('mail-queue-search').fill(CUSTOMER_EMAIL);
  expect((await searched).status()).toBe(200);
  const row = page.getByRole('row').filter({ hasText: 'Confirmation de commande' });
  await expect(row).toHaveCount(1);
  await expect(row).toContainText(`Commande ${orderNumber}`);
  await expect(row).toContainText('Simulation (capture, aucun envoi externe)');
  await expect(row).toContainText('Contact de la commande');
  await expect(row.getByRole('button', { name: 'Relancer' })).toHaveCount(0);
  // The address never reaches the Admin URL nor any API URL: only the POST body carries it.
  expect(page.url()).not.toContain('courriel');
  const withTerm = searchRequests.filter((line) => line.includes('courriel'));
  expect(withTerm.length).toBeGreaterThan(0);
  for (const line of withTerm) {
    expect(line.startsWith('POST ')).toBe(true);
    expect(line.split(' ')[1]).not.toContain('courriel');
  }

  await row.getByRole('button', { name: 'Confirmation de commande' }).click();
  const detail = page.locator(`#mail-detail-${emailId}`);
  await detail.getByText('Informations techniques').click();
  await expect(detail).toContainText(messageId);
  await expect(detail).toContainText('Simulation (capture locale)');
  await expect(detail).toContainText('Simulation locale, aucun envoi externe');
  await expect(detail).not.toContainText('Prochaine tentative');
  await expect(detail).not.toContainText('order_confirmation');
});

test('Admin: a failed delivery is retried once with the same Message-ID', async ({ browser }) => {
  // Disposable-database fixture: the relay refused the message permanently.
  ownerSql(`BEGIN;
    ALTER TABLE email_outbox DISABLE TRIGGER trg_email_outbox_intent_guard;
    UPDATE email_outbox SET status = 'failed', accepted_at = NULL, failure_category = 'permanent',
      failure_code = 'smtp_rejected', smtp_reply_code = 550, active_job_id = NULL
      WHERE id = '${emailId}';
    ALTER TABLE email_outbox ENABLE TRIGGER trg_email_outbox_intent_guard;
    COMMIT;`);
  const context = await browser.newContext({ storageState, locale: 'fr-FR', timezoneId: 'Europe/Paris' });
  const page = await context.newPage();
  await page.goto(admin('/mail?state=failed'));
  await page.getByTestId('mail-queue-search').fill(orderNumber);
  const row = page.getByRole('row').filter({ hasText: `Commande ${orderNumber}` });
  await expect(row).toContainText('Échec d’envoi');
  await expect(row).toContainText('Message refusé par le serveur SMTP');
  await row.getByRole('button', { name: 'Relancer' }).click();
  await expect(page.getByText('Relance programmée (même identifiant de message).')).toBeVisible();

  await until(async () => {
    const list = await searchOutbox(orderNumber);
    const item = list.items.find((i) => i['id'] === emailId);
    return item?.['status'] === 'sent' && item['message_id'] === messageId;
  }, 'retried delivery captured with the same Message-ID');
  // Still exactly one logical message for this order confirmation.
  const list = await searchOutbox(orderNumber);
  expect(list.items.filter((i) => i['template_id'] === 'order_confirmation')).toHaveLength(1);
  await context.close();
});

test('Admin: operators neither see nor reach the e-mail queue', async ({ page }) => {
  await page.goto(admin('/login'));
  await page.locator('#admin-email').fill('ops@gelyan.local');
  await page.locator('#admin-password').fill('OperatorPassword!2026');
  await page.getByRole('button', { name: 'Se connecter' }).click();
  await expect(page).toHaveURL(/\/admin\/dashboard$/);
  // « Configuration › E-mails » (settings) stays; « Ventes › E-mails » (the queue) is hidden.
  await expect(page.locator('a[href$="/admin/mail"]')).toHaveCount(0);
  await expect(page.locator('a[href$="/admin/settings/mail"]').first()).toBeVisible();
  await page.goto(admin('/mail'));
  await expect(page.getByText('La file d’envoi est réservée aux administrateurs.')).toBeVisible();
  await expect(page.getByText(CUSTOMER_EMAIL)).toHaveCount(0);
});

for (const viewport of VIEWPORTS) {
  test(`Admin: the e-mail queue and mail settings pass axe and reflow · ${viewport.name}`, async ({ browser }) => {
    const context = await browser.newContext({ storageState, locale: 'fr-FR', timezoneId: 'Europe/Paris' });
    const page = await context.newPage();
    await page.setViewportSize({ width: viewport.width, height: viewport.height });

    await page.goto(admin('/mail'));
    await expect(page.getByRole('heading', { level: 1, name: 'File d’envoi des e-mails' })).toBeVisible();
    await expect(page.getByRole('row').filter({ hasText: 'Confirmation de commande' }).first()).toBeVisible();
    await audit(page, viewport.width, 'mail queue');
    await page.getByRole('row').filter({ hasText: 'Confirmation de commande' }).first()
      .getByRole('button', { name: 'Confirmation de commande' }).click();
    await audit(page, viewport.width, 'mail queue detail');

    await page.goto(admin('/settings/mail'));
    await expect(page.getByRole('heading', { level: 1, name: 'E-mails' })).toBeVisible();
    await audit(page, viewport.width, 'mail settings');
    await context.close();
  });
}

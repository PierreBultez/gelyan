import { execFileSync } from 'node:child_process';
import { createHmac } from 'node:crypto';
import { type Page, expect as baseExpect, test } from '@playwright/test';

import {
  E2E,
  VIEWPORTS,
  addToCart,
  adminTest,
  choose,
  dismissCookieNotice,
  expectNoAxeViolations,
  fillCheckoutForm,
} from '../support/env';

/**
 * Sprint P1.4a — customer accounts and guest order tracking on the disposable demo stack:
 * registration answers generically, the verification link consumes nothing until the button and
 * leaves the address bar, the `__Host-` session cookie is HttpOnly + Secure + SameSite=Lax with no
 * Max-Age and works on loopback HTTP, the guest cart is merged, the address book feeds the
 * checkout, logout leaves the cart with the account, a guest follows an order by fragment link,
 * and the Admin « Clients » screen confirms every account action. axe WCAG 2.1 AA at 375 and
 * 1280 px. Links are rebuilt from the token row id with the disposable stack's fixed demo key
 * (the Rust suite tests the links the mail renderer produces).
 */
test.describe.configure({ timeout: 180_000 });
test.use({ actionTimeout: 20_000 });
const expect = baseExpect.configure({ timeout: 30_000 });
const PASSWORD = 'Kopang12';

function sql(query: string): string {
  const password = process.env['GELYAN_DEV_MIGRATOR_PASSWORD'] ?? 'gelyan_migrator_dev';
  const host = process.env['GELYAN_DEV_PG'] ?? '127.0.0.1:5432';
  const db = `postgres://gelyan_migrator:${encodeURIComponent(password)}@${host}/${E2E.db}`;
  return execFileSync('psql', [db, '-v', 'ON_ERROR_STOP=1', '-qAtc', query], { encoding: 'utf8' }).trim();
}

const TAGS = { email_verification: 0x41, password_reset: 0x42, email_change: 0x43, order_tracking: 0x44 } as const;

/** `base64url(tag || uuid || HMAC(key, tag || uuid))`, key derived from the demo master key. */
function link(purpose: keyof typeof TAGS, id: string): string {
  expect(id).toMatch(/^[\da-f-]{36}$/);
  const demoKey = Buffer.from('00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff', 'hex');
  const key = createHmac('sha256', demoKey).update('gelyan/account-token/v1').digest();
  const data = Buffer.concat([Buffer.from([TAGS[purpose]]), Buffer.from(id.replaceAll('-', ''), 'hex')]);
  return Buffer.concat([data, createHmac('sha256', key).update(data).digest()]).toString('base64url');
}

function openToken(email: string, purpose: 'email_verification' | 'password_reset'): string {
  const literal = email.replaceAll("'", "''");
  return sql(`SELECT t.id FROM customer_tokens t JOIN customers c ON c.id = t.customer_id
              WHERE lower(c.email) = lower('${literal}') AND t.purpose = '${purpose}' AND t.consumed_at IS NULL`);
}

async function register(page: Page, email: string): Promise<void> {
  await page.goto('/compte/inscription');
  await expect(page.getByRole('heading', { level: 1, name: 'Créer un compte' })).toBeVisible();
  await page.locator('#reg-first').fill('Inès');
  await page.locator('#reg-last').fill('Moreau');
  await page.locator('#reg-email').fill(email);
  await page.locator('#reg-password').fill('Azerty123');
  await page.getByRole('button', { name: 'Créer mon compte' }).click();
  await expect(page.locator('#reg-password-error')).toContainText('trop courant');
  await page.locator('#reg-password').fill(PASSWORD);
  const answer = page.waitForResponse((r) => r.url().endsWith('/api/store/v1/customer/registrations'));
  await page.getByRole('button', { name: 'Créer mon compte' }).click();
  const response = await answer;
  expect(response.status()).toBe(202);
  expect(response.headers()['cache-control']).toBe('no-store, private');
  await expect(page.getByTestId('register-done')).toContainText('Si cette adresse n’a pas encore de compte');
}

for (const viewport of VIEWPORTS) {
  test(`Customer account journey at ${viewport.width}px`, async ({ page, context }) => {
    await page.setViewportSize(viewport);
    await dismissCookieNotice(page);
    const email = `compte-${viewport.width}-${Date.now()}@example.test`;

    // A guest cart that the sign-in will carry into the account.
    await addToCart(page, 'hoodie-essentiel-kopang-noir');

    await register(page, email);
    await expectNoAxeViolations(page, `inscription ${viewport.width}`);

    // Signing in before confirming says so only with the right password.
    await page.goto('/compte/connexion');
    await page.locator('#signin-email').fill(email);
    await page.locator('#signin-password').fill(PASSWORD);
    await page.getByRole('button', { name: 'Se connecter' }).click();
    await expect(page.getByTestId('signin-unverified')).toBeVisible();
    await expectNoAxeViolations(page, `connexion ${viewport.width}`);

    // The verification link: nothing is consumed on opening, the fragment leaves the address bar.
    let posts = 0;
    page.on('request', (r) => {
      if (r.method() === 'POST' && r.url().endsWith('/customer/email-verifications')) posts++;
    });
    await page.goto(`/compte/verification#t=${link('email_verification', openToken(email, 'email_verification'))}`);
    await expect(page.getByRole('heading', { level: 1, name: 'Confirmer mon adresse e-mail' })).toBeVisible();
    await expect.poll(() => new URL(page.url()).hash).toBe('');
    expect(posts).toBe(0);
    await expectNoAxeViolations(page, `vérification ${viewport.width}`);
    const verified = page.waitForResponse((r) => r.url().endsWith('/customer/email-verifications'));
    await page.locator('#verify-password').fill(PASSWORD);
    await page.getByRole('button', { name: 'Confirmer mon adresse' }).click();
    const verifiedResponse = await verified;
    expect(verifiedResponse.status()).toBe(200);
    const setCookie = (await verifiedResponse.headerValue('set-cookie')) ?? '';
    expect(setCookie).toMatch(/^__Host-gelyan_customer=/);
    expect(setCookie).toMatch(/HttpOnly/i);
    expect(setCookie).toMatch(/Secure/i);
    expect(setCookie).toMatch(/SameSite=Lax/i);
    expect(setCookie).toMatch(/Path=\//);
    expect(setCookie).not.toMatch(/Max-Age|Expires/i);
    await expect(page).toHaveURL(/\/compte$/);
    await expect(page.getByRole('heading', { level: 1, name: 'Mon compte' })).toBeVisible();

    // Secure + `__Host-` is accepted on loopback HTTP: the browser kept the session cookie.
    const cookie = (await context.cookies()).find((c) => c.name === '__Host-gelyan_customer');
    expect(cookie).toBeDefined();
    expect(cookie!.httpOnly && cookie!.secure && cookie!.sameSite === 'Lax').toBe(true);
    expect(cookie!.expires).toBe(-1);
    await expectNoAxeViolations(page, `tableau de bord ${viewport.width}`);

    // The account's cart is the merged guest cart.
    await page.goto('/cart');
    await expect(page.getByTestId('cart-line').first()).toContainText('Hoodie');

    // Address book.
    await page.goto('/compte/adresses');
    await page.getByRole('button', { name: 'Ajouter une adresse' }).click();
    await page.getByRole('button', { name: 'Enregistrer l’adresse' }).click();
    await expect(page.locator('#account-error')).toContainText('Vérifiez les champs');
    await page.locator('#addr-first').fill('Inès');
    await page.locator('#addr-last').fill('Moreau');
    await page.locator('#addr-street').fill('8 quai des Chartrons');
    await page.locator('#addr-postcode').fill('33000');
    await page.locator('#addr-city').fill('Bordeaux');
    await page.getByLabel('Adresse de livraison par défaut').check();
    await page.getByRole('button', { name: 'Enregistrer l’adresse' }).click();
    await expect(page.getByTestId('saved-address')).toHaveCount(1);
    await expect(page.getByTestId('saved-address')).toContainText('Adresse de livraison par défaut');
    await expectNoAxeViolations(page, `adresses ${viewport.width}`);

    // Signed-in checkout: the account email, the saved address preselected.
    await page.goto('/checkout');
    await expect(page.getByTestId('checkout-signed-in')).toContainText(email);
    await expect(page.locator('#street1')).toHaveValue('8 quai des Chartrons');
    await choose(page, 'radio', /Colis suivi France/);
    await choose(page, 'radio', /Virement bancaire/);
    await choose(page, 'checkbox', /conditions générales de vente/);
    await expectNoAxeViolations(page, `checkout connecté ${viewport.width}`);
    await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();
    await expect(page).toHaveURL(/\/order-confirmation\?order=ORD-\d{4}-\d{6}$/);
    const orderNumber = (await page.getByTestId('order-number').textContent())!.trim();
    await expect(page.getByTestId('account-offer')).toHaveCount(0);

    // The order is in the customer area.
    await page.goto('/compte/commandes');
    await page.getByRole('link', { name: orderNumber }).click();
    await expect(page.getByTestId('order-number')).toHaveText(orderNumber);
    await expect(page.getByTestId('order-status')).toHaveText('En attente de paiement');
    await expectNoAxeViolations(page, `détail commande ${viewport.width}`);

    // Profile page.
    await page.goto('/compte/informations');
    await expect(page.getByRole('heading', { level: 1, name: 'Mes informations' })).toBeVisible();
    await expectNoAxeViolations(page, `informations ${viewport.width}`);

    // E-mail change: the link alone changes nothing, the account password is required.
    const newEmail = `nouvelle-${email}`;
    await page.locator('#em-new').fill(newEmail);
    await page.locator('#em-password').fill(PASSWORD);
    await page.getByRole('button', { name: 'Changer mon adresse e-mail' }).click();
    await expect(page.getByText('Un changement d’adresse attend votre confirmation')).toBeVisible();
    const changeId = sql(`SELECT t.id FROM customer_tokens t JOIN customers c ON c.id = t.customer_id
                          WHERE lower(c.email) = lower('${email}') AND t.purpose = 'email_change' AND t.consumed_at IS NULL`);
    await page.goto(`/compte/confirmer-email#t=${link('email_change', changeId)}`);
    await expect(page.getByRole('heading', { level: 1, name: 'Confirmer ma nouvelle adresse' })).toBeVisible();
    await expectNoAxeViolations(page, `confirmer e-mail ${viewport.width}`);
    await page.locator('#email-change-password').fill('pas-le-bon-1');
    await page.getByRole('button', { name: 'Confirmer ma nouvelle adresse' }).click();
    await expect(page.locator('#account-error')).toContainText('Mot de passe incorrect');
    await page.locator('#email-change-password').fill(PASSWORD);
    await page.getByRole('button', { name: 'Confirmer ma nouvelle adresse' }).click();
    await expect(page).toHaveURL(/\/compte\/informations$/);
    await expect(page.getByText(newEmail, { exact: true })).toBeVisible();

    // A cart started after the signed-in checkout (a plain browser cart) is kept at logout.
    await addToCart(page, 'hoodie-essentiel-kopang-noir');

    // Logout: the cart stays with the account, this browser starts empty.
    await page.goto('/compte');
    await page.getByTestId('logout').click();
    await expect(page).toHaveURL(/\/$/);
    expect((await context.cookies()).some((c) => c.name === '__Host-gelyan_customer')).toBe(false);
    await page.goto('/cart');
    await expect(page.getByTestId('cart-line')).toHaveCount(0);
    await page.goto('/compte/commandes');
    await expect(page).toHaveURL(/\/compte\/connexion\?retour=/);

    // Signing in again (with the new address) brings that cart back.
    await page.locator('#signin-email').fill(newEmail);
    await page.locator('#signin-password').fill(PASSWORD);
    await page.getByRole('button', { name: 'Se connecter' }).click();
    await expect(page).toHaveURL(/\/compte\/commandes$/);
    await page.goto('/cart');
    await expect(page.getByTestId('cart-line').first()).toContainText('Hoodie');
  });

  test(`Guest order tracking at ${viewport.width}px`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await dismissCookieNotice(page);
    const email = `suivi-${viewport.width}-${Date.now()}@example.test`;
    await addToCart(page, 'hoodie-essentiel-kopang-noir');
    await page.getByRole('link', { name: /Passer la commande/ }).click();
    await fillCheckoutForm(page, email);
    await choose(page, 'radio', /Colis suivi France/);
    await choose(page, 'radio', /Virement bancaire/);
    await choose(page, 'checkbox', /conditions générales de vente/);
    await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();
    await expect(page).toHaveURL(/\/order-confirmation\?order=/);
    const orderNumber = (await page.getByTestId('order-number').textContent())!.trim();
    await expect(page.getByTestId('account-offer')).toBeVisible();
    await expectNoAxeViolations(page, `offre de compte ${viewport.width}`);

    const tokenId = sql(`SELECT t.id FROM order_tracking_tokens t JOIN orders o ON o.id = t.order_id
                         WHERE o.order_number = '${orderNumber}' AND t.revoked_at IS NULL`);
    let lookups = 0;
    page.on('request', (r) => {
      if (r.url().includes('/order-tracking/lookup')) {
        lookups++;
        expect(r.method()).toBe('POST');
        expect(r.url()).not.toContain('#');
      }
    });
    await page.goto(`/suivi-commande#t=${link('order_tracking', tokenId)}`);
    await expect(page.getByTestId('order-number')).toHaveText(orderNumber);
    await expect.poll(() => new URL(page.url()).hash).toBe('');
    expect(lookups).toBe(1);
    await expectNoAxeViolations(page, `suivi ${viewport.width}`);

    // A wrong link: one message and the new-link form, which never says whether the order exists.
    await page.goto('/suivi-commande#t=lien-invalide');
    await expect(page.getByTestId('tracking-invalid')).toBeVisible();
    await page.locator('#track-number').fill(orderNumber);
    await page.locator('#track-email').fill('quelqu-un@example.test');
    await page.getByRole('button', { name: 'Recevoir un lien de suivi' }).click();
    await expect(page.getByTestId('tracking-sent')).toContainText('Si ces informations correspondent');
    await expectNoAxeViolations(page, `nouveau lien ${viewport.width}`);
  });
}

adminTest('Admin « Clients »: masked list for operators, confirmed actions for the owner', async ({ page }) => {
  const email = `admin-clients-${Date.now()}@example.test`;
  await dismissCookieNotice(page);
  await register(page, email);
  const customerId = sql(`SELECT id FROM customers WHERE lower(email) = lower('${email}')`);

  for (const viewport of VIEWPORTS) {
    await page.setViewportSize(viewport);
    await page.goto(`${E2E.apiUrl}/admin/`);
    if (await page.locator('#admin-email').isVisible().catch(() => false)) {
      await page.locator('#admin-email').fill(E2E.owner.email);
      await page.locator('#admin-password').fill(E2E.owner.password);
      await page.getByRole('button', { name: 'Se connecter' }).click();
      await expect(page).not.toHaveURL(/login/);
    }
    await page.goto(`${E2E.apiUrl}/admin/customers`);
    await page.getByLabel('Nom ou adresse e-mail').fill(email);
    await page.getByRole('button', { name: 'Rechercher', exact: true }).click();
    const row = page.getByTestId('customer-row').filter({ hasText: email });
    await expect(row).toBeVisible();
    await expect(row).toContainText('Adresse non confirmée');
    await expectNoAxeViolations(page, `Admin Clients ${viewport.width}`);
  }

  await page.goto(`${E2E.apiUrl}/admin/customers/${customerId}`);
  await expect(page.getByRole('heading', { level: 1, name: 'Inès Moreau' })).toBeVisible();
  await expectNoAxeViolations(page, 'Admin fiche client');
  await page.getByRole('button', { name: 'Désactiver le compte' }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByRole('heading', { name: 'Désactiver ce compte ?' })).toBeVisible();
  await expectNoAxeViolations(page, 'Admin confirmation');
  await dialog.getByRole('button', { name: 'Désactiver' }).click();
  await expect(page.getByText('Compte désactivé.')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Réactiver le compte' })).toBeVisible();
  expect(sql(`SELECT is_active FROM customers WHERE id = '${customerId}'`)).toBe('f');

  // An operator sees the address masked and no account action.
  const operator = await page.context().browser()!.newContext({ viewport: { width: 1280, height: 800 } });
  const ops = await operator.newPage();
  await ops.goto(`${E2E.apiUrl}/admin/`);
  await ops.locator('#admin-email').fill('ops@gelyan.local');
  await ops.locator('#admin-password').fill('OperatorPassword!2026');
  await ops.getByRole('button', { name: 'Se connecter' }).click();
  await expect(ops).not.toHaveURL(/login/);
  await ops.goto(`${E2E.apiUrl}/admin/customers/${customerId}`);
  await expect(ops.getByTestId('customer-email')).toHaveText(/^a•••@example\.test$/);
  await expect(ops.getByRole('button', { name: 'Réactiver le compte' })).toHaveCount(0);
  await expect(ops.getByText('pas d’agir sur son compte')).toBeVisible();
  await operator.close();
});

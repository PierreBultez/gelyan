import { type BrowserContext, expect as baseExpect, type Locator, type Page, test } from '@playwright/test';

import {
  E2E,
  addToCart,
  choose,
  dismissCookieNotice,
  fillCheckoutForm,
  respectAdminReadRateLimit,
} from '../support/env';

/**
 * Sprint 5 Lot G — the four Gelyan Admin business journeys, end to end on the real stack
 * (README §6.1, §6.3, §6.5, §6.8): dashboard + search palette, bank transfer confirmation from
 * « À traiter », immutable price change, and an atomic VAT rate schedule.
 *
 * Isolation: the spec places its own bank transfer order (unique e-mail), changes the price of the
 * seeded hoodie only after every storefront spec ran (files run in name order on one worker), and
 * schedules the reduced-rate change on a date computed from today, never earlier than next month.
 */
test.describe.configure({ mode: 'serial', timeout: 120_000 });
const expect = baseExpect.configure({ timeout: 20_000 });

const CUSTOMER_EMAIL = 'parcours-s5g@example.test';
const BANK_REFERENCE = 'VIR-E2E-S5G';
const PRODUCT_SKU = 'KPG-HOODIE-001';

let orderNumber = '';
let orderTotal = '';

/** The admin is signed in once through the real login page, then the session cookie is reused. */
let storageState: Awaited<ReturnType<BrowserContext['storageState']>>;

const admin = (path: string) => `${E2E.apiUrl}/admin${path}`;
const mainNav = (page: Page) => page.getByRole('navigation', { name: 'Navigation principale' });
const sidebarBadge = (page: Page) => mainNav(page).locator('[aria-label$=" à traiter"]');

/** Paris calendar day `YYYY-MM-DD` shifted by `days`. */
function parisDay(days = 0): string {
  const today = new Intl.DateTimeFormat('en-CA', { timeZone: 'Europe/Paris' }).format(new Date());
  const date = new Date(`${today}T12:00:00Z`);
  date.setUTCDate(date.getUTCDate() + days);
  return date.toISOString().slice(0, 10);
}

function frenchLongDate(day: string): string {
  return new Intl.DateTimeFormat('fr-FR', { day: 'numeric', month: 'long', year: 'numeric', timeZone: 'UTC' })
    .format(new Date(`${day}T12:00:00Z`));
}

/**
 * Choose the 1st day of the month `monthsAhead` months after the calendar's initial month (the
 * datepicker opens on « tomorrow », its minimum) with « Mois suivant », then the day button named
 * « 1 <mois> <année> ». Returns that `YYYY-MM-DD`.
 */
async function pickFirstOfMonth(page: Page, field: Locator, monthsAhead: number): Promise<string> {
  const tomorrow = parisDay(1);
  const target = new Date(`${tomorrow.slice(0, 7)}-01T12:00:00Z`);
  target.setUTCMonth(target.getUTCMonth() + monthsAhead);
  const day = target.toISOString().slice(0, 10);

  await field.locator('xpath=ancestor::mat-form-field').locator('mat-datepicker-toggle button').click();
  const calendar = page.getByRole('dialog', { name: 'À partir du' });
  await expect(page.locator('.mat-calendar-body-active')).toBeFocused();
  const next = calendar.getByRole('button', { name: 'Mois suivant' });
  const month = calendar.locator('.mat-calendar-period-button');
  for (let i = 0; i < monthsAhead; i++) {
    const shown = await month.textContent();
    await next.click();
    await expect(month).not.toHaveText(shown ?? '');
  }
  await calendar.getByRole('button', { name: frenchLongDate(day), exact: true }).click();
  await expect(calendar).toHaveCount(0);
  return day;
}

test('Storefront: a shopper places the bank transfer order the journeys work on', async ({ page }) => {
  await dismissCookieNotice(page);
  await addToCart(page, 'chaussure-toile-ete-ecru');
  await page.goto('/checkout');
  await fillCheckoutForm(page, CUSTOMER_EMAIL);
  await choose(page, 'radio', /Colis suivi France/);
  await choose(page, 'radio', /Virement bancaire/);
  await choose(page, 'checkbox', /conditions générales de vente/);
  await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();
  await expect(page).toHaveURL(/\/order-confirmation\?order=ORD-\d{4}-\d{6}$/);
  orderNumber = (await page.getByTestId('order-number').textContent())!.trim();
  expect(orderNumber).toMatch(/^ORD-\d{4}-\d{6}$/);
});

test('Journey 1 — sign in, read the dashboard and jump to the order with the Ctrl K palette', async ({ page }) => {
  expect(orderNumber).not.toBe('');
  await respectAdminReadRateLimit(page);
  await page.goto(admin('/login'));
  await page.locator('#admin-email').fill(E2E.owner.email);
  await page.locator('#admin-password').fill(E2E.owner.password);
  await page.getByRole('button', { name: 'Se connecter' }).click();
  await expect(page).toHaveURL(/\/admin\/dashboard$/);
  storageState = await page.context().storageState();

  const main = page.getByRole('main');
  const demo = main.getByRole('status').filter({ hasText: 'Mode démo actif' });
  await expect(demo).toContainText(
    "Si Stripe est activé, il fonctionne en mode test. L'IBAN affiché aux clients est fictif. Aucune somme réelle n'est encaissée.",
  );
  await expect(main.getByRole('heading', { level: 1 })).toHaveText('Bonjour Admin');
  await expect(main.getByText(/actions? attend/)).toBeVisible();

  const todo = main.getByRole('region', { name: 'À traiter' });
  const row = todo.getByRole('listitem').filter({ hasText: orderNumber });
  await expect(row).toContainText('Confirmer le virement');
  await expect(row.getByRole('link', { name: `Confirmer la réception · ${orderNumber}` })).toBeVisible();
  await expect(todo.getByRole('link', { name: /Toutes les commandes à traiter/ })).toHaveAttribute(
    'href',
    /\/orders\?view=needs_action$/,
  );

  const activity = main.getByRole('region', { name: 'Activité des 7 derniers jours' });
  for (const tile of ["Chiffre d'affaires TTC", 'Panier moyen', 'Paiements en attente']) {
    await expect(activity.getByRole('heading', { level: 3, name: tile })).toBeVisible();
  }
  await expect(activity).toContainText(/\d+(,\d+)? articles? par commande/);

  const side = page.getByRole('complementary', { name: 'Indicateurs boutique' });
  await expect(side.getByRole('heading', { name: `Seuil OSS UE ${new Date().getFullYear()}` })).toBeVisible();
  await expect(side.getByRole('progressbar')).toHaveAttribute('aria-label', /^Seuil OSS atteint à .+ %$/);
  await expect(side.getByRole('heading', { name: 'Catalogue à surveiller' })).toBeVisible();
  await expect(side.getByRole('heading', { name: 'État des services' })).toBeVisible();
  await expect(side).toContainText('Recherche');

  // Ctrl K palette: focus lands in the combobox, ↓ / Enter open the order.
  await page.keyboard.press('Control+k');
  const palette = page.getByRole('dialog', { name: 'Recherche globale' });
  const combobox = palette.getByRole('combobox', { name: 'Rechercher une commande ou un produit' });
  await expect(combobox).toBeFocused();
  await combobox.fill(orderNumber);
  const option = palette.getByRole('option', { name: new RegExp(orderNumber) });
  await expect(option).toBeVisible();
  await expect(palette.getByRole('status')).toHaveText('1 résultat.');
  await expect(combobox).toHaveAttribute('aria-activedescendant', (await option.getAttribute('id'))!);
  await page.keyboard.press('Enter');
  await expect(palette).toHaveCount(0);
  await expect(page).toHaveURL(/\/admin\/orders\/[0-9a-f-]{36}$/);
  await expect(main.getByRole('heading', { level: 1 })).toHaveText(orderNumber);

  // The palette also reaches products, from any page.
  await page.keyboard.press('Control+k');
  await palette.getByRole('combobox').fill(PRODUCT_SKU);
  await expect(palette.getByRole('option', { name: new RegExp(`SKU ${PRODUCT_SKU}`) })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(palette).toHaveCount(0);
});

test('Journey 2 — confirm the bank transfer from « À traiter »', async ({ browser }) => {
  const context = await browser.newContext({ storageState });
  const page = await context.newPage();
  await respectAdminReadRateLimit(page);
  await page.goto(admin('/orders'));
  // Default view is « À traiter » while at least one order needs an action.
  await expect(page).toHaveURL(/\/admin\/orders\?view=needs_action$/);
  const main = page.getByRole('main');
  const tab = main.getByRole('tab', { name: /À traiter/ });
  await expect(tab).toHaveAttribute('aria-selected', 'true');
  const before = Number((await sidebarBadge(page).textContent())!.trim());
  expect(before).toBeGreaterThan(0);
  await expect(tab).toContainText(String(before));
  await expect(sidebarBadge(page)).toHaveAttribute('aria-label', `${before} à traiter`);

  const row = main.getByRole('row', { name: new RegExp(orderNumber) });
  await expect(row).toContainText('Confirmer le virement');
  await row.getByRole('link', { name: orderNumber }).click();
  await expect(main.getByRole('heading', { level: 1 })).toHaveText(orderNumber);

  const nextStep = main.getByRole('status').filter({ hasText: 'Prochaine étape : vérifier votre relevé bancaire' });
  await expect(nextStep).toContainText(`avec la référence ${orderNumber}, confirmez la réception.`);
  orderTotal = /Dès que (.+?) sont reçus/.exec((await nextStep.textContent()) ?? '')![1].trim();
  expect(orderTotal).toMatch(/^\d+,\d{2}\u202F€$/);

  await main.getByRole('button', { name: 'Confirmer la réception du virement' }).click();
  const amount = page.locator('#wireAmount');
  await expect(amount).toBeFocused();
  await expect(page.getByText('Saisissez le montant lu sur votre relevé. Il doit correspondre au centime près.')).toBeVisible();
  await amount.fill(orderTotal.replace(/\u202F€$/, ''));
  await page.locator('#wireRef').fill(BANK_REFERENCE);
  // The sidebar counter is refetched right after the mutation, without any navigation.
  const counts = page.waitForResponse(
    (response) => response.url().includes('/api/admin/v1/orders/view-counts') && response.ok(),
  );
  await main.getByRole('button', { name: 'Confirmer le virement', exact: true }).click();
  const after = ((await (await counts).json()) as { needs_action: number }).needs_action;

  await expect(main.getByRole('status').filter({ hasText: 'Virement bancaire confirmé.' })).toBeVisible();
  const statuses = main.getByRole('list', { name: 'États de la commande' });
  await expect(statuses.getByText('Confirmée', { exact: true })).toBeVisible();
  await expect(statuses.getByText('Payée', { exact: true })).toBeVisible();
  await expect(nextStep).toHaveCount(0);

  const history = main.getByRole('region', { name: 'Historique et notes' });
  const entry = history.getByRole('listitem').filter({ hasText: 'Paiement confirmé par virement' });
  await expect(entry).toContainText('Admin Gelyan');
  await expect(main.getByRole('table', { name: 'Tentatives de paiement' })).toContainText(BANK_REFERENCE);

  const contract = main.getByRole('button', { name: "Voir l'instantané contractuel" });
  await contract.click();
  const dialog = page.getByRole('dialog', { name: 'Instantané contractuel' });
  await expect(dialog.locator('dl')).toContainText('Total TTC');
  await expect(dialog.locator('pre')).toHaveCount(0);
  await expect(dialog).not.toContainText('{');
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(contract).toBeFocused();

  // The badge shows the refreshed server count. A paid, unshipped order moves from « Confirmer le
  // virement » to « Préparer l'envoi », which still needs an action (README §5.2).
  if (after === 0) await expect(sidebarBadge(page)).toHaveCount(0);
  else await expect(sidebarBadge(page)).toHaveAttribute('aria-label', `${after} à traiter`);
  expect(page.url()).toMatch(/\/admin\/orders\/[0-9a-f-]{36}/);

  // The settled order now counts in the dashboard activity, measured at the bank receipt.
  await mainNav(page).getByRole('link', { name: 'Tableau de bord' }).click();
  const todoRow = main.getByRole('region', { name: 'À traiter' }).getByRole('listitem').filter({ hasText: orderNumber });
  await expect(todoRow).toContainText("Préparer l'envoi");
  await expect(todoRow).not.toContainText('Confirmer le virement');
  // Amounts are server `*_display` strings: fr-FR comma and a narrow no-break space before « € ».
  await expect(main.getByRole('region', { name: 'Activité des 7 derniers jours' })).toContainText(/\d,\d{2}\u202F€/);
  await context.close();
});

test('Journey 3 — change a price through the immutable « Modifier le prix… » dialog', async ({ browser }) => {
  const context = await browser.newContext({ storageState });
  const page = await context.newPage();
  await respectAdminReadRateLimit(page);
  await page.goto(admin('/products'));
  const main = page.getByRole('main');
  await main.getByRole('searchbox', { name: 'Rechercher un produit' }).fill(PRODUCT_SKU);
  await expect(page).toHaveURL(new RegExp(`q=${PRODUCT_SKU}`));
  const table = main.getByRole('table', { name: 'Produits' });
  await table.getByRole('row').filter({ hasText: PRODUCT_SKU }).first().getByRole('link').first().click();
  await expect(page).toHaveURL(/\/admin\/products\/[0-9a-f-]{36}$/);

  const pricing = main.getByRole('region', { name: 'Prix', exact: true });
  await expect(pricing).toContainText(/Prix le plus bas sur 30 jours : \d+,\d{2}\u202F€/);
  const open = pricing.getByRole('button', { name: 'Modifier le prix…' });
  await open.click();
  const dialog = page.getByRole('dialog', { name: 'Modifier le prix' });
  await expect(dialog.getByRole('status')).toHaveText(
    "Le changement est enregistré immédiatement et conservé dans l'historique. Il ne peut pas être annulé, seulement remplacé par un nouveau prix.",
  );
  await dialog.getByLabel('Nouveau prix TTC').fill('94,50');
  await dialog.getByRole('button', { name: 'Enregistrer' }).click();
  await expect(dialog).toHaveCount(0);

  await expect(pricing.getByText(/^94,50\u202F€$/)).toBeVisible();
  await expect(pricing).toContainText(/Prix le plus bas sur 30 jours : \d+,\d{2}\u202F€/);
  await pricing.getByText('Historique des prix', { exact: true }).click();
  await expect(pricing.locator('details').filter({ hasText: 'Historique des prix' }).getByRole('listitem').first())
    .toBeVisible();
  await expect(pricing.locator('details').filter({ hasText: 'Historique des prix' })).toContainText('94,50\u202F€ TTC');
  // An immutable event never goes through the page save bar.
  await expect(page.getByRole('region', { name: 'Modifications non enregistrées' })).toHaveCount(0);
  await context.close();
});

test('Journey 4 — schedule a reduced VAT rate change, then hit the overlap guard', async ({ browser }) => {
  const context = await browser.newContext({ storageState });
  const page = await context.newPage();
  await respectAdminReadRateLimit(page);
  await page.goto(admin('/settings/tax'));
  const main = page.getByRole('main');
  await expect(main.getByRole('region', { name: 'Taux en vigueur · France' })).toContainText('5,5\u202F%');

  const scheduleButton = main.getByRole('button', { name: 'Programmer un changement de taux' });
  await scheduleButton.click();
  const dialog = page.getByRole('dialog', { name: 'Programmer un changement de taux' });
  await dialog.getByLabel('Taux concerné').selectOption({ label: 'Taux réduit' });
  await dialog.getByLabel('Clients').selectOption({ label: 'Particuliers' });
  await dialog.getByLabel('Nouveau taux').fill('7,0');
  const effective = await pickFirstOfMonth(page, dialog.getByLabel('À partir du'), 2);
  const eve = new Date(`${effective}T12:00:00Z`);
  eve.setUTCDate(eve.getUTCDate() - 1);
  await expect(dialog.getByRole('status')).toHaveText(
    `Le taux de 5,5\u202F% restera appliqué jusqu'au ${frenchLongDate(eve.toISOString().slice(0, 10))} à 23:59 (heure de Paris), puis 7,0 % prendra le relais automatiquement.`,
  );
  await dialog.getByRole('button', { name: 'Programmer' }).click();
  await expect(dialog).toHaveCount(0);

  const scheduled = main.locator('h3', { hasText: 'Changements programmés' }).locator('xpath=following-sibling::ul[1]');
  const change = scheduled.getByRole('listitem').filter({ hasText: /7\u202F%/ });
  await expect(change).toContainText(`À partir du ${frenchLongDate(effective)}`);
  await expect(change).toContainText('Particuliers');

  // The current rule is now bounded: a second, overlapping schedule is refused in words (409).
  await scheduleButton.click();
  await dialog.getByLabel('Taux concerné').selectOption({ label: 'Taux réduit' });
  await dialog.getByLabel('Clients').selectOption({ label: 'Particuliers' });
  await dialog.getByLabel('Nouveau taux').fill('8');
  await pickFirstOfMonth(page, dialog.getByLabel('À partir du'), 3);
  await dialog.getByRole('button', { name: 'Programmer' }).click();
  await expect(dialog.getByRole('alert')).toHaveText(
    'Cette règle chevauche une période existante ou un changement est déjà programmé.',
  );
  await dialog.getByRole('button', { name: 'Annuler' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(scheduleButton).toBeFocused();
  // The scheduled successor stays: an atomic successor cannot be deleted alone (it would leave a
  // gap), it only applies from a future month and the `gelyan_e2e` database is dropped every run.
  await expect(scheduled.getByRole('listitem').filter({ hasText: /8\u202F%/ })).toHaveCount(0);
  await context.close();
});

test('Journey 5 — product edit blocks stale writes after 503 via Ctrl+K and palette ignores cleared in-flight search', async ({ browser }) => {
  const context = await browser.newContext({ storageState });
  const page = await context.newPage();
  await respectAdminReadRateLimit(page);

  // Discover two distinct products from the Admin API
  await page.goto(admin('/products'));
  const productsRes = await page.request.get(`${page.url().split('/admin')[0]}/api/admin/v1/products?limit=5`);
  expect(productsRes.ok()).toBe(true);
  const productsPayload = (await productsRes.json()) as { items: { id: string; sku: string; name: string }[] };
  expect(productsPayload.items.length).toBeGreaterThanOrEqual(2);
  const [prodA, prodB] = productsPayload.items;

  // Open product A
  await page.goto(admin(`/products/${prodA.id}`));
  const main = page.getByRole('main');
  await expect(main.getByRole('heading', { level: 1 })).toContainText(prodA.name);

  // 1. Ctrl+K: delay a search response, clear the input before it resolves, verify Enter does not navigate
  let releaseDelayed: (() => void) | null = null;
  const delayedSearch = new Promise<void>((resolve) => { releaseDelayed = resolve; });
  await page.route(`**/api/admin/v1/products?*q=${encodeURIComponent(prodB.sku)}*`, async (route) => {
    await delayedSearch;
    await route.continue();
  });
  await page.keyboard.press('Control+k');
  const palette = page.getByRole('dialog');
  const combobox = palette.getByRole('combobox');
  await expect(combobox).toBeFocused();
  await combobox.fill(prodB.sku);
  await page.waitForTimeout(300);
  await combobox.fill('');
  releaseDelayed!();
  await page.waitForTimeout(200);
  await expect(palette.getByRole('option')).toHaveCount(0);
  await combobox.press('Enter');
  await expect(page).toHaveURL(new RegExp(`/admin/products/${prodA.id}$`));
  await page.unroute(`**/api/admin/v1/products?*q=${encodeURIComponent(prodB.sku)}*`);

  // 2. Open product B via Ctrl+K while simulating a 503 on GET /api/admin/v1/products/<B>
  await page.route(`**/api/admin/v1/products/${prodB.id}*`, async (route) => {
    if (route.request().method() === 'GET') {
      await route.fulfill({ status: 503, contentType: 'application/json', body: '{}' });
      return;
    }
    await route.continue();
  });
  let patchedA = false;
  await page.route(`**/api/admin/v1/products/${prodA.id}*`, async (route) => {
    if (route.request().method() === 'PATCH') patchedA = true;
    await route.continue();
  });

  await combobox.fill(prodB.sku);
  const optionB = palette.getByRole('option').filter({ hasText: prodB.sku }).first();
  await expect(optionB).toBeVisible();
  await combobox.press('Enter');
  await expect(page).toHaveURL(new RegExp(`/admin/products/${prodB.id}$`));
  await expect(main.getByRole('alert')).toContainText('Impossible de charger la fiche produit.');
  await expect(main.locator('form')).toHaveCount(0);
  await expect(main).not.toContainText(prodA.sku);
  expect(patchedA).toBe(false);

  // 3. Unblock B, reload it, verify saving sends PATCH strictly to B
  await page.unroute(`**/api/admin/v1/products/${prodB.id}*`);
  await page.reload();
  await expect(main.getByRole('heading', { level: 1 })).toContainText(prodB.name);
  const patchPromise = page.waitForRequest((req) => req.method() === 'PATCH' && req.url().includes('/api/admin/v1/products/'));
  const shortDesc = main.getByLabel('Description courte');
  const previousDesc = await shortDesc.inputValue();
  await shortDesc.fill(`${previousDesc} (revue)`.trim());
  await page.getByRole('region', { name: 'Modifications non enregistrées' }).getByRole('button', { name: 'Enregistrer' }).click();
  const patchReq = await patchPromise;
  expect(patchReq.url()).toContain(`/api/admin/v1/products/${prodB.id}`);
  expect(patchedA).toBe(false);

  await context.close();
});

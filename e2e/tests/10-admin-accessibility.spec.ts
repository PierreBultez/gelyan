import { type BrowserContext, expect as baseExpect, type Locator, type Page, test } from '@playwright/test';

import {
  E2E,
  VIEWPORTS,
  addToCart,
  adminApi,
  choose,
  dismissCookieNotice,
  expectNoAxeViolations,
  fillCheckoutForm,
  respectAdminReadRateLimit,
} from '../support/env';

/**
 * Sprint 5 Lot G — axe WCAG 2.1 AA + reflow (no horizontal scroll) at 375 and 1280 px on every Admin
 * page and open state not already covered by 07 (Catalogue) and 08 (Configuration): login (normal +
 * error), dashboard, orders (« À traiter », « Toutes », bulk bar), order detail (pending wire,
 * contract dialog, « Autres actions » menu), the Ctrl K palette, the mobile navigation drawer, the
 * « Modifier le prix… » dialog and the README §9 landmarks. Never disable an axe rule: fix the source.
 */
test.describe.configure({ timeout: 120_000 });
const expect = baseExpect.configure({ timeout: 20_000 });

const CUSTOMER_EMAIL = 'a11y-admin-s5g@example.test';
let signedIn: Awaited<ReturnType<BrowserContext['storageState']>>;
let pendingOrder: { id: string; number: string };
let product: { id: string; name: string };

const admin = (path: string) => `${E2E.apiUrl}/admin${path}`;

async function expectReflow(page: Page, width: number, label: string): Promise<void> {
  const scrollWidth = await page.evaluate(() => document.documentElement.scrollWidth);
  expect(scrollWidth, `horizontal overflow on ${label}`).toBeLessThanOrEqual(width);
}

async function audit(page: Page, width: number, label: string): Promise<void> {
  await expectNoAxeViolations(page, `${label} at ${width}px`);
  await expectReflow(page, width, `${label} at ${width}px`);
}

/** README §9 landmarks on a signed-in page. */
async function expectLandmarks(page: Page, current: string, aside?: string): Promise<void> {
  const nav = page.locator('nav[aria-label="Navigation principale"]');
  await expect(nav).toHaveCount(1);
  await expect(page.locator('main')).toHaveCount(1);
  await expect(page.locator('main nav[aria-label="Fil d\'Ariane"]')).toHaveCount(1);
  if (aside) await expect(page.locator(`aside[aria-label="${aside}"]`)).toHaveCount(1);
  const active = nav.locator('a[aria-current="page"]');
  await expect(active).toHaveCount(1);
  await expect(active).toContainText(current);
}

async function signedInPage(context: BrowserContext, page: Page, viewport: (typeof VIEWPORTS)[number]): Promise<void> {
  await context.addCookies(signedIn.cookies);
  await respectAdminReadRateLimit(page);
  await page.setViewportSize({ width: viewport.width, height: viewport.height });
}

test.beforeAll(async ({ browser }) => {
  // A dedicated pending bank transfer order: never depends on what other specs left behind.
  const shopper = await browser.newPage();
  await dismissCookieNotice(shopper);
  await addToCart(shopper, 'hoodie-essentiel-kopang-noir');
  await shopper.goto('/checkout');
  await fillCheckoutForm(shopper, CUSTOMER_EMAIL);
  await choose(shopper, 'radio', /Colis suivi France/);
  await choose(shopper, 'radio', /Virement bancaire/);
  await choose(shopper, 'checkbox', /conditions générales de vente/);
  await shopper.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();
  await expect(shopper).toHaveURL(/\/order-confirmation\?order=ORD-\d{4}-\d{6}$/);
  const number = (await shopper.getByTestId('order-number').textContent())!.trim();
  await shopper.close();

  const api = await adminApi();
  try {
    signedIn = await api.storageState();
    const orders = await api.get(`/api/admin/v1/orders?q=${encodeURIComponent(number)}&limit=1`);
    expect(orders.ok()).toBe(true);
    const order = ((await orders.json()) as { items: { id: string; order_number: string }[] }).items[0];
    expect(order.order_number).toBe(number);
    pendingOrder = { id: order.id, number };
    const products = await api.get('/api/admin/v1/products?q=KPG-HOODIE-001&limit=1');
    expect(products.ok()).toBe(true);
    product = ((await products.json()) as { items: { id: string; name: string }[] }).items[0];
  } finally {
    await api.dispose();
  }
});

for (const viewport of VIEWPORTS) {
  test.describe(`Admin axe WCAG 2.1 AA + reflow — ${viewport.name}`, () => {
    test('login page, normal and after a failed sign-in', async ({ page }) => {
      await page.setViewportSize({ width: viewport.width, height: viewport.height });
      await page.goto(admin('/login'));
      await expect(page.getByRole('button', { name: 'Se connecter' })).toBeDisabled();
      await expect(page.locator('main')).toHaveCount(1);
      await expect(page.getByRole('heading', { level: 1, name: 'Connexion Gelyan Admin' })).toBeVisible();
      await audit(page, viewport.width, 'login');

      // An unknown account: never locks the owner used by every other spec.
      await page.locator('#admin-email').fill('inconnu-a11y@gelyan.local');
      await page.locator('#admin-password').fill('MauvaisMotDePasse!2026');
      await page.getByRole('button', { name: 'Se connecter' }).click();
      await expect(page.getByRole('alert')).toContainText('Identifiants invalides');
      await expect(page).toHaveURL(/\/admin\/login$/);
      await audit(page, viewport.width, 'login error');
    });

    test('dashboard and the README §9 landmarks', async ({ context, page }) => {
      await signedInPage(context, page, viewport);
      await page.goto(admin('/dashboard'));
      await expect(page.getByRole('region', { name: 'À traiter' })).toContainText(pendingOrder.number);
      await expect(page.getByRole('heading', { name: /Seuil OSS UE/ })).toBeVisible();
      await expect(page.getByRole('heading', { name: 'État des services' })).toBeVisible();
      await expectLandmarks(page, 'Tableau de bord', 'Indicateurs boutique');
      await audit(page, viewport.width, 'dashboard');
    });

    test('orders: « À traiter », « Toutes » and the bulk action bar', async ({ context, page }) => {
      await signedInPage(context, page, viewport);
      await page.goto(admin('/orders?view=needs_action'));
      const main = page.getByRole('main');
      await expect(main.getByRole('tab', { name: /À traiter/ })).toHaveAttribute('aria-selected', 'true');
      await expect(main.getByRole('row', { name: new RegExp(pendingOrder.number) })).toBeVisible();
      await expectLandmarks(page, 'Commandes');
      await audit(page, viewport.width, 'orders needs_action');

      await main.getByRole('tab', { name: /Toutes/ }).click();
      await expect(page).toHaveURL(/view=all/);
      await expect(main.getByRole('tab', { name: /Toutes/ })).toHaveAttribute('aria-selected', 'true');
      const row = main.getByRole('row', { name: new RegExp(pendingOrder.number) });
      await expect(row).toBeVisible();
      await audit(page, viewport.width, 'orders all');

      await row.getByRole('checkbox').check();
      const bulk = main.getByRole('toolbar', { name: 'Actions groupées' }).or(main.locator('[aria-label="Actions groupées"]'));
      await expect(bulk.first()).toContainText('1 commande sélectionnée');
      await audit(page, viewport.width, 'orders bulk bar');
      await bulk.first().getByRole('button', { name: 'Désélectionner' }).click();
      await expect(main.locator('[aria-label="Actions groupées"]')).toHaveCount(0);
    });

    test('order detail: pending wire, contract dialog and « Autres actions » menu', async ({ context, page }) => {
      await signedInPage(context, page, viewport);
      await page.goto(admin(`/orders/${pendingOrder.id}`));
      const main = page.getByRole('main');
      await expect(main.getByRole('heading', { level: 1 })).toHaveText(pendingOrder.number);
      await expect(main.getByText('Prochaine étape : vérifier votre relevé bancaire')).toBeVisible();
      await expect(page.locator('#wireAmount')).toBeVisible();
      await expectLandmarks(page, 'Commandes', 'Informations de la commande');
      await audit(page, viewport.width, 'order detail (pending wire)');

      const contract = main.getByRole('button', { name: "Voir l'instantané contractuel" });
      await contract.click();
      const dialog = page.getByRole('dialog', { name: 'Instantané contractuel' });
      await expect(dialog.locator('dl')).toContainText('Total TTC');
      await audit(page, viewport.width, 'contract dialog');
      await page.keyboard.press('Escape');
      await expect(dialog).toHaveCount(0);
      await expect(contract).toBeFocused();

      const more = main.getByRole('button', { name: /Autres actions/ });
      await more.click();
      const menu = page.getByRole('menu');
      await expect(menu.getByRole('menuitem', { name: /Suspendre la commande/ })).toBeVisible();
      await expect(menu.getByRole('menuitem', { name: /Annuler la commande/ })).toBeVisible();
      await expect(menu.getByRole('menuitem').first()).toBeFocused();
      await audit(page, viewport.width, '« Autres actions » menu');
      await page.keyboard.press('Escape');
      await expect(menu).toHaveCount(0);
      await expect(more).toBeFocused();
    });

    test('Ctrl K palette: initial focus, axe, Escape restores the focus', async ({ context, page }) => {
      await signedInPage(context, page, viewport);
      await page.goto(admin('/orders?view=all'));
      const main = page.getByRole('main');
      await expect(main.getByRole('heading', { level: 1, name: 'Commandes' })).toBeVisible();
      const trigger = main.getByRole('searchbox');
      await trigger.focus();
      // Ignored while typing in a field (README §7): nothing opens from the list search box.
      await page.keyboard.press('Control+k');
      await expect(page.getByRole('dialog')).toHaveCount(0);

      const anchor = main.getByRole('button', { name: 'Exporter (CSV)' });
      await anchor.focus();
      await page.keyboard.press('Control+k');
      const palette = page.getByRole('dialog', { name: 'Recherche globale' });
      const combobox = palette.getByRole('combobox', { name: 'Rechercher une commande ou un produit' });
      await expect(combobox).toBeFocused();
      await expect(palette.getByRole('status')).toHaveText('Saisissez au moins un caractère.');
      await audit(page, viewport.width, 'search palette (empty)');
      await combobox.fill(pendingOrder.number);
      await expect(palette.getByRole('option', { name: new RegExp(pendingOrder.number) })).toBeVisible();
      await audit(page, viewport.width, 'search palette (results)');
      await page.keyboard.press('Escape');
      await expect(palette).toHaveCount(0);
      await expect(anchor).toBeFocused();
    });

    test('« Modifier le prix… » dialog: initial focus, axe, Escape restores the focus', async ({ context, page }) => {
      await signedInPage(context, page, viewport);
      await page.goto(admin(`/products/${product.id}`));
      const pricing = page.getByRole('region', { name: 'Prix', exact: true });
      const trigger = pricing.getByRole('button', { name: 'Modifier le prix…' });
      await expect(trigger).toBeEnabled();
      await trigger.click();
      const dialog = page.getByRole('dialog', { name: 'Modifier le prix' });
      await expect(dialog.getByLabel('Nouveau prix TTC')).toBeFocused();
      await audit(page, viewport.width, 'price dialog');
      await page.keyboard.press('Escape');
      await expect(dialog).toHaveCount(0);
      await expect(trigger).toBeFocused();
    });

    if (viewport.width < 1024) {
      test('mobile navigation drawer: focus inside, axe, Escape closes and restores the focus', async ({ context, page }) => {
        await signedInPage(context, page, viewport);
        await page.goto(admin('/dashboard'));
        const open = page.getByRole('button', { name: 'Ouvrir la navigation' });
        const nav: Locator = page.getByRole('navigation', { name: 'Navigation principale' });
        await expect(nav).toBeHidden();
        await open.click();
        await expect(nav).toBeVisible();
        await expect(page.locator('mat-sidenav')).toContainText('Tableau de bord');
        await expect.poll(() => page.evaluate(() => !!document.activeElement?.closest('mat-sidenav'))).toBe(true);
        await expect(nav.locator('a[aria-current="page"]')).toContainText('Tableau de bord');
        await audit(page, viewport.width, 'mobile navigation open');
        await page.keyboard.press('Escape');
        await expect(nav).toBeHidden();
        await expect(open).toBeFocused();

        // Following a link closes the drawer too.
        await open.click();
        await nav.getByRole('link', { name: 'Commandes', exact: false }).click();
        await expect(page).toHaveURL(/\/admin\/orders/);
        await expect(nav).toBeHidden();
      });
    }
  });
}

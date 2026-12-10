import { type BrowserContext, expect as baseExpect, type Page } from '@playwright/test';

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
 * Sprint P1.2c (spec T8) — the full post-payment Admin journey on the real stack: paid Stripe order →
 * auto-issued Factur-X invoice PDF download → partial then final shipment with tracking → delivered →
 * order `completed` → partial credit memo with restock + Stripe-mock online refund → Credit Note PDF,
 * plus axe WCAG 2.1 AA and reflow at 375 and 1280 px on `/invoices`, `/credit-memos`, the enriched
 * `/orders/:id` and the new dialogs.
 */
test.describe.configure({ mode: 'serial', timeout: 180_000 });
const expect = baseExpect.configure({ timeout: 65_000 });

const CUSTOMER_EMAIL = 'parcours-p12c@example.test';
const PRODUCT_PATH = 'chaussure-toile-ete-ecru';

let orderId = '';
let orderNumber = '';
let storageState: Awaited<ReturnType<BrowserContext['storageState']>>;

const admin = (path: string) => `${E2E.apiUrl}/admin${path}`;

async function expectReflow(page: Page, width: number, label: string): Promise<void> {
  const scrollWidth = await page.evaluate(() => document.documentElement.scrollWidth);
  expect(scrollWidth, `horizontal overflow on ${label}`).toBeLessThanOrEqual(width);
}

async function audit(page: Page, width: number, label: string): Promise<void> {
  await expectNoAxeViolations(page, `${label} at ${width}px`);
  await expectReflow(page, width, `${label} at ${width}px`);
}

/** Poll an admin API read until `predicate` holds (worker renders PDFs / executes refunds async). */
async function until(predicate: () => Promise<boolean>, label: string): Promise<void> {
  await expect(async () => {
    expect(await predicate(), label).toBe(true);
  }).toPass({ timeout: 30_000, intervals: [500, 1000, 2000] });
}

test('Storefront: a shopper places and pays a Stripe order (2 units) the journey works on', async ({ page }) => {
  await dismissCookieNotice(page);
  await addToCart(page, PRODUCT_PATH);
  await addToCart(page, PRODUCT_PATH);
  await page.goto('/checkout');
  await fillCheckoutForm(page, CUSTOMER_EMAIL);
  await choose(page, 'radio', /Colis suivi France/);
  await choose(page, 'radio', /Carte bancaire/);
  await choose(page, 'checkbox', /conditions générales de vente/);
  await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();
  await expect(page).toHaveURL(new RegExp(`^${E2E.stripeUrl}/pay/cs_test_mock_`));
  await page.getByRole('button', { name: 'Payer' }).click();
  await expect(page).toHaveURL(/\/order-confirmation\?order=ORD-\d{4}-\d{6}&payment=stripe_success$/);
  orderNumber = (await page.getByTestId('order-number').textContent())!.trim();

  const api = await adminApi();
  await until(async () => {
    const list = await (await api.get('/api/admin/v1/orders?limit=50&q=' + orderNumber)).json();
    const order = (list.items as { order_number: string; id: string }[]).find(
      (o) => o.order_number === orderNumber,
    );
    if (!order) return false;
    orderId = order.id;
    const detail = await (await api.get(`/api/admin/v1/orders/${order.id}`)).json();
    return detail.order_status === 'confirmed' && detail.payment_status === 'paid';
  }, 'order confirmed + paid');
  await api.dispose();
});

test('Admin: sign in, see the invoice and download its Factur-X PDF', async ({ page }) => {
  await page.goto(admin('/login'));
  await page.locator('#admin-email').fill(E2E.owner.email);
  await page.locator('#admin-password').fill(E2E.owner.password);
  await page.getByRole('button', { name: 'Se connecter' }).click();
  await expect(page).toHaveURL(/\/admin\/dashboard$/);
  storageState = await page.context().storageState();

  await page.goto(admin(`/orders/${orderId}`));
  const invoicesPanel = page.locator('#order-invoices-panel');
  await expect(invoicesPanel.getByRole('heading', { name: 'Factures' })).toBeVisible();

  // The auto-issued invoice appears; its PDF is sealed asynchronously by the worker.
  const api = await adminApi();
  let invoiceId = '';
  await until(async () => {
    const res = await (await api.get(`/api/admin/v1/orders/${orderId}/invoices`)).json();
    const invoice = (res.items as { id: string; invoice_number: string; pdf_ready: boolean }[])[0];
    if (!invoice) return false;
    invoiceId = invoice.id;
    return invoice.pdf_ready === true;
  }, 'invoice PDF ready');
  await api.dispose();

  await expect(invoicesPanel.locator('[data-invoice]').first()).toContainText(/INV-\d{4}-\d{6}/);
  await expect(invoicesPanel).toContainText('PDF Factur-X prêt');

  const pdfResponse = await apiFetchPdf(page, `/api/admin/v1/invoices/${invoiceId}/pdf`);
  expect(pdfResponse.status()).toBe(200);
  expect(pdfResponse.headers()['content-type']).toContain('application/pdf');
  const buffer = await pdfResponse.body();
  expect(buffer.subarray(0, 5).toString('latin1')).toBe('%PDF-');
});

test('Admin: partial shipment with tracking, then the final shipment, delivered → completed', async ({ page }) => {
  await page.context().addCookies(storageState.cookies);
  await page.goto(admin(`/orders/${orderId}`));
  const shipmentsPanel = page.locator('#order-shipments-panel');
  await expect(shipmentsPanel.getByRole('heading', { name: 'Expéditions' })).toBeVisible();
  await expect(page.getByTestId('next-action-banner')).toContainText("préparer l'expédition");

  // Partial shipment: 1 of 2 units, with an initial tracking number, marked as shipped.
  await shipmentsPanel.getByTestId('new-shipment-button').click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByRole('heading', { name: 'Nouvelle expédition' })).toBeVisible();
  await dialog.locator('input[inputmode="decimal"]').first().fill('1');
  await dialog.getByRole('textbox', { name: 'Numéro de suivi initial (optionnel)' }).fill('FR-E2E-P12C-001');
  await dialog.getByTestId('mark-as-shipped').click();
  await dialog.getByTestId('create-shipment-submit').click();
  await expect(dialog).toHaveCount(0);
  await expect(shipmentsPanel.locator('[data-shipment^="SHP-"]')).toHaveCount(1);
  await expect(shipmentsPanel).toContainText('FR-E2E-P12C-001');
  await expect(shipmentsPanel).toContainText('Expédiée');

  // Final shipment: the remaining unit.
  await shipmentsPanel.getByTestId('new-shipment-button').click();
  await page.getByRole('dialog').getByTestId('create-shipment-submit').click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(shipmentsPanel.locator('[data-shipment^="SHP-"]')).toHaveCount(2);

  // Transitions: first shipment shipped → in_transit → delivered; second created → shipped → in_transit → delivered.
  const first = shipmentsPanel.locator('[data-shipment^="SHP-"]').nth(0);
  await first.getByRole('button', { name: 'En transit' }).click();
  await expect(first).toContainText('En transit');
  await first.getByRole('button', { name: 'Marquer livrée' }).click();
  await expect(first).toContainText('Livrée');

  const second = shipmentsPanel.locator('[data-shipment^="SHP-"]').nth(1);
  await second.getByRole('button', { name: 'Expédier' }).click();
  await expect(second).toContainText('Expédiée');
  await second.getByRole('button', { name: 'En transit' }).click();
  await expect(second).toContainText('En transit');
  await second.getByRole('button', { name: 'Marquer livrée' }).click();
  await expect(second).toContainText('Livrée');

  // The final delivery of a fully-invoiced paid order auto-completes the order (spec §1.3.3):
  // the « Prochaine étape » banner disappears and the order badge reads « Terminée ».
  await expect(page.getByTestId('next-action-banner')).toHaveCount(0);
  await expect(page.locator('header').getByText('Terminée').first()).toBeVisible();

  const api = await adminApi();
  await until(async () => {
    const detail = await (await api.get(`/api/admin/v1/orders/${orderId}`)).json();
    return detail.order_status === 'completed' && detail.fulfillment_status === 'delivered';
  }, 'order auto-completed after final delivery');
  await api.dispose();
});

test('Admin: partial credit memo with restock + Stripe online refund, then download the avoir PDF', async ({ page }) => {
  await page.context().addCookies(storageState.cookies);
  await page.goto(admin(`/orders/${orderId}`));
  const memosPanel = page.locator('#order-credit-memos-panel');
  await expect(memosPanel.getByRole('heading', { name: 'Avoirs & Remboursements' })).toBeVisible();

  await memosPanel.getByTestId('create-credit-memo-button').click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByRole('heading', { name: 'Créer un avoir' })).toBeVisible();
  await dialog.locator('input[inputmode="decimal"]').first().fill('1');
  await dialog.getByRole('checkbox', { name: 'Remettre en stock' }).click();
  await dialog.getByTestId('refund-online').click();
  const summary = dialog.getByTestId('credit-memo-summary');
  await expect(summary).toContainText('Quantité totale à rembourser : 1');
  await expect(summary).toContainText('Lignes remises en stock : 1');
  await expect(summary).toContainText('En ligne (Stripe)');
  await dialog.getByTestId('create-credit-memo-submit').click();
  await expect(dialog).toHaveCount(0);

  await expect(memosPanel.locator('[data-credit-memo^="CM-"]')).toHaveCount(1);

  // The Stripe-mock refund is executed by the worker: poll until the credit note PDF is sealed.
  const api = await adminApi();
  let memoId = '';
  await until(async () => {
    const res = await (await api.get(`/api/admin/v1/orders/${orderId}/credit-memos`)).json();
    const memo = (res.items as { id: string; credit_memo_number: string; pdf_ready: boolean; refund?: { status: string } }[])[0];
    if (!memo) return false;
    memoId = memo.id;
    return memo.pdf_ready === true && memo.refund?.status === 'succeeded';
  }, 'credit memo PDF ready + refund succeeded');
  await api.dispose();
  await page.reload();
  await expect(memosPanel.locator('[data-credit-memo^="CM-"]')).toHaveCount(1);
  await expect(memosPanel).toContainText('Remboursé');

  const pdfResponse = await apiFetchPdf(page, `/api/admin/v1/credit-memos/${memoId}/pdf`);
  expect(pdfResponse.status()).toBe(200);
  const buffer = await pdfResponse.body();
  expect(buffer.subarray(0, 5).toString('latin1')).toBe('%PDF-');
});

test('Admin: global lists /invoices and /credit-memos + axe WCAG 2.1 AA and reflow at 375 & 1280 px', async ({ browser }) => {
  for (const viewport of VIEWPORTS) {
    const context = await browser.newContext({ viewport: { width: viewport.width, height: viewport.height } });
    const page = await context.newPage();
    await context.addCookies(storageState.cookies);

    await page.goto(admin('/invoices'));
    await expect(page.getByRole('heading', { level: 1, name: 'Factures' })).toBeVisible();
    await expect(page.locator('tbody')).toContainText(/INV-\d{4}-\d{6}/);
    await expect(page.locator('tbody')).toContainText(orderNumber);
    await audit(page, viewport.width, '/invoices');

    await page.goto(admin('/credit-memos'));
    await expect(page.getByRole('heading', { level: 1, name: 'Avoirs' })).toBeVisible();
    await expect(page.locator('tbody')).toContainText(/CM-\d{4}-\d{6}/);
    await expect(page.locator('tbody')).toContainText('Remboursé');
    await audit(page, viewport.width, '/credit-memos');

    await page.goto(admin(`/orders/${orderId}`));
    await expect(page.getByRole('heading', { name: orderNumber })).toBeVisible();
    await audit(page, viewport.width, '/orders/:id');

    // The « Nouvelle expédition » dialog in its open state.
    const shipmentsPanel = page.locator('#order-shipments-panel');
    if (await shipmentsPanel.getByTestId('new-shipment-button').isVisible().catch(() => false)) {
      await shipmentsPanel.getByTestId('new-shipment-button').click();
      await audit(page, viewport.width, 'dialog Nouvelle expédition');
      await page.keyboard.press('Escape');
    }
    await context.close();
  }
});

/** Authenticated PDF GET through the admin session (cookie + anti-CSRF header). */
async function apiFetchPdf(page: Page, path: string) {
  return page.request.get(`${E2E.apiUrl}${path}`, {
    headers: { 'X-Gelyan-Client': 'e2e' },
  });
}

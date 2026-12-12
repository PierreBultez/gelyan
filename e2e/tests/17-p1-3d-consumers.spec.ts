import { execFileSync, spawn, type ChildProcess } from 'node:child_process';
import { expect, test, type Page } from '@playwright/test';
import { E2E, VIEWPORTS, choose, dismissCookieNotice, expectNoAxeViolations, fillCheckoutForm } from '../support/env';

const origin = 'http://127.0.0.1:4301';
let ssr: ChildProcess;

test.beforeAll(async ({ request }) => {
  // P1.3c resolves privacy filings strictly against persisted active storefront origins.
  fixture("UPDATE stores SET base_url='" + origin + "' WHERE base_url='" + E2E.storeUrl + "'");
  ssr = spawn(process.execPath, ['e2e/support/optional-trackers.mjs'], {
    env: { ...process.env, GELYAN_API_INTERNAL_URL: E2E.apiUrl, GELYAN_PUBLIC_ORIGIN: origin,
      GELYAN_TRACKER_AUDIENCE_VERSION: 'a1', GELYAN_TRACKER_CATALOG_VERSION: 'c2' },
    stdio: 'inherit',
  });
  await expect(async () => expect((await request.get(origin + '/observed')).ok()).toBe(true)).toPass({ timeout: 15000 });
});
test.afterAll(() => {
  ssr?.kill();
  fixture("UPDATE stores SET base_url='" + E2E.storeUrl + "' WHERE base_url='" + origin + "'");
});

async function audit(page: Page, name: string) {
  await expectNoAxeViolations(page, name);
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(page.viewportSize()!.width);
}

for (const viewport of VIEWPORTS) {
  test('L1: colour notice, mediator and sale terms at ' + viewport.width, async ({ page }) => {
    await page.setViewportSize(viewport);
    await dismissCookieNotice(page);
    await page.goto('/p/lessive-delicate-bio-500ml');
    await expect(page.locator('kp-withdrawal-notice')).toBeVisible();
    const notice = page.getByRole('link', { name: /Garantie légale de conformité/ });
    await notice.focus();
    await page.keyboard.press('Enter');
    const artwork = page.getByAltText(/Agrandir la notice/);
    await expect(artwork).toBeVisible();
    await expect.poll(() => artwork.evaluate((img: HTMLImageElement) => img.naturalWidth)).toBe(1654);
    await expect(page.locator('main a[href="https://europa.eu/youreurope/garanties"]')).toBeVisible();
    await expect(page.locator('main')).toContainText('remboursement intégral');
    await audit(page, 'Notice harmonisée');
    const footer = page.locator('footer');
    await expect(footer).toContainText('Médiation Kopang');
    await expect(footer).toContainText('mediation@example.invalid');
    await footer.getByRole('link', { name: 'Conditions générales de vente' }).focus();
    await page.keyboard.press('Enter');
    await expect(page.getByTestId('sale-terms')).toContainText('mediation@example.invalid');
    await expect(page.getByTestId('sale-terms')).toContainText('economie.gouv.fr/mediation-conso');
    await audit(page, 'CGV');
    for (const path of ['mentions-legales', 'donnees-personnelles', 'cookies', 'livraison-retours', 'contact']) {
      const prefix = ['livraison-retours', 'contact'].includes(path) ? 'aide' : 'legal';
      await page.goto('/' + prefix + '/' + path);
      await expect(page.locator('main')).toContainText('Vendeur');
      if (path === 'mentions-legales') {
        await expect(page.locator('main')).toContainText('1 rue de la Démonstration');
        await expect(page.locator('main')).toContainText('SIREN · 000000000');
      }
      await expect(page.locator('main')).not.toContainText('sera publiée');
    }
    const downloading = page.waitForEvent('download');
    await page.getByRole('button', { name: /Télécharger les coordonnées/ }).click();
    expect((await downloading).suggestedFilename()).toBe('mediation.txt');
  });

  test('L1: decisions and real worker traffic at ' + viewport.width, async ({ page, request }) => {
    test.setTimeout(100_000);
    await page.setViewportSize(viewport);
    const traffic = async (): Promise<string[]> => (await request.get(origin + '/observed')).json();
    const before = await traffic();
    const observed = async () => (await traffic()).slice(before.length);
    const cookies = async () => (await page.context().cookies()).filter(c => c.name.startsWith('kp_'));
    const product = origin + '/p/hoodie-essentiel-kopang-noir';
    await dismissCookieNotice(page); // Dismissing an essential-only notice never grants consent.
    const response = await page.goto(product);
    const html = await response!.text();
    expect(html).toContain('gelyan-audience');
    expect(html).not.toContain('/trackers/');
    const refuse = page.getByRole('button', { name: 'Tout refuser' });
    const manage = page.getByRole('button', { name: 'Gérer mes cookies' });
    await expect(refuse).toBeVisible();
    await audit(page, 'Choix des cookies');
    expect(await observed()).toEqual([]);
    expect(await cookies()).toEqual([]);
    await refuse.focus();
    await page.keyboard.press('Enter');
    await page.reload();
    await expect(manage).toBeVisible();
    await expect(refuse).toBeHidden();
    await page.getByRole('button', { name: 'Ajouter au panier' }).click();
    await expect(page).toHaveURL(origin + '/cart');
    await page.goto(origin + '/checkout');
    await fillCheckoutForm(page, 'l1-' + viewport.width + '@example.invalid');
    await choose(page, 'radio', /Colis suivi France/);
    await choose(page, 'radio', /Virement bancaire/);
    await choose(page, 'checkbox', /conditions générales de vente/);
    await expect(page.locator('main kp-mediator')).toContainText('mediation@example.invalid');
    await expect(page.getByRole('link', { name: /Lire la notice/ })).toHaveAttribute('href', '/aide/garanties-legales');
    await audit(page, 'Checkout sans traceur');
    await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();
    await expect(page.getByTestId('order-number')).toBeVisible();
    await page.goto(origin + '/retractation');
    await page.getByLabel('Prénom', { exact: true }).fill('Léa');
    await page.getByLabel('Nom', { exact: true }).fill('Martin');
    await page.getByLabel(/Référence de commande ou autres éléments/).fill('L1');
    await page.getByLabel('Adresse e-mail de l’accusé de réception').fill('l1@example.invalid');
    await page.getByRole('button', { name: 'Relire ma déclaration' }).click();
    await page.getByRole('button', { name: 'Confirmer la rétractation' }).click();
    await expect(page.getByRole('heading', { name: 'Rétractation enregistrée' })).toBeVisible();
    await page.goto(origin + '/confidentialite');
    await page.getByLabel(/Accéder à mes données/).check();
    await page.getByLabel('Prénom', { exact: true }).fill('Léa');
    await page.getByLabel('Nom', { exact: true }).fill('Martin');
    await page.getByLabel('Adresse e-mail pour la réponse').fill('l1@example.invalid');
    const filePrivacyRequest = async () => {
      const result = page.waitForResponse(r => r.request().method() === 'POST'
        && r.url().endsWith('/api/store/v1/privacy/requests'));
      await page.getByRole('button', { name: 'Envoyer ma demande' }).click();
      return result;
    };
    let responseToFiling = await filePrivacyRequest();
    // Spec 16 can exhaust the ten public requests/min on the shared loopback IP.
    // Respect the real Retry-After with the same filled form and refusal in place.
    if (responseToFiling.status() === 429) {
      await expect(page.getByRole('alert')).toContainText('Trop de demandes');
      const seconds = Number(responseToFiling.headers()['retry-after']);
      expect(seconds).toBeGreaterThan(0);
      expect(seconds).toBeLessThanOrEqual(60);
      await new Promise(resolve => setTimeout(resolve, (seconds + 1) * 1000));
      responseToFiling = await filePrivacyRequest();
    }
    expect(responseToFiling.status()).toBe(202);
    await expect(page.getByTestId('privacy-ack')).toBeVisible();
    await page.goto(product);
    await manage.focus();
    await page.keyboard.press('Enter');
    await expect(page.locator('#kp-choice-title')).toBeFocused();
    expect(await observed()).toEqual([]);
    expect(await cookies()).toEqual([]);
    await page.getByLabel(/Mesure d’audience/).check();
    await page.getByRole('button', { name: 'Valider mes choix' }).click();
    await expect.poll(observed).toEqual(['/trackers/audience/worker.js', '/trackers/audience/view']);
    expect((await cookies()).map(c => c.name)).toEqual(['kp_audience']);
    await manage.click();
    await page.getByRole('button', { name: 'Tout accepter' }).click();
    await expect.poll(observed).toContain('/trackers/catalog/view');
    await page.reload();
    await expect.poll(async () => (await observed()).filter(p => p === '/trackers/catalog/view').length).toBe(2);
    await expect.poll(async () => (await observed()).filter(p => p === '/trackers/audience/view').length).toBe(2);
    await manage.click();
    await refuse.click();
    await expect.poll(cookies).toEqual([]);
    expect(await page.evaluate(() => localStorage.getItem('kp_catalog'))).toBeNull();
    const stopped = await observed();
    await page.reload();
    await expect(manage).toBeVisible();
    await audit(page, 'Retrait du consentement');
    expect(await observed()).toEqual(stopped);
  });
}

// Mutate only synthetic data in the guarded disposable E2E database. One SKU
// supplies the starting price and the selected option in all three views.
function fixture(query: string) {
  const pw = process.env['GELYAN_DEV_MIGRATOR_PASSWORD'] ?? 'gelyan_migrator_dev';
  const host = process.env['GELYAN_DEV_PG'] ?? '127.0.0.1:5432';
  execFileSync('psql', ['postgres://gelyan_migrator:' + encodeURIComponent(pw) + '@' + host + '/' + E2E.db,
    '-v', 'ON_ERROR_STOP=1', '-qc', query]);
}

test('L1: Omnibus proof across card, detail and selected SKU', async ({ browser }) => {
  test.setTimeout(150_000);
  const sku = "(SELECT id FROM products WHERE sku='KPG-HOODIE-CFG-NOIR-M')";
  const start = '(SELECT lower(valid_period) FROM product_promotions WHERE product_id=' + sku + ' AND valid_period @> now())';
  const scenarios = [
    ['genuine', 'SELECT 1'],
    ['false', "INSERT INTO product_promotions(product_id,channel_id,currency_code,tax_included,promotional_price,valid_period) SELECT product_id,channel_id,'EUR',true,60,tstzrange(now()-interval '10 days',now()-interval '8 days','[)') FROM product_prices WHERE product_id=" + sku],
    ['missing', 'DELETE FROM product_promotions WHERE product_id=' + sku + ' AND upper(valid_period)<now(); DELETE FROM price_history WHERE product_id=' + sku + '; UPDATE product_prices SET valid_period=tstzrange(' + start + ",NULL,'[)') WHERE product_id=" + sku],
  ];
  for (const [scenario, sql] of scenarios) {
    fixture(sql);
    for (const viewport of VIEWPORTS) {
      const context = await browser.newContext({ viewport, locale: 'fr-FR' });
      const page = await context.newPage();
      await dismissCookieNotice(page);
      const count = scenario === 'genuine' ? 1 : 0;
      await page.goto(E2E.storeUrl + '/c/vetements/hauts-hoodies');
      const card = page.locator('kp-product-card').filter({ hasText: 'À partir de' }).filter({ hasText: 'Hoodie Essentiel Kopang' });
      await expect(card.getByTestId('price')).toContainText('69,90');
      await expect(card.locator('s')).toHaveCount(count);
      await expect(card.locator('.kp-card__badge')).toHaveCount(count);
      await audit(page, 'Liste ' + scenario);
      await page.goto(E2E.storeUrl + '/p/hoodie-essentiel-kopang');
      await expect(page.getByTestId('price')).toContainText('69,90');
      await expect(page.locator('s')).toHaveCount(count);
      await expect(page.locator('.kp-badge--sale')).toHaveCount(count);
      await audit(page, 'Fiche ' + scenario);
      for (const option of ['noir', 'm']) {
        await page.locator('[data-option="' + option + '"]').focus();
        await page.keyboard.press('Space');
      }
      await expect(page.getByTestId('product-sku')).toContainText('KPG-HOODIE-CFG-NOIR-M');
      await expect(page.locator('s')).toHaveCount(count);
      await expect(page.locator('.kp-badge--sale')).toHaveCount(count);
      if (count) await expect(page.getByTestId('omnibus-ref')).toContainText('79,90');
      await audit(page, 'Variante ' + scenario);
      await context.close();
    }
  }
});

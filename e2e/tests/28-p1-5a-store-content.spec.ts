import { type APIRequestContext, type Browser, expect as baseExpect, type Page, request, test } from '@playwright/test';

import { CAP, LOOKBOOK, PLAID } from '../support/catalog';
import { E2E, VIEWPORTS, adminApi, expectNoAxeViolations, storeContext } from '../support/env';

/**
 * Sprint P1.5a — store content (`docs/specs/demo-storefront.md`, D1–D3 seen from the Admin):
 * - Contenu › Page d'accueil at 1280 and 375 px, with the keyboard: sections, images, links,
 *   preview, and two people saving the same page;
 * - Catalogue › Catégories: the category image; product page: « À porter avec » and the pair unit;
 * - each result read back through the public API any theme uses.
 */
test.describe.configure({ timeout: 120_000 });
const expect = baseExpect.configure({ timeout: 20_000 });

let api: APIRequestContext;
let shop: APIRequestContext;
let storeId = '';
let categoryPath = '';
let categoryName = '';
let sourceId = '';
let wide: Buffer;
let portrait: Buffer;

/** A plain picture made for the test. */
async function picture(browser: Browser, width: number, height: number): Promise<Buffer> {
  const page = await browser.newPage({ viewport: { width, height } });
  await page.setContent('<body style="margin:0;height:100vh;background:linear-gradient(120deg,#46505a,#c9b79c)">');
  const buffer = await page.screenshot({ type: 'png' });
  await page.close();
  return buffer;
}

async function signIn(page: Page): Promise<void> {
  await page.context().addCookies((await api.storageState()).cookies);
}

async function home(): Promise<Record<string, any>> {
  return (await shop.get('/api/store/v1/home')).json();
}

async function expectAdminReflow(page: Page): Promise<void> {
  // Polled: the side navigation closes with an animation after a viewport change.
  await expect.poll(() => page.locator('mat-sidenav-content').evaluate((el) => el.scrollWidth - el.clientWidth))
    .toBeLessThanOrEqual(0);
}

/** Move the focus with Tab until `name` has it: the control is reachable without a mouse. */
async function tabTo(page: Page, name: string): Promise<void> {
  for (let step = 0; step < 80; step += 1) {
    await page.keyboard.press('Tab');
    const focused = await page.evaluate(() => {
      const el = document.activeElement as HTMLElement | null;
      const label = el?.getAttribute('aria-labelledby');
      return (el?.getAttribute('aria-label') ?? (label && document.getElementById(label)?.textContent)
        ?? (el as HTMLInputElement | null)?.labels?.[0]?.textContent ?? el?.textContent ?? '').trim();
    });
    if (focused === name) return;
  }
  throw new Error(`« ${name} » is not reachable with Tab`);
}

test.beforeAll(async ({ browser }) => {
  api = await adminApi();
  shop = await request.newContext({ baseURL: E2E.apiUrl });
  ({ storeId } = await storeContext());
  wide = await picture(browser, 1500, 1000);
  portrait = await picture(browser, 800, 1000);
  const tree = await (await api.get(`/api/admin/v1/categories/tree?store_id=${storeId}`)).json();
  const root = tree.roots[0];
  const category = root.children.find((c: any) => c.is_active && c.include_in_menu) ?? root;
  categoryPath = `/c/${category.canonical_path}`;
  categoryName = category.name;
  const products = await (await api.get(`/api/admin/v1/products?q=${PLAID.sku}`)).json();
  sourceId = products.items.find((p: any) => p.sku === PLAID.sku).id;
  // The demo shop comes with a home page and linked products: this file starts from none.
  await api.put(`/api/admin/v1/products/${sourceId}/links`, { data: { linked_product_ids: [] } });
  const homeUrl = `/api/admin/v1/stores/${storeId}/home`;
  const { revision, sections } = await (await api.get(homeUrl)).json();
  const none = { enabled: false, alt: '', title: '', text: '' };
  const emptied = await api.put(homeUrl, {
    data: {
      expected_revision: revision,
      layout_key: 'campaign',
      sections: {
        ...sections,
        campaign: { ...none, wide_media_id: null, mobile_media_id: null, overline: '', links: [] },
        editorial: { ...none, media_id: null, link: null },
      },
    },
  });
  expect(emptied.ok(), await emptied.text()).toBe(true);
});

test.afterAll(async () => {
  await api.dispose();
  await shop.dispose();
});

test('the merchant fills the home page and any theme reads it', async ({ page }) => {
  await signIn(page);
  await page.goto(`${E2E.apiUrl}/admin/content/home`);
  await expect(page.getByRole('heading', { level: 1, name: "Page d'accueil" })).toBeVisible();
  const preview = page.getByTestId('home-preview');
  await expect(preview.locator('[data-section]').first()).toBeVisible();

  await page.getByRole('switch', { name: 'Afficher la campagne' }).click();
  await expect(page.getByText('Corrigez les champs signalés')).toBeVisible();
  await page.getByRole('textbox', { name: 'Titre de la campagne' }).fill('Collection granite');
  await page.getByRole('group', { name: 'Image large' }).locator('input[type=file]')
    .setInputFiles({ name: 'large.png', mimeType: 'image/png', buffer: wide });
  await expect(preview.locator('[data-section=campaign] img')).toBeVisible();
  await page.getByRole('textbox', { name: "Texte alternatif de l'image" }).fill('Manteau gris sur fond clair');
  await page.getByRole('textbox', { name: 'Premier lien : libellé' }).fill('Découvrir');
  const path = page.getByRole('combobox', { name: 'Premier lien : page de la boutique' });
  await path.fill('https://exemple.test');
  await expect(page.getByRole('button', { name: 'Enregistrer', exact: true })).toBeDisabled();
  await path.fill('/c/page-absente');
  await page.getByRole('button', { name: 'Enregistrer', exact: true }).click();
  await expect(page.getByRole('alert').filter({ hasText: 'Un lien ne mène à aucune page' })).toBeVisible();
  await expect(path).toHaveAttribute('aria-invalid', 'true');
  await path.fill(categoryPath);
  await page.getByRole('radio', { name: /Histoire/ }).check();
  await page.getByRole('switch', { name: 'Afficher le bandeau' }).click();
  await page.getByRole('textbox', { name: 'Titre du bandeau' }).fill('Notre atelier');
  await expect.poll(() => preview.locator('[data-section]').evaluateAll((all) => all.map((s) => s.getAttribute('data-section'))))
    .toEqual(expect.arrayContaining(['campaign', 'editorial']));
  await expectNoAxeViolations(page, 'admin home editor 1280');
  await page.getByRole('button', { name: 'Enregistrer', exact: true }).click();
  await expect(page.getByText("Page d'accueil enregistrée.")).toBeVisible();

  const saved = await home();
  expect(saved.layout_key).toBe('story');
  expect(saved.campaign.title).toBe('Collection granite');
  expect(saved.campaign.links).toEqual([{ label: 'Découvrir', path: categoryPath }]);
  expect(saved.campaign.wide_image).toMatchObject({ width: 1500, height: 1000 });
  expect((await shop.get(saved.campaign.wide_image.url)).status()).toBe(200);
});

test('two people save the same home page: the second is told and loses nothing', async ({ browser }) => {
  const first = await (await browser.newContext()).newPage();
  const second = await (await browser.newContext()).newPage();
  for (const page of [first, second]) {
    await signIn(page);
    await page.goto(`${E2E.apiUrl}/admin/content/home`);
    await expect(page.getByRole('textbox', { name: 'Titre de la campagne' })).toHaveValue('Collection granite');
  }
  await first.getByRole('textbox', { name: 'Titre de la campagne' }).fill('Première version');
  await first.getByRole('button', { name: 'Enregistrer', exact: true }).click();
  await expect(first.getByText("Page d'accueil enregistrée.")).toBeVisible();

  const title = second.getByRole('textbox', { name: 'Titre de la campagne' });
  await title.fill('Seconde version');
  await second.getByRole('button', { name: 'Enregistrer', exact: true }).click();
  await expect(second.getByRole('alert')).toContainText('Une autre personne a enregistré cette page');
  await expect(title).toHaveValue('Seconde version');
  await expectNoAxeViolations(second, 'admin home conflict');
  expect((await home()).campaign.title).toBe('Première version');

  await second.getByRole('button', { name: 'Recharger la version enregistrée' }).click();
  await expect(title).toHaveValue('Première version');
  await title.fill('Seconde version');
  await second.getByRole('button', { name: 'Enregistrer', exact: true }).click();
  await expect.poll(async () => (await home()).campaign.title).toBe('Seconde version');
  await first.context().close();
  await second.context().close();
});

test('home editor at 375 px with the keyboard alone', async ({ page }) => {
  await page.setViewportSize(VIEWPORTS[0]);
  await signIn(page);
  await page.goto(`${E2E.apiUrl}/admin/content/home`);
  await expect(page.getByRole('switch', { name: 'Afficher le bandeau' })).toBeVisible();
  await expectAdminReflow(page);
  await expectNoAxeViolations(page, 'admin home editor 375');
  await page.getByRole('heading', { level: 1 }).click();
  await tabTo(page, 'Afficher le bandeau');
  await page.keyboard.press('Space');
  // One tab stop for the two widths, then the arrows.
  await tabTo(page, 'Ordinateur · 1280 px');
  await page.keyboard.press('ArrowLeft');
  await expect(page.getByTestId('home-preview')).toHaveAttribute('data-width', '375');
  await tabTo(page, 'Enregistrer');
  await page.keyboard.press('Enter');
  await expect.poll(async () => (await home()).editorial).toBeNull();
});

test('a category image reaches the departments of the home page', async ({ page }) => {
  await signIn(page);
  await page.goto(`${E2E.apiUrl}/admin/categories`);
  await page.getByRole('button', { name: categoryName, exact: true }).click();
  await page.getByRole('group', { name: 'Image de la catégorie' }).locator('input[type=file]')
    .setInputFiles({ name: 'rayon.png', mimeType: 'image/png', buffer: portrait });
  await expect(page.getByRole('button', { name: 'Remplacer : Image de la catégorie' })).toBeVisible();
  const department = async () => (await home()).departments?.find((d: any) => `/c/${d.path}` === categoryPath);
  // The demo gives this department an image: « Remplacer » shows before the upload ends.
  await expect.poll(async () => (await department()).image).toMatchObject({ width: 800, height: 1000 });
  for (const viewport of VIEWPORTS) {
    await page.setViewportSize(viewport);
    await expectAdminReflow(page);
    await expectNoAxeViolations(page, `admin category image ${viewport.name}`);
  }
  await page.getByRole('button', { name: 'Retirer : Image de la catégorie' }).click();
  await page.getByRole('button', { name: "Retirer l'image", exact: true }).click();
  await expect(page.getByRole('button', { name: 'Choisir une image : Image de la catégorie' })).toBeVisible();
  expect((await department()).image).toBeNull();
});

test('« À porter avec » is edited with the keyboard and reaches the product page', async ({ page }) => {
  const related = async () => {
    const reply = await (await shop.get(`/api/store/v1/resolve?path=${PLAID.slug}`)).json();
    return reply.product.related_products.map((p: any) => p.name) as string[];
  };
  await signIn(page);
  await page.goto(`${E2E.apiUrl}/admin/products/${sourceId}`);
  const card = page.getByRole('region', { name: 'À porter avec' });
  await expect(card.getByText('Aucun produit associé')).toBeVisible();
  const search = card.getByRole('searchbox', { name: 'Ajouter un produit' });
  // On sale whatever the earlier files did: some leave drafts whose SKU also starts with KPG.
  const names = [CAP.name, LOOKBOOK.name] as const;
  for (const [index, name] of names.entries()) {
    await search.fill(index ? LOOKBOOK.sku : CAP.sku);
    await card.getByRole('button', { name: `Ajouter ${name}` }).focus();
    await page.keyboard.press('Enter');
    await expect(card.getByTestId('product-link')).toHaveCount(index + 1);
    // The focus stays in the card.
    await expect(search).toBeFocused();
  }
  await card.getByRole('button', { name: `Monter ${names[1]}` }).focus();
  await page.keyboard.press('Enter');
  await expect(card.getByTestId('product-link').first()).toContainText(names[1]!);
  await expect(card.locator('p[aria-live=polite]')).toContainText('position 1 sur 2');
  await expect(card.getByRole('button', { name: `Monter ${names[1]}` })).toBeFocused();
  expect(await related()).toEqual([names[1], names[0]]);
  for (const viewport of VIEWPORTS) {
    await page.setViewportSize(viewport);
    await card.scrollIntoViewIfNeeded();
    await expectAdminReflow(page);
    await expectNoAxeViolations(page, `admin linked products ${viewport.name}`);
  }
  for (const name of names) await card.getByRole('button', { name: `Retirer ${name}` }).click();
  await expect(card.getByText('Aucun produit associé')).toBeVisible();
  expect(await related()).toEqual([]);
});

test('a price per pair is set in the Admin and shown on the storefront', async ({ page }) => {
  const before = (await (await api.get(`/api/admin/v1/products/${sourceId}`)).json());
  await signIn(page);
  await page.goto(`${E2E.apiUrl}/admin/products/${sourceId}`);
  await page.getByRole('combobox', { name: 'Unité', exact: true }).selectOption({ label: 'Paire' });
  await page.getByRole('textbox', { name: 'Contenance' }).fill('3');
  await page.getByRole('button', { name: 'Enregistrer', exact: true }).click();
  await expect.poll(async () => (await (await api.get(`/api/admin/v1/products/${sourceId}`)).json()).unit_measure).toBe('pair');
  await page.goto(`${E2E.storeUrl}/p/${PLAID.slug}`);
  await expect(page.getByText(/\/ paire/).first()).toBeVisible();
  await expectNoAxeViolations(page, 'storefront price per pair');
  const restored = await api.patch(`/api/admin/v1/products/${sourceId}`, {
    data: before.unit_measure
      ? { unit_measure: before.unit_measure, unit_quantity: before.unit_quantity }
      : { clear_unit_pricing: true },
  });
  expect(restored.ok(), await restored.text()).toBe(true);
});

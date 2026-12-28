import { expect, test, type Page } from '@playwright/test';

import {
  E2E,
  VIEWPORTS,
  adminApi,
  adminTest,
  dismissCookieNotice,
  expectNoAxeViolations,
  storeContext,
} from '../support/env';

/**
 * Sprint P1.4g — legal CMS pages, generated blocks, sale terms, contact form, robots.txt,
 * sitemap and Admin screens.
 *
 * The E2E stack runs in demo mode: robots.txt blocks nothing, no sitemap file exists and the
 * sale terms are deployment-managed (demo synthetic version). Real-store robots, Admin-managed
 * terms publication and retention are proven by the HTTP and PostgreSQL suites.
 */
test.describe.configure({ mode: 'serial', timeout: 180_000 });
test.use({ actionTimeout: 20_000 });

const FREE_SLUG = 'notre-histoire-e2e';
const MOVED_SLUG = 'notre-histoire-e2e-modifiee';
let contactEmail = '';

async function signInAdmin(page: Page): Promise<void> {
  await page.goto(`${E2E.apiUrl}/admin/`);
  await page.locator('#admin-email').fill(E2E.owner.email);
  await page.locator('#admin-password').fill(E2E.owner.password);
  await page.getByRole('button', { name: 'Se connecter' }).click();
  await expect(page).not.toHaveURL(/login/);
}

test('C1/C4: a free page is created, published, sanitised, served in SSR and answers 301 after a slug change', async ({ page, request }) => {
  const admin = await adminApi();
  const { storeId } = await storeContext();
  const created = await admin.post('/api/admin/v1/cms/pages', {
    data: {
      store_id: storeId,
      slug: FREE_SLUG,
      title: 'Notre histoire E2E',
      body_html: '<p>Texte marchand libre</p><script>alert(1)</script><iframe src="https://evil.example"></iframe><p style="color:red">Style interdit</p><a href="javascript:alert(1)">Lien interdit</a>',
    },
  });
  expect(created.status()).toBe(201);
  const detail = await created.json();
  const pageId = detail.summary.id as string;
  const versionId = detail.versions[0].id as string;
  const published = await admin.post(`/api/admin/v1/cms/pages/${pageId}/versions/${versionId}/publish`, {
    data: { expected_current_version_id: null },
  });
  expect(published.status()).toBe(200);
  const moved = await admin.patch(`/api/admin/v1/cms/pages/${pageId}`, { data: { slug: MOVED_SLUG } });
  expect(moved.status()).toBe(200);
  await admin.dispose();

  const external: string[] = [];
  page.on('request', (req) => {
    const url = new URL(req.url());
    if (url.protocol.startsWith('http') && url.origin !== E2E.storeUrl && url.origin !== new URL(E2E.apiUrl).origin) {
      external.push(req.url());
    }
  });
  await dismissCookieNotice(page);
  await page.goto(`/${FREE_SLUG}`);
  await expect(page).toHaveURL(new RegExp(`/${MOVED_SLUG}$`));
  await expect(page.getByRole('heading', { level: 1, name: 'Notre histoire E2E' })).toBeVisible();
  const merchant = page.getByTestId('cms-merchant-text');
  await expect(merchant).toContainText('Texte marchand libre');
  await expect(merchant).toContainText('Style interdit');
  const html = await merchant.innerHTML();
  expect(html).not.toContain('<script');
  expect(html).not.toContain('<iframe');
  expect(html).not.toContain('javascript:');
  expect(html).not.toContain('style=');
  expect(external).toEqual([]);

  // A draft never appears on the storefront.
  const draft = await (await adminApi()).post('/api/admin/v1/cms/pages', {
    data: { store_id: storeId, slug: 'brouillon-e2e', title: 'Brouillon', body_html: '<p>Brouillon</p>' },
  });
  expect(draft.status()).toBe(201);
  const draftResponse = await request.get('/brouillon-e2e');
  expect(draftResponse.status()).toBe(404);
});

test('C1: every footer page still renders its P1.3d generated block alongside the CMS content', async ({ page }) => {
  const admin = await adminApi();
  const { storeId } = await storeContext();
  const list = await (await admin.get(`/api/admin/v1/cms/pages?store_id=${storeId}`)).json();
  const privacy = (list as { id: string; page_key: string }[]).find((p) => p.page_key === 'privacy_policy');
  expect(privacy).toBeDefined();
  const draft = await admin.post(`/api/admin/v1/cms/pages/${privacy!.id}/versions`, {
    data: {
      title: 'Données personnelles',
      body_html: '<p>Texte marchand E2E de confidentialité</p>',
      meta_title: null,
      meta_description: null,
    },
  });
  expect(draft.status()).toBe(201);
  const version = await draft.json();
  const published = await admin.post(`/api/admin/v1/cms/pages/${privacy!.id}/versions/${version.id}/publish`, {
    data: { expected_current_version_id: null },
  });
  expect(published.status()).toBe(200);
  await admin.dispose();

  await dismissCookieNotice(page);
  const expectations: [string, string[]][] = [
    ['/legal/mentions-legales', ['SIREN · 000000000', 'Direction de la publication']],
    ['/legal/cgv', ['Version demo-v2.0-fr', 'Conditions générales de vente — boutique de démonstration']],
    ['/legal/donnees-personnelles', ['Responsable du traitement', 'Texte marchand E2E de confidentialité', 'Comptes clients et sessions', 'Messages de contact']],
    ['/legal/cookies', ['Cookie de session client']],
    ['/aide/livraison-retours', ['14 jours', 'Déclarer une rétractation']],
    ['/aide/garanties-legales', ['Garantie légale de conformité', 'Les vendeurs sont responsables']],
    ['/aide/contact', ['Formulaire de contact', 'Médiation']],
  ];
  for (const [path, texts] of expectations) {
    await page.goto(path);
    for (const text of texts) {
      await expect(page.locator('main')).toContainText(text);
    }
  }
});

test('C6: the contact form reaches the Admin messages screen with a confirmation', async ({ page }) => {
  contactEmail = `contact-e2e-${Date.now()}@example.invalid`;
  await dismissCookieNotice(page);
  await page.goto('/aide/contact');
  await page.getByLabel('Nom', { exact: true }).fill('Léa E2E');
  await page.getByLabel('Adresse e-mail', { exact: true }).fill(contactEmail);
  await page.getByLabel('Sujet').selectOption('product');
  await page.getByLabel(/Numéro de commande/).fill('K-1048');
  await page.getByLabel('Message', { exact: true }).fill('Bonjour, une question E2E sur la laine.');
  await page.getByRole('button', { name: 'Envoyer le message' }).click();
  await expect(page.getByTestId('contact-confirmation')).toBeVisible({ timeout: 15_000 });
  await expect(page.getByTestId('contact-confirmation')).toContainText('bien été envoyé');
  await expect(page.locator('main')).not.toContainText('Envoyer le message');
});

adminTest('C2/C6: Admin terms are read-only in demo and the contact message appears in Ventes › Messages', async ({ page }) => {
  await signInAdmin(page);
  await page.goto(`${E2E.apiUrl}/admin/content/terms`);
  await expect(page.getByTestId('terms-readonly')).toContainText('Conditions gérées par la configuration du serveur');
  await expect(page.getByRole('button', { name: 'Publier la version' })).toHaveCount(0);

  await page.goto(`${E2E.apiUrl}/admin/messages`);
  await page.getByLabel(/Nom, adresse ou référence de commande/).fill(contactEmail);
  await page.getByRole('button', { name: 'Rechercher', exact: true }).click();
  const row = page.getByTestId('contact-message-row').filter({ hasText: contactEmail });
  await expect(row).toBeVisible();
  await expect(row).toContainText('Un produit');
  await expect(row).toContainText('Bonjour, une question E2E sur la laine.');
  await row.getByRole('button', { name: 'Marquer comme traité' }).click();
  await expect(row).toContainText('Traitée');
  await expectNoAxeViolations(page, 'Admin Messages');
});

adminTest('C1/C2: Admin page settings and publishing the loaded draft work through the UI', async ({ page }) => {
  const admin = await adminApi();
  const { storeId } = await storeContext();
  const stamp = Date.now();
  const oldSlug = `e2e-admin-page-${stamp}`;
  const newSlug = `e2e-admin-page-${stamp}-renamed`;
  const created = await admin.post('/api/admin/v1/cms/pages', {
    data: {
      store_id: storeId,
      slug: oldSlug,
      title: `Page UI E2E ${stamp}`,
      body_html: '<p>Texte de la page UI</p>',
    },
  });
  expect(created.status()).toBe(201);
  const detail = await created.json();
  const pageId = detail.summary.id as string;
  const firstVersionId = detail.versions[0].id as string;
  const published = await admin.post(`/api/admin/v1/cms/pages/${pageId}/versions/${firstVersionId}/publish`, {
    data: { expected_current_version_id: null },
  });
  expect(published.status()).toBe(200);
  await admin.dispose();

  await signInAdmin(page);
  await page.goto(`${E2E.apiUrl}/admin/content/pages/${pageId}`);
  const slugInput = page.locator('#cms-slug');
  await expect(slugInput).toHaveValue(oldSlug);
  await slugInput.fill(newSlug);
  await page.getByLabel('Marquer cette page comme non indexable (noindex)').check();
  await page.getByRole('button', { name: 'Enregistrer l’adresse et l’indexation' }).click();
  await expect(page.getByTestId('cms-editor-message')).toContainText(
    'Une redirection 301 est créée depuis l’ancienne adresse.',
  );
  await page.goto(E2E.storeUrl + '/' + oldSlug);
  await expect(page).toHaveURL(new RegExp(`/${newSlug}$`));

  const check = await adminApi();
  const pageAfter = await (await check.get(`/api/admin/v1/cms/pages/${pageId}`)).json();
  expect(pageAfter.summary.slug).toBe(newSlug);
  expect(pageAfter.summary.noindex).toBe(true);

  const draftResponse = await check.post(`/api/admin/v1/cms/pages/${pageId}/versions`, {
    data: {
      title: `Page UI E2E ${stamp}`,
      body_html: '<p>Texte de la page UI v2</p>',
      meta_title: null,
      meta_description: null,
    },
  });
  expect(draftResponse.status()).toBe(201);
  const draftId = (await draftResponse.json()).id as string;
  await check.dispose();

  await page.goto(`${E2E.apiUrl}/admin/content/pages/${pageId}`);
  await page.getByRole('button', { name: 'Publier' }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByRole('heading', { name: 'Publier cette version ?' })).toBeVisible();
  await dialog.getByRole('button', { name: 'Publier' }).click();
  await expect(page.getByTestId('cms-editor-message')).toContainText('Version publiée');

  const verify = await adminApi();
  const finalPage = await (await verify.get(`/api/admin/v1/cms/pages/${pageId}`)).json();
  expect(finalPage.versions).toHaveLength(2);
  expect(finalPage.summary.current_version_id).toBe(draftId);
  await verify.dispose();

  await page.goto(`${E2E.apiUrl}/admin/content/pages`);
  const termsRow = page.getByTestId('cms-page-row').filter({ hasText: 'Conditions générales de vente' });
  await termsRow.getByRole('link', { name: 'Réglages' }).click();
  await expect(page.locator('#cms-slug')).toHaveValue('legal/cgv');
});

adminTest('C1: a local title edit survives saving only the page settings', async ({ page }) => {
  const admin = await adminApi();
  const { storeId } = await storeContext();
  const stamp = Date.now();
  const oldSlug = `e2e-title-${stamp}`;
  const newSlug = `e2e-title-${stamp}-settings`;
  const created = await admin.post('/api/admin/v1/cms/pages', {
    data: { store_id: storeId, slug: oldSlug, title: `Titre initial ${stamp}`, body_html: '<p>Texte initial</p>' },
  });
  expect(created.status()).toBe(201);
  const detail = await created.json();
  const published = await admin.post(`/api/admin/v1/cms/pages/${detail.summary.id}/versions/${detail.versions[0].id}/publish`, {
    data: { expected_current_version_id: null },
  });
  expect(published.status()).toBe(200);
  await admin.dispose();

  await signInAdmin(page);
  await page.goto(`${E2E.apiUrl}/admin/content/pages/${detail.summary.id}`);
  const titleInput = page.locator('label:has-text("Titre de la page") input');
  await expect(titleInput).toHaveValue(`Titre initial ${stamp}`);
  await titleInput.fill('Titre local non enregistré');
  await page.locator('#cms-slug').fill(newSlug);
  await page.getByRole('button', { name: 'Enregistrer l’adresse et l’indexation' }).click();
  await expect(page.getByTestId('cms-editor-message')).toContainText('Adresse et indexation enregistrées');
  await expect(titleInput).toHaveValue('Titre local non enregistré');
});

adminTest('C1/C2: publishing the latest draft does not bring an older draft back', async ({ page }) => {
  const admin = await adminApi();
  const { storeId } = await storeContext();
  const stamp = Date.now();
  const slug = `e2e-old-draft-${stamp}`;
  const created = await admin.post('/api/admin/v1/cms/pages', {
    data: { store_id: storeId, slug, title: 'Version un', body_html: '<p>Version un</p>' },
  });
  expect(created.status()).toBe(201);
  const detail = await created.json();
  const pageId = detail.summary.id as string;
  const published = await admin.post(`/api/admin/v1/cms/pages/${pageId}/versions/${detail.versions[0].id}/publish`, {
    data: { expected_current_version_id: null },
  });
  expect(published.status()).toBe(200);
  const oldDraft = await admin.post(`/api/admin/v1/cms/pages/${pageId}/versions`, {
    data: { title: 'Ancien brouillon', body_html: '<p>Ancien brouillon</p>', meta_title: null, meta_description: null },
  });
  expect(oldDraft.status()).toBe(201);
  const latestDraft = await admin.post(`/api/admin/v1/cms/pages/${pageId}/versions`, {
    data: { title: 'Brouillon courant', body_html: '<p>Brouillon courant</p>', meta_title: null, meta_description: null },
  });
  expect(latestDraft.status()).toBe(201);
  const latestDraftId = (await latestDraft.json()).id as string;
  await admin.dispose();

  await signInAdmin(page);
  await page.goto(`${E2E.apiUrl}/admin/content/pages/${pageId}`);
  const titleInput = page.locator('label:has-text("Titre de la page") input');
  await expect(titleInput).toHaveValue('Brouillon courant');
  await page.getByRole('button', { name: 'Publier' }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByRole('heading', { name: 'Publier cette version ?' })).toBeVisible();
  await dialog.getByRole('button', { name: 'Publier' }).click();
  await expect(page.getByTestId('cms-editor-message')).toContainText('Version publiée');
  await expect(titleInput).toHaveValue('Brouillon courant');
  await expect(page.getByTestId('cms-version-row').filter({ hasText: 'Brouillon courant' })).toContainText('Courante');
  await expect(page.getByTestId('cms-version-row').filter({ hasText: 'Ancien brouillon' })).toContainText('Brouillon');
  // F5/reopening must restore the current publication, not the older draft still in history.
  await page.reload();
  await expect(titleInput).toHaveValue('Brouillon courant');

  const newer = await adminApi();
  const newerDraft = await newer.post(`/api/admin/v1/cms/pages/${pageId}/versions`, {
    data: {
      title: 'Nouveau brouillon',
      body_html: '<p>Nouveau brouillon</p>',
      meta_title: null,
      meta_description: null,
    },
  });
  expect(newerDraft.status()).toBe(201);
  await newer.dispose();
  await page.reload();
  await expect(titleInput).toHaveValue('Nouveau brouillon');
  await page.locator('#cms-slug').fill(`${slug}-newer`);
  await page.getByRole('button', { name: 'Enregistrer l’adresse et l’indexation' }).click();
  await expect(page.getByTestId('cms-editor-message')).toContainText(
    'Adresse et indexation enregistrées',
  );
  await page.reload();
  await expect(titleInput).toHaveValue('Nouveau brouillon');

  const verify = await adminApi();
  const finalPage = await (await verify.get(`/api/admin/v1/cms/pages/${pageId}`)).json();
  expect(finalPage.summary.current_version_id).toBe(latestDraftId);
  await verify.dispose();
});

adminTest('C1: renaming a draft does not announce a public 301', async ({ page }) => {
  const admin = await adminApi();
  const { storeId } = await storeContext();
  const stamp = Date.now();
  const slug = `e2e-draft-rename-${stamp}`;
  const created = await admin.post('/api/admin/v1/cms/pages', {
    data: {
      store_id: storeId,
      slug,
      title: 'Brouillon sans publication',
      body_html: '<p>Brouillon</p>',
    },
  });
  expect(created.status()).toBe(201);
  const detail = await created.json();
  await admin.dispose();

  await signInAdmin(page);
  await page.goto(`${E2E.apiUrl}/admin/content/pages/${detail.summary.id}`);
  const slugInput = page.locator('#cms-slug');
  await expect(slugInput).toHaveValue(slug);
  await expect(
    page.getByText('Le renommage d’une page non publiée ne crée pas de redirection publique.'),
  ).toBeVisible();
  await slugInput.fill(`${slug}-renamed`);
  await page.getByRole('button', { name: 'Enregistrer l’adresse et l’indexation' }).click();
  await expect(page.getByTestId('cms-editor-message')).toContainText(
    'Aucune redirection publique n’est créée avant la publication.',
  );
  const previousPath = await page.request.get(`${E2E.storeUrl}/${slug}`);
  expect(previousPath.status()).toBe(404);
});

adminTest('C1: the guarantee page exposes no editable merchant fields', async ({ page }) => {
  const admin = await adminApi();
  const { storeId } = await storeContext();
  const pages = await (await admin.get(`/api/admin/v1/cms/pages?store_id=${storeId}`)).json();
  const guarantee = (pages as { id: string; page_key?: string }[]).find((p) => p.page_key === 'legal_guarantees');
  expect(guarantee, 'guarantee page').toBeTruthy();
  await admin.dispose();

  await signInAdmin(page);
  await page.goto(`${E2E.apiUrl}/admin/content/pages/${guarantee!.id}`);
  await expect(page.getByText('La notice de garantie légale est affichée telle quelle')).toBeVisible();
  await expect(
    page.getByText('Un changement d’adresse crée automatiquement une redirection 301 depuis l’ancienne adresse.'),
  ).toBeVisible();
  await expect(page.locator('label:has-text("Titre de la page")')).toHaveCount(0);
  await expect(page.locator('gelyan-rich-text-editor')).toHaveCount(0);
});

test('C6: an operator sees only the name search label on messages', async ({ browser }) => {
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
  const page = await context.newPage();
  await page.goto(`${E2E.apiUrl}/admin/`);
  await page.locator('#admin-email').fill('ops@gelyan.local');
  await page.locator('#admin-password').fill('OperatorPassword!2026');
  await page.getByRole('button', { name: 'Se connecter' }).click();
  await expect(page).not.toHaveURL(/login/);
  await page.goto(`${E2E.apiUrl}/admin/messages`);
  const search = page.getByRole('search');
  await expect(search.getByText('Nom', { exact: true })).toBeVisible();
  await expect(page.getByText('Nom, adresse ou référence de commande')).toHaveCount(0);
  await context.close();
});

adminTest('C3: the seller information screen saves and the API keeps the new value', async ({ page }) => {
  await signInAdmin(page);
  await page.goto(`${E2E.apiUrl}/admin/settings/legal`);
  await page.getByLabel('Directeur de la publication', { exact: true }).fill('Léa E2E');
  await page.getByRole('button', { name: 'Enregistrer les informations légales' }).click();
  await expect(page.getByTestId('legal-info-message')).toContainText('Informations légales enregistrées');

  const admin = await adminApi();
  const { storeId } = await storeContext();
  const info = await (await admin.get(`/api/admin/v1/legal-info?store_id=${storeId}`)).json();
  expect(info.publication_director).toBe('Léa E2E');
  await admin.dispose();
});

test('C5: the demo storefront lets crawlers read noindex and serves no sitemap file', async ({ request }) => {
  const robots = await request.get('/robots.txt');
  expect(robots.status()).toBe(200);
  expect(await robots.text()).toBe('User-agent: *\nDisallow:\n');
  expect((await request.get('/sitemap.xml')).status()).toBe(404);
  expect((await request.get('/sitemap-00000000000000000000000000000000-1.xml')).status()).toBe(404);
  expect((await request.get('/sitemaps/sitemap-00000000000000000000000000000000-1.xml')).status()).toBe(404);
});

test('C5: demo legal pages, the guarantee and a free page carry noindex in raw SSR and DOM', async ({ page, request }) => {
  const admin = await adminApi();
  const { storeId } = await storeContext();
  const slug = `demo-noindex-${Date.now()}`;
  const created = await admin.post('/api/admin/v1/cms/pages', {
    data: { store_id: storeId, slug, title: 'Page libre noindex', body_html: '<p>Contenu libre</p>' },
  });
  expect(created.status()).toBe(201);
  const detail = await created.json();
  const published = await admin.post(`/api/admin/v1/cms/pages/${detail.summary.id}/versions/${detail.versions[0].id}/publish`, {
    data: { expected_current_version_id: null },
  });
  expect(published.status()).toBe(200);
  await admin.dispose();

  for (const path of ['/legal/mentions-legales', '/aide/garanties-legales', `/${slug}`]) {
    const raw = await request.get(path);
    expect(raw.status(), path).toBe(200);
    const html = await raw.text();
    const meta = html.match(/<meta[^>]*name="robots"[^>]*>/)?.[0] ?? '';
    expect(meta, `${path} raw SSR robot meta`).toContain('noindex');
    await page.goto(path);
    await expect(page.locator('meta[name="robots"]')).toHaveAttribute('content', /noindex/, { timeout: 10_000 });
  }
});

for (const viewport of VIEWPORTS) {
  test(`C7: axe WCAG 2.1 AA on a legal page and the contact form at ${viewport.width}`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await dismissCookieNotice(page);
    await page.goto('/legal/mentions-legales');
    await expect(page.getByRole('heading', { level: 1, name: 'Mentions légales' })).toBeVisible();
    await expectNoAxeViolations(page, `Mentions légales ${viewport.width}`);
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(viewport.width);

    await page.goto('/aide/contact');
    await expect(page.getByRole('heading', { name: 'Formulaire de contact' })).toBeVisible();
    await expectNoAxeViolations(page, `Contact ${viewport.width}`);
    await expect(page.getByRole('button', { name: 'Télécharger les coordonnées du médiateur' })).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(viewport.width);
    await page.getByRole('button', { name: 'Envoyer le message' }).click();
    await expect(page.getByRole('alert')).toContainText('Vérifiez les champs signalés');
    await expectNoAxeViolations(page, `Contact validation ${viewport.width}`);
  });
}

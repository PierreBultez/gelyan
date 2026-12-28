import { type ChildProcess, execFileSync, spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { type RequestListener, type Server, createServer, request as httpRequest } from 'node:http';
import { createServer as createTlsServer } from 'node:https';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

import { type APIRequestContext, type Browser, expect as baseExpect, type Page, request, test } from '@playwright/test';

import { CAP, PLAID } from '../support/catalog';
import { E2E, VIEWPORTS, adminApi, dismissCookieNotice, expectNoAxeViolations, storeContext } from '../support/env';

/**
 * Sprint P1.5b — the merchant's content on the storefront (`docs/specs/demo-storefront.md`, D6–D7):
 * - home page: three layouts, sections on / off / without an image, unknown layout, empty shop, one
 *   API failing; server HTML, no second API call, layout shift measured by the browser, also behind
 *   a TLS proxy and with late fonts;
 * - menu, home and « À porter avec » with the keyboard alone, axe at 375 and 1280 px;
 * - a change made in the Admin screens reaches the shop.
 */
test.describe.configure({ timeout: 120_000 });
const expect = baseExpect.configure({ timeout: 20_000 });

type Section = 'campaign' | 'departments' | 'new_products' | 'editorial';
const DEFAULT_ORDER: Section[] = ['campaign', 'departments', 'new_products', 'editorial'];
const PRODUCT = `/p/${PLAID.slug}`;
/** A throw is not worn: « À porter avec » is the title of the products sold by size (P1.5d). */
const LINKED = 'Va bien avec';

let api: APIRequestContext;
let shop: APIRequestContext;
let storeId = '';
let sourceId = '';
let targetId = '';
let targetName = '';
/** First department of the menu that has sub-categories. */
let department: { id: string; name: string; url: string; child: { name: string; url: string } };
let initial: { layout_key: string; sections: Record<Section, any> };
let content: Record<Section, any>;

async function picture(browser: Browser, width: number, height: number, colour: string): Promise<Buffer> {
  const page = await browser.newPage({ viewport: { width, height } });
  await page.setContent(`<body style="margin:0;height:100vh;background:linear-gradient(120deg,${colour},#c9b79c)">`);
  const buffer = await page.screenshot({ type: 'png' });
  await page.close();
  return buffer;
}

async function upload(name: string, buffer: Buffer): Promise<string> {
  const response = await api.post(`/api/admin/v1/stores/${storeId}/home/media`, {
    multipart: { file: { name: `${name}.png`, mimeType: 'image/png', buffer } },
  });
  expect(response.ok(), await response.text()).toBe(true);
  return (await response.json()).id;
}

async function saveHome(layoutKey: string, sections: Record<Section, any>): Promise<void> {
  const url = `/api/admin/v1/stores/${storeId}/home`;
  const { revision } = await (await api.get(url)).json();
  const response = await api.put(url, { data: { expected_revision: revision, layout_key: layoutKey, sections } });
  expect(response.ok(), await response.text()).toBe(true);
}

/** Same content with some sections off. */
const without = (...off: Section[]) =>
  Object.fromEntries(DEFAULT_ORDER.map((id) => [id, { ...content[id], enabled: !off.includes(id) }])) as Record<Section, any>;

const sectionsOf = (html: string) => [...html.matchAll(/data-section="([a-z_]+)"/g)].map((match) => match[1]);

/** The page as sent by the server, before any script. */
async function serverHtml(path = '/', origin = E2E.storeUrl) {
  const response = await shop.get(origin + path, { headers: { Accept: 'text/html' } });
  return { response, html: await response.text() };
}

interface Visit {
  page: Page;
  /** API calls made by the browser. */
  calls: string[];
  close: () => Promise<void>;
}

/** New visitor: empty cache, every image delayed so that a frame without a size would move the page. */
async function visit(
  browser: Browser,
  viewport: { width: number; height: number },
  url: string,
  fontDelay = 0,
  styleDelay = 0,
): Promise<Visit> {
  const context = await browser.newContext({
    viewport: { width: viewport.width, height: viewport.height },
    ignoreHTTPSErrors: true,
  });
  const page = await context.newPage();
  await dismissCookieNotice(page);
  await page.addInitScript(() => {
    const shifts: { value: number; nodes: string[] }[] = [];
    Object.assign(window, { shifts });
    new PerformanceObserver((list) => {
      for (const entry of list.getEntries() as any[]) {
        shifts.push({
          value: entry.value,
          nodes: entry.sources.map((s: any) => s.node?.outerHTML?.slice(0, 120) ?? String(s.node?.nodeName)),
        });
      }
    }).observe({ type: 'layout-shift', buffered: true });
  });
  const calls: string[] = [];
  page.on('request', (r) => {
    if (r.url().includes('/api/store/')) calls.push(new URL(r.url()).pathname);
  });
  await page.route('**/media/**', async (route) => {
    await new Promise((done) => setTimeout(done, 250));
    await route.continue().catch(() => undefined);
  });
  if (fontDelay) {
    await page.route('**/fonts/**', async (route) => {
      await new Promise((done) => setTimeout(done, fontDelay));
      await route.continue().catch(() => undefined);
    });
  }
  if (styleDelay) {
    await page.route('**/styles-*.css', async (route) => {
      await new Promise((done) => setTimeout(done, styleDelay));
      await route.continue().catch(() => undefined);
    });
  }
  await page.goto(url, { waitUntil: 'networkidle' });
  return { page, calls, close: () => context.close() };
}

/** Whole page scrolled, every lazy image loaded, then the shifts the browser reported. */
async function layoutShift(page: Page): Promise<{ total: number; shifts: unknown[] }> {
  return page.evaluate(async () => {
    for (let y = 0; y < document.documentElement.scrollHeight; y += 400) {
      window.scrollTo({ top: y, behavior: 'instant' });
      await new Promise((done) => setTimeout(done, 60));
    }
    const shown = [...document.images].filter((img) => img.checkVisibility());
    await Promise.all(shown.map((img) => img.complete || new Promise((done) => {
      img.addEventListener('load', done, { once: true });
      img.addEventListener('error', done, { once: true });
    })));
    await new Promise((done) => setTimeout(done, 150));
    window.scrollTo({ top: 0, behavior: 'instant' });
    const shifts = (window as any).shifts as { value: number }[];
    return { total: shifts.reduce((sum, shift) => sum + shift.value, 0), shifts };
  });
}

async function expectStable(page: Page, label: string): Promise<void> {
  const { total, shifts } = await layoutShift(page);
  test.info().annotations.push({ type: 'layout-shift', description: `${label}: ${total.toFixed(4)}` });
  expect(total, `layout shift on ${label}: ${JSON.stringify(shifts)}`).toBeLessThan(0.01);
}

async function expectReflow(page: Page): Promise<void> {
  expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(0);
}

/** Tab until `name` has the focus: reachable without a mouse, with a visible focus. */
async function tabTo(page: Page, name: string | RegExp): Promise<void> {
  for (let step = 0; step < 90; step += 1) {
    await page.keyboard.press('Tab');
    const focused = await page.evaluate(() => {
      const el = document.activeElement as HTMLElement | null;
      // The ring of a product title is drawn around its card.
      const ringed = el?.closest('.kp-card__title') ? el.closest('.kp-card') : el;
      const style = ringed && getComputedStyle(ringed);
      return {
        name: (el?.getAttribute('aria-label') ?? el?.textContent ?? '').replace(/\s+/g, ' ').trim(),
        outlined: !!style && style.outlineStyle !== 'none' && parseFloat(style.outlineWidth) > 0,
      };
    });
    if (typeof name === 'string' ? focused.name === name : name.test(focused.name)) {
      expect(focused.outlined, `visible focus on ${focused.name}`).toBe(true);
      return;
    }
  }
  throw new Error(`« ${name} » is not reachable with Tab`);
}

/** The Admin test hides the department: every other test needs it in the menu. */
async function showDepartment(): Promise<void> {
  const response = await api.patch(`/api/admin/v1/categories/${department.id}`, {
    data: { store_id: storeId, include_in_menu: true },
  });
  expect(response.ok(), await response.text()).toBe(true);
}

/** New images: a save removes the ones it no longer uses. */
async function withImages(browser: Browser): Promise<Record<Section, any>> {
  const [wide_media_id, mobile_media_id, media_id] = [
    await upload('large', await picture(browser, 1500, 1000, '#46505a')),
    await upload('mobile', await picture(browser, 800, 1000, '#1e4d3a')),
    await upload('bandeau', await picture(browser, 1680, 720, '#5b3a29')),
  ];
  return {
    ...content,
    campaign: { ...content.campaign, wide_media_id, mobile_media_id },
    editorial: { ...content.editorial, media_id },
  };
}

test.beforeAll(async ({ browser }) => {
  api = await adminApi();
  shop = await request.newContext();
  ({ storeId } = await storeContext());
  initial = await (await api.get(`/api/admin/v1/stores/${storeId}/home`)).json();
  const tree = await (await api.get(`/api/admin/v1/categories/tree?store_id=${storeId}`)).json();
  const shown = (c: any) => c.is_active && c.include_in_menu;
  const parent = tree.roots[0].children.find((c: any) => shown(c) && c.children.some(shown));
  const child = parent.children.find(shown);
  department = {
    id: parent.id,
    name: parent.name,
    url: `/c/${parent.canonical_path}`,
    child: { name: child.name, url: `/c/${child.canonical_path}` },
  };
  const bySku = async (sku: string) =>
    (await (await api.get(`/api/admin/v1/products?q=${sku}`)).json()).items.find((p: any) => p.sku === sku);
  sourceId = (await bySku(PLAID.sku)).id;
  // The demo shop links products of its own.
  await api.put(`/api/admin/v1/products/${sourceId}/links`, { data: { linked_product_ids: [] } });
  const target = await bySku(CAP.sku);
  [targetId, targetName] = [target.id, target.name];
  await api.put(`/api/admin/v1/products/${targetId}/links`, { data: { linked_product_ids: [] } });

  content = {
    campaign: {
      enabled: true,
      wide_media_id: null,
      mobile_media_id: null,
      alt: 'Dégradé gris',
      overline: 'Automne-hiver',
      title: 'Taillé pour le froid',
      text: 'Des pièces épaisses, cousues pour durer dix hivers.',
      links: [
        { label: 'Voir la collection', path: department.url },
        { label: 'Un libellé de lien particulièrement long pour un téléphone', path: department.child.url },
      ],
    },
    departments: { enabled: true },
    new_products: { enabled: true, title: 'Nouveautés', count: 4 },
    editorial: {
      enabled: true,
      media_id: null,
      alt: 'Dégradé brun',
      title: 'Notre atelier',
      text: 'Chaque pièce est cousue à la main.',
      link: { label: 'Lire la suite', path: department.url },
    },
  };
  content = await withImages(browser);
});

test.afterAll(async () => {
  // The images of the previous content were removed by the first save: only its texts come back.
  const { campaign, editorial, ...rest } = initial.sections;
  await saveHome(initial.layout_key, {
    ...rest,
    campaign: { ...campaign, wide_media_id: null, mobile_media_id: null },
    editorial: { ...editorial, media_id: null },
  } as Record<Section, any>);
  await api.put(`/api/admin/v1/products/${sourceId}/links`, { data: { linked_product_ids: [] } });
  await showDepartment();
  await api.dispose();
  await shop.dispose();
});

for (const [layout, order] of [
  ['campaign', DEFAULT_ORDER],
  ['catalogue', ['new_products', 'departments', 'campaign', 'editorial']],
  ['story', ['campaign', 'editorial', 'departments', 'new_products']],
  ['autre-theme', DEFAULT_ORDER],
] as [string, Section[]][]) {
  test(`home, layout ${layout}: server HTML, one h1, stable, accessible, no second call`, async ({ browser }) => {
    await saveHome(layout, content);
    const { response, html } = await serverHtml();
    expect(response.status()).toBe(200);
    expect(response.headers()['set-cookie']).toBeUndefined();
    expect(sectionsOf(html)).toEqual(order);
    for (const viewport of VIEWPORTS) {
      const { page, calls, close } = await visit(browser, viewport, E2E.storeUrl);
      const label = `home ${layout} ${viewport.name}`;
      const h1 = page.getByRole('heading', { level: 1 });
      await expect(h1).toHaveCount(1);
      await expect(page.locator('[data-section]').first().getByRole('heading', { level: 1 })).toHaveCount(1);
      await expectStable(page, label);
      expect(calls.filter((path) => /\/(home|bootstrap)$/.test(path)), label).toEqual([]);
      if (layout !== 'catalogue') {
        const shown = await page.locator('[data-section=campaign] img').evaluate((img: HTMLImageElement) => ({
          ratio: img.naturalWidth / img.naturalHeight, priority: img.fetchPriority, loading: img.loading,
        }));
        expect(shown.ratio).toBeCloseTo(viewport.width < 640 ? 4 / 5 : 3 / 2, 1);
        expect([shown.priority, shown.loading]).toEqual(['high', 'eager']);
      }
      await expectReflow(page);
      await expectNoAxeViolations(page, label);
      await close();
    }
  });
}

test('/home needs neither cookie nor cart token, and sets none', async () => {
  const response = await shop.get(`${E2E.storeUrl}/api/store/v1/home`);
  expect(response.status()).toBe(200);
  expect(response.headers()['set-cookie']).toBeUndefined();
  expect(response.headers()['cache-control']).toContain('public');
});

test('home: each section off, then every section without an image', async ({ browser }) => {
  for (const off of DEFAULT_ORDER) {
    await saveHome('campaign', without(off));
    const { html } = await serverHtml();
    expect(sectionsOf(html), `without ${off}`).toEqual(DEFAULT_ORDER.filter((id) => id !== off));
    for (const viewport of VIEWPORTS) {
      const { page, close } = await visit(browser, viewport, E2E.storeUrl);
      await expect(page.getByRole('heading', { level: 1 })).toHaveCount(1);
      await expectStable(page, `home without ${off} ${viewport.name}`);
      await close();
    }
  }
  const bare = {
    ...content,
    campaign: { ...content.campaign, wide_media_id: null, mobile_media_id: null },
    editorial: { ...content.editorial, media_id: null },
  };
  await saveHome('campaign', bare);
  for (const viewport of VIEWPORTS) {
    const { page, close } = await visit(browser, viewport, E2E.storeUrl);
    await expect(page.locator('[data-section=campaign] img, [data-section=editorial] img')).toHaveCount(0);
    await expect(page.getByRole('heading', { level: 1, name: 'Taillé pour le froid' })).toBeVisible();
    await expectStable(page, `home without images ${viewport.name}`);
    await expectNoAxeViolations(page, `home without images ${viewport.name}`);
    await close();
  }
  // Every other test shows the same page, alone or in the whole file.
  content = await withImages(browser);
});

test('home: a mobile image alone is not downloaded on a computer', async ({ browser }) => {
  await saveHome('campaign', { ...content, campaign: { ...content.campaign, wide_media_id: null } });
  const { html } = await serverHtml();
  const preload = html.match(/<link[^>]*as="image"[^>]*>/g) ?? [];
  expect(preload).toHaveLength(1);
  expect(preload[0]).toContain('media="(max-width: 39.99rem)"');
  for (const viewport of VIEWPORTS) {
    const { page, close } = await visit(browser, viewport, E2E.storeUrl);
    const phone = viewport.width < 640;
    const image = page.locator('[data-section=campaign] img');
    await expect(image).toBeVisible({ visible: phone });
    const source = await image.evaluate((img: HTMLImageElement) => img.currentSrc);
    expect(source).toMatch(phone ? /\/media\// : /^data:|^$/);
    await expectStable(page, `mobile image alone ${viewport.name}`);
    await close();
  }
  content = await withImages(browser);
});

test('home and product: late fonts do not move the page', async ({ browser }) => {
  await saveHome('campaign', content);
  for (const path of ['/', PRODUCT]) {
    const { page, close } = await visit(browser, VIEWPORTS[0], E2E.storeUrl + path, 1_500);
    const { total, shifts } = await layoutShift(page);
    test.info().annotations.push({ type: 'layout-shift', description: `late fonts ${path}: ${total.toFixed(4)}` });
    // The « good » threshold is 0.1 for a whole visit.
    expect(total, JSON.stringify(shifts)).toBeLessThan(0.05);
    await close();
  }
});

test('home and product: nothing is drawn before the fonts are declared', async ({ browser }) => {
  await saveHome('campaign', content);
  for (const path of ['/', PRODUCT]) {
    const { page, close } = await visit(browser, VIEWPORTS[0], E2E.storeUrl + path, 0, 400);
    // A first image without the style sheet uses the system fonts, then moves.
    const early = await page.evaluate(() => {
      const paint = performance.getEntriesByName('first-contentful-paint')[0]!.startTime;
      const sheet = performance.getEntriesByType('resource').find((entry) => /styles-.*\.css$/.test(entry.name)) as PerformanceResourceTiming;
      return paint < sheet.responseEnd;
    });
    expect(early, path).toBe(false);
    await expectStable(page, `late style sheet ${path}`);
    await close();
  }
});

test('home: « Back » from a product finds the reading position again', async ({ browser }) => {
  await saveHome('campaign', content);
  for (const viewport of VIEWPORTS) {
    const { page, close } = await visit(browser, viewport, E2E.storeUrl);
    const link = page.locator('[data-section=new_products] .kp-card__title a').last();
    const path = await link.getAttribute('href');
    await link.scrollIntoViewIfNeeded();
    const before = await page.evaluate(() => window.scrollY);
    expect(before).toBeGreaterThan(300);
    await link.click();
    await expect(page).toHaveURL(new RegExp(`${path!.replace('?', '\\?')}$`));
    await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
    await page.goBack({ waitUntil: 'networkidle' });
    await expect(link).toBeInViewport();
    expect(Math.abs((await page.evaluate(() => window.scrollY)) - before)).toBeLessThan(5);
    await close();
  }
});

test('phone width with a mouse: an entry under an open list opens its page', async ({ page }) => {
  await dismissCookieNotice(page);
  await page.setViewportSize(VIEWPORTS[0]);
  await page.goto('/', { waitUntil: 'networkidle' });
  await page.getByRole('button', { name: 'Ouvrir le menu' }).click();
  const nav = page.getByRole('navigation', { name: 'Navigation principale (mobile)' });
  await nav.getByRole('button', { name: `Sous-catégories : ${department.name}` }).click();
  await expect(nav.getByRole('link', { name: department.child.name })).toBeVisible();
  const next = nav.locator('.kp-nav__item').filter({ hasNot: page.getByRole('link', { name: department.name, exact: true }) }).last().getByRole('link').first();
  const url = await next.getAttribute('href');
  const box = (await next.boundingBox())!;
  await page.mouse.move(box.x + 20, box.y + box.height / 2);
  await page.mouse.down();
  await page.waitForTimeout(100);
  await page.mouse.up();
  await expect(page).toHaveURL(E2E.storeUrl + url);
});

test('home: a band without a text leaves phones, unless it is alone', async ({ browser }) => {
  const image = await upload('bandeau', await picture(browser, 1680, 720, '#5b3a29'));
  const editorial = { ...content.editorial, media_id: image, text: '' };
  await saveHome('story', { ...without('campaign'), editorial });
  for (const viewport of VIEWPORTS) {
    const { page, close } = await visit(browser, viewport, E2E.storeUrl);
    const phone = viewport.width < 640;
    await expect(page.locator('[data-section=editorial]')).toBeVisible({ visible: !phone });
    const h1 = page.getByRole('heading', { level: 1 });
    await expect(h1).toHaveCount(1);
    await expect(h1).toHaveText(phone ? 'Rayons' : 'Notre atelier');
    await expectNoAxeViolations(page, `leading band ${viewport.name}`);
    await close();
  }
  await saveHome('story', { ...without('campaign', 'departments', 'new_products'), editorial });
  const { page, close } = await visit(browser, VIEWPORTS[0], E2E.storeUrl);
  await expect(page.locator('[data-section=editorial]')).toBeVisible();
  await close();
  content = await withImages(browser);
});

test('home: a shop without content shows its name and its new products', async ({ browser }) => {
  await saveHome('campaign', without(...DEFAULT_ORDER));
  const { store_name: name } = await (await shop.get(`${E2E.apiUrl}/api/store/v1/home`)).json();
  const { html } = await serverHtml();
  expect(html).toContain(name);
  for (const viewport of VIEWPORTS) {
    const { page, close } = await visit(browser, viewport, E2E.storeUrl);
    await expect(page.getByRole('heading', { level: 1 })).toHaveText(name);
    await expect(page.locator('[data-section=new_products] kp-product-card').first()).toBeVisible();
    await expect(page.locator('[data-section]')).toHaveCount(1);
    await expectStable(page, `empty home ${viewport.name}`);
    await expectNoAxeViolations(page, `empty home ${viewport.name}`);
    await close();
  }
});

test('desktop with the keyboard alone: menu, Escape, home links', async ({ page }) => {
  await saveHome('campaign', content);
  await dismissCookieNotice(page);
  await page.setViewportSize(VIEWPORTS[1]);
  await page.goto('/', { waitUntil: 'networkidle' });
  const nav = page.getByRole('navigation', { name: 'Navigation principale', exact: true });
  const toggle = nav.getByRole('button', { name: `Sous-catégories : ${department.name}` });
  const child = nav.getByRole('link', { name: department.child.name });

  // Nothing opens on hover.
  await nav.getByRole('link', { name: department.name, exact: true }).hover();
  await expect(child).toBeHidden();

  await tabTo(page, department.name);
  await tabTo(page, `Sous-catégories : ${department.name}`);
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  await page.keyboard.press('Enter');
  await expect(toggle).toHaveAttribute('aria-expanded', 'true');
  await expect(child).toBeVisible();
  await expectNoAxeViolations(page, 'open sub-categories 1280');
  await page.keyboard.press('Tab');
  await expect(child).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(child).toBeHidden();
  await expect(toggle).toBeFocused();

  // Leaving the list closes it.
  await page.keyboard.press('Space');
  await expect(child).toBeVisible();
  await page.keyboard.press('Shift+Tab');
  await page.keyboard.press('Shift+Tab');
  await expect(child).toBeHidden();

  await tabTo(page, `Sous-catégories : ${department.name}`);
  await page.keyboard.press('Enter');
  await expect(child).toBeVisible();
  await page.keyboard.press('Tab');
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(E2E.storeUrl + department.child.url);
  await expect(child).toBeHidden();

  // The department link opens its page.
  await page.goto('/', { waitUntil: 'networkidle' });
  await tabTo(page, department.name);
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(E2E.storeUrl + department.url);

  // Campaign, department tile, product and band, in the order of the page.
  await page.goto('/', { waitUntil: 'networkidle' });
  for (const id of DEFAULT_ORDER) {
    const link = page.locator(`[data-section=${id}] ${id === 'new_products' ? '.kp-card__title ' : ''}a`).first();
    await tabTo(page, (await link.textContent())!.replace(/\s+/g, ' ').trim());
    await expect(link).toBeFocused();
  }
});

test('phone with the keyboard alone: sub-categories, Escape level by level', async ({ page }) => {
  await dismissCookieNotice(page);
  await page.setViewportSize(VIEWPORTS[0]);
  await page.goto('/', { waitUntil: 'networkidle' });
  await tabTo(page, 'Ouvrir le menu');
  await page.keyboard.press('Enter');
  const nav = page.getByRole('navigation', { name: 'Navigation principale (mobile)' });
  await tabTo(page, `Sous-catégories : ${department.name}`);
  await page.keyboard.press('Enter');
  const child = nav.getByRole('link', { name: department.child.name });
  await expect(child).toBeVisible();
  await expectReflow(page);
  await expectNoAxeViolations(page, 'open mobile sub-categories 375');
  for (const target of await nav.locator('a:visible, button:visible').all()) {
    const box = (await target.boundingBox())!;
    expect(Math.min(box.width, box.height), await target.innerText()).toBeGreaterThanOrEqual(44);
  }
  await page.keyboard.press('Tab');
  await page.keyboard.press('Escape');
  await expect(child).toBeHidden();
  await expect(nav.getByRole('button', { name: `Sous-catégories : ${department.name}` })).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(nav).toBeHidden();
  await expect(page.getByRole('button', { name: 'Ouvrir le menu' })).toBeFocused();

  await page.keyboard.press('Enter');
  await tabTo(page, `Sous-catégories : ${department.name}`);
  await page.keyboard.press('Enter');
  await expect(child).toBeVisible();
  await page.keyboard.press('Tab');
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(E2E.storeUrl + department.child.url);
  await expect(nav).toBeHidden();
});

test('linked products: keyboard, axe and stable layout at both widths', async ({ browser }) => {
  const put = await api.put(`/api/admin/v1/products/${sourceId}/links`, { data: { linked_product_ids: [targetId] } });
  expect(put.ok(), await put.text()).toBe(true);
  expect((await serverHtml(PRODUCT)).html).toContain(LINKED);
  for (const viewport of VIEWPORTS) {
    const { page, close } = await visit(browser, viewport, E2E.storeUrl + PRODUCT);
    const section = page.getByRole('region', { name: LINKED });
    await expect(section.getByRole('link', { name: targetName })).toBeVisible();
    await expectStable(page, `linked products ${viewport.name}`);
    await expectReflow(page);
    await expectNoAxeViolations(page, `linked products ${viewport.name}`);
    await tabTo(page, new RegExp(`^${targetName}`));
    await expect(section.locator(':focus')).toHaveCount(1);
    await page.keyboard.press('Enter');
    await expect(page.getByRole('heading', { level: 1, name: targetName })).toBeFocused();
    await expect(section).toBeHidden();
    await close();
  }
  await api.put(`/api/admin/v1/products/${sourceId}/links`, { data: { linked_product_ids: [] } });
  expect((await serverHtml(PRODUCT)).html).not.toContain(LINKED);
});

test('what the merchant changes in the Admin is what the visitor sees', async ({ page, browser }) => {
  await saveHome('campaign', content);
  await page.context().addCookies((await api.storageState()).cookies);

  // Layout.
  expect(sectionsOf((await serverHtml()).html)).toEqual(DEFAULT_ORDER);
  await page.goto(`${E2E.apiUrl}/admin/content/home`);
  await page.getByRole('radio', { name: /Catalogue/ }).check();
  await page.getByRole('button', { name: 'Enregistrer', exact: true }).click();
  await expect(page.getByText("Page d'accueil enregistrée.")).toBeVisible();
  expect(sectionsOf((await serverHtml()).html)).toEqual(['new_products', 'departments', 'campaign', 'editorial']);

  // Linked product.
  await page.goto(`${E2E.apiUrl}/admin/products/${sourceId}`);
  const card = page.getByRole('region', { name: 'À porter avec' });
  await card.getByRole('searchbox', { name: 'Ajouter un produit' }).fill(CAP.sku);
  await card.getByRole('button', { name: `Ajouter ${targetName}` }).click();
  await expect(card.getByTestId('product-link')).toHaveCount(1);
  const shopper = await visit(browser, VIEWPORTS[1], E2E.storeUrl + PRODUCT);
  await expect(shopper.page.getByRole('region', { name: LINKED }).getByRole('link', { name: targetName })).toBeVisible();
  await shopper.close();

  // Hidden category: header, mobile menu, footer, 404 page and home tiles.
  const link = `href="${department.url}"`;
  expect((await serverHtml('/page-absente')).html).toContain(link);
  await page.goto(`${E2E.apiUrl}/admin/categories`);
  await page.getByRole('button', { name: department.name, exact: true }).click();
  await page.getByRole('switch', { name: 'Afficher dans le menu de la boutique' }).click();
  await page.getByRole('button', { name: /^Enregistrer/ }).click();
  await expect.poll(async () => {
    const bootstrap = await (await shop.get(`${E2E.apiUrl}/api/store/v1/bootstrap`)).json();
    return bootstrap.main_menu.map((entry: any) => entry.label);
  }).not.toContain(department.name);
  expect((await serverHtml('/page-absente')).html).not.toContain(link);
  const phone = await visit(browser, VIEWPORTS[0], E2E.storeUrl);
  await phone.page.getByRole('button', { name: 'Ouvrir le menu' }).click();
  await expect(phone.page.getByRole('navigation', { name: 'Navigation principale (mobile)' }).getByRole('link').first()).toBeVisible();
  await expect(phone.page.getByRole('link', { name: department.child.name })).toHaveCount(0);
  await expect(phone.page.getByRole('contentinfo').getByRole('link', { name: department.name, exact: true })).toHaveCount(0);
  await expect(phone.page.locator('[data-section=departments]').getByRole('link', { name: department.name })).toHaveCount(0);
  await phone.close();
  await showDepartment();
});

test('behind a TLS proxy: no second call, stable', async ({ browser }) => {
  await saveHome('campaign', content);
  const SSR_PORT = 4392;
  const dir = mkdtempSync(join(tmpdir(), 'gelyan-tls-'));
  const [key, cert] = [join(dir, 'key.pem'), join(dir, 'cert.pem')];
  execFileSync('openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1', '-subj', '/CN=localhost',
    '-keyout', key, '-out', cert], { stdio: 'ignore' });
  const forward: RequestListener = (req, res) => {
    const upstream = httpRequest(
      { host: '127.0.0.1', port: SSR_PORT, path: req.url, method: req.method, headers: { ...req.headers, 'x-forwarded-proto': 'https' } },
      (reply) => {
        res.writeHead(reply.statusCode ?? 502, reply.headers);
        reply.pipe(res);
      },
    );
    upstream.on('error', () => res.writeHead(502).end());
    req.pipe(upstream);
  };
  const proxy = createTlsServer({ key: readFileSync(key), cert: readFileSync(cert) }, forward);
  const server = spawn('node', [resolve(__dirname, '../../dist/storefront-angular/server/server.mjs')], {
    env: { ...process.env, PORT: String(SSR_PORT), GELYAN_API_INTERNAL_URL: E2E.apiUrl, GELYAN_SSR_TRUST_FORWARDED_FOR: 'true' },
    stdio: 'ignore',
  });
  try {
    await new Promise<void>((done) => proxy.listen(0, '127.0.0.1', done));
    const origin = `https://127.0.0.1:${(proxy.address() as { port: number }).port}`;
    await expect(async () => {
      expect((await fetch(`http://127.0.0.1:${SSR_PORT}/favicon.svg`)).ok).toBe(true);
    }).toPass({ timeout: 20_000 });
    for (const path of ['/', PRODUCT]) {
      for (const viewport of VIEWPORTS) {
        const { page, calls, close } = await visit(browser, viewport, origin + path);
        expect(calls.filter((call) => /\/(home|bootstrap|resolve)$/.test(call)), path).toEqual([]);
        await expectStable(page, `TLS ${path} ${viewport.name}`);
        await close();
      }
    }
  } finally {
    server.kill('SIGTERM');
    proxy.closeAllConnections();
    proxy.close();
    rmSync(dir, { recursive: true });
  }
});

test.describe('one public endpoint down', () => {
  const SSR_PORT = 4391;
  let down = '';
  let front: Server;
  let server: ChildProcess;

  test.beforeAll(async () => {
    // The real API behind a relay that answers 503 for `down`.
    front = createServer((req, res) => {
      if (down && req.url?.startsWith(down)) {
        res.writeHead(503, { 'content-type': 'application/problem+json' }).end('{"status":503}');
        return;
      }
      const upstream = httpRequest(
        { host: '127.0.0.1', port: E2E.apiPort, path: req.url, method: req.method, headers: req.headers },
        (reply) => {
          res.writeHead(reply.statusCode ?? 502, reply.headers);
          reply.pipe(res);
        },
      );
      upstream.on('error', () => res.writeHead(502).end());
      req.pipe(upstream);
    });
    await new Promise<void>((done) => front.listen(0, '127.0.0.1', done));
    const { port } = front.address() as { port: number };
    server = spawn('node', [resolve(__dirname, '../../dist/storefront-angular/server/server.mjs')], {
      env: { ...process.env, PORT: String(SSR_PORT), GELYAN_API_INTERNAL_URL: `http://127.0.0.1:${port}` },
      stdio: 'ignore',
    });
    await expect(async () => {
      expect((await fetch(`http://127.0.0.1:${SSR_PORT}/favicon.svg`)).ok).toBe(true);
    }).toPass({ timeout: 20_000 });
  });

  test.afterAll(() => {
    server?.kill('SIGTERM');
    front?.close();
  });

  for (const endpoint of ['home', 'bootstrap']) {
    test(`/${endpoint} down: the home page stays usable and is not cached`, async ({ browser }) => {
      down = `/api/store/v1/${endpoint}`;
      const origin = `http://127.0.0.1:${SSR_PORT}`;
      const { response } = await serverHtml('/', origin);
      expect(response.status()).toBe(200);
      expect(response.headers()['cache-control']).toBe('no-store');
      for (const viewport of VIEWPORTS) {
        const { page, close } = await visit(browser, viewport, origin);
        await expect(page.getByRole('heading', { level: 1 })).toHaveCount(1);
        await expectReflow(page);
        await expectNoAxeViolations(page, `/${endpoint} down ${viewport.name}`);
        if (endpoint === 'bootstrap') {
          const footer = page.getByRole('contentinfo');
          await expect(footer).not.toContainText(/TVA|TTC/);
          await expect(footer).not.toContainText('Kopang');
        }
        await page.getByRole('main').getByRole('link').first().click();
        await expect(page).not.toHaveURL(`${origin}/`);
        await close();
      }
    });
  }
});

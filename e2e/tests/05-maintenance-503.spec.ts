import { type ChildProcess, spawn } from 'node:child_process';
import { resolve } from 'node:path';

import { expect, test } from '@playwright/test';

import { DEPARTMENT } from '../support/catalog';
import { VIEWPORTS, expectNoAxeViolations } from '../support/env';

/**
 * A second SSR server whose internal API origin is unreachable (port 9, discard): every document
 * navigation must get the static maintenance page (HTTP 503 + Retry-After, no JS, no request).
 */
const DOWN_PORT = 4390;
/** The same page served by a demo shop. */
const DEMO_DOWN_PORT = 4391;
const BANNER = 'Kopang est une marque fictive.';
let servers: ChildProcess[] = [];

test.beforeAll(async () => {
  servers = [[DOWN_PORT, 'false'], [DEMO_DOWN_PORT, 'true']].map(([port, demo]) =>
    spawn('node', [resolve(__dirname, '../../dist/storefront-angular/server/server.mjs')], {
      env: {
        ...process.env, PORT: String(port), GELYAN_DEMO_MODE: String(demo), GELYAN_API_INTERNAL_URL: 'http://127.0.0.1:9',
      },
      stdio: 'ignore',
    }),
  );
  await expect(async () => {
    for (const port of [DOWN_PORT, DEMO_DOWN_PORT]) {
      expect((await fetch(`http://127.0.0.1:${port}/favicon.svg`)).ok).toBe(true);
    }
  }).toPass({ timeout: 20_000 });
});

test.afterAll(() => {
  for (const server of servers) server.kill('SIGTERM');
});

test('API down: HTML navigations get the static 503 page with Retry-After; the API proxy answers RFC 9457', async ({ request }) => {
  const html = await request.get(`http://127.0.0.1:${DOWN_PORT}/c/${DEPARTMENT.slug}`, { headers: { Accept: 'text/html' } });
  expect(html.status()).toBe(503);
  expect(html.headers()['retry-after']).toBe('120');
  expect(html.headers()['cache-control']).toBe('no-store');
  const body = await html.text();
  expect(body).toContain('La boutique revient vite');
  expect(body, 'a real shop never carries the name of the demo').not.toMatch(/kopang/i);
  expect(html.headers()['x-robots-tag']).toBeUndefined();
  expect(body).not.toMatch(/<script|<link[^>]+stylesheet|https?:\/\/(?!schema)/i);

  const api = await request.get(`http://127.0.0.1:${DOWN_PORT}/api/store/v1/bootstrap`);
  expect(api.status()).toBe(503);
  expect((await api.json()).type).toBe('urn:gelyan:error:service_unavailable');
});

for (const viewport of VIEWPORTS) {
  test(`503 page makes no network request and passes axe at ${viewport.name}`, async ({ page }) => {
    await page.setViewportSize({ width: viewport.width, height: viewport.height });
    const requests: string[] = [];
    page.on('request', (r) => requests.push(r.url()));
    const response = await page.goto(`http://127.0.0.1:${DOWN_PORT}/`);
    expect(response?.status()).toBe(503);
    await expect(page.getByRole('heading', { level: 1, name: 'La boutique revient vite' })).toBeVisible();
    expect(requests).toEqual([`http://127.0.0.1:${DOWN_PORT}/`]);
    await expectNoAxeViolations(page, `503 ${viewport.name}`);
  });
}

for (const viewport of VIEWPORTS) {
  test(`503 page of a demo shop: banner, noindex and axe at ${viewport.name}`, async ({ page }) => {
    await page.setViewportSize({ width: viewport.width, height: viewport.height });
    const response = await page.goto(`http://127.0.0.1:${DEMO_DOWN_PORT}/`);
    expect(response?.status()).toBe(503);
    expect(response?.headers()['x-robots-tag']).toBe('noindex');
    await expect(page.getByRole('note', { name: 'Boutique de démonstration' })).toContainText(BANNER);
    await expect(page.locator('meta[name=robots]')).toHaveAttribute('content', 'noindex');
    const gap = await page.evaluate(() => {
      const bottom = document.querySelector('header')!.getBoundingClientRect().bottom;
      return document.querySelector('main .cols')!.getBoundingClientRect().top - bottom;
    });
    expect(gap, 'space between the header and the content').toBeGreaterThanOrEqual(32);
    expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
    await expectNoAxeViolations(page, `503 demo ${viewport.name}`);
  });
}

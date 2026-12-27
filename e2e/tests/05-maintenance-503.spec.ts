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
let server: ChildProcess;

test.beforeAll(async () => {
  server = spawn('node', [resolve(__dirname, '../../dist/storefront-angular/server/server.mjs')], {
    env: { ...process.env, PORT: String(DOWN_PORT), GELYAN_API_INTERNAL_URL: 'http://127.0.0.1:9' },
    stdio: 'ignore',
  });
  await expect(async () => {
    const res = await fetch(`http://127.0.0.1:${DOWN_PORT}/favicon.svg`);
    expect(res.ok).toBe(true);
  }).toPass({ timeout: 20_000 });
});

test.afterAll(() => {
  server?.kill('SIGTERM');
});

test('API down: HTML navigations get the static 503 page with Retry-After; the API proxy answers RFC 9457', async ({ request }) => {
  const html = await request.get(`http://127.0.0.1:${DOWN_PORT}/c/${DEPARTMENT.slug}`, { headers: { Accept: 'text/html' } });
  expect(html.status()).toBe(503);
  expect(html.headers()['retry-after']).toBe('120');
  expect(html.headers()['cache-control']).toBe('no-store');
  const body = await html.text();
  expect(body).toContain('La boutique revient vite');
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

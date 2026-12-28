import { type ChildProcess, spawn } from 'node:child_process';
import { type Server, createServer, request as httpRequest } from 'node:http';
import type { AddressInfo } from 'node:net';
import { resolve } from 'node:path';

import { expect, test } from '@playwright/test';

import { DEPARTMENT, HOODIE } from '../support/catalog';
import { E2E, VIEWPORTS } from '../support/env';

/**
 * Sprint P1.5d — the theme under a real shop, and a demo that never passes for one
 * (docs/specs/demo-storefront.md §7, rules « Names » and « Demo safety »).
 *
 * Two storefront servers read the API of the suite through a relay. The first is the shop « Boutique
 * Dupont »: the relay turns the demo off and renames the merchant's own texts, so any « Kopang » still
 * on a page comes from the theme. The second is a demo whose `/bootstrap` fails.
 */
const REAL = 'http://127.0.0.1:4393';
const DEMO = 'http://127.0.0.1:4394';
const PAGES: [path: string, status: number][] = [
  ['/', 200], [`/c/${DEPARTMENT.slug}`, 200], [`/p/${HOODIE.slug}`, 200], ['/legal/mentions-legales', 200],
  ['/legal/cookies', 200], ['/aide/contact', 200], ['/cart', 200], ['/compte/connexion', 200], ['/page-inexistante', 404],
];

let relay: Server;
const servers: ChildProcess[] = [];

test.beforeAll(async () => {
  relay = createServer((req, res) => {
    const demo = req.url!.startsWith('/demo/');
    const path = req.url!.replace(/^\/demo/, '');
    if (demo && path.startsWith('/api/store/v1/bootstrap')) {
      res.writeHead(503, { 'content-type': 'application/problem+json' }).end('{"status":503}');
      return;
    }
    const upstream = httpRequest(
      { host: '127.0.0.1', port: E2E.apiPort, path, method: req.method, headers: { ...req.headers, 'accept-encoding': 'identity' } },
      (reply) => {
        const chunks: Buffer[] = [];
        reply.on('data', (chunk: Buffer) => chunks.push(chunk));
        reply.on('end', () => {
          let body: Buffer = Buffer.concat(chunks);
          if (!demo && String(reply.headers['content-type']).includes('json')) {
            let text = body.toString('utf8').replace(/kopang/gi, 'Dupont');
            if (path.startsWith('/api/store/v1/bootstrap') && reply.statusCode === 200) {
              text = JSON.stringify({ ...JSON.parse(text), demo_mode: false, store_name: 'Boutique Dupont' });
            }
            body = Buffer.from(text);
          }
          const { 'content-length': _length, 'transfer-encoding': _chunked, ...headers } = reply.headers;
          res.writeHead(reply.statusCode ?? 502, headers).end(body);
        });
      },
    );
    upstream.on('error', () => res.writeHead(502).end());
    req.pipe(upstream);
  });
  await new Promise<void>((done) => relay.listen(0, '127.0.0.1', done));
  const api = `http://127.0.0.1:${(relay.address() as AddressInfo).port}`;
  for (const [origin, demoMode, apiUrl] of [[REAL, 'false', api], [DEMO, '1', `${api}/demo`]] as const) {
    servers.push(spawn('node', [resolve(__dirname, '../../dist/storefront-angular/server/server.mjs')], {
      env: { ...process.env, PORT: new URL(origin).port, GELYAN_DEMO_MODE: demoMode, GELYAN_API_INTERNAL_URL: apiUrl },
      stdio: 'ignore',
    }));
    await expect(async () => {
      expect((await fetch(`${origin}/favicon.svg`)).ok).toBe(true);
    }).toPass({ timeout: 20_000 });
  }
});

test.afterAll(() => {
  for (const server of servers) server.kill('SIGTERM');
  relay?.closeAllConnections();
  relay?.close();
});

test('a real shop: the server never writes the name of the demo, and lets search engines in', async ({ request }) => {
  for (const [path, status] of PAGES) {
    const response = await request.get(REAL + path, { headers: { Accept: 'text/html' } });
    expect(response.status(), path).toBe(status);
    expect(response.headers()['x-robots-tag'], path).toBeUndefined();
    expect(await response.text(), path).not.toMatch(/kopang|gelyan-demo|marque fictive/i);
  }
  const manifest = await (await request.get(`${REAL}/manifest.webmanifest`)).text();
  expect(manifest).not.toMatch(/kopang/i);
});

for (const viewport of VIEWPORTS) {
  test(`a real shop in the browser at ${viewport.name}: its own name, no demo banner`, async ({ page }) => {
    await page.setViewportSize({ width: viewport.width, height: viewport.height });
    for (const [path] of PAGES) {
      await page.goto(REAL + path);
      const home = page.getByRole('banner').getByRole('link', { name: 'Boutique Dupont — accueil' });
      await expect(home.getByText('Boutique Dupont', { exact: true }), path).toBeVisible();
      await expect(page.getByRole('note', { name: 'Boutique de démonstration' }), path).toHaveCount(0);
      const seen = await page.evaluate(() => ({
        page: document.documentElement.outerHTML + document.title,
        storage: Object.keys(localStorage).join(),
        overflow: Math.max(0, document.documentElement.scrollWidth - innerWidth),
      }));
      expect(seen.page, path).not.toMatch(/kopang/i);
      expect(seen.storage, path).not.toMatch(/kopang/i);
      expect(seen.overflow, path).toBe(0);
    }
  });
}

test('a demo whose settings do not answer still says it is one', async ({ page, request }) => {
  const response = await request.get(`${DEMO}/`, { headers: { Accept: 'text/html' } });
  expect(response.headers()['x-robots-tag']).toBe('noindex');
  expect(await response.text()).toContain('Kopang est une marque fictive.');
  await page.goto(`${DEMO}/`);
  await expect(page.getByRole('note', { name: 'Boutique de démonstration' })).toContainText('Kopang est une marque fictive.');
});

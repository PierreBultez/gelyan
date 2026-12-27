#!/usr/bin/env node
/**
 * Gelyan Sprint 1 — Automated SSR Hydration & HTTP_TRANSFER_CACHE_ORIGIN_MAP Smoke Test
 *
 * Proves end-to-end against the real compiled Angular v22 SSR server (`dist/storefront-angular/server/server.mjs`):
 *   1. `allowedHosts` rejects forged Host headers (`400 Bad Request`).
 *   2. SSR fetches `/api/store/v1/bootstrap` & `/api/store/v1/resolve` from the internal API origin
 *      (without cookies / `X-Cart-Token`) and remaps cache keys via `HTTP_TRANSFER_CACHE_ORIGIN_MAP`
 *      to the public storefront origin inside `<script id="ng-state">`.
 *   3. Client hydration in a real DOM environment (`happy-dom` Browser executing the built browser bundles)
 *      reuses the TransferState cache and performs ZERO duplicate `/api/store/v1/resolve` network calls.
 */

import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createServer, request as httpRequest } from 'node:http';
import { existsSync, readFileSync } from 'node:fs';
import { gzipSync } from 'node:zlib';
import { resolve } from 'node:path';

import { Browser } from 'happy-dom';

const ROOT = process.cwd();
const SSR_ENTRY = resolve(ROOT, 'dist/storefront-angular/server/server.mjs');
const AXE_SOURCE = readFileSync(resolve(ROOT, 'node_modules/axe-core/axe.min.js'), 'utf8');

if (!existsSync(SSR_ENTRY)) {
  console.error(`ERROR: ${SSR_ENTRY} not found. Run \`npm run build:storefront\` first.`);
  process.exit(1);
}

const DEMO_SLUG = 'hoodie-essentiel-kopang-noir';
const DEMO_CFG_SLUG = 'hoodie-essentiel-kopang';

const BOOTSTRAP_PAYLOAD = {
  store_id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b01',
  store_code: 'default_fr',
  store_name: 'Boutique France',
  locale: 'fr-FR',
  channel_id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b02',
  channel_code: 'default',
  currency_code: 'EUR',
  currency_symbol: '€',
  currency_minor_units: 2,
  default_country: 'FR',
  default_tax_included: true,
  legal_entity_name: 'Default Legal Entity',
  is_vat_exempt: false,
  demo_mode: true,
  main_menu: [
    { label: 'Vêtements', path: 'vetements', children: [{ label: 'Chaussures', path: 'vetements/chaussures' }] },
  ],
  countries: [
    { code: 'FR', name_fr: 'France', name_en: 'France', is_eu_vat_territory: true },
    { code: 'GP', name_fr: 'Guadeloupe', name_en: 'Guadeloupe', is_eu_vat_territory: false },
  ],
};

const RESOLVE_PAYLOAD = {
  kind: 'product',
  http_status: 200,
  canonical_path: DEMO_SLUG,
  product: {
    id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b99',
    sku: 'KPG-HOODIE-001',
    product_type: 'simple',
    name: 'Hoodie Essentiel Kopang — Noir',
    slug: DEMO_SLUG,
    path: DEMO_SLUG,
    breadcrumbs: [{ name: 'Vêtements', path: 'vetements' }],
    short_description: 'Coton biologique épais 420 g/m².',
    description: 'Molleton 100 % coton biologique non brossé.',
    price: { amount: '89.90', currency: 'EUR' },
    price_display: '89.90',
    tax_included: true,
    tax_rate_percent: '20.00',
    in_stock: true,
    manage_stock: true,
    allow_backorder: false,
    is_withdrawal_excluded: false,
    // m21/m24: responsive WebP + AVIF variants of the LCP photo.
    media: [
      {
        id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8c01',
        product_id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b99',
        storage_key: 'products/p/hero.webp',
        url: '/media/products/p/hero.webp',
        mime_type: 'image/webp',
        alt_i18n: { fr: 'Hoodie noir de face' },
        role: 'main',
        position: 0,
        created_at: '2026-12-01T10:00:00Z',
        width: 1600,
        height: 2000,
        variants: [
          { format: 'avif', width: 400, height: 500, url: '/media/products/p/hero-400w.avif' },
          { format: 'avif', width: 800, height: 1000, url: '/media/products/p/hero-800w.avif' },
          { format: 'avif', width: 1600, height: 2000, url: '/media/products/p/hero-1600w.avif' },
          { format: 'webp', width: 400, height: 500, url: '/media/products/p/hero-400w.webp' },
          { format: 'webp', width: 800, height: 1000, url: '/media/products/p/hero-800w.webp' },
          { format: 'webp', width: 1600, height: 2000, url: '/media/products/p/hero.webp' },
        ],
      },
    ],
  },
};

const HOME_IMAGE = (name, width, height) => ({
  url: `/media/stores/s/${name}.webp`,
  width,
  height,
  variants: ['avif', 'webp'].map((format) => ({
    format,
    width: 800,
    height: Math.round((800 * height) / width),
    url: `/media/stores/s/${name}-800w.${format}`,
  })),
});

const HOME_PAYLOAD = {
  store_name: 'Boutique France',
  layout_key: 'campaign',
  is_fallback: false,
  campaign: {
    alt: 'Manteau devant la mer',
    title: 'Taillé pour le froid',
    links: [{ label: 'Voir la collection', path: '/c/vetements' }],
    wide_image: HOME_IMAGE('large', 2400, 1600),
    mobile_image: HOME_IMAGE('mobile', 1600, 2000),
  },
  departments: [{ label: 'Vêtements', path: 'vetements', image: null }],
  new_products: {
    title: 'Nouveautés',
    products: [
      {
        id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b99',
        sku: 'KPG-HOODIE-001',
        name: 'Hoodie Essentiel Kopang — Noir',
        slug: DEMO_SLUG,
        path: DEMO_SLUG,
        price: { amount: '89.90', currency: 'EUR' },
        price_display: '89.90',
        tax_included: true,
        in_stock: true,
      },
    ],
  },
  editorial: null,
};

const CONFIGURABLE_RESOLVE_PAYLOAD = {
  kind: 'product',
  http_status: 200,
  canonical_path: DEMO_CFG_SLUG,
  product: {
    id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b88',
    sku: 'KPG-HOODIE-CFG',
    product_type: 'configurable',
    name: 'Hoodie Essentiel Kopang',
    slug: DEMO_CFG_SLUG,
    path: DEMO_CFG_SLUG,
    breadcrumbs: [],
    short_description: 'Hoodie configurable en coton biologique.',
    description: 'Molleton 420 g/m².',
    price: { amount: '69.90', currency: 'EUR' },
    price_display: '69,90\u202F€',
    tax_included: true,
    tax_rate_percent: '20.00',
    in_stock: true,
    manage_stock: false,
    allow_backorder: false,
    is_withdrawal_excluded: false,
    media: [],
    configurable: {
      has_price_range: true,
      axes: [
        {
          attribute_id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8c10',
          code: 'color',
          label: 'Couleur',
          display_mode: 'visual_swatch',
          update_preview_image: true,
          use_product_image_for_swatch: true,
          options: [
            {
              code: 'noir',
              label: 'Noir profond',
              has_in_stock_variant: true,
              visual: { kind: 'color', hex: '#171717' },
            },
          ],
        },
        {
          attribute_id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8c11',
          code: 'size',
          label: 'Taille',
          display_mode: 'text_swatch',
          update_preview_image: false,
          use_product_image_for_swatch: false,
          options: [
            {
              code: 'm',
              label: 'M',
              has_in_stock_variant: true,
              visual: { kind: 'text', text: 'M' },
            },
          ],
        },
      ],
      variants: [
        {
          id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8c20',
          sku: 'KPG-HOODIE-CFG-NOIR-M',
          product_type: 'simple',
          option_values: { color: 'noir', size: 'm' },
          price: { amount: '69.90', currency: 'EUR' },
          price_display: '69,90\u202F€',
          tax_included: true,
          tax_rate_percent: '20.00',
          in_stock: true,
          manage_stock: true,
          allow_backorder: false,
          is_withdrawal_excluded: false,
          media: [],
          tier_prices: [],
        },
      ],
    },
  },
};

const BOOTSTRAP_ETAG = '"5f0c8e1d9b7a4c3e2f1a0b9c8d7e6f5a4b3c2d1e0f9a8b7c6d5e4f3a2b1c0d9e"';

/** Large enough (and repetitive) that the gzip body is far smaller than the decoded JSON. */
const GZIP_SEARCH_PAYLOAD = {
  query: 'hoodie',
  hits: Array.from({ length: 40 }, (_, i) => ({ id: `p-${i}`, name: 'Hoodie Essentiel Kopang — Noir' })),
};

/** Raw `node:http` GET through the SSR proxy: exposes the exact headers & bytes on the wire. */
function rawGet(port, path, headers = {}) {
  return new Promise((resolveRes, rejectReq) => {
    const req = httpRequest({ host: '127.0.0.1', port, path, method: 'GET', headers, agent: false }, (res) => {
      const chunks = [];
      res.on('data', (c) => chunks.push(c));
      res.on('end', () =>
        resolveRes({ status: res.statusCode ?? 0, headers: res.headers, body: Buffer.concat(chunks) }),
      );
      res.on('error', rejectReq);
    });
    req.on('error', rejectReq);
    req.end();
  });
}

function listenEphemeral(server) {
  return new Promise((resolvePromise, rejectPromise) => {
    server.once('error', rejectPromise);
    server.listen(0, '127.0.0.1', () => {
      const addr = server.address();
      if (!addr || typeof addr === 'string') {
        rejectPromise(new Error('failed to determine ephemeral port'));
        return;
      }
      resolvePromise(addr.port);
    });
  });
}

async function waitForServer(url, timeoutMs = 10_000) {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    try {
      const res = await fetch(url);
      if (res.status < 500) {
        return;
      }
    } catch {
      // retry
    }
    await new Promise((r) => setTimeout(r, 150));
  }
  throw new Error(`Timed out waiting for ${url}`);
}

let resolveCalls = 0;
let bootstrapCalls = 0;
let homeCalls = 0;
let adminCalls = 0;
/** Public endpoints answered with a 503 by the API. */
const failing = new Set();
/** Endpoints that accept the connection and never answer. */
const silent = new Set();
let homeAnswer = HOME_PAYLOAD;

// 1. Start internal API origin (distinct port from SSR server to prove HTTP_TRANSFER_CACHE_ORIGIN_MAP).
const apiServer = createServer((req, res) => {
  const url = new URL(req.url ?? '/', 'http://127.0.0.1');

  if (url.pathname.startsWith('/api/admin')) {
    adminCalls += 1;
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ leaked: true }));
    return;
  }

  // Verify cookieless & tokenless public storefront requests.
  if (['/api/store/v1/bootstrap', '/api/store/v1/home', '/api/store/v1/resolve'].includes(url.pathname)) {
    assert.equal(req.headers['cookie'], undefined, 'public SSR endpoint must NOT receive Cookie');
    assert.equal(
      req.headers['x-cart-token'],
      undefined,
      'public SSR endpoint must NOT receive X-Cart-Token',
    );
  }

  if (silent.has(url.pathname)) return; // accepted, never answered

  if (failing.has(url.pathname)) {
    res.writeHead(503, { 'content-type': 'application/problem+json' });
    res.end(JSON.stringify({ type: 'urn:gelyan:error:service_unavailable', status: 503 }));
    return;
  }

  if (url.pathname === '/api/store/v1/home') {
    homeCalls += 1;
    res.writeHead(200, { 'content-type': 'application/json; charset=utf-8', 'cache-control': 'public, no-cache' });
    res.end(JSON.stringify(homeAnswer));
    return;
  }

  if (url.pathname === '/api/store/v1/bootstrap') {
    bootstrapCalls += 1;
    // m23: conditional revalidation, mirrored from the Rust API contract.
    const inm = req.headers['if-none-match'] ?? '';
    if (inm.split(',').some((t) => t.trim().replace(/^W\//, '') === BOOTSTRAP_ETAG)) {
      res.writeHead(304, { etag: BOOTSTRAP_ETAG, 'cache-control': 'no-cache' });
      res.end();
      return;
    }
    res.writeHead(200, {
      'content-type': 'application/json; charset=utf-8',
      // As the real API: `/bootstrap` carries the terms version (a cache must ask again).
      'cache-control': 'no-cache',
      etag: BOOTSTRAP_ETAG,
    });
    res.end(JSON.stringify(BOOTSTRAP_PAYLOAD));
    return;
  }

  if (url.pathname === '/api/store/v1/resolve') {
    resolveCalls += 1;
    const requestedPath = url.searchParams.get('path') ?? '';
    if (requestedPath === 'ancien-hoodie-slug') {
      res.writeHead(200, {
        'content-type': 'application/json; charset=utf-8',
        'cache-control': 'public, max-age=60',
      });
      res.end(
        JSON.stringify({
          kind: 'redirect',
          http_status: 301,
          redirect_to: DEMO_SLUG,
        }),
      );
      return;
    }
    if (requestedPath === 'vetements/anciennes-chaussures') {
      res.writeHead(200, {
        'content-type': 'application/json; charset=utf-8',
        'cache-control': 'public, max-age=60',
      });
      res.end(
        JSON.stringify({
          kind: 'redirect',
          http_status: 301,
          redirect_to: 'vetements/chaussures',
        }),
      );
      return;
    }
    if (requestedPath === DEMO_CFG_SLUG) {
      res.writeHead(200, {
        'content-type': 'application/json; charset=utf-8',
        'cache-control': 'public, max-age=60',
      });
      res.end(JSON.stringify(CONFIGURABLE_RESOLVE_PAYLOAD));
      return;
    }
    res.writeHead(200, {
      'content-type': 'application/json; charset=utf-8',
      'cache-control': 'public, max-age=60',
    });
    res.end(JSON.stringify(RESOLVE_PAYLOAD));
    return;
  }

  // m22: a compressing upstream (gzip body + compressed Content-Length), as behind a
  // `CompressionLayer` or an nginx `gzip on;` in front of the API.
  if (url.pathname === '/api/store/v1/search') {
    const gz = gzipSync(Buffer.from(JSON.stringify(GZIP_SEARCH_PAYLOAD)));
    res.writeHead(200, {
      'content-type': 'application/json',
      'content-encoding': 'gzip',
      'content-length': String(gz.byteLength),
      'cache-control': 'public, max-age=15',
    });
    res.end(gz);
    return;
  }

  if (url.pathname === '/health') {
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ status: 'ok' }));
    return;
  }

  res.writeHead(404, { 'content-type': 'application/json' });
  res.end(JSON.stringify({ type: 'urn:gelyan:error:not_found', status: 404 }));
});

const apiPort = await listenEphemeral(apiServer);

// Reserve a free ephemeral port for SSR server.
const probe = createServer();
const ssrPort = await listenEphemeral(probe);
await new Promise((r) => probe.close(r));

const internalApiOrigin = `http://127.0.0.1:${apiPort}`;
const publicSsrOrigin = `http://127.0.0.1:${ssrPort}`;

const ssrEnv = {
  ...process.env,
  HOST: '127.0.0.1',
  PORT: String(ssrPort),
  GELYAN_API_INTERNAL_URL: internalApiOrigin,
  GELYAN_PUBLIC_ORIGIN: publicSsrOrigin,
  NG_ALLOWED_HOSTS: 'localhost,127.0.0.1,[::1]',
};
let proxiedProc;
const ssrProc = spawn(process.execPath, [SSR_ENTRY], {
  env: ssrEnv,
  stdio: ['ignore', 'pipe', 'pipe'],
});

let ssrLogs = '';
ssrProc.stdout.on('data', (d) => {
  ssrLogs += d.toString();
});
ssrProc.stderr.on('data', (d) => {
  ssrLogs += d.toString();
});

try {
  await waitForServer(`${publicSsrOrigin}/health`);

  // 2. Verify allowedHosts protection against Host-header injection (using node:http so Host is sent verbatim).
  const forgedStatus = await new Promise((resolveStatus, rejectReq) => {
    const req = httpRequest(
      {
        host: '127.0.0.1',
        port: ssrPort,
        path: '/',
        method: 'GET',
        headers: { Host: 'evil.example.invalid' },
      },
      (res) => {
        res.resume();
        resolveStatus(res.statusCode ?? 0);
      },
    );
    req.on('error', rejectReq);
    req.end();
  });
  assert.equal(
    forgedStatus,
    400,
    `expected 400 Bad Request for disallowed Host header, got ${forgedStatus}`,
  );
  console.log('✓ allowedHosts rejects forged Host header with HTTP 400');

  // 2b. Security regression: path traversal via SSR proxy MUST NEVER reach /api/admin/v1/*
  for (const attackPath of [
    '/api/store/v1/../../admin/v1/orders',
    '/api/store/v1/%2e%2e/%2e%2e/admin/v1/orders',
    '/api/admin/v1/orders',
  ]) {
    const attackStatus = await new Promise((resolveStatus, rejectReq) => {
      const req = httpRequest(
        {
          host: '127.0.0.1',
          port: ssrPort,
          path: attackPath,
          method: 'GET',
        },
        (res) => {
          res.resume();
          resolveStatus(res.statusCode ?? 0);
        },
      );
      req.on('error', rejectReq);
      req.end();
    });
    assert.ok(
      attackStatus === 400 || attackStatus === 404,
      `expected 400/404 for ${attackPath}, got ${attackStatus}`,
    );
  }
  assert.equal(adminCalls, 0, 'SSR proxy MUST NEVER forward any request to /api/admin/*');
  console.log('✓ SSR proxy blocks path traversal and /api/admin/* access (0 leaked calls)');

  // 2c. Body size cap: > 1 MiB proxied POST returns 413 Payload Too Large
  const oversizedStatus = await new Promise((resolveStatus, rejectReq) => {
    const req = httpRequest(
      {
        host: '127.0.0.1',
        port: ssrPort,
        path: '/api/store/v1/cart/items',
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          'content-length': String(2 * 1024 * 1024),
        },
      },
      (res) => {
        res.resume();
        resolveStatus(res.statusCode ?? 0);
      },
    );
    req.on('error', () => resolveStatus(413));
    req.write('{}');
    req.end();
  });
  assert.equal(oversizedStatus, 413, `expected 413 Payload Too Large, got ${oversizedStatus}`);
  console.log('✓ SSR proxy enforces 1 MiB request body cap (HTTP 413)');

  // 2d. m22: compressed upstream → proxy returns readable JSON, no lying encoding/length headers.
  {
    const r = await rawGet(ssrPort, '/api/store/v1/search?q=hoodie', { 'accept-encoding': 'gzip, br' });
    assert.equal(r.status, 200);
    assert.equal(r.headers['content-encoding'], undefined, 'proxy must not replay upstream content-encoding');
    assert.equal(
      r.headers['content-length'],
      String(r.body.byteLength),
      'content-length must describe the decoded body actually sent',
    );
    assert.deepEqual(JSON.parse(r.body.toString('utf8')), GZIP_SEARCH_PAYLOAD);
    assert.equal(r.headers['cache-control'], 'public, max-age=15');
  }
  console.log('✓ SSR proxy decodes gzip upstream without replaying content-encoding / compressed content-length');

  // 2e. m22/m23: If-None-Match forwarded, ETag passed through, 304 relayed with an empty body.
  {
    const first = await rawGet(ssrPort, '/api/store/v1/bootstrap');
    assert.equal(first.status, 200);
    assert.equal(first.headers['etag'], BOOTSTRAP_ETAG);
    const revalidated = await rawGet(ssrPort, '/api/store/v1/bootstrap', {
      'if-none-match': `"other", W/${BOOTSTRAP_ETAG}`,
    });
    assert.equal(revalidated.status, 304, `expected 304 through the proxy, got ${revalidated.status}`);
    assert.equal(revalidated.body.byteLength, 0, '304 must have an empty body');
    assert.equal(revalidated.headers['etag'], BOOTSTRAP_ETAG);
    assert.equal(revalidated.headers['cache-control'], 'no-cache');
    assert.equal(revalidated.headers['set-cookie'], undefined);
  }
  console.log('✓ SSR proxy forwards If-None-Match and relays ETag + 304 Not Modified');

  // 3. Direct SSR fetch of product page — verify HTML content & HTTP_TRANSFER_CACHE_ORIGIN_MAP remapping.
  resolveCalls = 0;
  bootstrapCalls = 0;

  const productUrl = `${publicSsrOrigin}/p/${DEMO_SLUG}`;
  const ssrRes = await fetch(productUrl);
  assert.equal(ssrRes.status, 200, `SSR product page returned HTTP ${ssrRes.status}`);
  assert.equal(ssrRes.headers.get('set-cookie'), null, 'SSR product page must not set cookies');

  const html = await ssrRes.text();
  assert.ok(
    html.includes('Hoodie Essentiel Kopang — Noir'),
    'SSR HTML must contain server-rendered product title',
  );
  assert.ok(html.includes('89.90'), 'SSR HTML must contain server-rendered product price');

  const ngStateMatch = html.match(/<script id="ng-state" type="application\/json">([\s\S]*?)<\/script>/);
  assert.ok(ngStateMatch, 'SSR HTML must embed Angular TransferState (<script id="ng-state">)');

  const ngStateRaw = ngStateMatch[1];
  const ngStateJson = JSON.parse(ngStateRaw);
  const transferKeys = Object.keys(ngStateJson);
  console.log('  TransferState keys:', transferKeys);

  assert.ok(
    !ngStateRaw.includes(`127.0.0.1:${apiPort}`),
    'TransferState MUST NOT leak internal SSR API origin (HTTP_TRANSFER_CACHE_ORIGIN_MAP must remap it)',
  );
  // m24: NgOptimizedImage `priority` on the LCP photo → SSR preload of the exact WebP srcset.
  const preloadTag = html.match(/<link[^>]*rel="preload"[^>]*as="image"[^>]*>|<link[^>]*as="image"[^>]*rel="preload"[^>]*>/i);
  assert.ok(preloadTag, 'SSR HTML must preload the priority LCP image');
  assert.match(preloadTag[0], /href="\/media\/products\/p\/hero\.webp"/);
  assert.match(preloadTag[0], /fetchpriority="high"/i);
  assert.match(
    preloadTag[0],
    /imagesrcset="\/media\/products\/p\/hero-400w\.webp 400w, \/media\/products\/p\/hero-800w\.webp 800w, \/media\/products\/p\/hero\.webp 1600w"/i,
  );
  const heroImg = html.match(/<img[^>]*src="\/media\/products\/p\/hero\.webp"[^>]*>/);
  assert.ok(heroImg, 'SSR HTML must render the LCP <img>');
  assert.match(heroImg[0], /fetchpriority="high"/);
  assert.match(heroImg[0], /loading="eager"/);
  assert.ok(
    !/<source[^>]*hero[^>]*>/.test(html),
    'the priority LCP photo has no AVIF <source> (its WebP preload must be the image displayed)',
  );
  assert.doesNotMatch(ssrLogs, /NG0\d{4}/, `SSR must log no NgOptimizedImage warnings:\n${ssrLogs}`);
  console.log('✓ SSR preloads the priority LCP image (WebP imagesrcset) with zero NG0xxxx warnings');

  assert.equal(resolveCalls, 1, 'SSR render must call /resolve exactly once');
  assert.equal(bootstrapCalls, 1, 'SSR render must call /bootstrap exactly once');
  console.log('✓ SSR rendered product page & remapped TransferState keys via HTTP_TRANSFER_CACHE_ORIGIN_MAP');

  // 3b. Verify SSR returns real HTTP 301 + Location for renamed product slug and moved category path.
  const prodRedirectRes = await fetch(`${publicSsrOrigin}/p/ancien-hoodie-slug`, {
    redirect: 'manual',
  });
  assert.equal(
    prodRedirectRes.status,
    301,
    `expected HTTP 301 for renamed product slug, got ${prodRedirectRes.status}`,
  );
  assert.equal(
    prodRedirectRes.headers.get('location'),
    `/p/${DEMO_SLUG}`,
    'expected Location header for product 301 redirect',
  );
  const catRedirectRes = await fetch(`${publicSsrOrigin}/c/vetements/anciennes-chaussures`, {
    redirect: 'manual',
  });
  assert.equal(
    catRedirectRes.status,
    301,
    `expected HTTP 301 for moved category path, got ${catRedirectRes.status}`,
  );
  assert.equal(
    catRedirectRes.headers.get('location'),
    '/c/vetements/chaussures',
    'expected Location header for category 301 redirect',
  );
  console.log('✓ SSR serves HTTP 301 + Location for renamed product slugs and moved categories');

  // 4. Full client hydration in happy-dom Browser executing the compiled Angular v22 client bundles.
  resolveCalls = 0;
  bootstrapCalls = 0;

  const browser = new Browser({
    settings: {
      disableJavaScriptEvaluation: false,
      disableJavaScriptFileLoading: false,
      disableCSSFileLoading: true,
    },
  });
  const page = browser.newPage();
  const clientRequests = [];
  const origFetch = page.mainFrame.window.fetch.bind(page.mainFrame.window);
  page.mainFrame.window.fetch = (input, init) => {
    const reqUrl = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    clientRequests.push(reqUrl);
    return origFetch(input, init);
  };

  await page.goto(productUrl);
  await page.waitUntilComplete();
  // Give Angular microtasks / hydration stability a brief settle window.
  await new Promise((r) => setTimeout(r, 400));

  const hydratedText = page.mainFrame.document.body?.textContent ?? '';
  assert.ok(
    hydratedText.includes('Hoodie Essentiel Kopang — Noir'),
    'Hydrated DOM must keep rendered product title',
  );

  const clientResolveRequests = clientRequests.filter((u) => u.includes('/api/store/v1/resolve'));
  const clientBootstrapRequests = clientRequests.filter((u) => u.includes('/api/store/v1/bootstrap'));

  assert.equal(
    clientResolveRequests.length,
    0,
    `Expected ZERO client /resolve calls on hydration, got: ${JSON.stringify(clientResolveRequests)}`,
  );
  assert.equal(
    clientBootstrapRequests.length,
    0,
    `Expected ZERO client /bootstrap calls on hydration, got: ${JSON.stringify(clientBootstrapRequests)}`,
  );
  assert.equal(
    resolveCalls,
    1,
    `Expected exactly 1 total /resolve call (SSR only, 0 client duplicate), got ${resolveCalls}`,
  );
  assert.equal(
    bootstrapCalls,
    1,
    `Expected exactly 1 total /bootstrap call (SSR only, 0 client duplicate), got ${bootstrapCalls}`,
  );

  // 5. Run axe-core WCAG 2.1 AA accessibility audit on the hydrated storefront DOM.
  page.mainFrame.window.eval(AXE_SOURCE);
  const axeResult = await page.mainFrame.window.axe.run(page.mainFrame.document, {
    runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'] },
    rules: {
      // Stylesheets are disabled in headless happy-dom smoke mode; color-contrast requires CSS layout.
      'color-contrast': { enabled: false },
    },
  });
  const violations = axeResult.violations ?? [];
  assert.equal(
    violations.length,
    0,
    `WCAG 2.1 AA axe-core violations found: ${JSON.stringify(
      violations.map((v) => ({ id: v.id, impact: v.impact, help: v.help, nodes: v.nodes.length })),
      null,
      2,
    )}`,
  );
  console.log('✓ axe-core WCAG 2.1 AA audit passed with 0 violations on hydrated SSR storefront');

  // 6. Configurable product deep-link SSR hydration: zero duplicate /resolve or /bootstrap,
  //    parent canonical without query params, and ProductGroup JSON-LD.
  resolveCalls = 0;
  bootstrapCalls = 0;
  const cfgPage = browser.newPage();
  const cfgClientRequests = [];
  const cfgOrigFetch = cfgPage.mainFrame.window.fetch.bind(cfgPage.mainFrame.window);
  cfgPage.mainFrame.window.fetch = (input, init) => {
    const reqUrl = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url;
    cfgClientRequests.push(reqUrl);
    return cfgOrigFetch(input, init);
  };
  await cfgPage.goto(`${publicSsrOrigin}/p/${DEMO_CFG_SLUG}?color=noir&size=m`);
  await cfgPage.waitUntilComplete();
  await new Promise((r) => setTimeout(r, 400));

  const cfgText = cfgPage.mainFrame.document.body?.textContent ?? '';
  assert.ok(cfgText.includes('KPG-HOODIE-CFG-NOIR-M'), 'Deep-linked configurable SSR page must pre-select Noir / M');
  const cfgCanonical = cfgPage.mainFrame.document.head
    ?.querySelector('link[rel="canonical"]')
    ?.getAttribute('href');
  assert.ok(
    cfgCanonical && cfgCanonical.endsWith(`/p/${DEMO_CFG_SLUG}`),
    `Configurable canonical must omit query params, got: ${cfgCanonical}`,
  );
  const cfgLd = JSON.parse(cfgPage.mainFrame.document.getElementById('ld-product')?.textContent ?? '{}');
  assert.equal(cfgLd['@type'], 'ProductGroup', 'Configurable product must emit ProductGroup JSON-LD');
  assert.equal(
    cfgClientRequests.filter((u) => u.includes('/api/store/v1/resolve')).length,
    0,
    'Expected ZERO client /resolve calls on configurable deep-link hydration',
  );
  assert.equal(
    cfgClientRequests.filter((u) => u.includes('/api/store/v1/bootstrap')).length,
    0,
    'Expected ZERO client /bootstrap calls on configurable deep-link hydration',
  );
  assert.equal(
    resolveCalls,
    1,
    `Expected exactly 1 server /resolve call for configurable deep-link (SSR only, 0 client duplicate), got ${resolveCalls}`,
  );
  assert.equal(
    bootstrapCalls,
    1,
    `Expected exactly 1 server /bootstrap call for configurable deep-link (SSR only, 0 client duplicate), got ${bootstrapCalls}`,
  );
  console.log('✓ Configurable deep-link SSR hydration passed (0 duplicate calls, parent canonical, ProductGroup JSON-LD)');

  // 7. Home page: rendered on the server, one preload per width, no second call on hydration.
  homeCalls = 0;
  bootstrapCalls = 0;
  // A visitor with a cart: neither the cookie nor the token reaches `/home` (asserted by the API).
  const homeRes = await fetch(publicSsrOrigin, { headers: { cookie: 'gelyan_cart_token=secret' } });
  const homeHtml = await homeRes.text();
  assert.equal(homeRes.status, 200);
  assert.equal(homeRes.headers.get('set-cookie'), null, 'the home page must not set cookies');
  const homeCache = homeRes.headers.get('cache-control');
  assert.match(homeCache, /public/);
  assert.deepEqual(
    [...homeHtml.matchAll(/data-section="([a-z_]+)"/g)].map((m) => m[1]),
    ['campaign', 'departments', 'new_products'],
  );
  assert.match(homeHtml, /<h1[^>]*>Taillé pour le froid<\/h1>/);
  assert.match(homeHtml, /href="\/c\/vetements\/chaussures"/, 'sub-categories are in the server HTML');
  const homePreloads = homeHtml.match(/<link[^>]*rel="preload"[^>]*as="image"[^>]*>/g) ?? [];
  assert.equal(homePreloads.length, 2, `one image preload per width: ${homePreloads}`);
  assert.match(homePreloads[0], /mobile-800w\.webp 800w/);
  assert.match(homePreloads[0], /media="\(max-width: 39\.99rem\)"/);
  assert.match(homePreloads[1], /large-800w\.webp 800w/);
  assert.match(homePreloads[1], /media="\(min-width: 40rem\)"/);
  assert.deepEqual([homeCalls, bootstrapCalls], [1, 1], 'one /home and one /bootstrap call per render');

  const homePage = browser.newPage();
  const homeClientRequests = [];
  const homeOrigFetch = homePage.mainFrame.window.fetch.bind(homePage.mainFrame.window);
  homePage.mainFrame.window.fetch = (input, init) => {
    homeClientRequests.push(typeof input === 'string' ? input : input instanceof URL ? input.href : input.url);
    return homeOrigFetch(input, init);
  };
  await homePage.goto(`${publicSsrOrigin}/`);
  await homePage.waitUntilComplete();
  await new Promise((r) => setTimeout(r, 400));
  assert.ok(homePage.mainFrame.document.body?.textContent?.includes('Taillé pour le froid'));
  assert.deepEqual(
    homeClientRequests.filter((u) => /\/api\/store\/v1\/(home|bootstrap)/.test(u)),
    [],
    'the browser must not call /home or /bootstrap again',
  );
  assert.deepEqual([homeCalls, bootstrapCalls], [2, 2]);
  console.log('✓ Home page rendered on the server, preloaded per width, 0 duplicate /home and /bootstrap calls');

  // 8. One of the two calls fails: the page stays usable and no cache keeps it.
  for (const [path, kept] of [
    ['/api/store/v1/home', ['Boutique France', 'href="/c/vetements"', 'href="/recherche"']],
    ['/api/store/v1/bootstrap', ['Taillé pour le froid', 'Hoodie Essentiel Kopang — Noir', 'href="/retractation"']],
  ]) {
    failing.add(path);
    const res = await fetch(publicSsrOrigin);
    const body = await res.text();
    failing.delete(path);
    assert.equal(res.status, 200, `${path} down: the home page answers 200`);
    assert.equal(res.headers.get('cache-control'), 'no-store', `${path} down: not cached`);
    assert.equal(res.headers.get('x-gelyan-listing-cache'), null, 'the internal marker is not sent');
    for (const text of kept) assert.ok(body.includes(text), `${path} down: the page keeps ${text}`);
  }
  silent.add('/api/store/v1/home');
  const askedAt = Date.now();
  const slow = await fetch(publicSsrOrigin);
  silent.clear();
  assert.equal(slow.status, 200, '/home silent: the home page answers 200');
  assert.equal(slow.headers.get('cache-control'), 'no-store', '/home silent: not cached');
  assert.ok(Date.now() - askedAt < 6_000, '/home silent: the page does not wait for it');
  homeAnswer = {};
  const blank = await fetch(publicSsrOrigin);
  homeAnswer = HOME_PAYLOAD;
  assert.equal(blank.headers.get('cache-control'), 'no-store', 'an empty /home answer is not cached');
  assert.match(await blank.text(), /<h1[^>]*>Boutique France<\/h1>/, 'an empty /home answer never gives a blank page');
  failing.add('/api/store/v1/home').add('/api/store/v1/bootstrap');
  assert.equal((await fetch(publicSsrOrigin)).status, 503, 'both down: maintenance page');
  failing.clear();
  assert.equal((await fetch(publicSsrOrigin)).headers.get('cache-control'), homeCache, 'back to the normal cache');
  console.log('✓ Home page stays usable without /home or /bootstrap, and is not cached');

  // 9. TLS ended by a trusted proxy: the answers are stored under the `https://` origin of the browser.
  const transferredOrigins = async (origin) => {
    const page = await (await fetch(origin, { headers: { 'x-forwarded-proto': 'https' } })).text();
    const state = JSON.parse(page.match(/<script id="ng-state" type="application\/json">([\s\S]*?)<\/script>/)[1]);
    const urls = Object.values(state).map((entry) => entry?.u).filter((u) => typeof u === 'string' && u.includes('/api/store/'));
    assert.equal(urls.length, 2, `two transferred answers: ${urls}`);
    return [...new Set(urls.map((u) => new URL(u).origin))];
  };
  const proxiedPort = await listenEphemeral(probe);
  await new Promise((r) => probe.close(r));
  proxiedProc = spawn(process.execPath, [SSR_ENTRY], {
    env: { ...ssrEnv, PORT: String(proxiedPort), GELYAN_SSR_TRUST_FORWARDED_FOR: 'true' },
    stdio: 'ignore',
  });
  await waitForServer(`http://127.0.0.1:${proxiedPort}/health`);
  assert.deepEqual(await transferredOrigins(`http://127.0.0.1:${proxiedPort}`), [`https://127.0.0.1:${proxiedPort}`]);
  assert.deepEqual(await transferredOrigins(publicSsrOrigin), [publicSsrOrigin], 'the header of a visitor is ignored');
  console.log('✓ Transferred answers follow X-Forwarded-Proto from a trusted proxy only');

  await browser.close();
  console.log('✓ Client hydration completed with ZERO duplicate /resolve and /bootstrap network calls');
  console.log('ALL SSR HYDRATION SMOKE CHECKS PASSED.');
} catch (err) {
  console.error('SSR hydration smoke test failed:', err);
  if (ssrLogs) {
    console.error('--- SSR server logs ---\n' + ssrLogs);
  }
  process.exitCode = 1;
} finally {
  ssrProc.kill('SIGTERM');
  proxiedProc?.kill('SIGTERM');
  apiServer.closeAllConnections();
  await new Promise((r) => apiServer.close(r));
}

import { createReadStream, existsSync, readFileSync, statSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { createServer, type IncomingMessage, type ServerResponse } from 'node:http';
import { extname, join, resolve, sep } from 'node:path';

import {
  AngularNodeAppEngine,
  createNodeRequestHandler,
  isMainModule,
  writeResponseToNodeResponse,
} from '@angular/ssr/node';

import type { SsrRequestContext } from './app/core/api-origin';
import { buildForwardedFor } from './app/core/forwarded-for';
import { compress, preferredCoding } from './compression';
import { DEMO_META, envFlag, maintenanceHtml } from './demo-mode';
import { clientResponseHeaders, forwardableRequestHeaders } from './proxy-headers';
import { LISTING_CACHE_HEADER, canonicalListingSearch } from './app/core/listing-url';
import { pipeUpstreamBody } from './proxy-stream';
import {
  DEGRADED_LISTING_HTML_CACHE_CONTROL,
  RETRY_AFTER_SECONDS,
  acceptsHtml,
  cacheControlForHtml,
  computeEtag,
  htmlCacheControl,
  ifNoneMatchSatisfied,
  normalizesByRedirect,
} from './ssr-cache';

// Only public configuration is stamped into the common HTML shell (including
// client-only checkout). No visitor state or tracker URL is rendered or preloaded.
const trackerMeta = ['audience', 'catalog'].map((purpose) => {
  const variable = 'GELYAN_TRACKER_' + purpose.toUpperCase() + '_VERSION';
  const version = process.env[variable]?.trim();
  if (!version) return '';
  if (!/^[\w.-]{1,48}$/.test(version)) throw new Error('Invalid version in ' + variable);
  const config = 'GELYAN_TRACKER_' + purpose.toUpperCase() + '_';
  const field = (name: string) => {
    const value = process.env[config + name]?.trim();
    if (!value || value.length > 512 || /[\u0000-\u001f]/.test(value)) throw new Error('Missing or invalid ' + config + name);
    return value;
  };
  const policy = new URL(field('POLICY'));
  if (policy.protocol !== 'https:' || policy.username || policy.password) throw new Error('Invalid ' + config + 'POLICY');
  const notice = { operator: field('OPERATOR'), recipients: field('RECIPIENTS'), retention: field('RETENTION'),
    transfers: field('TRANSFERS'), policy: policy.href };
  return '<meta name="gelyan-' + purpose + '" content="' + version + '" data-notice="'
    + encodeURIComponent(JSON.stringify(notice)) + '">';
}).join('');

/** The API knows it too, but its answer can be late or missing: a demo must never look like a real shop. */
const demoMode = envFlag(process.env['GELYAN_DEMO_MODE']);
const headMeta = (demoMode ? DEMO_META : '') + trackerMeta;

const browserDistFolder = resolve(import.meta.dirname, '../browser');
const internalApiOrigin = (
  process.env['GELYAN_API_INTERNAL_URL'] ?? 'http://127.0.0.1:8080'
).replace(/\/+$/, '');
const MAX_PROXY_BODY_BYTES = 1_048_576; // 1 MiB cap for proxied storefront API payloads

/**
 * When `true`, this SSR server sits behind a trusted reverse proxy (nginx, Caddy, load balancer)
 * and the incoming `X-Forwarded-For` chain is preserved, with the direct peer appended.
 * When `false` (default: SSR is the public edge), any client-supplied `X-Forwarded-For` is
 * discarded and replaced by the real TCP peer address so shoppers can never spoof their IP.
 * The same switch trusts `X-Forwarded-Proto`: with TLS ended by the proxy, the answers written in
 * the HTML must carry `https://` origins, or the browser asks for them again and redraws the page.
 */
const trustIncomingForwardedFor = envFlag(process.env['GELYAN_SSR_TRUST_FORWARDED_FOR']);

function forwardedForOf(req: IncomingMessage): string | undefined {
  return buildForwardedFor(
    req.headers['x-forwarded-for'],
    req.socket.remoteAddress,
    trustIncomingForwardedFor,
  );
}

const allowedHosts = (process.env['NG_ALLOWED_HOSTS'] ?? 'localhost,127.0.0.1,[::1]')
  .split(',')
  .map((host) => host.trim())
  .filter((host) => host.length > 0);

const angularApp = new AngularNodeAppEngine({
  allowedHosts,
  // `undefined` leaves Angular's own `NG_TRUST_PROXY_HEADERS` in charge (nothing trusted by default).
  trustProxyHeaders: trustIncomingForwardedFor ? ['x-forwarded-proto'] : undefined,
});

/** Static maintenance page (`public/503.html`): inline CSS + SVG, no JS, no network request. */
const maintenancePath = join(browserDistFolder, '503.html');
const maintenanceSource = existsSync(maintenancePath)
  ? readFileSync(maintenancePath, 'utf8')
  : '<!doctype html><html lang="fr"><meta charset="utf-8"><meta name="robots" content="noindex">'
    + '<title>Maintenance</title><body><h1>La boutique revient vite</h1></html>';
const wordmarkPath = join(browserDistFolder, 'kopang-wordmark.svg');
const MAINTENANCE_HTML = Buffer.from(maintenanceHtml(
  maintenanceSource, existsSync(wordmarkPath) ? readFileSync(wordmarkPath, 'utf8') : '', demoMode,
));

function sendMaintenancePage(req: IncomingMessage, res: ServerResponse): void {
  res.writeHead(503, {
    'content-type': 'text/html; charset=utf-8',
    'content-length': MAINTENANCE_HTML.length,
    'cache-control': 'no-store',
    'retry-after': String(RETRY_AFTER_SECONDS),
  });
  res.end(req.method === 'HEAD' ? undefined : MAINTENANCE_HTML);
}

function sendUnavailableProblem(res: ServerResponse): void {
  res.writeHead(503, {
    'content-type': 'application/problem+json',
    'cache-control': 'no-store',
    'retry-after': String(RETRY_AFTER_SECONDS),
  });
  res.end(
    JSON.stringify({
      type: 'urn:gelyan:error:service_unavailable',
      title: 'Service Unavailable',
      status: 503,
      detail: 'the store API is temporarily unavailable',
    }),
  );
}

/** Content-hashed build output (`main-ABCD1234.js`, `styles-5INURTSO.css`): immutable. */
const HASHED_ASSET = /-[A-Z0-9]{8}\.(?:js|mjs|css)$/;

const MIME_TYPES: Record<string, string> = {
  '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.html': 'text/html; charset=utf-8',
  '.json': 'application/json; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.webp': 'image/webp',
  '.avif': 'image/avif',
  '.ico': 'image/x-icon',
  '.woff2': 'font/woff2',
  '.webmanifest': 'application/manifest+json',
  '.txt': 'text/plain; charset=utf-8',
};

/** Text files of the build: 2 to 6 times smaller once compressed. Photos and fonts already are. */
const COMPRESSIBLE = new Set(['.js', '.mjs', '.css', '.json', '.svg', '.webmanifest', '.txt']);
/** Each file is compressed once, at its first request. The key follows a file replaced on disk. */
const compressedFiles = new Map<string, Promise<Buffer>>();

function containsPathTraversal(rawPath: string): boolean {
  const pathOnly = rawPath.split('?')[0] ?? '/';
  // Reject raw or percent-encoded dot-segments and backslashes before URL normalization.
  if (
    pathOnly.includes('\\') ||
    /(?:^|\/)\.\.(?:\/|$)/.test(pathOnly) ||
    /%2e/i.test(pathOnly) ||
    /%2f/i.test(pathOnly) ||
    /%5c/i.test(pathOnly)
  ) {
    return true;
  }
  return false;
}

async function tryServeStaticAsset(
  req: IncomingMessage,
  res: ServerResponse,
  normalizedPathname: string,
): Promise<boolean> {
  if (req.method !== 'GET' && req.method !== 'HEAD') {
    return false;
  }
  if (normalizedPathname === '/' || normalizedPathname.endsWith('/')) {
    return false;
  }
  const candidate = resolve(join(browserDistFolder, normalizedPathname));
  const safePrefix = browserDistFolder.endsWith(sep) ? browserDistFolder : `${browserDistFolder}${sep}`;
  if (!candidate.startsWith(safePrefix) || !existsSync(candidate)) {
    return false;
  }
  const stat = statSync(candidate);
  if (!stat.isFile()) {
    return false;
  }
  const ext = extname(candidate).toLowerCase();
  // HTML documents are never served raw: `index.csr.html` / `index.server.html` are SSR templates,
  // and `503.html` must only ever be sent with HTTP 503 (sendMaintenancePage, or the reverse
  // proxy's error_page reading it from disk) — never as a cacheable 200.
  if (ext === '.html') {
    return false;
  }
  const compressible = COMPRESSIBLE.has(ext);
  const coding = compressible ? preferredCoding(req.headers['accept-encoding']) : null;
  let body: Buffer | null = null;
  if (coding) {
    const key = `${coding}:${stat.mtimeMs}:${candidate}`;
    let pending = compressedFiles.get(key);
    if (!pending) {
      pending = readFile(candidate).then((source) => compress(source, coding, { br: 9, gzip: 9 }));
      pending.catch(() => compressedFiles.delete(key));
      compressedFiles.set(key, pending);
    }
    body = await pending;
  }
  res.writeHead(200, {
    'content-type': MIME_TYPES[ext] ?? 'application/octet-stream',
    'content-length': body?.length ?? stat.size,
    ...(compressible ? { vary: 'Accept-Encoding' } : {}),
    ...(coding ? { 'content-encoding': coding } : {}),
    // Only content-hashed bundles are immutable; fonts, favicons and images are not fingerprinted.
    'cache-control': HASHED_ASSET.test(normalizedPathname)
      ? 'public, max-age=31536000, immutable'
      : 'public, max-age=86400',
  });
  if (req.method === 'HEAD') {
    res.end();
  } else if (body) {
    res.end(body);
  } else {
    createReadStream(candidate).pipe(res);
  }
  return true;
}

async function proxyApiRequest(
  req: IncomingMessage,
  res: ServerResponse,
  normalizedPathAndSearch: string,
): Promise<void> {
  const contentLengthHeader = req.headers['content-length'];
  if (typeof contentLengthHeader === 'string') {
    const declaredLength = Number.parseInt(contentLengthHeader, 10);
    if (Number.isFinite(declaredLength) && declaredLength > MAX_PROXY_BODY_BYTES) {
      res.writeHead(413, { 'content-type': 'application/problem+json' });
      res.end(
        JSON.stringify({
          type: 'urn:gelyan:error:payload_too_large',
          title: 'Payload Too Large',
          status: 413,
          detail: `request body exceeds ${MAX_PROXY_BODY_BYTES} byte limit`,
        }),
      );
      return;
    }
  }

  const targetUrl = `${internalApiOrigin}${normalizedPathAndSearch}`;
  const chunks: Buffer[] = [];
  let totalBytes = 0;
  if (req.method !== 'GET' && req.method !== 'HEAD') {
    for await (const chunk of req) {
      const buf = typeof chunk === 'string' ? Buffer.from(chunk) : chunk;
      totalBytes += buf.length;
      if (totalBytes > MAX_PROXY_BODY_BYTES) {
        res.writeHead(413, { 'content-type': 'application/problem+json' });
        res.end(
          JSON.stringify({
            type: 'urn:gelyan:error:payload_too_large',
            title: 'Payload Too Large',
            status: 413,
            detail: `request body exceeds ${MAX_PROXY_BODY_BYTES} byte limit`,
          }),
        );
        return;
      }
      chunks.push(buf);
    }
  }

  const forwardHeaders = forwardableRequestHeaders(req.headers);
  const forwardedFor = forwardedForOf(req);
  if (forwardedFor) {
    forwardHeaders.set('x-forwarded-for', forwardedFor);
  }

  let upstream: Response;
  try {
    upstream = await fetch(targetUrl, {
      method: req.method ?? 'GET',
      headers: forwardHeaders,
      body: chunks.length > 0 ? Buffer.concat(chunks) : undefined,
    });
  } catch {
    // API down (connection refused / reset): structured 503 for the SPA, never a raw 500.
    sendUnavailableProblem(res);
    return;
  }

  // `fetch()` already decoded any gzip/br body: never replay the upstream `content-encoding` /
  // `content-length`, and let `etag` / `cache-control` / `304` pass through untouched (m22/m23).
  const bodyBuf = Buffer.from(await upstream.arrayBuffer());
  res.writeHead(
    upstream.status,
    clientResponseHeaders(upstream.headers, upstream.status, bodyBuf.byteLength, req.method === 'HEAD'),
  );
  res.end(bodyBuf.byteLength > 0 ? bodyBuf : undefined);
}

const SITEMAP_CHILD = /^sitemap-[0-9a-f]{32}-[1-9][0-9]{0,5}\.xml$/;

/**
 * P1.4g: `robots.txt`, `/sitemap.xml` and the root-level child sitemap files belong to the store
 * matching the request host. The sitemaps.org protocol requires a sitemap to list URLs located
 * in the same directory or below it, so children are served at the root, not under `/sitemaps/`.
 * The files live in the API's public media storage; this server only validates the closed
 * child-file names and forwards the request without reading the sidecar metadata on HEAD.
 */
async function proxyStorefrontSeoFile(
  req: IncomingMessage,
  res: ServerResponse,
  pathname: string,
): Promise<void> {
  if (req.method !== 'GET' && req.method !== 'HEAD') {
    res.writeHead(405, { 'content-type': 'text/plain; charset=utf-8', allow: 'GET, HEAD' });
    res.end();
    return;
  }
  const host = (req.headers.host ?? '').trim();
  if (!host) {
    res.writeHead(404, { 'content-type': 'application/problem+json' });
    res.end();
    return;
  }
  let target: string;
  if (pathname === '/robots.txt') {
    target = '/api/store/v1/storefront/robots.txt';
  } else if (pathname === '/sitemap.xml') {
    target = '/api/store/v1/storefront/sitemap-index';
  } else {
    const file = pathname.slice(1);
    if (!SITEMAP_CHILD.test(file)) {
      res.writeHead(404, { 'content-type': 'application/problem+json' });
      res.end(JSON.stringify({
        type: 'urn:gelyan:error:not_found',
        title: 'Not Found',
        status: 404,
        detail: 'unknown sitemap file',
      }));
      return;
    }
    target = `/api/store/v1/storefront/sitemaps/${file}`;
  }
  const method = req.method ?? 'GET';
  const controller = new AbortController();
  res.on('close', () => {
    if (!res.writableEnded) controller.abort();
  });
  let upstream: Response;
  try {
    upstream = await fetch(`${internalApiOrigin}${target}?host=${encodeURIComponent(host)}`, {
      method,
      signal: controller.signal,
    });
  } catch {
    sendUnavailableProblem(res);
    return;
  }
  const headers: Record<string, string> = {};
  for (const name of ['content-type', 'cache-control', 'retry-after', 'content-length']) {
    const value = upstream.headers.get(name);
    if (value) headers[name] = value;
  }
  res.writeHead(upstream.status, headers);
  const body = upstream.body;
  if (method === 'HEAD' || !body) {
    res.end();
    return;
  }
  try {
    await pipeUpstreamBody(body, res, controller.signal);
  } catch {
    controller.abort();
    if (!res.destroyed) res.destroy();
  }
}

async function handleNodeRequest(req: IncomingMessage, res: ServerResponse): Promise<void> {
  const rawUrl = req.url ?? '/';
  // Search engines may read a demo (`robots.txt`), or they would never see that it must not be indexed.
  if (demoMode) res.setHeader('x-robots-tag', 'noindex');

  if (containsPathTraversal(rawUrl)) {
    res.writeHead(400, { 'content-type': 'application/problem+json' });
    res.end(
      JSON.stringify({
        type: 'urn:gelyan:error:invalid_path',
        title: 'Bad Request',
        status: 400,
        detail: 'path traversal sequences are forbidden',
      }),
    );
    return;
  }

  let parsedUrl: URL;
  try {
    parsedUrl = new URL(rawUrl, 'http://gelyan.local');
  } catch {
    res.writeHead(400, { 'content-type': 'text/plain; charset=utf-8' });
    res.end('Bad Request');
    return;
  }

  const normalizedPathname = parsedUrl.pathname;
  // A fixed worker sends only an anonymous view. Collectors supply no executable code.
  if (/^\/trackers\/(audience|catalog)\/worker\.js$/.test(normalizedPathname)) {
    res.writeHead(200, {
      'content-type': 'text/javascript',
      'cache-control': 'no-store',
      'content-security-policy': "default-src 'none'; connect-src 'self'",
    });
    res.end("onmessage = e => { if (e.data === 'view') fetch('./view', {method:'POST', credentials:'omit', referrerPolicy:'no-referrer', redirect:'error'}).catch(() => {}); };");
    return;
  }

  // Defense-in-depth: never route or proxy `/api/admin/*` through the public Storefront SSR server.
  if (normalizedPathname === '/api/admin' || normalizedPathname.startsWith('/api/admin/')) {
    res.writeHead(404, { 'content-type': 'application/problem+json' });
    res.end(
      JSON.stringify({
        type: 'urn:gelyan:error:not_found',
        title: 'Not Found',
        status: 404,
        detail: 'admin API is not exposed on the storefront server',
      }),
    );
    return;
  }

  // P1.4g: storefront SEO files of the store matching the request host.
  if (
    normalizedPathname === '/robots.txt' ||
    normalizedPathname === '/sitemap.xml' ||
    SITEMAP_CHILD.test(normalizedPathname.slice(1)) ||
    normalizedPathname.startsWith('/sitemaps/')
  ) {
    await proxyStorefrontSeoFile(req, res, normalizedPathname);
    return;
  }

  // Same-origin proxy strictly for normalized Storefront API paths, public `/media/*`, and `/health`.
  if (
    normalizedPathname.startsWith('/api/store/v1/') ||
    normalizedPathname === '/health' ||
    ((req.method === 'GET' || req.method === 'HEAD') && normalizedPathname.startsWith('/media/'))
  ) {
    await proxyApiRequest(req, res, `${normalizedPathname}${parsedUrl.search}`);
    return;
  }

  if (await tryServeStaticAsset(req, res, normalizedPathname)) {
    return;
  }

  // P1.4f: one URL per listing state (parameters and values in canonical order), so the HTML
  // cache never stores the same filtered page under several keys. A listing with terms is never
  // redirected (its `Location` would carry them): the search page normalizes that address in
  // the browser, and a category page ignores `q`.
  if ((req.method === 'GET' || req.method === 'HEAD') && normalizesByRedirect(normalizedPathname, parsedUrl.search)) {
    const canonicalSearch = canonicalListingSearch(parsedUrl.search);
    if (canonicalSearch !== parsedUrl.search && !(canonicalSearch === '' && parsedUrl.search === '?')) {
      res.writeHead(301, {
        location: `${normalizedPathname}${canonicalSearch}`,
        'cache-control': htmlCacheControl(normalizedPathname, 301),
      });
      res.end();
      return;
    }
  }

  let response: Response | null;
  try {
    response = await angularApp.handle(req, {
      clientForwardedFor: forwardedForOf(req),
      demoMode,
    } satisfies SsrRequestContext);
  } catch (err) {
    console.error('SSR render failed:', err);
    if (acceptsHtml(req.headers.accept)) {
      sendMaintenancePage(req, res);
      return;
    }
    throw err;
  }
  if (response) {
    await writeHtmlResponse(req, res, response, normalizedPathname);
    return;
  }

  res.writeHead(404, { 'content-type': 'text/plain; charset=utf-8' });
  res.end('Not Found');
}

/**
 * Write an SSR response with HTML cache headers (`src/ssr-cache.ts`): `Cache-Control`, weak
 * `ETag` and `304 Not Modified` on a matching `If-None-Match`. A 5xx document (API down while
 * rendering) is replaced by the static maintenance page with `Retry-After`.
 */
async function writeHtmlResponse(
  req: IncomingMessage,
  res: ServerResponse,
  response: Response,
  pathname: string,
): Promise<void> {
  // A listing page that set its cache marker is always an HTML document (the marker must never
  // reach the browser).
  const isHtml =
    (response.headers.get('content-type') ?? '').includes('text/html') || response.headers.has(LISTING_CACHE_HEADER);
  const isRedirect = [301, 302, 307, 308].includes(response.status);
  const isRead = req.method === 'GET' || req.method === 'HEAD';
  if (!isRead || (!isHtml && !isRedirect)) {
    await writeResponseToNodeResponse(response, res);
    return;
  }
  if (response.status >= 500 && acceptsHtml(req.headers.accept)) {
    sendMaintenancePage(req, res);
    return;
  }
  const capability = pathname === '/confidentialite/verification' || pathname === '/confidentialite/telechargement';
  const cacheControl = capability ? 'no-store' : htmlCacheControl(pathname, response.status);
  const body = isHtml && headMeta
    ? Buffer.from((await response.text()).replace('</head>', () => headMeta + '</head>'))
    : Buffer.from(await response.arrayBuffer());
  const headers: Record<string, string> = {};
  response.headers.forEach((value, key) => {
    if (key !== 'content-length' && key !== 'transfer-encoding' && key !== 'connection') {
      headers[key] = value;
    }
  });
  // A listing page may ask for a shorter cache (SQL fallback) or none (search unavailable).
  const listingCache = response.headers.get(LISTING_CACHE_HEADER);
  delete headers[LISTING_CACHE_HEADER];
  headers['cache-control'] =
    response.status === 200 && listingCache === 'degraded'
      ? DEGRADED_LISTING_HTML_CACHE_CONTROL
      : response.status === 200 && listingCache === 'no-store'
        ? 'no-store'
        : cacheControl;
  if (isHtml && response.status === 200) {
    headers['cache-control'] = cacheControlForHtml(headers['cache-control'], body.toString('utf8'));
  }
  if (isHtml) headers['vary'] = headers['vary'] ? `${headers['vary']}, Accept-Encoding` : 'Accept-Encoding';
  if (trackerMeta) headers['referrer-policy'] = 'strict-origin';
  if (capability) {
    headers['referrer-policy'] = 'no-referrer';
    delete headers['etag'];
  } else if (response.status === 200) {
    const etag = computeEtag(body);
    headers['etag'] = etag;
    if (ifNoneMatchSatisfied(req.headers['if-none-match'], etag)) {
      delete headers['content-type'];
      res.writeHead(304, headers);
      res.end();
      return;
    }
  }
  // These pages are the same for everyone and hold no secret, so their compressed size reveals nothing.
  const coding = isHtml && body.length > 0 && !capability ? preferredCoding(req.headers['accept-encoding']) : null;
  const sent = coding ? await compress(body, coding, { br: 5, gzip: 6 }) : body;
  if (coding) headers['content-encoding'] = coding;
  headers['content-length'] = String(sent.length);
  res.writeHead(response.status, headers);
  res.end(req.method === 'HEAD' ? undefined : sent);
}

export const reqHandler = createNodeRequestHandler(async (req, res, next) => {
  try {
    await handleNodeRequest(req, res);
  } catch (err) {
    next(err);
  }
});

if (isMainModule(import.meta.url)) {
  const port = Number(process.env['PORT'] ?? 4200);
  const host = process.env['HOST'] ?? '127.0.0.1';
  const server = createServer((req, res) => {
    handleNodeRequest(req, res).catch((err) => {
      console.error('SSR server error:', err);
      if (!res.headersSent && acceptsHtml(req.headers.accept)) {
        sendMaintenancePage(req, res);
        return;
      }
      if (!res.headersSent) {
        res.writeHead(500, { 'content-type': 'text/plain; charset=utf-8' });
      }
      res.end('Internal Server Error');
    });
  });

  server.listen(port, host, () => {
    console.log(
      `Gelyan Angular v22 SSR server listening on http://${host}:${port} (internal API: ${internalApiOrigin})`,
    );
  });
}

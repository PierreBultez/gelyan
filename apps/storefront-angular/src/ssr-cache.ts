import { createHash } from 'node:crypto';

/**
 * HTTP caching of the SSR HTML (docs/03-technical-architecture.md §1, « HTML Cache »).
 *
 * - Catalog pages (`/`, `/p/*`, `/c/*`) are identical for every visitor (no cookie, no cart: private
 *   data hydrates in the browser), so they are `public` with a short browser TTL, a longer shared
 *   cache TTL for the reverse proxy, and a weak `ETag` for cheap revalidation (`304`).
 * - Client-rendered shells (`/cart`, `/checkout`, `/order-confirmation`) carry no data either but
 *   must always be revalidated (`no-cache` + `ETag`) so a deploy is picked up at once.
 * - Redirects are cacheable, 404 briefly, 5xx never.
 * The API's cookieless `/api/store/v1/resolve` and `/bootstrap` keep their own headers (proxied
 * untouched): this module only governs HTML documents.
 */
export const CATALOG_HTML_CACHE_CONTROL = 'public, max-age=60, s-maxage=300, stale-while-revalidate=600';
export const SHELL_HTML_CACHE_CONTROL = 'no-cache';
// Legal, help and account documents can carry a contract version or personal state. They must
// be revalidated on every open; the ETag still makes an unchanged page a cheap 304.
export const INFO_HTML_CACHE_CONTROL = 'no-cache';
export const REDIRECT_CACHE_CONTROL = 'public, max-age=3600';
export const NOT_FOUND_CACHE_CONTROL = 'public, max-age=60';
export const ERROR_CACHE_CONTROL = 'no-store';
/** Seconds advertised in `Retry-After` on the static 503 page. */
export const RETRY_AFTER_SECONDS = 120;

const CLIENT_SHELLS = ['/cart', '/checkout', '/order-confirmation'];

function isClientShell(pathname: string): boolean {
  return CLIENT_SHELLS.some((p) => pathname === p || pathname.startsWith(`${p}/`));
}

function isCatalog(pathname: string): boolean {
  return pathname === '/' || pathname === '/recherche' || pathname.startsWith('/p/') || pathname.startsWith('/c/');
}

/**
 * A catalogue page that shows a prior price beside a promotion: the price history can withdraw
 * that comparison at any time and no shared cache is told, so the page is revalidated on every
 * use, still public and without cookies; the `ETag` keeps it a cheap 304 (review P14I-031).
 */
export const COMPARISON_HTML_CACHE_CONTROL = 'public, no-cache';

/** `cacheControl`, or {@link COMPARISON_HTML_CACHE_CONTROL} for a cacheable page showing a comparison. */
export function cacheControlForHtml(cacheControl: string, html: string): string {
  const cacheable = cacheControl.startsWith('public') && !cacheControl.includes('no-cache');
  return cacheable && html.includes('data-testid="omnibus-ref"') ? COMPARISON_HTML_CACHE_CONTROL : cacheControl;
}

/** Short public cache of a degraded listing (SQL fallback while search is down). */
export const DEGRADED_LISTING_HTML_CACHE_CONTROL = 'public, max-age=15';

/** `true` for the listing pages whose query string is normalized (`/recherche`, `/c/…`). */
export function isListingPath(pathname: string): boolean {
  return pathname === '/recherche' || pathname.startsWith('/c/');
}

/**
 * Whether a non-canonical listing query is normalized by a 301. Never for a listing carrying
 * search terms: the `Location` header would echo them (no search term in any header, spec §9).
 * The search page normalizes that address in place (`replaceState`); a category page ignores
 * `q`, so leaving it in place exposes no header and never changes the listed products.
 */
export function normalizesByRedirect(pathname: string, search: string): boolean {
  if (!isListingPath(pathname)) return false;
  return !new URLSearchParams(search).getAll('q').some((q) => q.trim() !== '');
}

/** `Cache-Control` for an SSR HTML response of `pathname` answered with `status`. */
export function htmlCacheControl(pathname: string, status: number): string {
  if (status >= 500) {
    return ERROR_CACHE_CONTROL;
  }
  if (status === 301 || status === 308) {
    return REDIRECT_CACHE_CONTROL;
  }
  if (status === 302 || status === 307) {
    return 'public, max-age=60';
  }
  if (status === 404 || status === 410) {
    return NOT_FOUND_CACHE_CONTROL;
  }
  if (status !== 200) {
    return ERROR_CACHE_CONTROL;
  }
  if (isClientShell(pathname)) {
    return SHELL_HTML_CACHE_CONTROL;
  }
  return isCatalog(pathname) ? CATALOG_HTML_CACHE_CONTROL : INFO_HTML_CACHE_CONTROL;
}

const NG_STATE = /(<script id="ng-state" type="application\/json">)([\s\S]*?)(<\/script>)/;

/**
 * Angular writes the TransferState entries in the order the SSR requests completed (`/bootstrap`
 * and `/resolve` race), so two renders of the same page can differ only by key order. The
 * validator is computed on a canonical form (top-level `ng-state` keys sorted).
 */
export function canonicalHtmlForEtag(html: string): string {
  return html.replace(NG_STATE, (whole, open: string, json: string, close: string) => {
    try {
      const state = JSON.parse(json) as Record<string, unknown>;
      const sorted = Object.fromEntries(Object.keys(state).sort().map((key) => [key, state[key]]));
      return `${open}${JSON.stringify(sorted)}${close}`;
    } catch {
      return whole;
    }
  });
}

/**
 * Weak validator (`W/"…"`, RFC 9110 §8.8.1): two responses with the same canonical HTML are
 * semantically equivalent even when their TransferState key order differs.
 */
export function computeEtag(body: string | Uint8Array): string {
  const html = typeof body === 'string' ? body : Buffer.from(body).toString('utf8');
  return `W/"${createHash('sha256').update(canonicalHtmlForEtag(html)).digest('base64url')}"`;
}

/** RFC 9110 §13.1.2 weak comparison for `If-None-Match` (list, `*`, `W/` prefixes). */
export function ifNoneMatchSatisfied(header: string | string[] | undefined, etag: string): boolean {
  if (!header) {
    return false;
  }
  const raw = Array.isArray(header) ? header.join(',') : header;
  const strip = (tag: string) => tag.trim().replace(/^W\//, '');
  return raw.split(',').some((candidate) => candidate.trim() === '*' || strip(candidate) === strip(etag));
}

/** `true` for a browser navigation that should get the human-readable maintenance page. */
export function acceptsHtml(accept: string | undefined): boolean {
  return !!accept && /text\/html/i.test(accept);
}

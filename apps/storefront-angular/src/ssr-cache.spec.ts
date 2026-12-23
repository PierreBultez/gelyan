import { describe, expect, it } from 'vitest';

import {
  DEGRADED_LISTING_HTML_CACHE_CONTROL,
  isListingPath,
  CATALOG_HTML_CACHE_CONTROL,
  COMPARISON_HTML_CACHE_CONTROL,
  acceptsHtml,
  cacheControlForHtml,
  computeEtag,
  htmlCacheControl,
  ifNoneMatchSatisfied,
  normalizesByRedirect,
} from './ssr-cache';

describe('SSR HTML cache policy', () => {
  it('caches anonymous catalog HTML publicly, revalidates client shells, never caches 5xx', () => {
    expect(htmlCacheControl('/', 200)).toBe(CATALOG_HTML_CACHE_CONTROL);
    expect(htmlCacheControl('/p/hoodie', 200)).toBe(CATALOG_HTML_CACHE_CONTROL);
    expect(htmlCacheControl('/c/vetements/chaussures', 200)).toBe(CATALOG_HTML_CACHE_CONTROL);
    expect(htmlCacheControl('/checkout', 200)).toBe('no-cache');
    expect(htmlCacheControl('/cart', 200)).toBe('no-cache');
    expect(htmlCacheControl('/legal/cgv', 200)).toBe('no-cache');
    expect(htmlCacheControl('/p/old-slug', 301)).toBe('public, max-age=3600');
    expect(htmlCacheControl('/nope', 404)).toBe('public, max-age=60');
    expect(htmlCacheControl('/', 503)).toBe('no-store');
    expect(CATALOG_HTML_CACHE_CONTROL).not.toMatch(/private|no-store/);
  });

  it('P14I-031: revalidates a cacheable page showing a prior price, still publicly', () => {
    const shown = '<main><p data-testid="omnibus-ref">Prix antérieur (30 j.) : <s>80,00 €</s></p></main>';
    const hidden = '<main><p data-testid="price">70,00 €</p></main>';
    expect(cacheControlForHtml(CATALOG_HTML_CACHE_CONTROL, shown)).toBe(COMPARISON_HTML_CACHE_CONTROL);
    expect(cacheControlForHtml(CATALOG_HTML_CACHE_CONTROL, hidden)).toBe(CATALOG_HTML_CACHE_CONTROL);
    expect(cacheControlForHtml(DEGRADED_LISTING_HTML_CACHE_CONTROL, shown)).toBe(COMPARISON_HTML_CACHE_CONTROL);
    expect(cacheControlForHtml('no-store', shown)).toBe('no-store');
    expect(cacheControlForHtml('no-cache', shown)).toBe('no-cache');
    expect(COMPARISON_HTML_CACHE_CONTROL).toMatch(/^public, no-cache$/);
  });

  it('computes the same weak ETag when only the TransferState key order differs', () => {
    const page = (state: string) =>
      `<html><body><p>Vêtements</p><script id="ng-state" type="application/json">${state}</script></body></html>`;
    const a = computeEtag(page('{"bootstrap":{"x":1},"resolve":{"y":2}}'));
    const b = computeEtag(page('{"resolve":{"y":2},"bootstrap":{"x":1}}'));
    const c = computeEtag(page('{"resolve":{"y":3},"bootstrap":{"x":1}}'));
    expect(a).toMatch(/^W\/"[A-Za-z0-9_-]+"$/);
    expect(a).toBe(b);
    expect(a).not.toBe(c);
  });

  it('matches If-None-Match lists, wildcards and weak prefixes', () => {
    expect(ifNoneMatchSatisfied('W/"abc"', 'W/"abc"')).toBe(true);
    expect(ifNoneMatchSatisfied('"zzz", "abc"', 'W/"abc"')).toBe(true);
    expect(ifNoneMatchSatisfied('*', 'W/"abc"')).toBe(true);
    expect(ifNoneMatchSatisfied('"zzz"', 'W/"abc"')).toBe(false);
    expect(ifNoneMatchSatisfied(undefined, 'W/"abc"')).toBe(false);
  });

  it('serves the maintenance page to browser navigations only', () => {
    expect(acceptsHtml('text/html,application/xhtml+xml')).toBe(true);
    expect(acceptsHtml('application/json')).toBe(false);
    expect(acceptsHtml(undefined)).toBe(false);
  });

  it('caches the search page like the catalog and knows the listing paths (P1.4f)', () => {
    expect(htmlCacheControl('/recherche', 200)).toBe(htmlCacheControl('/c/pulls', 200));
    expect(isListingPath('/recherche')).toBe(true);
    expect(isListingPath('/c/vetements/pulls')).toBe(true);
    expect(isListingPath('/p/pull')).toBe(false);
    expect(isListingPath('/rechercher')).toBe(false);
    expect(DEGRADED_LISTING_HTML_CACHE_CONTROL).toBe('public, max-age=15');
  });
});

describe('listing normalization by redirect (P14F-040)', () => {
  it('never redirects a listing with terms, so no header echoes them (R2-010)', () => {
    expect(normalizesByRedirect('/recherche', '?q=sonde+confidentielle&tri=nom')).toBe(false);
    expect(normalizesByRedirect('/recherche', '?q=%20&tri=nom')).toBe(true);
    expect(normalizesByRedirect('/recherche', '')).toBe(true);
    expect(normalizesByRedirect('/c/vetements/pulls', '?q=x')).toBe(false);
    expect(normalizesByRedirect('/c/vetements/pulls', '?page=2&tri=nom')).toBe(true);
    expect(normalizesByRedirect('/p/pull', '?a=1')).toBe(false);
  });
});

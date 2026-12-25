import { isPlatformServer } from '@angular/common';
import { HttpErrorResponse } from '@angular/common/http';
import { PLATFORM_ID, RESPONSE_INIT, type Signal, effect, inject } from '@angular/core';

import { LISTING_CACHE_HEADER, type ListingCacheMode } from './listing-url';

/**
 * SSR response of a listing page (injection context): `404` for an unknown category or a page
 * past the end, `400` for a refused query, `503` for any other API failure (a generic `503`
 * included: maintenance page, never cached), and the cache mode `server.ts` applies to the HTML
 * (`degraded` → 15 s public, `no-store`). Only the typed `search_unavailable` problem keeps a
 * `200` page with its own message, always `no-store`.
 */
export function bindListingResponse(error: Signal<unknown>, cacheMode: Signal<ListingCacheMode | null>): void {
  const platformId = inject(PLATFORM_ID);
  const responseInit = inject(RESPONSE_INIT, { optional: true });
  if (!isPlatformServer(platformId) || !responseInit) {
    return;
  }
  effect(() => {
    const err = error();
    // 404: unknown category or page past the end; 400: a query the API refused (shown, never the
    // maintenance page); any other failure is an outage (5xx → static maintenance page).
    // `503 search_unavailable` keeps a 200 page with its own message, never cached.
    const typedUnavailable = isSearchUnavailable(err);
    if (err instanceof HttpErrorResponse && !typedUnavailable) {
      responseInit.status = err.status === 404 || err.status === 400 ? err.status : 503;
    }
    const mode = typedUnavailable ? 'no-store' : cacheMode();
    if (mode) {
      setHtmlCacheMode(responseInit, mode);
    }
  });
}

/** Tells `server.ts` how long the HTML may be cached; also used by a home page with a part missing. */
export function setHtmlCacheMode(responseInit: ResponseInit, mode: ListingCacheMode): void {
  // Angular only adds its default `Content-Type` when no header was set: keep the document
  // recognizable as HTML by `server.ts` (which applies the cache mode and strips the marker).
  responseInit.headers = {
    'Content-Type': 'text/html;charset=UTF-8',
    ...(responseInit.headers as Record<string, string> | undefined),
    [LISTING_CACHE_HEADER]: mode,
  };
}

/** `true` for a `404` API answer. */
export function isNotFound(error: unknown): boolean {
  return (error as { status?: number } | undefined)?.status === 404;
}

/** RFC 9457 type of the API's « search engine unavailable » problem. */
export const SEARCH_UNAVAILABLE_TYPE = 'urn:gelyan:error:search_unavailable';

/**
 * `true` for the typed `503 search_unavailable` API answer only: any other `503` (an API
 * outage) is a failure of the page, never the search page's own message.
 */
export function isSearchUnavailable(error: unknown): boolean {
  const err = error as { status?: number; error?: unknown } | null | undefined;
  if (err?.status !== 503) return false;
  let body = err.error;
  if (typeof body === 'string') {
    try {
      body = JSON.parse(body) as unknown;
    } catch {
      return false;
    }
  }
  return (body as { type?: unknown } | null | undefined)?.type === SEARCH_UNAVAILABLE_TYPE;
}

import { isPlatformServer } from '@angular/common';
import { HttpErrorResponse } from '@angular/common/http';
import { PLATFORM_ID, RESPONSE_INIT, type Signal, effect, inject } from '@angular/core';

import { LISTING_CACHE_HEADER, type ListingCacheMode } from './listing-url';

/**
 * SSR response of a listing page (injection context): `404` for an unknown category or a page
 * past the end, `503` for any other API failure, and the cache mode `server.ts` applies to the
 * HTML (`degraded` → 15 s public, `no-store`).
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
    // `503 search_unavailable` keeps a 200 page with its own message.
    if (err instanceof HttpErrorResponse && err.status !== 503) {
      responseInit.status = err.status === 404 || err.status === 400 ? err.status : 503;
    }
    const mode = cacheMode();
    if (mode) {
      // Angular only adds its default `Content-Type` when no header was set: keep the document
      // recognizable as HTML by `server.ts` (which applies the cache mode and strips the marker).
      responseInit.headers = {
        'Content-Type': 'text/html;charset=UTF-8',
        ...(responseInit.headers as Record<string, string> | undefined),
        [LISTING_CACHE_HEADER]: mode,
      };
    }
  });
}

/** `true` for a `404` API answer. */
export function isNotFound(error: unknown): boolean {
  return (error as { status?: number } | undefined)?.status === 404;
}

/** `true` for the `503 search_unavailable` API answer. */
export function isSearchUnavailable(error: unknown): boolean {
  return (error as { status?: number } | undefined)?.status === 503;
}

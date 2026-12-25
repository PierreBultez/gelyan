import type { HttpRequest, HttpResourceRequest } from '@angular/common/http';
import { InjectionToken, inject } from '@angular/core';

import { API_ORIGIN } from './api-origin';

const PUBLIC_CATALOG = /\/api\/store\/v1\/(bootstrap|home|resolve|search|categories\/[^/]+\/products)$/;

/**
 * The only answers written in the server HTML: the same for every visitor, without cookie or token.
 * Anything else (terms text, form tokens, capabilities) is asked again by the browser.
 */
export function isPublicCatalogRequest(request: HttpRequest<unknown>): boolean {
  return request.method === 'GET' && PUBLIC_CATALOG.test(request.url);
}

/** `true` in the application, where the server HTML is hydrated; unset in component tests. */
export const ABSOLUTE_RESOURCE_URLS = new InjectionToken<boolean>('GELYAN_ABSOLUTE_RESOURCE_URLS', {
  providedIn: 'root',
  factory: () => false,
});

/**
 * Options of a generated resource whose answer is part of the server HTML.
 *
 * `httpResource` reads the transferred answer at once, before any interceptor, under the URL of the
 * request. The server stored it under the public origin that `apiOriginInterceptor` adds later: with
 * a relative URL the read misses, and the page drops its server HTML for a skeleton during hydration
 * (a layout shift). With the absolute URL, the first render is the one of the server.
 */
export function transferredResource(): { request?: (request: HttpResourceRequest) => HttpResourceRequest } {
  const origin = inject(ABSOLUTE_RESOURCE_URLS) ? inject(API_ORIGIN) : '';
  return origin ? { request: (request) => ({ ...request, url: `${origin}${request.url}` }) } : {};
}

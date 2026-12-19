import { isPlatformBrowser, isPlatformServer } from '@angular/common';
import { HttpErrorResponse } from '@angular/common/http';
import { effect, inject, PLATFORM_ID, RESPONSE_INIT, type Signal } from '@angular/core';
import { Router } from '@angular/router';
import type { ResolveRouteResponseDto } from '@gelyan/sdk-angular';

import { canonicalListingSearch, canonicalListingSearchWithoutTerms } from './listing-url';

/** Storefront entity kinds that own a page prefix. */
export type StorefrontPageKind = 'product' | 'category' | 'cms_page';

const PAGE_PREFIX: Record<StorefrontPageKind, string> = {
  product: '/p/',
  category: '/c/',
  cms_page: '/',
};

/** Public URL of a canonical storefront path for an entity kind, or `null` if the kind has no page. */
export function storefrontUrlFor(kind: string | null | undefined, path: string): string | null {
  if (kind !== 'product' && kind !== 'category' && kind !== 'cms_page') {
    return null;
  }
  return `${PAGE_PREFIX[kind]}${path.replace(/^\/+/, '')}`;
}

export interface StorefrontRedirect {
  status: 301 | 302;
  location: string;
}

/**
 * Decide whether a `/resolve` answer must send the shopper elsewhere:
 * - `kind = "redirect"`: follow it with the prefix of the TARGET entity (`redirect_target_type`),
 *   never the prefix of the page that happened to receive it (a renamed category reached through
 *   `/p/...` must land on `/c/...`).
 * - a product resolved on the category page (or vice versa): 301 to its canonical page, so a
 *   cross-type URL never renders a blank `200` duplicate.
 */
export function redirectForResolvedRoute(
  value: ResolveRouteResponseDto | undefined,
  pageKind: StorefrontPageKind,
  listingSearch = '',
): StorefrontRedirect | null {
  if (!value) {
    return null;
  }
  if (value.kind === 'redirect' && value.redirect_to) {
    const target = value.redirect_target_type ?? pageKind;
    const location = storefrontUrlFor(target, value.redirect_to);
    // A renamed category keeps the listing state of the old address (filters, sort, page,
    // campaign parameters); a product page never inherits listing filters, and a category
    // redirect never echoes a search term in `Location`.
    const search =
      pageKind === 'category' && target === 'category'
        ? canonicalListingSearchWithoutTerms(listingSearch)
        : '';
    return location ? { status: value.http_status === 302 ? 302 : 301, location: `${location}${search}` } : null;
  }
  if (value.kind !== pageKind && value.canonical_path) {
    const location = storefrontUrlFor(value.kind, value.canonical_path);
    return location ? { status: 301, location } : null;
  }
  return null;
}

/** HTTP status the SSR response must carry when `/resolve` failed (soft-404 prevention). */
export function statusForResolveError(error: unknown): number {
  if (error instanceof HttpErrorResponse && error.status === 404) {
    return 404;
  }
  return 503;
}

/**
 * Wire SSR status codes and redirects for a storefront page backed by `/resolve`
 * (must be called in an injection context, e.g. a component constructor):
 * - server: `301/302 + Location`, or `404` / `503` when the path cannot be resolved;
 * - browser: client-side `replaceUrl` navigation for redirects.
 */
export function bindStorefrontRouteStatus(
  resolved: {
    value: Signal<ResolveRouteResponseDto | undefined>;
    error: Signal<unknown>;
    hasValue: () => boolean;
  },
  pageKind: StorefrontPageKind,
): void {
  const platformId = inject(PLATFORM_ID);
  const responseInit = inject(RESPONSE_INIT, { optional: true });
  const router = inject(Router);

  effect(() => {
    const error = resolved.error();
    if (error) {
      if (isPlatformServer(platformId) && responseInit) {
        responseInit.status = statusForResolveError(error);
      }
      return;
    }
    // `value()` throws while the resource is in an error state: only read it once it has one.
    if (!resolved.hasValue()) {
      return;
    }
    const listingSearch =
      pageKind === 'category' ? canonicalListingSearch(new URL(router.url, 'http://localhost').search) : '';
    const redirect = redirectForResolvedRoute(resolved.value(), pageKind, listingSearch);
    if (!redirect) {
      return;
    }
    if (isPlatformServer(platformId) && responseInit) {
      responseInit.status = redirect.status;
      responseInit.headers = {
        ...(responseInit.headers as Record<string, string> | undefined),
        Location: redirect.location,
      };
    } else if (isPlatformBrowser(platformId)) {
      void router.navigateByUrl(redirect.location, { replaceUrl: true });
    }
  });
}

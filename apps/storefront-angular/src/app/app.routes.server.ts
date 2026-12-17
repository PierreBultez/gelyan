import { RenderMode, type ServerRoute } from '@angular/ssr';

/**
 * Catalog pages are server-rendered (SEO, JSON-LD, HTTP 301/404/503 from `/resolve`) and cacheable
 * (`src/ssr-cache.ts`). Cart, checkout, confirmation, account and tracking pages hold private data: client-rendered
 * shells.
 */
export const serverRoutes: ServerRoute[] = [
  { path: '', renderMode: RenderMode.Server },
  { path: 'p/:path', renderMode: RenderMode.Server },
  { path: 'c/**', renderMode: RenderMode.Server },
  // P1.4f: search results are server-rendered (shared URLs), always `noindex, follow`.
  { path: 'recherche', renderMode: RenderMode.Server },
  { path: 'cart', renderMode: RenderMode.Client },
  { path: 'checkout', renderMode: RenderMode.Client },
  { path: 'order-confirmation', renderMode: RenderMode.Client },
  // P1.4a: account and tracking pages are browser-only; their SSR shell is generic.
  { path: 'compte', renderMode: RenderMode.Client },
  { path: 'compte/**', renderMode: RenderMode.Client },
  { path: 'suivi-commande', renderMode: RenderMode.Client },
  { path: '**', renderMode: RenderMode.Server },
];

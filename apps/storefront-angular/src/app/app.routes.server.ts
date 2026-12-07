import { RenderMode, type ServerRoute } from '@angular/ssr';

/**
 * Catalog pages are server-rendered (SEO, JSON-LD, HTTP 301/404/503 from `/resolve`) and cacheable
 * (`src/ssr-cache.ts`). Cart, checkout and confirmation hold private data: client-rendered shells.
 */
export const serverRoutes: ServerRoute[] = [
  { path: '', renderMode: RenderMode.Server },
  { path: 'p/:path', renderMode: RenderMode.Server },
  { path: 'c/**', renderMode: RenderMode.Server },
  { path: 'cart', renderMode: RenderMode.Client },
  { path: 'checkout', renderMode: RenderMode.Client },
  { path: 'order-confirmation', renderMode: RenderMode.Client },
  { path: '**', renderMode: RenderMode.Server },
];

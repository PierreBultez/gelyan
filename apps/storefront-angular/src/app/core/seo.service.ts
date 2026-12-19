import { DOCUMENT } from '@angular/common';
import { Service, inject } from '@angular/core';
import { Meta, Title } from '@angular/platform-browser';

import { StoreContextService } from './store-context.service';

export interface PageMeta {
  title: string;
  description?: string | null;
  /**
   * Root-relative canonical path (`/p/...`, `/c/...`), made absolute with the store's public origin
   * (`/bootstrap` `base_url`); omitted for non-indexable pages.
   */
  canonicalPath?: string | null;
  /** `noindex` for cart, checkout, confirmation and error pages. */
  noindex?: boolean;
  /** Explicit robots directive (listings: `noindex, follow`); wins over `noindex`. */
  robots?: string | null;
}

const SITE_SUFFIX = 'Kopang';

/**
 * Serialize JSON-LD safely for an inline `<script type="application/ld+json">`: `<`, `>`, `&` and
 * the line separators are escaped so stored catalog text can never close the script element.
 */
export function serializeJsonLd(data: unknown): string {
  return JSON.stringify(data)
    .replace(/</g, '\\u003c')
    .replace(/>/g, '\\u003e')
    .replace(/&/g, '\\u0026')
    .replace(/\u2028/g, '\\u2028')
    .replace(/\u2029/g, '\\u2029');
}

/** Title, description, canonical link and JSON-LD blocks, rendered server-side (SSR). */
@Service()
export class SeoService {
  private readonly document = inject(DOCUMENT);
  private readonly title = inject(Title);
  private readonly meta = inject(Meta);
  private readonly store = inject(StoreContextService);

  /** Absolute URL of a root-relative path on the store's public origin (never the request host). */
  absoluteUrl(path: string): string {
    return `${this.store.baseUrl()}${path}`;
  }

  setPage(page: PageMeta): void {
    // Merchant meta titles often already carry the brand: never suffix it twice.
    this.title.setTitle(page.title.includes(SITE_SUFFIX) ? page.title : `${page.title} — ${SITE_SUFFIX}`);
    if (page.description) {
      this.meta.updateTag({ name: 'description', content: page.description });
    } else {
      this.meta.removeTag('name="description"');
    }
    if (this.store.demoMode()) {
      // A public demo must never be indexed, even when a page type was written for a real shop.
      const robots = page.robots ?? (page.noindex ? 'noindex' : null);
      this.meta.updateTag({
        name: 'robots',
        content: robots && robots.toLowerCase().includes('noindex') ? robots : 'noindex',
      });
    } else if (page.robots) {
      this.meta.updateTag({ name: 'robots', content: page.robots });
    } else if (page.noindex) {
      this.meta.updateTag({ name: 'robots', content: 'noindex' });
    } else {
      this.meta.removeTag('name="robots"');
    }
    this.setCanonical(page.canonicalPath ?? null);
  }

  /** Replace (or remove with `null`) the JSON-LD block identified by `id`. */
  setJsonLd(id: string, data: unknown | null): void {
    const head = this.document.head;
    const elementId = `ld-${id}`;
    let script = this.document.getElementById(elementId) as HTMLScriptElement | null;
    if (data === null) {
      script?.remove();
      return;
    }
    if (!script) {
      script = this.document.createElement('script');
      script.id = elementId;
      script.type = 'application/ld+json';
      head.appendChild(script);
    }
    script.textContent = serializeJsonLd(data);
  }

  private setCanonical(path: string | null): void {
    const head = this.document.head;
    let link = head.querySelector<HTMLLinkElement>('link[rel="canonical"]');
    if (!path) {
      link?.remove();
      return;
    }
    if (!link) {
      link = this.document.createElement('link');
      link.rel = 'canonical';
      head.appendChild(link);
    }
    link.setAttribute('href', this.absoluteUrl(path));
  }
}

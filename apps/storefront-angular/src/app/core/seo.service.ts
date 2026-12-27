import { DOCUMENT } from '@angular/common';
import { Service, effect, inject, signal, untracked } from '@angular/core';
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
  /**
   * Picture shown when the page is shared (root-relative or absolute). Without one, the page uses
   * the sharing image chosen by the merchant, if any; never a picture of the theme.
   */
  image?: string | null;
}

/**
 * Everything this service writes in the head, in the order it is rendered. The shop settings may
 * arrive before or after the page: without a fixed order, the same page would get another `ETag`.
 */
const HEAD_ORDER = [
  'meta[name="description"]',
  'meta[name="robots"]',
  'link[rel="canonical"]',
  'meta[property="og:type"]',
  'meta[property="og:site_name"]',
  'meta[property="og:title"]',
  'meta[property="og:description"]',
  'meta[property="og:url"]',
  'meta[property="og:image"]',
  'meta[name="twitter:card"]',
  'script[type="application/ld+json"]',
] as const;

/** Name of the fictional brand: only a demo shop carries it. */
const DEMO_BRAND = 'Kopang';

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

  private readonly page = signal<PageMeta | null>(null);

  constructor() {
    // The shop settings may arrive after the page: its name, origin and sharing image follow.
    effect(() => {
      const page = this.page();
      if (page) this.apply(page);
    });
  }

  setPage(page: PageMeta): void {
    this.page.set(page);
    untracked(() => this.apply(page));
  }

  private apply(page: PageMeta): void {
    const site = this.store.demoMode() ? DEMO_BRAND : (this.store.value()?.store_name ?? '');
    // Merchant meta titles often already carry the brand: never suffix it twice.
    this.title.setTitle(!site || page.title.includes(site) ? page.title : `${page.title} — ${site}`);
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
    this.setSharing(page, site);
    this.arrangeHead();
  }

  /** Puts the tags right after the title, which the page shell always contains. */
  private arrangeHead(): void {
    const head = this.document.head;
    let previous: Element | null = head.querySelector('title');
    if (!previous) return;
    for (const selector of HEAD_ORDER) {
      for (const element of Array.from(head.querySelectorAll(selector))) {
        if (previous.nextSibling !== element) head.insertBefore(element, previous.nextSibling);
        previous = element;
      }
    }
  }

  /** Open Graph tags of the public pages: a cart or an order is not meant to be shared. */
  private setSharing(page: PageMeta, site: string): void {
    const shared = !!page.canonicalPath;
    const picture = page.image || this.store.value()?.sharing_image?.url;
    const tags: Record<string, string | null | undefined> = {
      'og:type': 'website',
      'og:site_name': site,
      'og:title': page.title,
      'og:description': page.description,
      'og:url': page.canonicalPath && this.absoluteUrl(page.canonicalPath),
      'og:image': picture && (picture.startsWith('http') ? picture : this.absoluteUrl(picture)),
    };
    for (const [property, content] of Object.entries(tags)) {
      if (shared && content) this.meta.updateTag({ property, content });
      else this.meta.removeTag(`property="${property}"`);
    }
    if (shared && picture) this.meta.updateTag({ name: 'twitter:card', content: 'summary_large_image' });
    else this.meta.removeTag('name="twitter:card"');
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
    this.arrangeHead();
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

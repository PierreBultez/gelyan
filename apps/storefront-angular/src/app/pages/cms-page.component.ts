import { Component, computed, effect, inject } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { NavigationEnd, Router } from '@angular/router';
import { resolveStorefrontPathResource } from '@gelyan/sdk-angular';
import { filter, map, startWith } from 'rxjs';

import { bindStorefrontRouteStatus } from '../core/storefront-route';
import { SeoService } from '../core/seo.service';
import { LegalNavComponent } from '../layout/legal-nav.component';
import { GuaranteePageComponent } from './guarantee-page.component';
import { LegalPageComponent } from './legal-page.component';
import { NotFoundPageComponent } from './not-found-page.component';

function cmsPathFromUrl(url: string): string {
  const pathname = new URL(url, 'http://localhost').pathname;
  return decodeURIComponent(pathname).replace(/^\/+|\/+$/g, '');
}

/**
 * Every non-cart/account route (the footer pages `legal/*` and `aide/*`, free merchant pages and
 * old CMS slugs) resolves through the cookieless `/resolve` endpoint (`target_type = 'cms_page'`)
 * and renders server-side with the same cache rules as product pages. A slug change answers 301
 * from the old URL through the shared route status binder.
 */
@Component({
  selector: 'kp-cms-page',
  imports: [GuaranteePageComponent, LegalNavComponent, LegalPageComponent, NotFoundPageComponent],
  template: `
    @if (notFound()) {
      <gelyan-not-found-page />
    } @else if (resolved.error()) {
      <section class="kp-section kp-stack mx-auto max-w-[42rem] gap-4" role="alert">
        <h1 class="kp-h1">Page temporairement indisponible</h1>
        <p>Nous n’avons pas pu charger cette page. Réessayez dans quelques minutes.</p>
      </section>
    } @else if (page(); as current) {
      @if (current.page_key) {
        <div class="kp-cols kp-cols--side kp-cols--g64">
          <kp-legal-nav class="kp-section" />
          @if (current.page_key === 'legal_guarantees') {
            <kp-guarantee-page />
          } @else {
            <kp-legal-page [pageKey]="current.page_key" [page]="current" />
          }
        </div>
      } @else {
        <article class="kp-section kp-stack mx-auto max-w-[42rem] gap-5 [overflow-wrap:anywhere]">
          <h1 class="kp-h1">{{ current.title }}</h1>
          @if (current.body_html; as html) {
            <section class="kp-rich-text kp-rich-text--page" data-testid="cms-merchant-text" [innerHTML]="html"></section>
          }
        </article>
      }
    } @else {
      <p class="kp-section" role="status">Chargement de la page…</p>
    }
  `,
})
export class CmsPageComponent {
  private readonly router = inject(Router);
  private readonly seo = inject(SeoService);
  private readonly currentUrl = toSignal(
    this.router.events.pipe(
      filter((event): event is NavigationEnd => event instanceof NavigationEnd),
      map((event) => event.urlAfterRedirects),
      startWith(this.router.url),
    ),
    { initialValue: this.router.url },
  );
  protected readonly path = computed(() => cmsPathFromUrl(this.currentUrl()));
  private readonly resolveParams = computed(() => ({ path: this.path() }));
  protected readonly resolved = resolveStorefrontPathResource(this.resolveParams);
  protected readonly page = computed(() => {
    if (!this.resolved.hasValue()) return null;
    const value = this.resolved.value();
    return value.kind === 'cms_page' ? (value.cms_page ?? null) : null;
  });
  protected readonly notFound = computed(() => {
    const error = this.resolved.error() as { status?: number } | undefined;
    return error?.status === 404;
  });

  constructor() {
    bindStorefrontRouteStatus(this.resolved, 'cms_page');
    effect(() => {
      const value = this.resolved.hasValue() ? this.resolved.value() : undefined;
      if (value?.kind === 'cms_page' && value.cms_page) {
        const page = value.cms_page;
        this.seo.setPage({
          title: page.meta_title || page.title,
          description: page.meta_description ?? null,
          canonicalPath: value.canonical_path ? `/${value.canonical_path}` : null,
          noindex: page.noindex,
        });
      }
    });
  }
}

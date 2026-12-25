import { DOCUMENT, isPlatformServer } from '@angular/common';
import { Component, PLATFORM_ID, RESPONSE_INIT, computed, effect, inject } from '@angular/core';
import { RouterLink } from '@angular/router';
import { getStorefrontHomeResource } from '@gelyan/sdk-angular';

import { setHtmlCacheMode } from '../../core/listing-page';
import { SeoService } from '../../core/seo.service';
import { StoreContextService } from '../../core/store-context.service';
import { transferredResource } from '../../core/transferred-resource';
import { AlertComponent } from '../../ui/alert.component';
import { planHomeSections } from './home-layout';
import {
  HomeCampaignComponent,
  HomeDepartmentsComponent,
  HomeEditorialComponent,
  HomeNewProductsComponent,
} from './home-sections.component';

/** Display face of the theme (`kopang-theme.css`). */
const TITLE_FONT = '/fonts/space-grotesk-latin-wght-500-700.woff2';

/**
 * Home page (`docs/specs/demo-storefront.md` §3.3): the merchant's content from the cookieless
 * `GET /api/store/v1/home`, in one of the three layouts of the theme. The content decides what is
 * shown; `planHomeSections` decides the order, the `h1` and the eager image.
 */
@Component({
  selector: 'gelyan-home',
  imports: [
    RouterLink,
    AlertComponent,
    HomeCampaignComponent,
    HomeDepartmentsComponent,
    HomeEditorialComponent,
    HomeNewProductsComponent,
  ],
  host: { class: 'flex flex-col gap-8 pt-4 lg:gap-14 lg:pt-5' },
  template: `
    @if (content(); as home) {
      @if (home.is_fallback) {
        <h1 class="kp-hero-title break-words">{{ home.store_name }}</h1>
      }
      @for (section of sections(); track section.id) {
        @switch (section.id) {
          @case ('campaign') {
            <kp-home-campaign [content]="home.campaign!" [plan]="section" />
          }
          @case ('departments') {
            <kp-home-departments [content]="home.departments!" [plan]="section" />
          }
          @case ('new_products') {
            <kp-home-new-products [content]="home.new_products!" [plan]="section" />
          }
          @case ('editorial') {
            <kp-home-editorial [content]="home.editorial!" [plan]="section" [class.max-sm:hidden]="section.hiddenOnPhone" />
          }
        }
      }
    } @else if (home.error()) {
      <h1 class="kp-hero-title break-words">{{ store.storeName() }}</h1>
      <kp-alert tone="error" heading="Accueil momentanément incomplet">
        Le contenu de cette page ne répond pas. Les rayons et la recherche restent disponibles.
      </kp-alert>
      <nav aria-label="Rayons" class="flex flex-wrap gap-3">
        @for (link of store.mainMenu(); track link.url) {
          <a class="kp-btn" [routerLink]="link.url">{{ link.label }}</a>
        }
        <a class="kp-btn" routerLink="/recherche">Tous les produits</a>
      </nav>
    } @else {
      <div aria-busy="true">
        <p role="status" class="kp-sr">Chargement…</p>
        <div class="kp-skel aspect-[4/5] sm:aspect-[21/9]"></div>
      </div>
    }
  `,
})
export class HomeComponent {
  protected readonly store = inject(StoreContextService);
  private readonly seo = inject(SeoService);
  protected readonly home = getStorefrontHomeResource(undefined, transferredResource());

  protected readonly content = computed(() => (this.home.hasValue() ? this.home.value() : undefined));
  protected readonly sections = computed(() => {
    const home = this.content();
    return home ? planHomeSections(home) : [];
  });

  constructor() {
    const responseInit = inject(RESPONSE_INIT, { optional: true });
    const document = inject(DOCUMENT);
    if (isPlatformServer(inject(PLATFORM_ID)) && responseInit) {
      // The large campaign title breaks differently in the fallback font: with a late font, all the
      // section moves on a phone. The other pages keep the body face as their only font preload.
      const font = document.createElement('link');
      for (const [name, value] of Object.entries({
        rel: 'preload', href: TITLE_FONT, as: 'font', type: 'font/woff2', crossorigin: '',
      })) {
        font.setAttribute(name, value);
      }
      document.head.appendChild(font);
      effect(() => {
        const failed = [this.home.error(), this.store.bootstrap.error()].filter(Boolean).length;
        // Both: the API is down, `server.ts` answers the static 503 page. One: the page is usable
        // but incomplete, so no cache may keep it.
        if (failed === 2) responseInit.status = 503;
        else if (failed === 1) setHtmlCacheMode(responseInit, 'no-store');
      });
    }
    effect(() => {
      const name = this.content()?.store_name ?? this.store.storeName();
      // Without `/bootstrap`, neither the public origin nor the demo mode is known.
      const known = !this.store.bootstrap.error();
      this.seo.setPage({
        title: name,
        description: this.store.demoMode()
          ? 'Kopang, boutique de démonstration Gelyan : vêtements de travail et de plein air.'
          : `${name} : boutique en ligne.`,
        canonicalPath: known ? '/' : null,
        noindex: !known,
      });
    });
  }
}

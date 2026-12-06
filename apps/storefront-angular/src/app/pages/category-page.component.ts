import { DOCUMENT } from '@angular/common';
import { Component, DestroyRef, computed, effect, inject } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { ActivatedRoute } from '@angular/router';
import { resolveStorefrontPathResource } from '@gelyan/sdk-angular';
import { map } from 'rxjs';

import { SeoService } from '../core/seo.service';
import { bindStorefrontRouteStatus } from '../core/storefront-route';
import { AlertComponent } from '../ui/alert.component';
import { BreadcrumbComponent, type Crumb, breadcrumbJsonLd } from '../ui/breadcrumb.component';
import { type ProductCardData, ProductCardComponent } from '../ui/product-card.component';
import { NotFoundPageComponent } from './not-found-page.component';

/** Category listing (maquette « Catégorie »): title, count, 2/4-column ruled grid of cards. */
@Component({
  selector: 'gelyan-category-page',
  imports: [BreadcrumbComponent, ProductCardComponent, AlertComponent, NotFoundPageComponent],
  template: `
    @if (resolved.isLoading() && !resolved.hasValue()) {
      <div aria-busy="true">
        <p role="status" class="kp-sr">Chargement…</p>
        <div class="kp-skel h-10 w-64"></div>
      </div>
    } @else if (notFound()) {
      <gelyan-not-found-page />
    } @else if (resolved.error()) {
      <kp-alert tone="error" heading="Rayon momentanément indisponible">
        Le catalogue ne répond pas. Réessayez dans quelques minutes.
      </kp-alert>
    } @else if (category(); as category) {
      <kp-breadcrumb [items]="crumbs()" />
      <div class="kp-stack gap-2 pt-4 pb-5">
        <h1 class="kp-h1">{{ category.name }}</h1>
        @if (category.description) {
          <p class="kp-muted max-w-[640px]">{{ category.description }}</p>
        }
      </div>
      <div class="kp-row flex-wrap justify-between gap-3 border-t-2 border-border-strong py-3">
        <p class="kp-sm kp-strong num">{{ countLabel() }}</p>
      </div>
      @if (products().length === 0) {
        <p class="kp-muted py-8">Aucun produit dans ce rayon pour le moment.</p>
      } @else {
        <div class="kp-grid kp-grid--4">
          @for (product of products(); track product.path) {
            <kp-product-card [product]="product" />
          }
        </div>
      }
    }
  `,
})
export class CategoryPageComponent {
  private readonly route = inject(ActivatedRoute);
  private readonly seo = inject(SeoService);
  private readonly document = inject(DOCUMENT);

  protected readonly categoryPath = toSignal(
    this.route.url.pipe(map((segments) => segments.map((s) => s.path).join('/'))),
    { initialValue: '' },
  );
  protected readonly resolveParams = computed(() => ({ path: this.categoryPath() }));
  protected readonly resolved = resolveStorefrontPathResource(this.resolveParams);

  protected readonly category = computed(() =>
    this.resolved.hasValue() ? (this.resolved.value()?.category ?? null) : null,
  );
  protected readonly notFound = computed(() => {
    const error = this.resolved.error() as { status?: number } | undefined;
    return error?.status === 404;
  });

  protected readonly products = computed<ProductCardData[]>(() =>
    (this.category()?.products ?? []).map((p) => ({
      name: p.name,
      path: p.path,
      price_display: p.price_display,
      in_stock: p.in_stock,
      image_url: p.image_url,
      omnibus: p.omnibus,
      tax_included: p.tax_included,
    })),
  );

  protected readonly countLabel = computed(() => {
    const n = this.products().length;
    return n === 1 ? '1 produit' : `${n} produits`;
  });

  protected readonly crumbs = computed<Crumb[]>(() => {
    const category = this.category();
    return [
      { label: 'Accueil', url: '/' },
      { label: category?.name ?? '', url: category ? `/c/${category.canonical_path}` : null },
    ];
  });

  constructor() {
    bindStorefrontRouteStatus(this.resolved, 'category');
    effect(() => {
      const category = this.category();
      if (!category) {
        return;
      }
      this.seo.setPage({
        title: category.meta_title || category.name,
        description: category.meta_description ?? category.description,
        canonicalPath: `/c/${category.canonical_path}`,
      });
      this.seo.setJsonLd('breadcrumb', breadcrumbJsonLd(this.crumbs(), this.origin()));
    });
    inject(DestroyRef).onDestroy(() => this.seo.setJsonLd('breadcrumb', null));
  }

  private origin(): string {
    return this.document.location?.origin ?? '';
  }
}

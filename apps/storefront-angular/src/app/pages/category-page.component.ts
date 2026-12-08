import { Component, DestroyRef, computed, effect, inject } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { ActivatedRoute, RouterLink } from '@angular/router';
import { resolveStorefrontPathResource } from '@gelyan/sdk-angular';
import { map } from 'rxjs';

import { SeoService } from '../core/seo.service';
import { StoreContextService } from '../core/store-context.service';
import { bindStorefrontRouteStatus } from '../core/storefront-route';
import { AlertComponent } from '../ui/alert.component';
import { BreadcrumbComponent, type Crumb, breadcrumbJsonLd } from '../ui/breadcrumb.component';
import { IconComponent } from '../ui/icon.component';
import { type ProductCardData, ProductCardComponent } from '../ui/product-card.component';
import { NotFoundPageComponent } from './not-found-page.component';

/** `?page=` as a page number ≥ 1 (anything else is page 1). */
export function pageParam(raw: string | null): number {
  const page = raw && /^\d{1,4}$/.test(raw) ? Number.parseInt(raw, 10) : 1;
  return page >= 1 ? page : 1;
}

/**
 * Category listing (maquette « Catégorie »): breadcrumb with the ancestor categories, title, real
 * product count of the whole subtree, 2/4-column ruled grid of cards, « Produits 1 à 48 sur 96 »
 * and Précédent / Suivant links (`?page=N`, a page past the end is a real 404).
 */
@Component({
  selector: 'gelyan-category-page',
  imports: [RouterLink, BreadcrumbComponent, ProductCardComponent, AlertComponent, IconComponent, NotFoundPageComponent],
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
        <p class="kp-sm kp-strong num" data-testid="product-count">{{ countLabel() }}</p>
      </div>
      @if (products().length === 0) {
        <p class="kp-muted py-8">Aucun produit dans ce rayon pour le moment.</p>
      } @else {
        <div class="kp-grid kp-grid--4">
          @for (product of products(); track product.path; let first = $first) {
            <kp-product-card [product]="product" [priority]="first" />
          }
        </div>
        @if (pageCount() > 1) {
          <nav class="kp-row flex-wrap items-center justify-between gap-3 pt-6" aria-label="Pages du rayon">
            <p class="kp-sm num" data-testid="page-range">{{ rangeLabel() }}</p>
            <div class="flex gap-3">
              @if (category.page > 1) {
                <a class="kp-btn" [routerLink]="[]" [queryParams]="{ page: category.page > 2 ? category.page - 1 : null }" rel="prev">
                  <kp-icon name="chevron-left" size="sm" />Précédent<span class="kp-sr"> : page {{ category.page - 1 }}</span>
                </a>
              }
              @if (category.page < pageCount()) {
                <a class="kp-btn" [routerLink]="[]" [queryParams]="{ page: category.page + 1 }" rel="next">
                  Suivant<span class="kp-sr"> : page {{ category.page + 1 }}</span><kp-icon name="chevron-right" size="sm" />
                </a>
              }
            </div>
          </nav>
        }
      }
    }
  `,
})
export class CategoryPageComponent {
  private readonly route = inject(ActivatedRoute);
  private readonly seo = inject(SeoService);
  private readonly store = inject(StoreContextService);

  protected readonly categoryPath = toSignal(
    this.route.url.pipe(map((segments) => segments.map((s) => s.path).join('/'))),
    { initialValue: '' },
  );
  private readonly page = toSignal(this.route.queryParamMap.pipe(map((q) => pageParam(q.get('page')))), {
    initialValue: 1,
  });
  protected readonly resolveParams = computed(() => {
    const page = this.page();
    return page > 1 ? { path: this.categoryPath(), page } : { path: this.categoryPath() };
  });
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
      product_type: p.product_type,
      has_price_range: p.has_price_range,
      list_swatches: p.list_swatches,
      image_url: p.image_url,
      image_variants: p.image_variants,
      omnibus: p.omnibus,
      tax_included: p.tax_included,
    })),
  );

  /** Products of the whole category subtree (every page), not only this page. */
  protected readonly countLabel = computed(() => {
    const n = this.category()?.total_products ?? 0;
    return n === 1 ? '1 produit' : `${n} produits`;
  });
  protected readonly pageCount = computed(() => {
    const category = this.category();
    return category ? Math.max(1, Math.ceil(category.total_products / category.page_size)) : 1;
  });
  protected readonly rangeLabel = computed(() => {
    const category = this.category();
    if (!category || category.products.length === 0) {
      return '';
    }
    const first = (category.page - 1) * category.page_size + 1;
    const last = first + category.products.length - 1;
    return `Produits ${first} à ${last} sur ${category.total_products}`;
  });

  /** Accueil / ancestor categories (root first) / this category (maquette « Catégorie »). */
  protected readonly crumbs = computed<Crumb[]>(() => {
    const category = this.category();
    return [
      { label: 'Accueil', url: '/' },
      ...(category?.breadcrumbs ?? []).map((crumb) => ({ label: crumb.name, url: `/c/${crumb.path}` })),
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
      const base = `/c/${category.canonical_path}`;
      this.seo.setPage({
        title: category.page > 1 ? `${category.meta_title || category.name} — page ${category.page}` : category.meta_title || category.name,
        description: category.meta_description ?? category.description,
        canonicalPath: category.page > 1 ? `${base}?page=${category.page}` : base,
      });
      this.seo.setJsonLd('breadcrumb', breadcrumbJsonLd(this.crumbs(), this.store.baseUrl()));
    });
    inject(DestroyRef).onDestroy(() => this.seo.setJsonLd('breadcrumb', null));
  }
}

import { Component, DestroyRef, computed, effect, inject, linkedSignal } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { ActivatedRoute, Router, RouterLink } from '@angular/router';
import {
  type ListStorefrontCategoryProductsParams,
  type StorefrontListingDto,
  listStorefrontCategoryProductsResource,
  resolveStorefrontPathResource,
} from '@gelyan/sdk-angular';
import { map } from 'rxjs';

import { bindListingResponse, isNotFound } from '../core/listing-page';
import {
  type ListingCacheMode,
  type ListingUrlState,
  listingApiParams,
  listingQueryParams,
  listingSeo,
  parseListingParams,
} from '../core/listing-url';
import { SeoService } from '../core/seo.service';
import { StoreContextService } from '../core/store-context.service';
import { bindStorefrontRouteStatus } from '../core/storefront-route';
import { AlertComponent } from '../ui/alert.component';
import { BreadcrumbComponent, type Crumb, breadcrumbJsonLd } from '../ui/breadcrumb.component';
import { ListingResultsComponent } from '../ui/listing-results.component';
import { NotFoundPageComponent } from './not-found-page.component';

/** `?page=` as a page number ≥ 1 (anything else is page 1). */
export function pageParam(raw: string | null): number {
  const page = raw && /^\d{1,4}$/.test(raw) ? Number.parseInt(raw, 10) : 1;
  return page >= 1 ? page : 1;
}

/**
 * Category listing (maquette « Catégorie », P1.4f): breadcrumb, title, sub-categories, then the
 * faceted listing served by the search index (`/categories/{id}/products`) with filters in the
 * URL (`/c/vetements/pulls?color=noir&size=m&tri=prix-croissant`). While search is down the API
 * answers from SQL without filters (`facets_unavailable`) and the page says so.
 */
@Component({
  selector: 'gelyan-category-page',
  imports: [RouterLink, BreadcrumbComponent, AlertComponent, NotFoundPageComponent, ListingResultsComponent],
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
      @if (listingValue()?.subcategories; as subcategories) {
        @if (subcategories.length > 0) {
          <nav aria-label="Sous-rayons" class="pb-4">
            <ul class="flex flex-wrap gap-2">
              @for (sub of subcategories; track sub.id) {
                <li><a class="kp-btn kp-btn--secondary" [routerLink]="'/c/' + sub.path">{{ sub.name }}</a></li>
              }
            </ul>
          </nav>
        }
      }
      @if (listingValue()?.facets_unavailable) {
        <kp-alert tone="info" heading="Filtres momentanément indisponibles" data-testid="facets-unavailable">
          Tous les produits du rayon restent affichés ; les filtres reviendront dans quelques instants.
        </kp-alert>
      }
      @if (listingInvalid()) {
        <kp-alert tone="warning" heading="Filtres non valides" data-listing-error data-testid="listing-invalid">
          Cette adresse contient des filtres que la boutique ne reconnaît pas.
          <a [routerLink]="'/c/' + category.canonical_path">Voir tous les produits du rayon</a>
        </kp-alert>
      } @else if (listing.error() && !listingNotFound()) {
        <kp-alert tone="error" heading="Produits momentanément indisponibles" data-listing-error>
          Le catalogue ne répond pas. Réessayez dans quelques minutes.
        </kp-alert>
      } @else {
        <kp-listing-results
          [listing]="listingValue()"
          [state]="state()"
          [currencySymbol]="store.currencySymbol()"
          paginationLabel="Pages du rayon"
          (stateChange)="navigate($event)"
        >
          <p empty class="kp-muted py-8">Aucun produit dans ce rayon pour le moment.</p>
        </kp-listing-results>
      }
    }
  `,
})
export class CategoryPageComponent {
  private readonly route = inject(ActivatedRoute);
  private readonly router = inject(Router);
  private readonly seo = inject(SeoService);
  protected readonly store = inject(StoreContextService);

  protected readonly categoryPath = toSignal(
    this.route.url.pipe(map((segments) => segments.map((s) => s.path).join('/'))),
    { initialValue: '' },
  );
  private readonly queryParams = toSignal(this.route.queryParams, { initialValue: {} });
  protected readonly resolveParams = computed(() => ({ path: this.categoryPath() }));
  protected readonly resolved = resolveStorefrontPathResource(this.resolveParams);

  protected readonly category = computed(() =>
    this.resolved.hasValue() ? (this.resolved.value()?.category ?? null) : null,
  );
  /** The filters of the committed URL: what the next API request must use. */
  private readonly routeState = computed<ListingUrlState>(() =>
    parseListingParams(this.queryParams(), this.store.categoryFilterCodes()),
  );
  /**
   * The state shown by the controls. Local changes are applied immediately, before the router
   * publishes the new query params, so a second action (e.g. clearing then sorting) can never
   * reuse the previous filters while the navigation is still settling.
   */
  protected readonly state = linkedSignal<ListingUrlState>(() => this.routeState());

  private readonly categoryId = computed(() => this.category()?.id);
  /** Waits for the bootstrap (filter codes) so a shared URL never loses its filters. */
  private readonly apiParams = computed(() =>
    this.store.value()
      ? (listingApiParams(this.routeState(), { search: false }) as ListStorefrontCategoryProductsParams)
      : undefined,
  );
  protected readonly listing = listStorefrontCategoryProductsResource(this.categoryId, this.apiParams);
  /**
   * The last listing stays on screen while the next one loads, so a filter change never tears
   * the panel down (focus stays on the control that changed).
   */
  protected readonly listingValue = linkedSignal<StorefrontListingDto | null, StorefrontListingDto | null>({
    source: () => (this.listing.hasValue() ? (this.listing.value() ?? null) : null),
    computation: (next, previous) => next ?? (this.listing.isLoading() ? (previous?.value ?? null) : null),
  });
  protected readonly listingNotFound = computed(() => isNotFound(this.listing.error()));
  protected readonly listingInvalid = computed(() => (this.listing.error() as { status?: number } | undefined)?.status === 400);
  protected readonly notFound = computed(() => isNotFound(this.resolved.error()) || this.listingNotFound());
  private readonly cacheMode = computed<ListingCacheMode | null>(() =>
    this.listingValue()?.facets_unavailable ? 'degraded' : null,
  );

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
    bindListingResponse(this.listing.error, this.cacheMode);
    effect(() => {
      const category = this.category();
      if (!category) {
        return;
      }
      const state = this.routeState();
      const seo = listingSeo('category', `/c/${category.canonical_path}`, state);
      const title = category.meta_title || category.name;
      this.seo.setPage({
        title: state.page > 1 ? `${title} — page ${state.page}` : title,
        description: category.meta_description ?? category.description,
        canonicalPath: seo.canonicalPath,
        robots: seo.robots,
      });
      this.seo.setJsonLd('breadcrumb', breadcrumbJsonLd(this.crumbs(), this.store.baseUrl()));
    });
    inject(DestroyRef).onDestroy(() => this.seo.setJsonLd('breadcrumb', null));
  }

  /** New filter state: same page, canonical query, no scroll and no focus move. */
  protected navigate(state: ListingUrlState): void {
    this.state.set(state);
    void this.router.navigate([], {
      relativeTo: this.route,
      queryParams: listingQueryParams(state),
      scroll: 'manual',
    });
  }
}

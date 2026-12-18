import { Location } from '@angular/common';
import { Component, afterNextRender, computed, effect, inject, linkedSignal } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { ActivatedRoute, Router, RouterLink } from '@angular/router';
import {
  type ListingCategoryLinkDto,
  type StorefrontListingDto,
  type SearchStorefrontProductsParams,
  searchStorefrontProductsResource,
} from '@gelyan/sdk-angular';

import { bindListingResponse, isSearchUnavailable } from '../core/listing-page';
import {
  type ListingCacheMode,
  type ListingUrlState,
  canonicalListingSearch,
  listingApiParams,
  listingQueryParams,
  listingSeo,
  parseListingParams,
} from '../core/listing-url';
import { SeoService } from '../core/seo.service';
import { StoreContextService } from '../core/store-context.service';
import { AlertComponent } from '../ui/alert.component';
import { BreadcrumbComponent, type Crumb } from '../ui/breadcrumb.component';
import { ListingResultsComponent } from '../ui/listing-results.component';

/**
 * Search results page `/recherche?q=…` (P1.4f, spec §5): the faceted listing of the search index
 * (category filter included), always `noindex, follow`. Empty states: no terms, no result (the
 * terms, spelling advice and the main categories), search unavailable (message + categories).
 */
@Component({
  selector: 'gelyan-search-page',
  imports: [RouterLink, AlertComponent, BreadcrumbComponent, ListingResultsComponent],
  template: `
    <kp-breadcrumb [items]="crumbs" />
    <div class="kp-stack gap-2 pt-4 pb-5">
      <h1 class="kp-h1" data-testid="search-title">
        @if (state().q) {
          Résultats pour « {{ state().q }} »
        } @else {
          Recherche
        }
      </h1>
    </div>
    @if (!state().q) {
      <p class="kp-muted pb-8" data-testid="search-empty-query">
        Saisissez un mot dans le champ de recherche pour trouver un produit.
      </p>
    } @else if (unavailable()) {
      <kp-alert tone="warning" heading="Recherche momentanément indisponible" data-listing-error data-testid="search-unavailable">
        Notre moteur de recherche ne répond pas. Réessayez dans quelques minutes ou parcourez nos rayons.
      </kp-alert>
      <nav aria-label="Rayons" class="pt-6">
        <ul class="flex flex-wrap gap-2">
          @for (category of store.mainCategories(); track category.id) {
            <li><a class="kp-btn kp-btn--secondary" [routerLink]="'/c/' + category.path">{{ category.name }}</a></li>
          } @empty {
            <li><a class="kp-btn kp-btn--secondary" routerLink="/">Retour à l'accueil</a></li>
          }
        </ul>
      </nav>
    } @else if (search.error()) {
      <kp-alert tone="error" heading="Recherche impossible" data-listing-error>
        Votre recherche n'a pas pu aboutir. Vérifiez les termes saisis et réessayez.
      </kp-alert>
    } @else {
      <kp-listing-results
        [listing]="listingValue()"
        [state]="state()"
        [currencySymbol]="store.currencySymbol()"
        paginationLabel="Pages de résultats"
        (stateChange)="navigate($event)"
      >
        <div empty class="kp-stack gap-4 py-8" data-testid="search-no-results">
          <p class="kp-strong">Aucun produit ne correspond à « {{ state().q }} ».</p>
          <ul class="kp-muted list-disc pl-5">
            <li>Vérifiez l'orthographe des mots saisis.</li>
            <li>Essayez un terme plus général ou un synonyme.</li>
            <li>Utilisez moins de mots.</li>
          </ul>
          @if (mainCategories().length > 0) {
            <nav aria-label="Rayons principaux">
              <p class="kp-strong pb-2">Parcourez nos rayons</p>
              <ul class="flex flex-wrap gap-2">
                @for (category of mainCategories(); track category.id) {
                  <li><a class="kp-btn kp-btn--secondary" [routerLink]="'/c/' + category.path">{{ category.name }}</a></li>
                }
              </ul>
            </nav>
          }
        </div>
      </kp-listing-results>
    }
  `,
})
export class SearchPageComponent {
  private readonly route = inject(ActivatedRoute);
  private readonly router = inject(Router);
  private readonly seo = inject(SeoService);
  protected readonly store = inject(StoreContextService);

  protected readonly crumbs: Crumb[] = [
    { label: 'Accueil', url: '/' },
    { label: 'Recherche', url: null },
  ];

  private readonly queryParams = toSignal(this.route.queryParams, { initialValue: {} });
  /** The filters of the committed URL: what the next API request must use. */
  private readonly routeState = computed<ListingUrlState>(() =>
    parseListingParams(this.queryParams(), this.store.searchFilterCodes()),
  );
  /**
   * The state shown by the controls. Local changes are applied immediately, before the router
   * publishes the new query params, so a second action (e.g. clearing then sorting) can never
   * reuse the previous filters while the navigation is still settling.
   */
  protected readonly state = linkedSignal<ListingUrlState>(() => this.routeState());
  private readonly apiParams = computed(() => {
    const state = this.routeState();
    if (!state.q || !this.store.value()) {
      return undefined;
    }
    return listingApiParams(state, { search: true }) as SearchStorefrontProductsParams;
  });
  protected readonly search = searchStorefrontProductsResource(this.apiParams);
  /**
   * The last listing stays on screen while the next one loads, so a filter change never tears
   * the panel down (focus stays on the control that changed).
   */
  protected readonly listingValue = linkedSignal<StorefrontListingDto | null, StorefrontListingDto | null>({
    source: () => (this.search.hasValue() ? (this.search.value() ?? null) : null),
    computation: (next, previous) => next ?? (this.search.isLoading() ? (previous?.value ?? null) : null),
  });
  protected readonly unavailable = computed(() => isSearchUnavailable(this.search.error()));
  protected readonly mainCategories = computed<readonly ListingCategoryLinkDto[]>(
    () => this.listingValue()?.main_categories ?? [],
  );
  private readonly cacheMode = computed<ListingCacheMode | null>(() => (this.unavailable() ? 'no-store' : null));

  constructor() {
    bindListingResponse(this.search.error, this.cacheMode);
    // The server never redirects a search with terms (its `Location` would carry them): the
    // address is put in canonical order here, without a navigation nor a new request.
    const location = inject(Location);
    afterNextRender(() => {
      const { pathname, search } = window.location;
      const canonical = canonicalListingSearch(search);
      if (canonical !== search && !(canonical === '' && search === '?')) {
        // The router's own history state (navigation id, page id) is kept for Back/Forward.
        location.replaceState(pathname, canonical.replace(/^\?/, ''), location.getState());
      }
    });
    effect(() => {
      const state = this.routeState();
      const seo = listingSeo('search', '/recherche', state);
      this.seo.setPage({
        title: state.q ? `Recherche « ${state.q} »` : 'Recherche',
        canonicalPath: seo.canonicalPath,
        robots: seo.robots,
      });
    });
  }

  protected navigate(state: ListingUrlState): void {
    this.state.set(state);
    void this.router.navigate([], {
      relativeTo: this.route,
      queryParams: listingQueryParams(state),
      scroll: 'manual',
    });
  }
}

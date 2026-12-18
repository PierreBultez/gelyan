import { Dialog, DialogRef, DIALOG_DATA } from '@angular/cdk/dialog';
import { DOCUMENT } from '@angular/common';
import { Component, DestroyRef, ElementRef, type Signal, computed, effect, inject, input, model, viewChild } from '@angular/core';
import { RouterLink } from '@angular/router';
import type {
  AppliedListingFilterDto,
  StorefrontListingDto,
  StorefrontProductSummaryDto,
} from '@gelyan/sdk-angular';

import {
  type ListingUrlState,
  type SortSlug,
  listingQueryParams,
  sortSlugOf,
  withoutFilter,
  withoutFilters,
} from '../core/listing-url';
import { IconComponent } from './icon.component';
import { ListingFiltersComponent } from './listing-filters.component';
import { type ProductCardData, ProductCardComponent } from './product-card.component';

/** `n produit(s)` in French. */
export function productCountLabel(n: number): string {
  return n <= 1 ? `${n} produit` : `${n} produits`;
}

/** Polite announcement after a change: `Aucun produit trouvé`, `1 produit trouvé`, `n produits trouvés`. */
export function resultsAnnouncement(n: number): string {
  if (n === 0) return 'Aucun produit trouvé';
  return n === 1 ? '1 produit trouvé' : `${n} produits trouvés`;
}

/** Card data of a listing item (prices rendered verbatim). */
export function listingCard(p: StorefrontProductSummaryDto): ProductCardData {
  return {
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
    variant_query: p.variant_query,
  };
}

interface FilterDialogData {
  listing: Signal<StorefrontListingDto | null>;
  state: Signal<ListingUrlState>;
  currencySymbol: Signal<string>;
  change: (state: ListingUrlState) => void;
}

/**
 * Mobile filter dialog (CDK, under 768 px): the same panel, applied live, closed by « Afficher N
 * produits ». The CDK restores focus to the « Filtrer » button on close. The CDK hides the page
 * from assistive technology while it is open, so the dialog carries its own polite live region.
 */
@Component({
  selector: 'kp-listing-filter-dialog',
  imports: [ListingFiltersComponent, IconComponent],
  host: { class: 'kp-dialog flex max-h-[100dvh] flex-col' },
  template: `
    <p class="kp-sr" aria-live="polite" aria-atomic="true" data-testid="dialog-announcement">{{ announcement() }}</p>
    <div class="kp-dialog__head">
      <h2 class="kp-h3" id="kp-filter-dialog-title">Filtrer</h2>
      <button type="button" class="kp-btn kp-btn--icon kp-btn--ghost" (click)="close()" aria-label="Fermer les filtres">
        <kp-icon name="cross" />
      </button>
    </div>
    <div class="kp-dialog__body overflow-y-auto">
      @if (data.listing(); as listing) {
        <kp-listing-filters
          idPrefix="kp-filters-dialog"
          [facets]="listing.facets"
          [state]="data.state()"
          [currencySymbol]="data.currencySymbol()"
          (stateChange)="data.change($event)"
        />
      }
    </div>
    <div class="kp-dialog__foot">
      <button type="button" class="kp-btn kp-btn--primary kp-btn--block" (click)="close()" data-testid="dialog-show-results">
        Afficher {{ countLabel() }}
      </button>
    </div>
  `,
})
export class ListingFilterDialogComponent {
  protected readonly data = inject<FilterDialogData>(DIALOG_DATA);
  private readonly ref = inject(DialogRef);
  protected readonly countLabel = computed(() => productCountLabel(this.data.listing()?.total ?? 0));
  protected readonly announcement = computed(() => resultsAnnouncement(this.data.listing()?.total ?? 0));

  protected close(): void {
    this.ref.close();
  }
}

/**
 * Results of a listing (spec §5): count announced in a polite live region, sort select, page
 * size, removable chips + « Tout effacer », filter column (≥ 768 px) or « Filtrer » dialog, card
 * grid, pagination links. Changes are emitted as URL states; the page navigates.
 */
@Component({
  selector: 'kp-listing-results',
  imports: [RouterLink, ProductCardComponent, ListingFiltersComponent, IconComponent],
  template: `
    @let data = listing();
    <p class="kp-sr" aria-live="polite" aria-atomic="true" data-testid="results-announcement">{{ announcement() }}</p>
    <div class="kp-row flex-wrap items-end justify-between gap-3 border-t-2 border-border-strong py-3">
      <p #productCount class="kp-sm kp-strong num" tabindex="-1" data-testid="product-count">{{ countLabel() }}</p>
      <div class="kp-row flex-wrap items-end gap-3">
        @if (showFilters()) {
          <button
            type="button"
            class="kp-btn md:hidden"
            (click)="openDialog()"
            aria-haspopup="dialog"
            data-testid="open-filters"
          >
            Filtrer
            @if (activeFilterCount() > 0) {
              <span class="num">({{ activeFilterCount() }})</span>
            }
          </button>
        }
        @if (data && data.sorts.length > 1) {
          <div class="kp-field">
            <label class="kp-label" [for]="sortId">Trier par</label>
            <select class="kp-select" [id]="sortId" (change)="onSort($event)" data-testid="sort-select">
              @for (sort of data.sorts; track sort.code) {
                <option [value]="slug(sort.code)" [selected]="sort.selected">{{ sort.label }}</option>
              }
            </select>
          </div>
        }
        <div class="kp-field">
          <label class="kp-label" [for]="perPageId">Par page</label>
          <select class="kp-select" [id]="perPageId" (change)="onPerPage($event)" data-testid="per-page-select">
            @for (size of pageSizes; track size) {
              <option [value]="size" [selected]="data?.page_size === size">{{ size }}</option>
            }
          </select>
        </div>
      </div>
    </div>
    @if (applied().length > 0) {
      <ul class="flex flex-wrap items-center gap-2 pb-4" aria-label="Filtres appliqués" data-testid="applied-filters">
        @for (chip of applied(); track chip.facet + chip.value) {
          <li class="kp-chip">
            <span><span class="kp-sr">{{ chip.facet_label }} : </span>{{ chip.label }}</span>
            <button type="button" (click)="remove(chip, $event)" [attr.aria-label]="'Retirer le filtre ' + chip.facet_label + ' : ' + chip.label">
              <kp-icon name="cross" size="sm" />
            </button>
          </li>
        }
        <li>
          <button type="button" class="kp-btn kp-btn--tertiary" (click)="clearAll()" data-testid="clear-filters">Tout effacer</button>
        </li>
      </ul>
    }
    <div [class]="showFilters() ? 'grid gap-6 md:grid-cols-[240px_minmax(0,1fr)]' : 'grid gap-6'">
      @if (showFilters() && data) {
        <aside class="hidden md:block" aria-label="Filtres">
          <kp-listing-filters
            [facets]="data.facets"
            [state]="state()"
            [currencySymbol]="currencySymbol()"
            (stateChange)="state.set($event)"
          />
        </aside>
      }
      <div class="min-w-0">
        @if (data && data.items.length > 0) {
          <div class="kp-grid kp-grid--3">
            @for (product of cards(); track product.path; let first = $first) {
              <kp-product-card [product]="product" [priority]="first" />
            }
          </div>
          @if (data.page_count > 1) {
            <nav class="kp-row flex-wrap items-center justify-between gap-3 pt-6" [attr.aria-label]="paginationLabel()">
              <p class="kp-sm num" data-testid="page-range">{{ rangeLabel() }}</p>
              <div class="flex gap-3">
                @if (data.page > 1) {
                  <a class="kp-btn" [routerLink]="[]" [queryParams]="pageParams(data.page - 1)" rel="prev">
                    <kp-icon name="chevron-left" size="sm" />Précédent<span class="kp-sr"> : page {{ data.page - 1 }}</span>
                  </a>
                }
                @if (data.page < data.page_count) {
                  <a class="kp-btn" [routerLink]="[]" [queryParams]="pageParams(data.page + 1)" rel="next">
                    Suivant<span class="kp-sr"> : page {{ data.page + 1 }}</span><kp-icon name="chevron-right" size="sm" />
                  </a>
                }
              </div>
            </nav>
          }
        } @else if (applied().length > 0) {
          <div class="kp-stack gap-3 py-8" data-testid="empty-filtered">
            <p class="kp-strong">Aucun produit ne correspond à ces filtres.</p>
            @if (lastApplied(); as last) {
              <button type="button" class="kp-btn self-start" (click)="remove(last, $event)">
                Retirer le filtre « {{ last.label }} »
              </button>
            }
          </div>
        } @else if (!data) {
          <div aria-busy="true" class="py-8">
            <p role="status" class="kp-sr">Chargement des produits…</p>
            <div class="kp-skel h-64 w-full"></div>
          </div>
        } @else {
          <ng-content select="[empty]" />
        }
        @if (data?.total_capped) {
          <p class="kp-sm kp-muted pt-3">Certains produits ne sont pas affichés : affinez votre recherche.</p>
        }
      </div>
    </div>
  `,
})
export class ListingResultsComponent {
  private readonly dialog = inject(Dialog);
  /**
   * The open « Filtrer » dialog. When the page swaps these results for an error message, the
   * dialog must not stay open over it on stale filters and totals: it closes with them, and
   * focus moves to the page's error message (`data-listing-error`), the « Filtrer » button it
   * would return to being gone.
   */
  private dialogRef: DialogRef<unknown, ListingFilterDialogComponent> | null = null;

  constructor() {
    const document = inject(DOCUMENT);
    // A degraded SQL fallback removes the filters: the open dialog must close and hand
    // focus to the fallback alert, not to a removed « Filtrer » button or <body>.
    effect(() => {
      if (this.listing()?.facets_unavailable) this.closeDialogAndFocusFallback(document);
    });
    inject(DestroyRef).onDestroy(() => this.closeDialogAndFocusFallback(document));
  }
  private readonly productCount = viewChild<ElementRef<HTMLElement>>('productCount');

  private closeDialogAndFocusFallback(document: Document): void {
    const ref = this.dialogRef;
    if (!ref) return;
    this.dialogRef = null;
    ref.close();
    // After the dialog's own focus restoration, which runs when it closes.
    setTimeout(() => {
      const target = document.querySelector<HTMLElement>(
        '[data-listing-error], [data-testid="facets-unavailable"]',
      );
      if (!target) return;
      if (!target.hasAttribute('tabindex')) target.setAttribute('tabindex', '-1');
      target.focus();
    });
  }

  readonly listing = input<StorefrontListingDto | null>(null);
  // A second control can fire before the next render. Update the local value
  // synchronously and emit stateChange from the same write.
  readonly state = model.required<ListingUrlState>();
  readonly currencySymbol = input('€');
  /** Accessible name of the pagination (`Pages du rayon`, `Pages de résultats`). */
  readonly paginationLabel = input('Pages de résultats');

  protected readonly sortId = 'kp-listing-sort';
  protected readonly perPageId = 'kp-listing-per-page';
  protected readonly pageSizes = [24, 48] as const;

  protected readonly showFilters = computed(() => (this.listing()?.facets.length ?? 0) > 0);
  protected readonly applied = computed<readonly AppliedListingFilterDto[]>(() => this.listing()?.applied ?? []);
  protected readonly lastApplied = computed(() => this.applied().at(-1) ?? null);
  protected readonly activeFilterCount = computed(() => this.applied().length);
  protected readonly cards = computed(() => (this.listing()?.items ?? []).map(listingCard));
  protected readonly countLabel = computed(() => productCountLabel(this.listing()?.total ?? 0));
  /** Announced after every change (no focus move). */
  protected readonly announcement = computed(() => {
    const listing = this.listing();
    return listing ? resultsAnnouncement(listing.total) : '';
  });
  protected readonly rangeLabel = computed(() => {
    const listing = this.listing();
    if (!listing || listing.items.length === 0) return '';
    const first = (listing.page - 1) * listing.page_size + 1;
    const last = first + listing.items.length - 1;
    return `Produits ${first} à ${last} sur ${listing.total}`;
  });

  protected slug(code: string): SortSlug | '' {
    return sortSlugOf(code) ?? '';
  }

  protected pageParams(page: number): Record<string, string> {
    return listingQueryParams({ ...this.state(), page });
  }

  protected onSort(event: Event): void {
    const value = (event.target as HTMLSelectElement).value as SortSlug;
    this.state.set({ ...this.state(), sort: value, page: 1 });
  }

  protected onPerPage(event: Event): void {
    const value = (event.target as HTMLSelectElement).value;
    this.state.set({ ...this.state(), perPage: value === '48' ? 48 : 24, page: 1 });
  }

  protected remove(chip: AppliedListingFilterDto, event?: Event): void {
    this.keepFocusNear(event?.currentTarget);
    this.state.set(withoutFilter(this.state(), chip.facet, chip.value));
  }

  protected clearAll(): void {
    this.productCount()?.nativeElement.focus({ preventScroll: true });
    this.state.set(withoutFilters(this.state()));
  }

  /**
   * The removed chip's button disappears with the next listing: move focus to
   * a neighbouring chip (kept by `track`), else to the product count, so
   * keyboard users never land on `<body>`.
   */
  private keepFocusNear(target: EventTarget | null | undefined): void {
    const item = target instanceof HTMLElement ? target.closest('li.kp-chip') : null;
    const sibling = (item?.nextElementSibling?.matches('.kp-chip') ? item.nextElementSibling : null)
      ?? (item?.previousElementSibling?.matches('.kp-chip') ? item.previousElementSibling : null);
    const next = sibling?.querySelector('button');
    if (next instanceof HTMLElement) {
      next.focus({ preventScroll: true });
    } else {
      this.productCount()?.nativeElement.focus({ preventScroll: true });
    }
  }

  protected openDialog(): void {
    const ref = this.dialog.open(ListingFilterDialogComponent, {
      data: {
        listing: this.listing,
        state: this.state,
        currencySymbol: this.currencySymbol,
        change: (state: ListingUrlState) => this.state.set(state),
      } satisfies FilterDialogData,
      ariaLabelledBy: 'kp-filter-dialog-title',
      width: '100vw',
      maxWidth: '560px',
      backdropClass: 'kp-scrim',
      restoreFocus: true,
      autoFocus: 'first-tabbable',
    });
    this.dialogRef = ref;
    ref.closed.subscribe(() => {
      if (this.dialogRef === ref) this.dialogRef = null;
    });
  }
}

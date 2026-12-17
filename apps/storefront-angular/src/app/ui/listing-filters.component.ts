import { Component, computed, input, linkedSignal, output, signal } from '@angular/core';
import { MatSliderModule } from '@angular/material/slider';
import type { ListingFacetDto, ListingPriceFacetDto } from '@gelyan/sdk-angular';

import {
  type ListingUrlState,
  toggleOption,
} from '../core/listing-url';

const CHECK_SVG = '<svg viewBox="0 0 16 16"><path d="M2.5 8.5l3.5 3.5 7.5-8"/></svg>';

/** Options shown before « Voir plus ». */
export const VISIBLE_OPTIONS = 8;

let nextId = 0;

/** Whole-unit field value → minor units, with the API's `minor_per_unit` (no money formatting). */
export function wholeToMinor(raw: string, minorPerUnit: number): number | null {
  const trimmed = raw.trim();
  if (!/^\d{1,9}$/.test(trimmed)) {
    return null;
  }
  return Number.parseInt(trimmed, 10) * minorPerUnit;
}

/** Selected bounds of the price facet in whole units (fields and slider), else the facet bounds. */
export function priceWholeBounds(price: ListingPriceFacetDto): { min: number; max: number } {
  const per = price.minor_per_unit > 0 ? price.minor_per_unit : 1;
  const min = price.selected_min_minor != null ? Math.floor(price.selected_min_minor / per) : price.min_whole;
  const max = price.selected_max_minor != null ? Math.ceil(price.selected_max_minor / per) : price.max_whole;
  return { min, max };
}

/**
 * Filter panel of a listing (spec §5): one `fieldset`/`legend` per facet in panel order,
 * checkboxes with counts (« Voir plus » after 8 options), « En stock uniquement » switch, and the
 * price as two labelled number fields linked to a Material range slider. Every change is emitted
 * at once as a new URL state; focus never moves.
 */
@Component({
  selector: 'kp-listing-filters',
  imports: [MatSliderModule],
  template: `
    <div class="kp-stack gap-5" data-testid="listing-filters">
      @for (facet of facets(); track facet.code) {
        <fieldset class="kp-stack gap-1 border-t border-border pt-4" [attr.data-facet]="facet.code">
          <legend class="kp-h4 pb-2">{{ facet.label }}</legend>
          @switch (facet.kind) {
            @case ('price') {
              @if (facet.price; as price) {
                <div class="kp-stack gap-3">
                  <div class="grid grid-cols-2 gap-3">
                    <div class="kp-field">
                      <label class="kp-label" [for]="uid + '-min'">Minimum ({{ currencySymbol() }})</label>
                      <input
                        class="kp-input"
                        [id]="uid + '-min'"
                        type="number"
                        inputmode="numeric"
                        [min]="price.min_whole"
                        [max]="price.max_whole"
                        step="1"
                        [value]="priceMin()"
                        (change)="onPriceField('min', $event, price)"
                        data-testid="price-min"
                      />
                    </div>
                    <div class="kp-field">
                      <label class="kp-label" [for]="uid + '-max'">Maximum ({{ currencySymbol() }})</label>
                      <input
                        class="kp-input"
                        [id]="uid + '-max'"
                        type="number"
                        inputmode="numeric"
                        [min]="price.min_whole"
                        [max]="price.max_whole"
                        step="1"
                        [value]="priceMax()"
                        (change)="onPriceField('max', $event, price)"
                        data-testid="price-max"
                      />
                    </div>
                  </div>
                  @if (price.max_whole > price.min_whole) {
                    <mat-slider
                      class="w-full"
                      [min]="price.min_whole"
                      [max]="price.max_whole"
                      step="1"
                      discrete
                      [displayWith]="sliderText"
                    >
                      <input
                        matSliderStartThumb
                        aria-label="Prix minimum"
                        [value]="priceMin()"
                        (valueChange)="onSliderValue('min', $event, price)"
                      />
                      <input
                        matSliderEndThumb
                        aria-label="Prix maximum"
                        [value]="priceMax()"
                        (valueChange)="onSliderValue('max', $event, price)"
                      />
                    </mat-slider>
                  }
                  <p class="kp-sm kp-muted num">De {{ price.min_display }} à {{ price.max_display }}</p>
                </div>
              }
            }
            @case ('availability') {
              @for (option of facet.options; track option.code) {
                <label class="kp-check" [class.is-checked]="option.selected">
                  <input
                    class="kp-sr"
                    type="checkbox"
                    role="switch"
                    [checked]="option.selected"
                    (change)="onStock($event)"
                    data-testid="in-stock-switch"
                  />
                  <span class="kp-check__box" aria-hidden="true">${CHECK_SVG}</span>
                  <span>{{ option.label }} <span class="kp-muted num">({{ option.count }})</span></span>
                </label>
              }
            }
            @default {
              @for (option of visibleOptions(facet); track option.code) {
                <label class="kp-check" [class.is-checked]="option.selected">
                  <input
                    class="kp-sr"
                    type="checkbox"
                    [checked]="option.selected"
                    (change)="onOption(facet, option.code, $event)"
                    [attr.data-option]="option.code"
                  />
                  <span class="kp-check__box" aria-hidden="true">${CHECK_SVG}</span>
                  <span>{{ option.label }} <span class="kp-muted num">({{ option.count }})</span></span>
                </label>
              }
              @if (facet.options.length > visibleCount) {
                <button
                  type="button"
                  class="kp-btn kp-btn--tertiary self-start"
                  [attr.aria-expanded]="isExpanded(facet.code)"
                  (click)="toggleExpanded(facet.code)"
                >
                  @if (isExpanded(facet.code)) {
                    Voir moins<span class="kp-sr"> : {{ facet.label }}</span>
                  } @else {
                    Voir plus ({{ facet.options.length - visibleCount }})<span class="kp-sr"> : {{ facet.label }}</span>
                  }
                </button>
              }
            }
          }
        </fieldset>
      }
    </div>
  `,
})
export class ListingFiltersComponent {
  readonly facets = input.required<readonly ListingFacetDto[]>();
  readonly state = input.required<ListingUrlState>();
  readonly currencySymbol = input('€');
  /** Thumb label and `aria-valuetext`: whole units with the symbol (`59 €`), never a computed amount. */
  protected readonly sliderText = (value: number): string => `${value} ${this.currencySymbol()}`;
  readonly stateChange = output<ListingUrlState>();

  protected readonly uid = `kp-filters-${nextId++}`;
  protected readonly visibleCount = VISIBLE_OPTIONS;
  private readonly expanded = signal<ReadonlySet<string>>(new Set());

  private readonly priceFacet = computed(() => this.facets().find((f) => f.kind === 'price')?.price ?? null);
  protected readonly priceMin = linkedSignal(() => {
    const price = this.priceFacet();
    return price ? priceWholeBounds(price).min : 0;
  });
  protected readonly priceMax = linkedSignal(() => {
    const price = this.priceFacet();
    return price ? priceWholeBounds(price).max : 0;
  });

  protected visibleOptions(facet: ListingFacetDto) {
    if (this.isExpanded(facet.code) || facet.options.length <= VISIBLE_OPTIONS) {
      return facet.options;
    }
    // The first 8, plus any selected option further down (a choice is never hidden).
    return facet.options.filter((o, index) => index < VISIBLE_OPTIONS || o.selected);
  }

  protected isExpanded(code: string): boolean {
    return this.expanded().has(code);
  }

  protected toggleExpanded(code: string): void {
    this.expanded.update((set) => {
      const next = new Set(set);
      if (next.has(code)) next.delete(code);
      else next.add(code);
      return next;
    });
  }

  protected onOption(facet: ListingFacetDto, code: string, event: Event): void {
    const on = (event.target as HTMLInputElement).checked;
    const state = this.state();
    if (facet.kind === 'category') {
      this.stateChange.emit({ ...state, category: on ? code : null, page: 1 });
      return;
    }
    this.stateChange.emit(toggleOption(state, facet.code, code, on));
  }

  protected onStock(event: Event): void {
    this.stateChange.emit({ ...this.state(), inStock: (event.target as HTMLInputElement).checked, page: 1 });
  }

  protected onPriceField(bound: 'min' | 'max', event: Event, price: ListingPriceFacetDto): void {
    const raw = (event.target as HTMLInputElement).value;
    const whole = /^\d{1,9}$/.test(raw.trim()) ? Number.parseInt(raw.trim(), 10) : null;
    if (bound === 'min') this.priceMin.set(whole ?? price.min_whole);
    else this.priceMax.set(whole ?? price.max_whole);
    this.applyPrice(price);
  }

  protected onSliderValue(bound: 'min' | 'max', value: number, price: ListingPriceFacetDto): void {
    if (bound === 'min') this.priceMin.set(value);
    else this.priceMax.set(value);
    // Emitted once the thumb is released (pointer) or moved (keyboard).
    this.applyPrice(price);
  }

  protected applyPrice(price: ListingPriceFacetDto): void {
    const per = price.minor_per_unit > 0 ? price.minor_per_unit : 1;
    let min = Math.max(this.priceMin(), price.min_whole);
    let max = Math.min(this.priceMax(), price.max_whole);
    if (min > max) [min, max] = [max, min];
    const atMin = min <= price.min_whole;
    const atMax = max >= price.max_whole;
    const next =
      atMin && atMax
        ? null
        : {
            min: atMin ? null : (wholeToMinor(String(min), per) ?? null),
            max: atMax ? null : (wholeToMinor(String(max), per) ?? null),
          };
    const current = this.state().price;
    if (JSON.stringify(current) === JSON.stringify(next)) {
      return;
    }
    this.stateChange.emit({ ...this.state(), price: next, page: 1 });
  }
}

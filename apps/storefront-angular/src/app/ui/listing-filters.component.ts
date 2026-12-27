import { Component, DestroyRef, ElementRef, afterRenderEffect, computed, inject, input, linkedSignal, output, signal } from '@angular/core';
import { MatSliderModule } from '@angular/material/slider';
import type { ListingFacetDto, ListingPriceFacetDto } from '@gelyan/sdk-angular';

import {
  type ListingUrlState,
  MAX_FILTER_GROUPS,
  MAX_FILTER_VALUES,
  canAddOption,
  toggleOption,
} from '../core/listing-url';

const CHECK_SVG = '<svg viewBox="0 0 16 16"><path d="M2.5 8.5l3.5 3.5 7.5-8"/></svg>';

/** Options shown before « Voir plus ». */
export const VISIBLE_OPTIONS = 8;

/** Whole-unit field value → minor units, with the API's `minor_per_unit` (no money formatting). */
export function wholeToMinor(raw: string, minorPerUnit: number): number | null {
  const trimmed = raw.trim();
  if (!/^\d{1,9}$/.test(trimmed)) {
    return null;
  }
  return Number.parseInt(trimmed, 10) * minorPerUnit;
}

/** Selected bounds of the price facet in whole units (fields and slider), else the facet bounds — all from the API. */
export function priceWholeBounds(price: ListingPriceFacetDto): { min: number; max: number } {
  return {
    min: price.selected_min_whole ?? price.min_whole,
    max: price.selected_max_whole ?? price.max_whole,
  };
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
    <div class="kp-stack gap-5" tabindex="-1" data-testid="listing-filters">
      @for (facet of facets(); track facet.code) {
        <fieldset class="kp-stack gap-1 border-t border-border pt-4" [attr.data-facet]="facet.code">
          <!-- Floated: a legend in its usual place sits on the border line, which then crosses it. -->
          <legend class="kp-h4 float-left w-full pb-2">{{ facet.label }}</legend>
          @switch (facet.kind) {
            @case ('price') {
              @if (facet.price; as price) {
                <div class="kp-stack gap-3">
                  <div class="grid grid-cols-2 gap-3">
                    <div class="kp-field">
                      <label class="kp-label" [for]="uid() + '-min'">Minimum ({{ currencySymbol() }})</label>
                      <input
                        class="kp-input"
                        [id]="uid() + '-min'"
                        type="number"
                        inputmode="numeric"
                        [min]="price.min_whole"
                        [max]="price.max_whole"
                        step="1"
                        [value]="priceMin()"
                        (change)="onPriceField('min', $event, price)"
                        [attr.aria-describedby]="priceError() ? uid() + '-price-error' : null"
                        data-testid="price-min"
                      />
                    </div>
                    <div class="kp-field">
                      <label class="kp-label" [for]="uid() + '-max'">Maximum ({{ currencySymbol() }})</label>
                      <input
                        class="kp-input"
                        [id]="uid() + '-max'"
                        type="number"
                        inputmode="numeric"
                        [min]="price.min_whole"
                        [max]="price.max_whole"
                        step="1"
                        [value]="priceMax()"
                        (change)="onPriceField('max', $event, price)"
                        [attr.aria-describedby]="priceError() ? uid() + '-price-error' : null"
                        data-testid="price-max"
                      />
                    </div>
                  </div>
                  @if (priceError()) {
                    <p class="kp-sm kp-error" role="alert" [id]="uid() + '-price-error'" data-testid="price-error">
                      {{ priceError() }}
                    </p>
                  }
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
                        (dragEnd)="onSliderCommit(price)"
                      />
                      <input
                        matSliderEndThumb
                        aria-label="Prix maximum"
                        [value]="priceMax()"
                        (valueChange)="onSliderValue('max', $event, price)"
                        (dragEnd)="onSliderCommit(price)"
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
              @let limit = limitMessage(facet);
              @if (limit) {
                <p class="kp-sm kp-muted" [id]="uid() + '-limit-' + facet.code" data-testid="filter-limit">{{ limit }}</p>
              }
              @for (option of visibleOptions(facet); track option.code) {
                <label class="kp-check" [class.is-checked]="option.selected" [class.is-disabled]="limit && !option.selected">
                  <input
                    class="kp-sr"
                    type="checkbox"
                    [checked]="option.selected"
                    [disabled]="!!limit && !option.selected"
                    [attr.aria-describedby]="limit && !option.selected ? uid() + '-limit-' + facet.code : null"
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
  /**
   * Prefix of the field ids: deterministic (the SSR HTML, hence its ETag, is the same on every
   * render), and distinct for the column panel and the mobile dialog, which can coexist.
   */
  readonly idPrefix = input('kp-filters');

  protected readonly uid = computed(() => this.idPrefix());
  /**
   * Message of a crossed price range (the URL keeps its last valid range). Any change of the
   * listing state (chip removed, « Tout effacer », another filter) clears it.
   */
  protected readonly priceError = linkedSignal<ListingUrlState, string | null>({
    source: () => this.state(),
    computation: () => null,
  });
  private readonly host: ElementRef<HTMLElement> = inject(ElementRef);
  private sliderCommitTimer: ReturnType<typeof setTimeout> | null = null;
  /** Box the shopper just unticked: the next facets may no longer list it (count 0, or past « Voir plus »). */
  private pendingFocus: { input: HTMLInputElement; facet: string; option: string } | null = null;

  constructor() {
    inject(DestroyRef).onDestroy(() => this.cancelSliderCommit());
    // Focus never falls back to <body>: when the unticked box disappears with the new facets,
    // focus the first box of the same filter, else the panel itself.
    afterRenderEffect(() => {
      const facets = this.facets();
      const pending = this.pendingFocus;
      if (!pending) return;
      if (pending.input.isConnected) {
        // The answer to the untick lists the option, unticked: nothing to do, and a later,
        // unrelated facets update must never move focus.
        const option = facets.find((f) => f.code === pending.facet)?.options.find((o) => o.code === pending.option);
        if (option && !option.selected) this.pendingFocus = null;
        return;
      }
      this.pendingFocus = null;
      const active = this.host.nativeElement.ownerDocument.activeElement;
      if (active && active !== this.host.nativeElement.ownerDocument.body && active.isConnected) return;
      const root = this.host.nativeElement.querySelector<HTMLElement>('[data-testid=listing-filters]');
      const sameFacet = root?.querySelector<HTMLElement>(`fieldset[data-facet="${CSS.escape(pending.facet)}"] input`);
      (sameFacet ?? root)?.focus({ preventScroll: true });
    });
  }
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
    const box = event.target as HTMLInputElement;
    const on = box.checked;
    this.pendingFocus = on ? null : { input: box, facet: facet.code, option: code };
    const state = this.state();
    if (facet.kind === 'category') {
      this.stateChange.emit({ ...state, category: on ? code : null, page: 1 });
      return;
    }
    this.stateChange.emit(toggleOption(state, facet.code, code, on));
  }

  protected onStock(event: Event): void {
    const box = event.target as HTMLInputElement;
    // Unticked with a zero count, the switch disappears with its facet: keep focus in the panel.
    this.pendingFocus = box.checked ? null : { input: box, facet: 'in_stock', option: 'true' };
    this.stateChange.emit({ ...this.state(), inStock: box.checked, page: 1 });
  }

  /**
   * Why no more option of this filter can be ticked (API bounds: 32 options of a filter, 16
   * filters), else `null`. Ticked options can always be unticked.
   */
  protected limitMessage(facet: ListingFacetDto): string | null {
    if (facet.kind !== 'options') return null;
    const state = this.state();
    if (canAddOption(state, facet.code)) return null;
    return Object.hasOwn(state.filters, facet.code)
      ? `${MAX_FILTER_VALUES} choix au plus pour ce filtre : retirez-en un pour en ajouter un autre.`
      : `${MAX_FILTER_GROUPS} filtres au plus à la fois : retirez-en un pour utiliser celui-ci.`;
  }

  protected onPriceField(bound: 'min' | 'max', event: Event, price: ListingPriceFacetDto): void {
    this.cancelSliderCommit();
    const raw = (event.target as HTMLInputElement).value;
    const whole = /^\d{1,9}$/.test(raw.trim()) ? Number.parseInt(raw.trim(), 10) : null;
    if (bound === 'min') this.priceMin.set(whole ?? price.min_whole);
    else this.priceMax.set(whole ?? price.max_whole);
    this.applyPrice(price);
  }

  protected onSliderValue(bound: 'min' | 'max', value: number, price: ListingPriceFacetDto): void {
    if (bound === 'min') this.priceMin.set(value);
    else this.priceMax.set(value);
    // A keyboard move has no pointer `dragEnd`: commit shortly after the last key. A pointer
    // drag calls `onSliderCommit` immediately on release and clears this timer.
    this.cancelSliderCommit();
    this.sliderCommitTimer = setTimeout(() => {
      this.sliderCommitTimer = null;
      this.applyPrice(price);
    }, 250);
  }

  protected onSliderCommit(price: ListingPriceFacetDto): void {
    this.cancelSliderCommit();
    this.applyPrice(price);
  }

  private cancelSliderCommit(): void {
    if (this.sliderCommitTimer !== null) {
      clearTimeout(this.sliderCommitTimer);
      this.sliderCommitTimer = null;
    }
  }

  protected applyPrice(price: ListingPriceFacetDto): void {
    const per = price.minor_per_unit > 0 ? price.minor_per_unit : 1;
    const shown = priceWholeBounds(price);
    const current = this.state().price;
    let min = Math.max(this.priceMin(), price.min_whole);
    let max = Math.min(this.priceMax(), price.max_whole);
    if (min > max) [min, max] = [max, min];
    // A bound the shopper did not touch keeps its exact minor value from the URL (a shared
    // `prix=-4917` stays 4917: it is never widened to the whole unit shown in the field).
    const toMinor = (
      whole: number,
      shownWhole: number,
      shownFrom: number | null | undefined,
      kept: number | null | undefined,
    ): number | null =>
      kept != null && shownFrom === kept && whole === shownWhole ? kept : wholeToMinor(String(whole), per);
    const minMinor = toMinor(min, shown.min, price.selected_min_minor, current?.min);
    const maxMinor = toMinor(max, shown.max, price.selected_max_minor, current?.max);
    // The whole-unit check above cannot see a kept exact bound crossing the new one
    // (`prix=7050-` then a maximum of 70): refused, the URL keeps its last valid range.
    if (minMinor != null && maxMinor != null && minMinor > maxMinor) {
      this.priceError.set('Le prix maximum doit être supérieur ou égal au prix minimum.');
      this.priceMin.set(shown.min);
      this.priceMax.set(shown.max);
      // The signals may be back to the value last rendered: Angular would then leave the typed
      // value in the field, so the fields are reset here too.
      const root = this.host.nativeElement;
      const minField = root.querySelector<HTMLInputElement>('[data-testid=price-min]');
      const maxField = root.querySelector<HTMLInputElement>('[data-testid=price-max]');
      if (minField) minField.value = String(shown.min);
      if (maxField) maxField.value = String(shown.max);
      return;
    }
    this.priceError.set(null);
    // A bound at (or past) the facet edge is no filter at all; compared in exact minor units.
    const atMin = minMinor == null || minMinor <= price.min_minor;
    const atMax = maxMinor == null || maxMinor >= price.max_minor;
    const next = atMin && atMax ? null : { min: atMin ? null : minMinor, max: atMax ? null : maxMinor };
    if (JSON.stringify(current) === JSON.stringify(next)) {
      return;
    }
    this.stateChange.emit({ ...this.state(), price: next, page: 1 });
  }
}

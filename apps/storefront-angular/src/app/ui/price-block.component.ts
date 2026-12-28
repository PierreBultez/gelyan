import { Component, computed, input } from '@angular/core';
import type { OmnibusReferenceDto } from '@gelyan/sdk-angular';

import { discountLabel } from '../core/format';
import { SaleBadgeComponent } from './badges.component';

/**
 * Price block (README §6). Renders the server `*_display` strings verbatim — it never formats,
 * rounds or computes money. Sale colour, `−X %` badge and « Prix antérieur (30 j.) » appear only
 * when `omnibus.show_discount_badge` is true (a fake promotion shows none of them).
 */
@Component({
  selector: 'kp-price-block',
  imports: [SaleBadgeComponent],
  template: `
    @if (variant() === 'page') {
      <div
        class="flex flex-wrap items-baseline justify-between gap-3 border-y-2 border-border-strong py-3"
      >
        <div class="flex flex-wrap items-center gap-3">
          @if (onSale()) {
            <span class="kp-sr">
              Promotion {{ discountText() }}@if (hasPriceRange()) { sur une variante}.
            </span>
          }
          <p
            class="price text-3xl font-semibold"
            [class.text-sale]="onSale()"
            data-testid="price"
          >
            @if (hasPriceRange()) {
              <span class="kp-pdp-price__from">À partir de</span>
            }
            {{ priceDisplay() }}
          </p>
          @if (onSale()) {
            <kp-sale-badge [percent]="omnibus()?.discount_percent" [decorative]="true" />
          }
        </div>
        <p class="kp-sm kp-muted text-right" data-testid="tax-line">{{ taxLine() }}</p>
      </div>
      @if (onSale() && omnibus()?.reference_price_display) {
        <p class="kp-sm kp-muted num" data-testid="omnibus-ref">
          Prix antérieur (30 j.) : <s>{{ omnibus()?.reference_price_display }}</s>
        </p>
      }
      @if (unitPriceDisplay()) {
        <p class="kp-sm num mt-2" data-testid="unit-price">soit {{ unitPriceDisplay() }}</p>
      }
    } @else {
      <div class="kp-stack gap-0.5">
        @if (onSale()) {
          <span class="kp-sr">
            Promotion {{ discountText() }}@if (hasPriceRange()) { sur une variante}.
          </span>
        }
        <p class="kp-price" [class.kp-price--sale]="onSale()" data-testid="price">
          @if (hasPriceRange()) {
            <span class="kp-price__from">À partir de </span>
          }
          {{ priceDisplay() }}
          @if (taxLine()) {
            <span class="kp-price__tax">{{ taxLine() }}</span>
          }
        </p>
        @if (onSale() && omnibus()?.reference_price_display) {
          <p class="kp-price__ref" data-testid="omnibus-ref">
            Prix antérieur (30 j.) : <s>{{ omnibus()?.reference_price_display }}</s>
          </p>
        }
        @if (unitPriceDisplay()) {
          <p class="kp-price__ref num" data-testid="unit-price">soit {{ unitPriceDisplay() }}</p>
        }
      </div>
    }
  `,
})
export class PriceBlockComponent {
  readonly priceDisplay = input.required<string>();
  readonly omnibus = input<OmnibusReferenceDto | null | undefined>(null);
  /** Already formatted by the API, unit included: `29,80 € / l`. */
  readonly unitPriceDisplay = input<string | null | undefined>(null);
  /** « TTC » on cards, « TTC · TVA 20 % incluse » (or the Art. 293 B mention) on the product page. */
  readonly taxLine = input<string>('TTC');
  readonly variant = input<'card' | 'page'>('card');
  /** Configurable product with distinct variant prices: prefixes « À partir de ». */
  readonly hasPriceRange = input(false);

  protected readonly onSale = computed(() => this.omnibus()?.show_discount_badge === true);
  protected readonly discountText = computed(
    () => discountLabel(this.omnibus()?.discount_percent) ?? '',
  );
}

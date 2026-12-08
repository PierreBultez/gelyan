import { Component, computed, inject, input } from '@angular/core';
import { RouterLink } from '@angular/router';
import type { OmnibusReferenceDto } from '@gelyan/sdk-angular';

import { discountLabel } from '../core/format';
import type { MediaVariant } from '../core/media-image';
import { StoreContextService } from '../core/store-context.service';
import { StockBadgeComponent } from './badges.component';
import { MediaImageComponent } from './media-image.component';
import { PriceBlockComponent } from './price-block.component';

/** Card input shared by bootstrap featured products, category listings and search hits. */
export interface ProductCardData {
  name: string;
  path: string;
  price_display: string;
  in_stock: boolean;
  image_url?: string | null;
  /** Responsive WebP/AVIF candidates of `image_url` (empty for legacy media). */
  image_variants?: readonly MediaVariant[] | null;
  omnibus?: OmnibusReferenceDto | null;
  overline?: string | null;
  unit_price_display?: string | null;
  tax_included?: boolean;
}

/**
 * Product card (README §5): one tab stop (the title link's stretched `::after` makes the whole
 * card clickable), 4:5 responsive image (`kp-media-image`, decorative `alt=""`: the title link already names
 * the product), concrete placeholder when the image is missing. « TTC » / « HT » after the price,
 * nothing under Art. 293 B (no VAT is charged; the footer carries the statutory mention).
 */
@Component({
  selector: 'kp-product-card',
  imports: [RouterLink, MediaImageComponent, PriceBlockComponent, StockBadgeComponent],
  host: { class: 'kp-card' },
  template: `
    <div class="kp-img kp-r-45">
      @if (product().image_url; as imageUrl) {
        <kp-media-image
          [src]="imageUrl"
          [variants]="product().image_variants"
          [priority]="priority()"
          sizes="(min-width: 64rem) 25vw, 50vw"
        />
      } @else {
        <span class="kp-img__label">Photo à venir</span>
      }
      @if (badge(); as text) {
        <span class="kp-card__badge" aria-hidden="true">{{ text }}</span>
      }
    </div>
    <div class="kp-card__body">
      @if (product().overline) {
        <p class="kp-overline kp-muted">{{ product().overline }}</p>
      }
      <h3 class="kp-card__title">
        <a [routerLink]="['/p', product().path]">{{ product().name }}</a>
      </h3>
      <kp-price-block
        [priceDisplay]="product().price_display"
        [omnibus]="product().omnibus"
        [unitPriceDisplay]="product().unit_price_display"
        [taxLine]="taxLine()"
      />
      <kp-stock-badge [inStock]="product().in_stock" />
    </div>
  `,
})
export class ProductCardComponent {
  readonly product = input.required<ProductCardData>();
  /** First card above the fold (likely LCP): eager + SSR preload instead of lazy. */
  readonly priority = input(false);
  private readonly store = inject(StoreContextService);
  protected readonly taxLine = computed(() => {
    if (this.store.vatExemptionMention()) {
      return '';
    }
    return this.product().tax_included === false ? 'HT' : 'TTC';
  });
  protected readonly badge = computed(() =>
    this.product().omnibus?.show_discount_badge
      ? discountLabel(this.product().omnibus?.discount_percent)
      : null,
  );
}

import { Component, computed, inject, input, linkedSignal } from '@angular/core';
import { RouterLink } from '@angular/router';
import type {
  OmnibusReferenceDto,
  ProductTypeDto,
  StorefrontCardSwatchOptionDto,
  StorefrontProductCardSwatchesDto,
} from '@gelyan/sdk-angular';

import { discountLabel } from '../core/format';
import type { MediaVariant } from '../core/media-image';
import { StoreContextService } from '../core/store-context.service';
import { StockBadgeComponent } from './badges.component';
import { IconComponent } from './icon.component';
import { MediaImageComponent } from './media-image.component';
import { PriceBlockComponent } from './price-block.component';

/** Card input shared by bootstrap featured products, category listings and search hits. */
export interface ProductCardData {
  name: string;
  path: string;
  price_display: string;
  in_stock: boolean;
  product_type?: ProductTypeDto;
  has_price_range?: boolean;
  list_swatches?: StorefrontProductCardSwatchesDto | null;
  image_url?: string | null;
  /** Responsive WebP/AVIF candidates of `image_url` (empty for legacy media). */
  image_variants?: readonly MediaVariant[] | null;
  omnibus?: OmnibusReferenceDto | null;
  overline?: string | null;
  unit_price_display?: string | null;
  tax_included?: boolean;
}

const DESKTOP_SWATCH_CAP = 4;
const MOBILE_SWATCH_CAP = 2;

/**
 * Product card (README §§5, 9): one tab stop on the title link's stretched `::after` plus
 * interactive card swatches at `z-index: 2` (44×44 hit area around 24 px chip; max 4 at >= 1024 px,
 * max 2 below, bounded by `bootstrap.swatch_config.swatches_per_product`, followed by `+N`).
 * Clicking a swatch previews that variant's thumbnail without navigating and updates the card
 * title link query params (`?color=...`) to deep-link directly to the pre-selected variant.
 */
@Component({
  selector: 'kp-product-card',
  imports: [RouterLink, IconComponent, MediaImageComponent, PriceBlockComponent, StockBadgeComponent],
  host: { class: 'kp-card' },
  template: `
    <div class="kp-img kp-r-45">
      @if (activeImageUrl(); as imageUrl) {
        <kp-media-image
          [src]="imageUrl"
          [variants]="activeImageVariants()"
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
      @if (swatchRow(); as row) {
        <div
          class="kp-card__sw"
          role="radiogroup"
          [attr.aria-label]="row.attributeLabel + ' — ' + product().name"
          data-testid="card-swatches"
        >
          @for (opt of row.visibleOptions; track opt.code; let i = $index) {
            @let checked = selectedSwatchCode() === opt.code;
            @let isVisual = isVisualSwatch(row.displayMode, opt);
            <button
              type="button"
              role="radio"
              class="kp-csw"
              [class.kp-csw--text]="!isVisual"
              [class.is-oos]="!opt.in_stock"
              [class.kp-d]="i >= mobileCap"
              [attr.aria-checked]="checked ? 'true' : 'false'"
              [attr.aria-label]="opt.in_stock ? opt.label : opt.label + ' — Rupture'"
              [attr.tabindex]="swatchTabIndex(i)"
              [attr.data-card-swatch]="opt.code"
              (click)="selectSwatch($event, opt)"
            >
              @if (isVisual) {
                @if (opt.visual.kind === 'image' || opt.visual.kind === 'product_image') {
                  <span class="kp-csw__chip">
                    <img [src]="opt.visual.image_url" alt="" width="24" height="24" loading="lazy" />
                  </span>
                } @else {
                  <span class="kp-csw__chip" [style.background-color]="opt.visual.hex"></span>
                }
              } @else {
                <span class="kp-csw__chip">{{ opt.visual.text || opt.label }}</span>
              }
            </button>
          }
          @if (row.desktopOverflow > 0) {
            <a
              class="kp-csw__more kp-d"
              [routerLink]="['/p', product().path]"
              [attr.aria-label]="'Et ' + row.desktopOverflow + ' autres variantes'"
              data-testid="card-swatch-more-desktop"
              >+{{ row.desktopOverflow }}</a
            >
          }
          @if (row.mobileOverflow > 0) {
            <a
              class="kp-csw__more kp-m"
              [routerLink]="['/p', product().path]"
              [attr.aria-label]="'Et ' + row.mobileOverflow + ' autres variantes'"
              data-testid="card-swatch-more-mobile"
              >+{{ row.mobileOverflow }}</a
            >
          }
        </div>
      }
      @if (product().overline) {
        <p class="kp-overline kp-muted">{{ product().overline }}</p>
      }
      <h3 class="kp-card__title">
        <a [routerLink]="['/p', product().path]" [queryParams]="titleQueryParams()">{{ product().name }}</a>
      </h3>
      <kp-price-block
        [priceDisplay]="product().price_display"
        [omnibus]="product().omnibus"
        [unitPriceDisplay]="product().unit_price_display"
        [taxLine]="taxLine()"
        [hasPriceRange]="product().has_price_range === true"
      />
      @if (product().product_type === 'virtual') {
        <p class="kp-virtual-note" data-testid="card-virtual-note">
          <kp-icon name="mail" size="sm" />Article immatériel · sans livraison
        </p>
      } @else {
        <kp-stock-badge [inStock]="product().in_stock" />
      }
    </div>
  `,
})
export class ProductCardComponent {
  readonly product = input.required<ProductCardData>();
  /** First card above the fold (likely LCP): eager + SSR preload instead of lazy. */
  readonly priority = input(false);

  private readonly store = inject(StoreContextService);
  protected readonly mobileCap = MOBILE_SWATCH_CAP;

  /** Selected swatch code for preview on this card (resets when `product` changes). */
  protected readonly selectedSwatchCode = linkedSignal<string, string | null>({
    source: () => this.product().path,
    computation: () => null,
  });

  protected readonly swatchRow = computed(() => {
    const swatches = this.product().list_swatches;
    const cfg = this.store.swatchConfig();
    if (!swatches || !cfg.show_swatches_in_product_list || swatches.options.length === 0) {
      return null;
    }
    const maxDesktop = Math.min(DESKTOP_SWATCH_CAP, Math.max(1, cfg.swatches_per_product));
    const maxMobile = Math.min(MOBILE_SWATCH_CAP, maxDesktop);
    const totalAvailable = swatches.options.length + swatches.overflow_count;
    const visibleOptions = swatches.options.slice(0, maxDesktop);
    const desktopOverflow = Math.max(0, totalAvailable - visibleOptions.length);
    const mobileVisibleCount = Math.min(swatches.options.length, maxMobile);
    const mobileOverflow = Math.max(0, totalAvailable - mobileVisibleCount);
    return {
      attributeCode: swatches.attribute_code,
      attributeLabel: swatches.attribute_label,
      displayMode: swatches.display_mode,
      visibleOptions,
      desktopOverflow,
      mobileOverflow,
    };
  });

  protected readonly selectedSwatch = computed<StorefrontCardSwatchOptionDto | null>(() => {
    const code = this.selectedSwatchCode();
    if (!code) {
      return null;
    }
    return this.swatchRow()?.visibleOptions.find((o) => o.code === code) ?? null;
  });

  protected readonly activeImageUrl = computed(
    () => this.selectedSwatch()?.preview_image_url ?? this.product().image_url ?? null,
  );

  protected readonly activeImageVariants = computed(() => {
    const selected = this.selectedSwatch();
    if (selected?.preview_image_url) {
      return selected.preview_image_variants ?? [];
    }
    return this.product().image_variants ?? [];
  });

  protected readonly titleQueryParams = computed<Record<string, string> | null>(() => {
    const query = this.selectedSwatch()?.target_query;
    if (!query) {
      return null;
    }
    const params = new URLSearchParams(query);
    const out: Record<string, string> = {};
    params.forEach((value, key) => {
      out[key] = value;
    });
    return Object.keys(out).length > 0 ? out : null;
  });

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

  protected isVisualSwatch(displayMode: string, opt: StorefrontCardSwatchOptionDto): boolean {
    if (displayMode !== 'visual_swatch') {
      return false;
    }
    if (opt.visual.kind === 'color' && opt.visual.hex) {
      return true;
    }
    return (opt.visual.kind === 'image' || opt.visual.kind === 'product_image') && Boolean(opt.visual.image_url);
  }

  protected swatchTabIndex(index: number): number {
    const code = this.selectedSwatchCode();
    const row = this.swatchRow();
    if (code && row) {
      const selectedIdx = row.visibleOptions.findIndex((o) => o.code === code);
      if (selectedIdx >= 0) {
        return index === selectedIdx ? 0 : -1;
      }
    }
    return index === 0 ? 0 : -1;
  }

  protected selectSwatch(event: Event, opt: StorefrontCardSwatchOptionDto): void {
    event.preventDefault();
    event.stopPropagation();
    this.selectedSwatchCode.set(this.selectedSwatchCode() === opt.code ? null : opt.code);
  }
}

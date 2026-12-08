import { CdkAccordionModule } from '@angular/cdk/accordion';
import { Component, DestroyRef, computed, effect, inject, input, signal } from '@angular/core';
import { Router } from '@angular/router';
import {
  type ProductMediaDto,
  type StorefrontProductDetailDto,
  resolveStorefrontPathResource,
} from '@gelyan/sdk-angular';

import { CartStateService } from '../core/cart-state.service';
import { formatPercentLabel } from '../core/format';
import { problemMessage } from '../core/problem';
import { SeoService } from '../core/seo.service';
import { StoreContextService } from '../core/store-context.service';
import { bindStorefrontRouteStatus } from '../core/storefront-route';
import { AlertComponent } from '../ui/alert.component';
import { StockBadgeComponent, WithdrawalNoticeComponent } from '../ui/badges.component';
import { BreadcrumbComponent, type Crumb, breadcrumbJsonLd } from '../ui/breadcrumb.component';
import { ButtonComponent } from '../ui/button.component';
import { IconComponent } from '../ui/icon.component';
import { MediaImageComponent } from '../ui/media-image.component';
import { PriceBlockComponent } from '../ui/price-block.component';
import { QuantityComponent } from '../ui/quantity.component';
import { NotFoundPageComponent } from './not-found-page.component';

/** One band of the degressive price table (quantities are not money: plain numbers). */
export interface TierRow {
  minQty: number;
  label: string;
  unitPriceDisplay: string;
  unitMeasureDisplay: string | null;
}

/** GPSR party (`{ name, address, email?, url? }`) — http(s) links only. */
export interface GpsrParty {
  name: string;
  address: string;
  email: string | null;
  url: string | null;
}

export const MAX_QTY_PER_ORDER = 10;

export function gpsrParty(raw: unknown): GpsrParty | null {
  if (!raw || typeof raw !== 'object') {
    return null;
  }
  const obj = raw as Record<string, unknown>;
  const text = (key: string): string | null => {
    const value = obj[key];
    return typeof value === 'string' && value.trim() ? value.trim() : null;
  };
  const name = text('name');
  const address = text('address');
  if (!name || !address) {
    return null;
  }
  const url = text('url');
  return { name, address, email: text('email'), url: url && /^https?:\/\//i.test(url) ? url : null };
}

function localized(raw: unknown): string | null {
  if (!raw || typeof raw !== 'object') {
    return null;
  }
  const obj = raw as Record<string, unknown>;
  for (const key of ['fr', 'en']) {
    const value = obj[key];
    if (typeof value === 'string' && value.trim()) {
      return value.trim();
    }
  }
  return null;
}

/** Degressive price bands: the single-unit price first, then each API break. */
export function tierRows(product: StorefrontProductDetailDto): TierRow[] {
  const bands = [
    {
      minQty: 1,
      unitPriceDisplay: product.price_display,
      unitMeasureDisplay: product.unit_price?.unit_price_display ?? null,
    },
    ...(product.tier_prices ?? []).map((t) => ({
      minQty: Number(t.min_qty),
      unitPriceDisplay: t.unit_price_display,
      unitMeasureDisplay: t.unit_measure_price_display ?? null,
    })),
  ];
  return bands.map((band, i) => {
    const next = bands[i + 1];
    const upper = next ? Math.ceil(next.minQty) - 1 : null;
    const label =
      upper === null
        ? `${band.minQty} et plus`
        : upper <= band.minQty
          ? `${band.minQty}`
          : `${band.minQty} à ${upper}`;
    return { ...band, label };
  });
}

/**
 * Product page (maquette « Produit »): gallery, price block (Omnibus, unit price), stock, degressive
 * table, quantity, add to cart, legal guarantee, L221-28 exclusion badge, GPSR accordion,
 * JSON-LD `Product` + `BreadcrumbList`. Money comes verbatim from `*_display` fields.
 */
@Component({
  selector: 'gelyan-product-page',
  imports: [
    CdkAccordionModule,
    AlertComponent,
    BreadcrumbComponent,
    ButtonComponent,
    IconComponent,
    MediaImageComponent,
    NotFoundPageComponent,
    PriceBlockComponent,
    QuantityComponent,
    StockBadgeComponent,
    WithdrawalNoticeComponent,
  ],
  template: `
    @if (resolved.isLoading() && !resolved.hasValue()) {
      <div aria-busy="true">
        <p role="status" class="kp-sr">Chargement…</p>
        <div class="kp-skel h-10 w-64"></div>
      </div>
    } @else if (notFound()) {
      <gelyan-not-found-page />
    } @else if (resolved.error()) {
      <kp-alert tone="error" heading="Produit momentanément indisponible">
        Le catalogue ne répond pas. Réessayez dans quelques minutes.
      </kp-alert>
    } @else if (product(); as product) {
      <kp-breadcrumb class="block pb-3" [items]="crumbs()" />
      <div class="kp-cols kp-cols--75 kp-cols--g0 kp-panel bg-surface">
        <div class="kp-stack border-border-strong lg:border-r-2">
          <div class="kp-img kp-r-45">
            @if (activeMedia(); as media) {
              <kp-media-image
                [src]="media.url"
                [variants]="media.variants"
                [alt]="altFor(media, product.name)"
                sizes="(min-width: 64rem) 58vw, 100vw"
                priority
              />
            } @else {
              <span class="kp-img__label">Photo à venir</span>
            }
          </div>
          @if (gallery().length > 1) {
            <div class="grid grid-cols-4 border-t-2 border-border-strong">
              @for (media of gallery(); track media.id; let i = $index; let last = $last) {
                <button
                  type="button"
                  class="kp-img kp-r-45 kp-gallery__thumb"
                  [class.border-r-2]="!last"
                  [class.border-border-strong]="!last"
                  [attr.aria-label]="'Photo ' + (i + 1) + ' sur ' + gallery().length"
                  [attr.aria-pressed]="activeIndex() === i"
                  (click)="activeIndex.set(i)"
                >
                  <kp-media-image
                    [src]="media.url"
                    [variants]="media.variants"
                    sizes="(min-width: 64rem) 15vw, 25vw"
                  />
                </button>
              }
            </div>
          }
        </div>

        <div class="kp-stack kp-pad kp-pad-d-32 gap-5">
          <div class="kp-stack gap-2">
            <p class="kp-overline kp-muted">Réf. {{ product.sku }}</p>
            <h1 class="kp-h1 text-[32px] leading-[34px]">{{ product.name }}</h1>
            @if (product.short_description) {
              <p class="kp-muted">{{ product.short_description }}</p>
            }
          </div>

          <kp-price-block
            variant="page"
            [priceDisplay]="product.price_display"
            [omnibus]="product.omnibus"
            [unitPriceDisplay]="product.unit_price?.unit_price_display"
            [taxLine]="taxLine()"
          />

          <kp-stock-badge [inStock]="product.in_stock" />

          @if (tiers().length > 1) {
            <table class="kp-table" data-testid="tier-prices">
              <caption>Prix dégressifs</caption>
              <thead>
                <tr>
                  <th scope="col">Quantité</th>
                  <th scope="col" class="r">Prix unitaire</th>
                </tr>
              </thead>
              <tbody>
                @for (row of tiers(); track row.minQty) {
                  <tr
                    [class.is-current]="row === activeTier()"
                    [attr.aria-current]="row === activeTier() ? 'true' : null"
                  >
                    <td>
                      {{ row.label }}
                      @if (row === activeTier()) {
                        <span class="font-normal"> · votre quantité</span>
                      }
                    </td>
                    <td class="r">
                      {{ row.unitPriceDisplay }}
                      @if (row.unitMeasureDisplay) {
                        <span class="block text-xs font-normal">soit {{ row.unitMeasureDisplay }}</span>
                      }
                    </td>
                  </tr>
                }
              </tbody>
            </table>
          }

          @if (product.in_stock) {
            <div class="flex flex-wrap items-end gap-4">
              <div class="kp-field">
                <label class="kp-label" for="qty">Quantité</label>
                <kp-quantity
                  inputId="qty"
                  size="lg"
                  [labelledExternally]="true"
                  [productName]="product.name"
                  [max]="maxQty"
                  [(value)]="qty"
                />
              </div>
              @if (tiers().length > 1) {
                <div role="status" class="kp-stack kp-sm num gap-0.5" data-testid="qty-unit-price">
                  <span>Prix unitaire pour {{ qty() }} : <strong class="kp-strong">{{ activeTier().unitPriceDisplay }}</strong></span>
                  @if (nextTier(); as next) {
                    <span class="kp-muted">Dès {{ next.minQty }} unités : {{ next.unitPriceDisplay }}</span>
                  }
                </div>
              }
            </div>
            <button
              kpButton="primary"
              size="lg"
              [block]="true"
              type="button"
              [loading]="adding()"
              (click)="addToCart(product.id)"
            >
              @if (adding()) {
                Ajout en cours…
              } @else {
                <kp-icon name="cart" />Ajouter au panier
              }
            </button>
          } @else {
            <button kpButton="primary" size="lg" [block]="true" type="button" disabled>Épuisé</button>
          }

          @if (errorMsg()) {
            <kp-alert tone="error">{{ errorMsg() }}</kp-alert>
          }

          @if (product.is_withdrawal_excluded) {
            <kp-withdrawal-notice [reason]="product.withdrawal_exclusion_reason" />
          }

          <ul class="kp-stack kp-sm gap-2">
            @if (!product.is_withdrawal_excluded) {
              <li class="kp-row gap-2.5"><kp-icon name="return" /><span>14 jours pour changer d’avis</span></li>
            }
            <li class="kp-row gap-2.5">
              <kp-icon name="shield" /><span>Garantie légale de conformité : 2 ans.</span>
            </li>
          </ul>

          <cdk-accordion class="kp-acc block" [multi]="true">
            @if (product.description) {
              <cdk-accordion-item #desc="cdkAccordionItem" class="kp-acc__item block">
                <h2>
                  <button
                    class="kp-acc__trigger"
                    type="button"
                    [attr.aria-expanded]="desc.expanded"
                    aria-controls="acc-desc"
                    id="acc-desc-trigger"
                    (click)="desc.toggle()"
                  >
                    Description <kp-icon [name]="desc.expanded ? 'minus' : 'plus'" />
                  </button>
                </h2>
                <div
                  id="acc-desc"
                  class="kp-acc__panel"
                  role="region"
                  aria-labelledby="acc-desc-trigger"
                  [hidden]="!desc.expanded"
                >
                  <p class="whitespace-pre-line">{{ product.description }}</p>
                </div>
              </cdk-accordion-item>
            }
            <cdk-accordion-item #gpsr="cdkAccordionItem" class="kp-acc__item block" [expanded]="true">
              <h2>
                <button
                  class="kp-acc__trigger"
                  type="button"
                  [attr.aria-expanded]="gpsr.expanded"
                  aria-controls="acc-gpsr"
                  id="acc-gpsr-trigger"
                  (click)="gpsr.toggle()"
                >
                  Sécurité produit <kp-icon [name]="gpsr.expanded ? 'minus' : 'plus'" />
                </button>
              </h2>
              <div
                id="acc-gpsr"
                class="kp-acc__panel"
                role="region"
                aria-labelledby="acc-gpsr-trigger"
                [hidden]="!gpsr.expanded"
                data-testid="gpsr"
              >
                <dl class="kp-dl">
                  <dt>Fabricant</dt>
                  <dd data-testid="gpsr-manufacturer">
                    @if (manufacturer(); as mfr) {
                      {{ mfr.name }}, {{ mfr.address }}
                      @if (mfr.email) {
                        · <a class="kp-link" [href]="'mailto:' + mfr.email">{{ mfr.email }}</a>
                      }
                      @if (mfr.url) {
                        · <a class="kp-link" [href]="mfr.url" rel="noopener">{{ mfr.url }}</a>
                      }
                    } @else {
                      Non renseigné
                    }
                  </dd>
                  <dt>Responsable UE</dt>
                  <dd data-testid="gpsr-eu-responsible">
                    @if (euResponsible(); as eu) {
                      {{ eu.name }}, {{ eu.address }}
                      @if (eu.email) {
                        · <a class="kp-link" [href]="'mailto:' + eu.email">{{ eu.email }}</a>
                      }
                    } @else if (manufacturer()) {
                      Le fabricant ci-dessus
                    } @else {
                      Non renseigné
                    }
                  </dd>
                  @if (safetyWarnings(); as warnings) {
                    <dt>Consignes</dt>
                    <dd>{{ warnings }}</dd>
                  }
                </dl>
              </div>
            </cdk-accordion-item>
          </cdk-accordion>
        </div>
      </div>
    }
  `,
})
export class ProductPageComponent {
  readonly path = input.required<string>();

  private readonly cartState = inject(CartStateService);
  private readonly router = inject(Router);
  private readonly seo = inject(SeoService);
  private readonly store = inject(StoreContextService);

  protected readonly resolveParams = computed(() => ({ path: this.path() }));
  protected readonly resolved = resolveStorefrontPathResource(this.resolveParams);

  protected readonly maxQty = MAX_QTY_PER_ORDER;
  protected readonly qty = signal(1);
  protected readonly activeIndex = signal(0);
  protected readonly adding = signal(false);
  protected readonly errorMsg = signal<string | null>(null);

  protected readonly product = computed(() =>
    this.resolved.hasValue() ? (this.resolved.value()?.product ?? null) : null,
  );
  protected readonly notFound = computed(() => {
    const error = this.resolved.error() as { status?: number } | undefined;
    return error?.status === 404;
  });

  protected readonly gallery = computed<ProductMediaDto[]>(() =>
    [...(this.product()?.media ?? [])].sort((a, b) => {
      const rank = (m: ProductMediaDto) => (m.role === 'main' ? 0 : 1);
      return rank(a) - rank(b) || a.position - b.position;
    }),
  );
  protected readonly activeMedia = computed(
    () => this.gallery()[this.activeIndex()] ?? this.gallery()[0] ?? null,
  );

  protected readonly tiers = computed(() => {
    const product = this.product();
    return product ? tierRows(product) : [];
  });
  protected readonly activeTier = computed(() => {
    const qty = this.qty();
    const rows = this.tiers();
    return rows.filter((r) => r.minQty <= qty).at(-1) ?? rows[0]!;
  });
  protected readonly nextTier = computed(
    () => this.tiers().find((r) => r.minQty > this.qty()) ?? null,
  );

  /** « TTC · TVA 20 % incluse », or the Art. 293 B mention (no misleading VAT line). */
  protected readonly taxLine = computed(() => {
    const product = this.product();
    const mention = this.store.vatExemptionMention();
    if (mention) {
      return mention;
    }
    if (!product) {
      return 'TTC';
    }
    const rate = formatPercentLabel(product.tax_rate_percent);
    return product.tax_included ? `TTC · TVA ${rate} incluse` : `HT · TVA ${rate} en sus`;
  });

  protected readonly manufacturer = computed(() => gpsrParty(this.product()?.gpsr_manufacturer));
  protected readonly euResponsible = computed(() => gpsrParty(this.product()?.gpsr_eu_responsible));
  protected readonly safetyWarnings = computed(() =>
    localized(this.product()?.gpsr_safety_warnings_i18n),
  );

  /** Accueil / primary category trail (root first) / product (maquette « Produit »). */
  protected readonly crumbs = computed<Crumb[]>(() => {
    const product = this.product();
    return [
      { label: 'Accueil', url: '/' },
      ...(product?.breadcrumbs ?? []).map((crumb) => ({ label: crumb.name, url: `/c/${crumb.path}` })),
      { label: product?.name ?? '', url: product ? `/p/${product.path}` : null },
    ];
  });

  constructor() {
    bindStorefrontRouteStatus(this.resolved, 'product');
    effect(() => {
      const product = this.product();
      if (!product) {
        return;
      }
      const canonical = `/p/${product.path}`;
      this.seo.setPage({
        title: product.meta_title || product.name,
        description: product.meta_description ?? product.short_description,
        canonicalPath: canonical,
      });
      this.seo.setJsonLd('product', this.productJsonLd(product, canonical));
      this.seo.setJsonLd('breadcrumb', breadcrumbJsonLd(this.crumbs(), this.store.baseUrl()));
    });
    inject(DestroyRef).onDestroy(() => {
      this.seo.setJsonLd('product', null);
      this.seo.setJsonLd('breadcrumb', null);
    });
  }

  protected altFor(media: ProductMediaDto, fallback: string): string {
    return localized(media.alt_i18n) ?? fallback;
  }

  protected async addToCart(productId: string): Promise<void> {
    if (this.adding()) {
      return;
    }
    this.adding.set(true);
    this.errorMsg.set(null);
    try {
      await this.cartState.addItem(productId, this.qty());
      await this.router.navigate(['/cart']);
    } catch (err) {
      this.errorMsg.set(problemMessage(err, 'Impossible d’ajouter ce produit au panier. Réessayez.'));
    } finally {
      this.adding.set(false);
    }
  }

  /**
   * schema.org `Product` + `Offer`: machine amount (`price.amount`), never the display string. URLs
   * use the store's public origin (`/bootstrap` `base_url`), never the SSR request host: this HTML
   * is cached publicly. No `brand`: the GPSR manufacturer is not necessarily the brand.
   */
  private productJsonLd(product: StorefrontProductDetailDto, canonical: string): object {
    const origin = this.store.baseUrl();
    const images = this.gallery().map((m) => (m.url.startsWith('http') ? m.url : `${origin}${m.url}`));
    return {
      '@context': 'https://schema.org',
      '@type': 'Product',
      name: product.name,
      sku: product.sku,
      ...(product.short_description || product.description
        ? { description: product.short_description || product.description }
        : {}),
      ...(images.length > 0 ? { image: images } : {}),
      offers: {
        '@type': 'Offer',
        url: `${origin}${canonical}`,
        price: product.price.amount,
        priceCurrency: product.price.currency,
        priceSpecification: {
          '@type': 'UnitPriceSpecification',
          price: product.price.amount,
          priceCurrency: product.price.currency,
          valueAddedTaxIncluded: product.tax_included,
        },
        availability: product.in_stock
          ? 'https://schema.org/InStock'
          : 'https://schema.org/OutOfStock',
        itemCondition: 'https://schema.org/NewCondition',
      },
    };
  }
}

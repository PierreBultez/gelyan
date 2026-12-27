import { CdkAccordionModule } from '@angular/cdk/accordion';
import { DOCUMENT, Location, isPlatformBrowser } from '@angular/common';
import {
  Component,
  DestroyRef,
  ElementRef,
  Injector,
  PLATFORM_ID,
  afterNextRender,
  computed,
  effect,
  inject,
  input,
  signal,
  viewChild,
} from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { ActivatedRoute, Router, RouterLink } from '@angular/router';
import {
  type ProductMediaDto,
  type StorefrontConfigurableDataDto,
  type StorefrontProductDetailDto,
  type StorefrontProductVariantDto,
  type StorefrontVariantAxisDto,
  resolveStorefrontPathResource,
} from '@gelyan/sdk-angular';

import { CartStateService } from '../core/cart-state.service';
import { formatPercentLabel } from '../core/format';
import { problemMessage } from '../core/problem';
import { SeoService } from '../core/seo.service';
import { StoreContextService } from '../core/store-context.service';
import { bindStorefrontRouteStatus } from '../core/storefront-route';
import { transferredResource } from '../core/transferred-resource';
import { AlertComponent } from '../ui/alert.component';
import { StockBadgeComponent, WithdrawalNoticeComponent } from '../ui/badges.component';
import { BreadcrumbComponent, type Crumb, breadcrumbJsonLd } from '../ui/breadcrumb.component';
import { ButtonComponent } from '../ui/button.component';
import { IconComponent } from '../ui/icon.component';
import { MediaImageComponent } from '../ui/media-image.component';
import { PriceBlockComponent } from '../ui/price-block.component';
import { ProductCardComponent } from '../ui/product-card.component';
import { QuantityComponent } from '../ui/quantity.component';
import {
  type VariantSelection,
  applyOptionToggle,
  buildSelectionQueryString,
  computeOosAlternatives,
  formatFrenchList,
  isSizeAxis,
  parseSelectionFromQueryParams,
  resolvePreviewGallery,
  resolveSelectedVariant,
} from '../ui/variant-selection';
import { VariantSelectorComponent } from '../ui/variant-selector.component';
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

/** True when a description carries HTML (P1.4d); older plain-text ones keep their line breaks. */
export function hasMarkup(text: string | null | undefined): boolean {
  return !!text && /<[a-z][^>]*>/i.test(text);
}

const NAMED_ENTITIES: Record<string, string> = { nbsp: ' ', lt: '<', gt: '>', quot: '"', apos: "'", amp: '&' };

/** Decodes each entity once (`&amp;lt;` stays `&lt;`), the way the browser shows it. */
function decodeEntities(text: string): string {
  return text.replace(/&(#x[0-9a-f]+|#[0-9]+|[a-z]+);/gi, (whole, name: string) => {
    if (name[0] === '#') {
      const code = name[1] === 'x' || name[1] === 'X' ? parseInt(name.slice(2), 16) : parseInt(name.slice(1), 10);
      return Number.isFinite(code) && code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : whole;
    }
    return NAMED_ENTITIES[name.toLowerCase()] ?? whole;
  });
}

/**
 * Visible text of a sanitised description, for JSON-LD (which must not carry HTML). The
 * sanitiser escapes text even when it keeps no tag, so entities are always decoded (P14D-047).
 */
export function plainText(text: string | null | undefined): string {
  if (!text) {
    return '';
  }
  const withoutTags = hasMarkup(text) ? text.replace(/<[^>]*>/g, ' ') : text;
  return decodeEntities(withoutTags).replace(/\s+/g, ' ').trim();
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
export function tierRows(
  source: Pick<StorefrontProductDetailDto | StorefrontProductVariantDto, 'price_display' | 'unit_price' | 'tier_prices'>,
): TierRow[] {
  const bands = [
    {
      minQty: 1,
      unitPriceDisplay: source.price_display,
      unitMeasureDisplay: source.unit_price?.unit_price_display ?? null,
    },
    ...(source.tier_prices ?? []).map((t) => ({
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

function variesBySchemaUri(axisCode: string): string | null {
  switch (axisCode.toLowerCase()) {
    case 'color':
    case 'colour':
    case 'couleur':
      return 'https://schema.org/color';
    case 'size':
    case 'taille':
      return 'https://schema.org/size';
    case 'material':
    case 'matiere':
      return 'https://schema.org/material';
    case 'pattern':
    case 'motif':
      return 'https://schema.org/pattern';
    default:
      return null;
  }
}

function variantDisplaySuffix(
  axes: readonly StorefrontVariantAxisDto[],
  optionValues: Record<string, string>,
): string {
  const parts: string[] = [];
  for (const axis of axes) {
    const code = optionValues[axis.code];
    if (!code) {
      continue;
    }
    const label = axis.options.find((o) => o.code === code)?.label ?? code;
    parts.push(label);
  }
  return parts.join(', ');
}

/**
 * Product page (maquettes « Produit » & « P1.1 Fiche produit configurable »):
 * - Simple, virtual, and configurable products (visual/text swatches & dropdowns via `kp-variant-selector`).
 * - Cross-filtering state machine, partial-selection gallery switching (`replace` | `prepend` +
 *   parent fallback), OOS alternative suggestions, dynamic price/Omnibus/unit-price/tier/SKU/GPSR/L221-28,
 *   polite live region, query-param deep-linking (`Location.replaceState`), parent `<link rel="canonical">`,
 *   and Schema.org `ProductGroup` (configurable) or `Product` (simple/virtual) JSON-LD.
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
    ProductCardComponent,
    QuantityComponent,
    RouterLink,
    StockBadgeComponent,
    VariantSelectorComponent,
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
      <h1 class="kp-h1 mb-4">Produit momentanément indisponible</h1>
      <kp-alert tone="error" heading="Le catalogue ne répond pas">
        Réessayez dans quelques minutes.
      </kp-alert>
    } @else if (product(); as product) {
      <kp-breadcrumb class="block pb-3" [items]="crumbs()" />
      <div class="kp-cols kp-cols--75 kp-cols--g0 kp-panel bg-surface">
        <div class="kp-stack border-border-strong lg:border-r-2">
          <div class="kp-img kp-r-45" aria-live="off">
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
            <div class="grid grid-cols-4 border-t-2 border-border-strong" data-testid="product-gallery-thumbs">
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
            <p class="kp-overline kp-muted" data-testid="product-sku">
              @if (categoryName(); as category) { {{ category }} · } Réf. {{ displaySku() }}
            </p>
            <h1 #productTitle tabindex="-1" class="kp-h1 text-[32px] leading-[34px]">{{ product.name }}</h1>
            @if (product.short_description) {
              <p class="kp-muted">{{ product.short_description }}</p>
            }
          </div>

          <kp-price-block
            variant="page"
            [priceDisplay]="displayPrice()"
            [omnibus]="displayOmnibus()"
            [unitPriceDisplay]="displayUnitPrice()"
            [taxLine]="taxLine()"
            [hasPriceRange]="displayHasPriceRange()"
          />

          @if (configurable(); as cfg) {
            <kp-variant-selector
              [axes]="cfg.axes"
              [variants]="cfg.variants"
              [selection]="selection()"
              [showTooltip]="store.swatchConfig().show_swatch_tooltip"
              [errorAxisCode]="errorAxisCode()"
              [sizeGuidePath]="store.sizeGuidePath()"
              (optionSelect)="onOptionSelect($event)"
            />
          }

          @if (displayProductType() === 'virtual') {
            <p class="kp-virtual-note" data-testid="pdp-virtual-note">
              <kp-icon name="mail" size="sm" />Article immatériel — aucune livraison requise.
            </p>
          } @else if (!isConfigurable() || selectedVariant() !== null) {
            @if (displayInStock()) {
              <kp-stock-badge [inStock]="true" />
            } @else if (!isConfigurable()) {
              <kp-stock-badge [inStock]="false" />
            }
          }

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

          @if (isConfigurable()) {
            @if (selectedVariant(); as variant) {
              @if (variant.in_stock) {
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
                  data-testid="add-to-cart"
                  (click)="addToCart(variant.id)"
                >
                  @if (adding()) {
                    Ajout en cours…
                  } @else {
                    <kp-icon name="cart" />Ajouter au panier
                  }
                </button>
              } @else {
                <div class="kp-field" data-testid="oos-qty-replacement">
                  <span class="kp-label">Quantité</span>
                  <p class="kp-row gap-2">
                    <span class="kp-badge"><kp-icon name="cross" size="sm" />Rupture</span>
                    <span class="kp-sm kp-muted">{{ selectedVariantSummary() }}</span>
                  </p>
                </div>
                <button
                  type="button"
                  class="kp-btn kp-btn--lg kp-btn--block is-disabled"
                  aria-disabled="true"
                  data-testid="add-to-cart-oos"
                >
                  Épuisé
                </button>
                @if (oosAlternatives(); as alt) {
                  <kp-alert tone="info" role="note" data-testid="oos-alternatives">
                    <div class="kp-stack gap-2">
                      <p>
                        <strong class="kp-alert__title">
                          {{ alt.isSingleSizeAxis ? 'Le ' + alt.keptLabel : alt.keptLabel }} est disponible en {{ formatList(alt.options) }}.
                        </strong>
                      </p>
                      <div class="flex flex-wrap gap-3">
                        @for (opt of alt.options.slice(0, 4); track opt.code) {
                          <button
                            type="button"
                            class="kp-link kp-sm text-left"
                            [attr.data-testid]="'oos-alt-' + opt.code"
                            (click)="applyAlternative(opt.selection)"
                          >
                            Voir {{ opt.label }}, {{ alt.keptLabel }}
                          </button>
                        }
                      </div>
                    </div>
                  </kp-alert>
                }
              }
            } @else if (allAxesSelected()) {
              <kp-alert tone="warning" role="alert" data-testid="combination-unavailable">
                Combinaison indisponible. Modifiez l’une de vos options pour afficher une variante disponible.
              </kp-alert>
              <button
                type="button"
                class="kp-btn kp-btn--lg kp-btn--block is-disabled"
                aria-disabled="true"
                data-testid="add-to-cart-unavailable"
              >
                Combinaison indisponible
              </button>
            } @else {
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
              </div>
              <button
                kpButton="primary"
                size="lg"
                [block]="true"
                type="button"
                class="kp-btn--wrap"
                [attr.aria-describedby]="errorAxisCode() ? 'err-' + errorAxisCode() : null"
                data-testid="add-to-cart-incomplete"
                (click)="onIncompleteSubmit()"
              >
                {{ incompleteButtonLabel() }}
              </button>
            }
          } @else if (product.in_stock) {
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
              data-testid="add-to-cart"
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

          <div class="kp-sr" role="status" aria-live="polite" data-testid="variant-live">
            {{ liveAnnouncement() }}
          </div>

          @if (errorMsg()) {
            <kp-alert tone="error">{{ errorMsg() }}</kp-alert>
          }

          @if (effectiveWithdrawalExcluded()) {
            <kp-withdrawal-notice [reason]="effectiveWithdrawalReason()" />
          }

          <ul class="kp-stack kp-sm gap-2">
            @if (!effectiveWithdrawalExcluded()) {
              <li class="kp-row gap-2.5"><kp-icon name="return" /><span>14 jours pour changer d’avis</span></li>
            }
            @if (displayProductType() !== 'virtual') {
              <li class="kp-row gap-2.5">
                <kp-icon name="truck" />
                <a class="kp-link inline-flex min-h-11 items-center" routerLink="/aide/livraison-retours">Livraison et retours</a>
              </li>
            }
            <li class="kp-row gap-2.5">
              <kp-icon name="shield" />
              @if (displayProductType() === 'virtual') {
                <span>Garantie légale de conformité</span>
              } @else {
                <a class="kp-link inline-flex min-h-11 items-center" href="/aide/garanties-legales">
                  Garantie légale de conformité : 2 ans. Lire la notice
                </a>
              }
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
                  <!-- Sanitized server-side with the shared allow-list (P1.4d); Angular sanitizes again. -->
                  <div
                    class="kp-rich-text"
                    [class.whitespace-pre-line]="!hasMarkup(product.description)"
                    [innerHTML]="product.description"
                  ></div>
                </div>
              </cdk-accordion-item>
            }
            @if (composition() || care()) {
              <cdk-accordion-item #comp="cdkAccordionItem" class="kp-acc__item block">
                <h2>
                  <button
                    class="kp-acc__trigger"
                    type="button"
                    [attr.aria-expanded]="comp.expanded"
                    aria-controls="acc-comp"
                    id="acc-comp-trigger"
                    (click)="comp.toggle()"
                  >
                    {{ care() ? 'Composition et entretien' : 'Composition' }} <kp-icon [name]="comp.expanded ? 'minus' : 'plus'" />
                  </button>
                </h2>
                <div
                  id="acc-comp"
                  class="kp-acc__panel"
                  role="region"
                  aria-labelledby="acc-comp-trigger"
                  [hidden]="!comp.expanded"
                  data-testid="composition"
                >
                  <dl class="kp-dl">
                    @if (composition(); as text) { <dt>Composition</dt><dd>{{ text }}</dd> }
                    @if (care(); as text) { <dt>Entretien</dt><dd>{{ text }}</dd> }
                  </dl>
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
      @if (product.related_products?.length) {
        <section class="kp-section pb-0" aria-labelledby="related-title" data-testid="related-products">
          <h2 id="related-title" class="kp-h2 mb-4">{{ relatedTitle() }}</h2>
          <div class="kp-grid kp-grid--4">
            @for (related of product.related_products; track related.id) {
              <kp-product-card [product]="related" />
            }
          </div>
        </section>
      }
    }
  `,
})
export class ProductPageComponent {
  readonly path = input.required<string>();

  private readonly cartState = inject(CartStateService);
  private readonly router = inject(Router);
  private readonly route = inject(ActivatedRoute);
  private readonly location = inject(Location);
  private readonly platformId = inject(PLATFORM_ID);
  private readonly isBrowser = isPlatformBrowser(this.platformId);
  private readonly seo = inject(SeoService);
  private readonly destroyRef = inject(DestroyRef);
  private readonly injector = inject(Injector);
  private readonly document = inject(DOCUMENT);
  private readonly title = viewChild<ElementRef<HTMLElement>>('productTitle');
  protected readonly hasMarkup = hasMarkup;
  protected readonly store = inject(StoreContextService);
  private readonly variantSelector = viewChild(VariantSelectorComponent);

  protected readonly resolveParams = computed(() => ({ path: this.path() }));
  protected readonly resolved = resolveStorefrontPathResource(this.resolveParams, transferredResource());

  protected readonly maxQty = MAX_QTY_PER_ORDER;
  protected readonly qty = signal(1);
  protected readonly activeIndex = signal(0);
  protected readonly adding = signal(false);
  /** Latest add to cart: only that one ends the busy state of the button. */
  private latestAdd = 0;
  protected readonly errorMsg = signal<string | null>(null);

  /** Current partial or complete axis selection (`axis_code -> option_code`). */
  protected readonly selection = signal<Record<string, string>>({});
  /** First missing axis highlighted after an incomplete add-to-cart attempt. */
  protected readonly errorAxisCode = signal<string | null>(null);
  /** Single polite live region announcement on variant/price/stock change. */
  protected readonly liveAnnouncement = signal('');
  private readonly routeQueryParams = toSignal(this.route.queryParamMap, {
    initialValue: this.route.snapshot.queryParamMap,
  });
  private lastRouteSyncKey: string | null = null;

  protected readonly product = computed(() =>
    this.resolved.hasValue() ? (this.resolved.value()?.product ?? null) : null,
  );
  protected readonly notFound = computed(() => {
    const error = this.resolved.error() as { status?: number } | undefined;
    return error?.status === 404;
  });

  protected readonly configurable = computed<StorefrontConfigurableDataDto | null>(
    () => this.product()?.configurable ?? null,
  );
  protected readonly isConfigurable = computed(() => this.configurable() !== null);

  protected readonly selectedVariant = computed<StorefrontProductVariantDto | null>(() => {
    const cfg = this.configurable();
    if (!cfg) {
      return null;
    }
    return resolveSelectedVariant(cfg.axes, cfg.variants, this.selection());
  });

  protected readonly allAxesSelected = computed(() => {
    const cfg = this.configurable();
    if (!cfg || cfg.axes.length === 0) {
      return false;
    }
    const sel = this.selection();
    return cfg.axes.every((a) => Boolean(sel[a.code]));
  });

  protected readonly gallery = computed<ProductMediaDto[]>(() => {
    const product = this.product();
    if (!product) {
      return [];
    }
    const cfg = this.configurable();
    if (!cfg) {
      return [...(product.media ?? [])].sort((a, b) => {
        const rank = (m: ProductMediaDto) => (m.role === 'main' ? 0 : 1);
        return rank(a) - rank(b) || a.position - b.position;
      });
    }
    return resolvePreviewGallery(
      product.media ?? [],
      cfg.axes,
      cfg.variants,
      this.selection(),
      this.selectedVariant(),
      this.store.swatchConfig().gallery_switch_strategy,
    );
  });

  protected readonly activeMedia = computed(
    () => this.gallery()[this.activeIndex()] ?? this.gallery()[0] ?? null,
  );

  /** Active data source for price, SKU, Omnibus, unit price, tier prices, GPSR & L221-28. */
  private readonly activeSource = computed<StorefrontProductDetailDto | StorefrontProductVariantDto | null>(
    () => this.selectedVariant() ?? this.product(),
  );

  protected readonly displaySku = computed(() => this.activeSource()?.sku ?? '');
  protected readonly displayPrice = computed(() => this.activeSource()?.price_display ?? '');
  protected readonly displayOmnibus = computed(() => this.activeSource()?.omnibus ?? null);
  protected readonly displayUnitPrice = computed(
    () => this.activeSource()?.unit_price?.unit_price_display ?? null,
  );
  protected readonly displayHasPriceRange = computed(() => {
    const cfg = this.configurable();
    return Boolean(cfg && !this.selectedVariant() && cfg.has_price_range);
  });
  protected readonly displayInStock = computed(() => this.activeSource()?.in_stock ?? false);
  protected readonly displayProductType = computed(
    () => this.activeSource()?.product_type ?? 'simple',
  );
  protected readonly effectiveWithdrawalExcluded = computed(
    () => this.activeSource()?.is_withdrawal_excluded ?? false,
  );
  protected readonly effectiveWithdrawalReason = computed(
    () => this.activeSource()?.withdrawal_exclusion_reason ?? null,
  );

  protected readonly tiers = computed(() => {
    const src = this.activeSource();
    return src ? tierRows(src) : [];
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
    const src = this.activeSource();
    const mention = this.store.vatExemptionMention();
    if (mention) {
      return mention;
    }
    if (!src) {
      return 'TTC';
    }
    const rate = formatPercentLabel(src.tax_rate_percent);
    return src.tax_included ? `TTC · TVA ${rate} incluse` : `HT · TVA ${rate} en sus`;
  });

  protected readonly manufacturer = computed(() => gpsrParty(this.activeSource()?.gpsr_manufacturer));
  protected readonly euResponsible = computed(() => gpsrParty(this.activeSource()?.gpsr_eu_responsible));
  protected readonly safetyWarnings = computed(() =>
    localized(this.activeSource()?.gpsr_safety_warnings_i18n),
  );

  /** Texts of the catalogue attributes `composition` and `care`, shown when the merchant fills them. */
  protected readonly composition = computed(() => this.attributeText('composition'));
  protected readonly care = computed(() => this.attributeText('care'));
  /** Deepest category of the breadcrumb, above the title. */
  protected readonly categoryName = computed(() => this.product()?.breadcrumbs.at(-1)?.name ?? '');
  /** Only what is sold by size is worn: a throw or a candle « va bien avec » something. */
  protected readonly relatedTitle = computed(() =>
    this.configurable()?.axes.some(({ code }) => isSizeAxis(code)) ? 'À porter avec' : 'Va bien avec',
  );

  protected readonly oosAlternatives = computed(() => {
    const cfg = this.configurable();
    if (!cfg) {
      return null;
    }
    return computeOosAlternatives(cfg.axes, cfg.variants, this.selection(), this.selectedVariant());
  });

  protected readonly selectedVariantSummary = computed(() => {
    const cfg = this.configurable();
    const variant = this.selectedVariant();
    if (!cfg || !variant) {
      return '';
    }
    return variantDisplaySuffix(cfg.axes, variant.option_values);
  });

  protected readonly incompleteButtonLabel = computed(() => {
    const cfg = this.configurable();
    if (!cfg) {
      return 'Choisissez vos options';
    }
    const missing = cfg.axes.filter((a) => !this.selection()[a.code]);
    if (missing.length === 1) {
      return `Choisissez : ${missing[0]!.label}`;
    }
    return 'Choisissez vos options';
  });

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

    // Initialize selection from query params (SSR + hydration + router navigation to same product with new query params).
    effect(() => {
      const product = this.product();
      const qp = this.routeQueryParams();
      if (!product) {
        return;
      }
      const qpSig = qp.keys
        .slice()
        .sort()
        .map((k) => `${k}=${qp.get(k) ?? ''}`)
        .join('&');
      const syncKey = `${product.id}|${qpSig}`;
      if (this.lastRouteSyncKey === syncKey) {
        return;
      }
      if (!this.lastRouteSyncKey?.startsWith(`${product.id}|`)) {
        // « À porter avec » leads from product to product on the same component.
        this.qty.set(1);
        this.errorMsg.set(null);
        this.adding.set(false);
        if (this.lastRouteSyncKey) this.focusTitle();
      }
      this.lastRouteSyncKey = syncKey;
      this.activeIndex.set(0);
      this.errorAxisCode.set(null);
      this.liveAnnouncement.set('');

      const cfg = product.configurable;
      if (cfg) {
        const initial = parseSelectionFromQueryParams(cfg.axes, cfg.variants, (k) => qp.get(k));
        this.selection.set(initial);
      } else {
        this.selection.set({});
      }
    });

    effect(() => {
      const product = this.product();
      if (!product) {
        // Between two products, or when the next one fails: nothing of the previous one may stay.
        // The 404 page sets its own title.
        this.seo.setJsonLd('product', null);
        this.seo.setJsonLd('breadcrumb', null);
        if (!this.notFound()) this.seo.setPage({ title: 'Produit', noindex: true });
        return;
      }
      // Canonical ALWAYS points to the parent product path with NO query parameters (spec §6.5).
      const canonical = `/p/${product.path}`;
      const photo = product.media?.find(({ role }) => role === 'main') ?? product.media?.[0];
      this.seo.setPage({
        title: product.meta_title || product.name,
        description: product.meta_description ?? product.short_description,
        canonicalPath: canonical,
        image: photo && { url: photo.url, width: photo.width, height: photo.height, alt: this.altFor(photo, product.name) },
      });
      this.seo.setJsonLd(
        'product',
        product.configurable
          ? this.productGroupJsonLd(product, product.configurable, canonical)
          : this.productJsonLd(product, canonical),
      );
      this.seo.setJsonLd('breadcrumb', breadcrumbJsonLd(this.crumbs(), this.store.baseUrl()));
    });

    this.destroyRef.onDestroy(() => {
      this.seo.setJsonLd('product', null);
      this.seo.setJsonLd('breadcrumb', null);
    });
  }

  private attributeText(code: string): string | null {
    const product = this.product();
    const value = product?.attributes_i18n?.[code] ?? product?.attributes?.[code];
    return typeof value === 'string' && value.trim() ? value.trim() : null;
  }

  protected altFor(media: ProductMediaDto, fallback: string): string {
    return localized(media.alt_i18n) ?? fallback;
  }

  protected formatList(options: readonly { label: string }[]): string {
    return formatFrenchList(options.map((o) => o.label));
  }

  protected onOptionSelect(event: {
    axisCode: string;
    optionCode: string | null;
    allowDeselect: boolean;
  }): void {
    const cfg = this.configurable();
    if (!cfg) {
      return;
    }
    const next = applyOptionToggle(
      cfg.axes,
      cfg.variants,
      this.selection(),
      event.axisCode,
      event.optionCode,
      event.allowDeselect,
    );
    this.commitSelection(cfg, next, event.axisCode);
  }

  protected applyAlternative(targetSelection: Record<string, string>): void {
    const cfg = this.configurable();
    if (!cfg) {
      return;
    }
    this.commitSelection(cfg, targetSelection, null);
  }

  protected onIncompleteSubmit(): void {
    const cfg = this.configurable();
    if (!cfg) {
      return;
    }
    const missing = cfg.axes.find((a) => !this.selection()[a.code]);
    if (!missing) {
      return;
    }
    this.errorAxisCode.set(missing.code);
    setTimeout(() => this.variantSelector()?.focusAxis(missing.code));
  }

  protected async addToCart(productId: string): Promise<void> {
    if (this.adding()) {
      return;
    }
    const add = ++this.latestAdd;
    this.adding.set(true);
    this.errorMsg.set(null);
    // The shopper may have opened another page meanwhile: its cart badge changes, nothing else.
    const page = this.product()?.id;
    const stillHere = () => !this.destroyRef.destroyed && this.product()?.id === page;
    try {
      await this.cartState.addItem(productId, this.qty());
      if (stillHere()) await this.router.navigate(['/cart']);
    } catch (err) {
      if (stillHere()) {
        this.errorMsg.set(problemMessage(err, 'Impossible d’ajouter ce produit au panier. Réessayez.'));
      }
    } finally {
      // Even away from its page: « Back » may show the same product again.
      if (add === this.latestAdd) this.adding.set(false);
    }
  }

  /** The link that led to this product left with the previous one: the focus restarts at the title. */
  private focusTitle(): void {
    afterNextRender(
      () => {
        const active = this.document.activeElement;
        if (!active || active === this.document.body) this.title()?.nativeElement.focus({ preventScroll: true });
      },
      { injector: this.injector },
    );
  }

  private commitSelection(
    cfg: StorefrontConfigurableDataDto,
    next: Record<string, string>,
    changedAxisCode: string | null,
  ): void {
    this.selection.set(next);
    this.activeIndex.set(0);
    this.errorMsg.set(null);
    if (this.errorAxisCode() && next[this.errorAxisCode()!]) {
      this.errorAxisCode.set(null);
    }

    const product = this.product();
    if (this.isBrowser && product) {
      const qs = buildSelectionQueryString(cfg.axes, next);
      const basePath = `/p/${product.path}`;
      this.location.replaceState(qs ? `${basePath}?${qs}` : basePath);
    }

    const variant = resolveSelectedVariant(cfg.axes, cfg.variants, next);
    if (variant) {
      const summary = variantDisplaySuffix(cfg.axes, variant.option_values);
      this.liveAnnouncement.set(
        variant.in_stock
          ? `${summary} — ${variant.price_display}, en stock`
          : `${summary} — Rupture`,
      );
    } else if (changedAxisCode) {
      const axis = cfg.axes.find((a) => a.code === changedAxisCode);
      const optCode = next[changedAxisCode];
      const optLabel = axis?.options.find((o) => o.code === optCode)?.label;
      if (axis && optLabel) {
        this.liveAnnouncement.set(`${axis.label} : ${optLabel}`);
      } else {
        this.liveAnnouncement.set('');
      }
    }
  }

  /**
   * Schema.org `ProductGroup` + `hasVariant[]` of `Product` + `Offer` (spec §6.5).
   * Uses store's public `base_url` (never the SSR request host) and machine `price.amount`.
   */
  private productGroupJsonLd(
    product: StorefrontProductDetailDto,
    cfg: StorefrontConfigurableDataDto,
    canonical: string,
  ): object {
    const origin = this.store.baseUrl();
    const canonicalUrl = `${origin}${canonical}`;
    const parentImages = (product.media ?? []).map((m) =>
      m.url.startsWith('http') ? m.url : `${origin}${m.url}`,
    );
    const description = product.short_description || plainText(product.description);

    const variesBy = cfg.axes
      .map((a) => variesBySchemaUri(a.code))
      .filter((uri): uri is string => uri !== null);

    return {
      '@context': 'https://schema.org',
      '@type': 'ProductGroup',
      name: product.name,
      productGroupID: product.sku,
      url: canonicalUrl,
      ...(description ? { description } : {}),
      ...(variesBy.length > 0 ? { variesBy } : {}),
      hasVariant: cfg.variants.map((v) => {
        const qs = buildSelectionQueryString(cfg.axes, v.option_values);
        const variantUrl = qs ? `${canonicalUrl}?${qs}` : canonicalUrl;
        const variantImages = (v.media ?? []).length > 0
          ? (v.media ?? []).map((m) => (m.url.startsWith('http') ? m.url : `${origin}${m.url}`))
          : parentImages;
        const suffix = variantDisplaySuffix(cfg.axes, v.option_values);
        return {
          '@type': 'Product',
          name: suffix ? `${product.name} — ${suffix}` : product.name,
          sku: v.sku,
          ...(variantImages.length > 0 ? { image: variantImages } : {}),
          offers: {
            '@type': 'Offer',
            url: variantUrl,
            price: v.price.amount,
            priceCurrency: v.price.currency,
            priceSpecification: {
              '@type': 'UnitPriceSpecification',
              price: v.price.amount,
              priceCurrency: v.price.currency,
              valueAddedTaxIncluded: v.tax_included,
            },
            availability: v.in_stock
              ? 'https://schema.org/InStock'
              : 'https://schema.org/OutOfStock',
            itemCondition: 'https://schema.org/NewCondition',
          },
        };
      }),
    };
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
      ...(product.short_description || plainText(product.description)
        ? { description: product.short_description || plainText(product.description) }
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

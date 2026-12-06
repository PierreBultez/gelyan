import { Component, computed, inject, input, signal } from '@angular/core';
import { Router, RouterLink } from '@angular/router';
import {
  resolveStorefrontPathResource,
  type StorefrontProductDetailDto,
} from '@gelyan/sdk-angular';

import { CartStateService } from '../core/cart-state.service';
import { bindStorefrontRouteStatus } from '../core/storefront-route';

/** One band of the degressive price table (quantities are not money: plain numbers). */
interface TierRow {
  minQty: number;
  label: string;
  unitPriceDisplay: string;
  unitMeasureDisplay: string | null;
}

@Component({
  selector: 'gelyan-product-page',
  imports: [RouterLink],
  template: `
    <nav aria-label="Fil d'Ariane" class="mb-6 text-sm text-stone-600">
      <a routerLink="/" class="hover:underline">Accueil</a>
      <span aria-hidden="true" class="mx-2">/</span>
      <span class="text-stone-900">{{ (resolved.hasValue() ? resolved.value()?.product?.name : null) ?? path() }}</span>
    </nav>

    @if (resolved.isLoading()) {
      <p role="status" class="text-sm text-stone-500">Chargement de la fiche produit…</p>
    } @else if (resolved.error()) {
      <div
        role="alert"
        class="rounded-lg border border-red-200 bg-red-50 p-4 text-sm text-red-900"
      >
        Produit introuvable pour le chemin « {{ path() }} ».
      </div>
    } @else if (resolved.value()?.product; as product) {
      <article class="rounded-2xl border border-stone-200 bg-white p-8 shadow-xs">
        <div class="flex flex-col gap-8 md:flex-row md:justify-between">
          <div class="max-w-2xl flex-1">
            @if (product.media && product.media.length > 0) {
              <div class="mb-6 grid grid-cols-1 gap-3 sm:grid-cols-2">
                @for (item of product.media; track item.id) {
                  <img
                    [src]="item.url"
                    [alt]="altTextFor(item.alt_i18n, product.name)"
                    class="max-h-80 w-full rounded-xl border border-stone-200 object-cover"
                  />
                }
              </div>
            }

            <p class="text-xs font-semibold uppercase tracking-wider text-stone-500">
              SKU {{ product.sku }}
            </p>
            <h1 class="mt-1 text-3xl font-bold tracking-tight text-stone-950">
              {{ product.name }}
            </h1>
            @if (product.short_description) {
              <p class="mt-3 text-base text-stone-700">{{ product.short_description }}</p>
            }
            @if (product.description) {
              <p class="mt-4 text-sm leading-relaxed text-stone-600">{{ product.description }}</p>
            }

            @if (product.is_withdrawal_excluded && product.withdrawal_exclusion_reason) {
              <p
                class="mt-4 rounded-lg border border-amber-200 bg-amber-50 p-3 text-xs text-amber-950"
              >
                Exception au droit de rétractation (art. L221-28) :
                {{ product.withdrawal_exclusion_reason }}
              </p>
            }

            @if (gpsrParty(product.gpsr_manufacturer) || gpsrParty(product.gpsr_eu_responsible)) {
              <section
                aria-labelledby="gpsr-heading"
                class="mt-6 rounded-lg border border-stone-200 bg-stone-50 p-4 text-xs text-stone-700"
              >
                <h2 id="gpsr-heading" class="font-semibold text-stone-900">
                  Sécurité produit (GPSR — Règl. UE 2023/988)
                </h2>
                @if (gpsrParty(product.gpsr_manufacturer); as mfr) {
                  <p class="mt-1" data-testid="gpsr-manufacturer">
                    Fabricant : {{ mfr.name }} — {{ mfr.address }}
                    @if (mfr.email) {
                      — <a class="underline" [href]="'mailto:' + mfr.email">{{ mfr.email }}</a>
                    }
                    @if (mfr.url) {
                      — <a class="underline" [href]="mfr.url" rel="noopener">{{ mfr.url }}</a>
                    }
                  </p>
                }
                @if (gpsrParty(product.gpsr_eu_responsible); as eu) {
                  <p class="mt-1" data-testid="gpsr-eu-responsible">
                    Personne responsable dans l'UE : {{ eu.name }} — {{ eu.address }}
                    @if (eu.email) {
                      — <a class="underline" [href]="'mailto:' + eu.email">{{ eu.email }}</a>
                    }
                    @if (eu.url) {
                      — <a class="underline" [href]="eu.url" rel="noopener">{{ eu.url }}</a>
                    }
                  </p>
                }
                @if (product.gpsr_safety_warnings_i18n && $any(product.gpsr_safety_warnings_i18n).fr) {
                  <p class="mt-1 text-stone-600">
                    Consignes : {{ $any(product.gpsr_safety_warnings_i18n).fr }}
                  </p>
                }
              </section>
            }
          </div>

          <aside
            class="flex w-full flex-col gap-4 rounded-xl border border-stone-200 bg-stone-50 p-6 md:w-80"
          >
            <div>
              <div class="flex flex-wrap items-baseline gap-2">
                <p class="text-2xl font-bold text-stone-950">
                  {{ product.price_display }}
                </p>
                @if (
                  product.omnibus?.show_discount_badge &&
                  product.omnibus?.reference_price_display
                ) {
                  <span
                    class="text-sm text-stone-500 line-through"
                    title="Prix le plus bas des 30 derniers jours (directive Omnibus)"
                  >
                    {{ product.omnibus?.reference_price_display }}
                  </span>
                  @if (product.omnibus?.discount_percent) {
                    <span
                      class="rounded bg-emerald-100 px-2 py-0.5 text-xs font-semibold text-emerald-900"
                    >
                      -{{ product.omnibus?.discount_percent }}%
                    </span>
                  }
                }
              </div>

              @if (
                product.omnibus?.show_discount_badge &&
                product.omnibus?.reference_price_display
              ) {
                <p class="mt-1 text-xs text-stone-600">
                  Prix antérieur (30 j.) : {{ product.omnibus?.reference_price_display }}
                </p>
              }

              @if (product.unit_price) {
                <p class="mt-1 text-xs font-medium text-stone-700">
                  Soit {{ product.unit_price.unit_price_display }}
                </p>
              }

              <p class="mt-1 text-xs text-stone-600">
                {{ product.tax_included ? 'Prix TTC' : 'Prix HT' }} (TVA {{ product.tax_rate_percent }} %)
              </p>
              <p class="mt-2 text-sm font-medium text-emerald-800">
                @if (product.in_stock) {
                  En stock
                } @else {
                  Actuellement indisponible
                }
              </p>
            </div>

            <div class="flex items-center gap-3">
              <label for="product-qty" class="text-sm font-medium text-stone-700">Quantité</label>
              <input
                id="product-qty"
                type="number"
                min="1"
                max="99"
                [value]="qty()"
                (input)="onQtyInput($event)"
                class="w-20 rounded-lg border border-stone-300 bg-white px-3 py-1.5 text-sm text-stone-900"
              />
            </div>

            @if (product.tier_prices && product.tier_prices.length > 0) {
              @let rows = tierRows(product);
              @let active = activeTierRow(rows);
              <p
                class="-mt-1 text-sm text-stone-800"
                role="status"
                aria-live="polite"
                data-testid="qty-unit-price"
              >
                Prix unitaire pour {{ qty() }} :
                <strong>{{ active.unitPriceDisplay }}</strong>
                {{ product.tax_included ? 'TTC' : 'HT' }}
                @if (nextTierRow(rows); as next) {
                  <span class="block text-xs text-stone-600">
                    Dès {{ next.minQty }} unités : {{ next.unitPriceDisplay }} l'unité
                  </span>
                }
              </p>

              <section aria-labelledby="tier-heading" data-testid="tier-prices">
                <h2 id="tier-heading" class="text-sm font-semibold text-stone-900">
                  Prix dégressifs
                </h2>
                <table class="mt-2 w-full text-left text-xs">
                  <caption class="sr-only">
                    Prix unitaire {{ product.tax_included ? 'TTC' : 'HT' }} selon la quantité commandée
                  </caption>
                  <thead>
                    <tr class="text-stone-600">
                      <th scope="col" class="py-1 font-medium">Quantité</th>
                      <th scope="col" class="py-1 text-right font-medium">Prix unitaire</th>
                    </tr>
                  </thead>
                  <tbody>
                    @for (row of rows; track row.minQty) {
                      <tr
                        class="border-t border-stone-200"
                        [class.bg-emerald-50]="row === active"
                        [class.font-semibold]="row === active"
                        [attr.aria-current]="row === active ? 'true' : null"
                      >
                        <td class="py-1.5 pl-1">{{ row.label }}</td>
                        <td class="py-1.5 pr-1 text-right">
                          {{ row.unitPriceDisplay }}
                          @if (row.unitMeasureDisplay) {
                            <span class="block text-[11px] font-normal text-stone-600">
                              soit {{ row.unitMeasureDisplay }}
                            </span>
                          }
                        </td>
                      </tr>
                    }
                  </tbody>
                </table>
              </section>
            }

            <button
              type="button"
              [disabled]="!product.in_stock || adding()"
              (click)="addToCart(product.id)"
              class="w-full rounded-lg bg-stone-900 px-4 py-3 text-sm font-semibold text-white hover:bg-stone-800 disabled:cursor-not-allowed disabled:bg-stone-400"
            >
              {{ adding() ? 'Ajout en cours…' : 'Ajouter au panier' }}
            </button>

            @if (feedback()) {
              <p role="status" aria-live="polite" class="text-xs font-medium text-emerald-800">
                {{ feedback() }}
              </p>
            }
            @if (errorMsg()) {
              <p role="alert" class="text-xs font-medium text-red-700">
                {{ errorMsg() }}
              </p>
            }
          </aside>
        </div>
      </article>
    }
  `,
})
export class ProductPageComponent {
  readonly path = input.required<string>();

  private readonly cartState = inject(CartStateService);
  private readonly router = inject(Router);

  protected readonly resolveParams = computed(() => ({ path: this.path() }));
  protected readonly resolved = resolveStorefrontPathResource(this.resolveParams);

  protected readonly qty = signal(1);
  protected readonly adding = signal(false);
  protected readonly feedback = signal<string | null>(null);
  protected readonly errorMsg = signal<string | null>(null);

  constructor() {
    // SSR 301/302 + Location (using the TARGET entity prefix), cross-type canonicalization, and
    // real 404/503 statuses instead of soft-404 `200` pages.
    bindStorefrontRouteStatus(this.resolved, 'product');
  }


  /** Typed view of a GPSR party JSON (`{ name, address, email?, url? }`), or `null`. */
  protected gpsrParty(
    raw: unknown,
  ): { name: string; address: string; email: string | null; url: string | null } | null {
    if (!raw || typeof raw !== 'object') {
      return null;
    }
    const obj = raw as Record<string, unknown>;
    const text = (key: string): string | null =>
      typeof obj[key] === 'string' && (obj[key] as string).trim() ? (obj[key] as string).trim() : null;
    const name = text('name');
    const address = text('address');
    if (!name || !address) {
      return null;
    }
    const url = text('url');
    return {
      name,
      address,
      email: text('email'),
      // Only render http(s) links (never `javascript:` or other schemes from stored JSON).
      url: url && /^https?:\/\//i.test(url) ? url : null,
    };
  }

  protected altTextFor(altI18n: unknown, fallback: string): string {
    if (altI18n && typeof altI18n === 'object') {
      const obj = altI18n as Record<string, unknown>;
      if (typeof obj['fr'] === 'string' && obj['fr'].trim().length > 0) {
        return obj['fr'];
      }
      if (typeof obj['en'] === 'string' && obj['en'].trim().length > 0) {
        return obj['en'];
      }
    }
    return fallback;
  }

  /**
   * Quantity bands for the degressive price table: the single-unit price first, then each
   * break returned by the API (whose unit price is exactly what the cart charges).
   */
  protected tierRows(product: StorefrontProductDetailDto): TierRow[] {
    const breaks = (product.tier_prices ?? []).map((t) => ({
      minQty: Number(t.min_qty),
      unitPriceDisplay: t.unit_price_display,
      unitMeasureDisplay: t.unit_measure_price_display ?? null,
    }));
    const bands = [
      {
        minQty: 1,
        unitPriceDisplay: product.price_display,
        unitMeasureDisplay: product.unit_price?.unit_price_display ?? null,
      },
      ...breaks,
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

  /** Band matching the selected quantity (the highest `minQty <= qty`). */
  protected activeTierRow(rows: TierRow[]): TierRow {
    const qty = this.qty();
    return rows.filter((r) => r.minQty <= qty).at(-1) ?? rows[0]!;
  }

  /** Next cheaper band above the selected quantity, to tell the shopper what they would pay. */
  protected nextTierRow(rows: TierRow[]): TierRow | null {
    const qty = this.qty();
    return rows.find((r) => r.minQty > qty) ?? null;
  }

  protected onQtyInput(event: Event): void {
    const raw = (event.target as HTMLInputElement).value;
    const parsed = Number.parseInt(raw, 10);
    this.qty.set(Number.isFinite(parsed) && parsed >= 1 ? parsed : 1);
  }

  protected async addToCart(productId: string): Promise<void> {
    this.adding.set(true);
    this.errorMsg.set(null);
    this.feedback.set(null);
    try {
      await this.cartState.addItem(productId, this.qty());
      this.feedback.set('Produit ajouté au panier.');
      await this.router.navigate(['/cart']);
    } catch {
      this.errorMsg.set("Impossible d'ajouter ce produit au panier.");
    } finally {
      this.adding.set(false);
    }
  }
}

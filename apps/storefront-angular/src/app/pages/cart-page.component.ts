import { Component, OnInit, computed, inject, signal, viewChildren } from '@angular/core';
import { RouterLink } from '@angular/router';
import type { CartItemDto } from '@gelyan/sdk-angular';

import { CartStateService, exemptionMention, taxRatesLabel } from '../core/cart-state.service';
import { discountLabel, parseQty } from '../core/format';
import { problemMessage } from '../core/problem';
import { SeoService } from '../core/seo.service';
import { AlertComponent } from '../ui/alert.component';
import { SaleBadgeComponent, StockBadgeComponent, WithdrawalNoticeComponent } from '../ui/badges.component';
import { IconComponent } from '../ui/icon.component';
import { MediaImageComponent } from '../ui/media-image.component';
import { QuantityComponent } from '../ui/quantity.component';
import { MAX_QTY_PER_ORDER } from './product-page.component';

/** Merchant custom options as « Clé : valeur » pairs (keys humanised, nested values skipped). */
export function customOptionsLabel(options: unknown): string | null {
  if (!options || typeof options !== 'object' || Array.isArray(options)) {
    return null;
  }
  const parts = Object.entries(options as Record<string, unknown>)
    .filter(([, value]) => ['string', 'number', 'boolean'].includes(typeof value) && String(value).trim() !== '')
    .map(([key, value]) => {
      const label = key.replace(/[_-]+/g, ' ').trim();
      return `${label.charAt(0).toUpperCase()}${label.slice(1)} : ${String(value).trim()}`;
    });
  return parts.length > 0 ? parts.join(' · ') : null;
}

/**
 * Cart (maquette « Panier »): lines with options, Omnibus reference, quantity, L221-28 notice per
 * excluded line, summary with a
 * shipping line (selected method, or « à l'étape suivante »), Total TTC and either « dont TVA » or
 * the Art. 293 B mention — never both. Every amount is a server `*_display` string.
 */
@Component({
  selector: 'gelyan-cart-page',
  imports: [
    MediaImageComponent,
    RouterLink,
    AlertComponent,
    IconComponent,
    QuantityComponent,
    SaleBadgeComponent,
    StockBadgeComponent,
    WithdrawalNoticeComponent,
  ],
  template: `
    <div class="kp-row items-baseline justify-between gap-3 border-b-2 border-border-strong pb-4">
      <h1 class="kp-h1">Panier</h1>
      @if (cartState.itemCount() > 0) {
        <p class="kp-sm kp-strong num">{{ countLabel() }}</p>
      }
    </div>

    @if (errorMsg()) {
      <kp-alert class="mt-4" tone="error">{{ errorMsg() }}</kp-alert>
    }

    @if (cartState.loading() && !cartState.cart()) {
      <p role="status" class="kp-muted py-6">Chargement du panier…</p>
    } @else if (cartState.cart(); as cart) {
      @if (cart.items.length === 0) {
        <div class="kp-stack items-start gap-4 py-8">
          <p class="kp-lead">Votre panier est vide.</p>
          <a class="kp-btn kp-btn--primary" routerLink="/">Découvrir la boutique</a>
        </div>
      } @else {
        @if (cart.has_unavailable_items) {
          <kp-alert class="mt-4" tone="warning" heading="Article indisponible">
            Un article n’est plus en vente. Retirez-le pour pouvoir commander.
          </kp-alert>
        }
        <div class="kp-cols kp-cols--84 kp-cols--g64 items-start">
          <div class="kp-stack">
            <ul aria-label="Articles du panier">
              @for (item of cart.items; track item.id) {
                <li class="kp-line" data-testid="cart-line">
                  <div class="kp-img kp-r-45 kp-line__img">
                    @if (item.image_url; as imageUrl) {
                      <kp-media-image [src]="imageUrl" sizes="160px" />
                    }
                  </div>
                  <div class="kp-stack gap-1.5">
                    <h2 class="kp-h4">
                      <a
                        class="no-underline hover:underline"
                        [routerLink]="['/p', item.parent_path || item.slug]"
                        [queryParams]="variantQueryParams(item)"
                      >
                        {{ item.parent_name || item.product_name }}
                      </a>
                    </h2>
                    @if ((item.selected_options?.length ?? 0) > 0) {
                      <p class="kp-line__opts" data-testid="line-variant-options">
                        @for (opt of item.selected_options; track opt.attribute_code; let last = $last) {
                          <span class="k">{{ opt.attribute_label }} :</span> {{ opt.option_label }}@if (!last) { · }
                        }
                      </p>
                    }
                    @if (!item.requires_shipping) {
                      <p class="kp-virtual-note" data-testid="cart-virtual-note">
                        <kp-icon name="mail" size="sm" />Article immatériel — aucune livraison requise.
                      </p>
                    }
                    <p class="kp-sm kp-muted" data-testid="line-options">
                      @if (optionsLabel(item.custom_options); as options) {
                        {{ options }} ·
                      }
                      Réf. {{ item.sku }}
                    </p>
                    @if (item.is_available) {
                      @if (item.omnibus?.show_discount_badge) {
                        <p class="kp-row kp-sm num flex-wrap gap-2" data-testid="line-omnibus">
                          <span class="kp-sr">Promotion {{ discount(item.omnibus?.discount_percent) }}. </span>
                          <kp-sale-badge [percent]="item.omnibus?.discount_percent" [decorative]="true" />
                          <span class="text-sale kp-strong">{{ item.unit_price_incl_tax_display }}</span>
                          @if (item.omnibus?.reference_price_display) {
                            <span class="kp-muted">· Prix antérieur (30 j.) : <s>{{ item.omnibus?.reference_price_display }}</s></span>
                          }
                        </p>
                      } @else {
                        <p class="kp-sm num">{{ item.unit_price_incl_tax_display }} l’unité</p>
                      }
                      @if (item.requires_shipping) {
                        <kp-stock-badge [inStock]="true" />
                      }
                    } @else {
                      <p class="kp-stock is-out"><kp-icon name="cross" size="sm" />Indisponible, exclu du total</p>
                    }
                    @if (item.parent_path && (item.selected_options?.length ?? 0) > 0) {
                      <a
                        class="kp-link kp-line__parent self-start"
                        [routerLink]="['/p', item.parent_path]"
                        [queryParams]="variantQueryParams(item)"
                        data-testid="cart-edit-variant"
                      >
                        Modifier la couleur ou la taille
                      </a>
                    }
                  </div>
                  <div class="kp-line__actions">
                    @if (item.is_available) {
                      <kp-quantity
                        [inputId]="'qty-' + item.id"
                        [productName]="item.product_name"
                        [max]="maxQty"
                        [busy]="cartState.loading()"
                        [value]="qtyOf(item.qty)"
                        (valueChange)="changeQty(item.id, $event)"
                      />
                      <p class="kp-price" data-testid="line-total">{{ item.row_total_incl_tax_display }}</p>
                    }
                    <button
                      type="button"
                      class="kp-btn kp-btn--tertiary min-h-11 text-xs"
                      [attr.aria-disabled]="cartState.loading() ? 'true' : null"
                      (click)="remove(item.id)"
                    >
                      <kp-icon name="cross" size="sm" />Retirer<span class="kp-sr"> {{ item.product_name }}</span>
                    </button>
                  </div>
                  @if (item.is_withdrawal_excluded) {
                    <kp-withdrawal-notice class="col-span-full" [reason]="item.withdrawal_exclusion_reason" />
                  }
                </li>
              }
            </ul>
            <p role="status" class="kp-sr">{{ liveMessage() }}</p>
            <a class="kp-btn kp-btn--tertiary mt-4 self-start" routerLink="/">
              <kp-icon name="chevron-left" size="sm" />Continuer mes achats
            </a>
          </div>

          <aside class="kp-panel kp-pad kp-stack mt-4 gap-3.5" aria-labelledby="recap">
            <h2 id="recap" class="kp-h4">Récapitulatif</h2>
            <div class="kp-sum">
              <span>Sous-total ({{ countLabel() }})</span><span>{{ cart.subtotal_incl_tax_display }}</span>
            </div>
            <div class="kp-sum" data-testid="shipping-line">
              <span>Livraison</span>
              @if (cart.shipping_method_code) {
                <span>{{ cart.shipping_incl_tax_display }}</span>
              } @else if (cart.requires_shipping) {
                <span class="kp-muted">Choix à l’étape suivante</span>
              } @else {
                <span class="kp-muted">Sans livraison (article immatériel)</span>
              }
            </div>
            <hr class="kp-rule" />
            <div class="kp-sum kp-sum--total">
              <span>{{ cart.is_vat_exempt ? 'Total' : 'Total TTC' }}</span><span data-testid="grand-total">{{ cart.grand_total_display }}</span>
            </div>
            @if (!cart.is_vat_exempt) {
              <p class="kp-sum kp-sm kp-muted -mt-2" data-testid="vat-line">
                <span>{{ ratesLabel() }}</span><span>{{ cart.tax_amount_display }}</span>
              </p>
            }
            @if (mention(); as text) {
              <p class="kp-sm kp-muted -mt-2" data-testid="vat-mention">{{ text }}</p>
            }
            @if (cart.has_unavailable_items) {
              <button type="button" class="kp-btn kp-btn--primary kp-btn--lg kp-btn--block whitespace-normal" disabled>
                Retirez l’article indisponible pour commander
              </button>
            } @else {
              <a class="kp-btn kp-btn--primary kp-btn--lg kp-btn--block" routerLink="/checkout">
                Passer la commande <kp-icon name="arrow-right" />
              </a>
            }
            <p class="kp-row kp-xs kp-muted gap-2">
              <kp-icon name="lock" size="sm" />Carte bancaire (Stripe) ou virement bancaire
            </p>
          </aside>
        </div>
      }
    }
  `,
})
export class CartPageComponent implements OnInit {
  protected readonly cartState = inject(CartStateService);
  protected readonly errorMsg = signal<string | null>(null);
  protected readonly liveMessage = signal('');
  protected readonly maxQty = MAX_QTY_PER_ORDER;

  protected readonly countLabel = computed(() => {
    const n = this.cartState.itemCount();
    return n === 1 ? '1 article' : `${n} articles`;
  });
  protected readonly ratesLabel = computed(() => {
    const cart = this.cartState.cart();
    return cart ? (taxRatesLabel(cart) ?? 'dont TVA') : 'dont TVA';
  });
  /** Art. 293 B mention (instead of « dont TVA »), or per-rate mentions (export, reverse charge). */
  protected readonly mention = computed(() => {
    const cart = this.cartState.cart();
    return cart ? exemptionMention(cart) : null;
  });
  private readonly quantities = viewChildren(QuantityComponent);

  constructor() {
    inject(SeoService).setPage({ title: 'Panier', noindex: true });
  }

  ngOnInit(): void {
    void this.cartState.loadCart().catch((err: unknown) => {
      this.errorMsg.set(problemMessage(err, 'Impossible de charger votre panier. Réessayez.'));
    });
  }

  protected qtyOf(raw: string): number {
    return parseQty(raw);
  }

  /** `custom_options` (`{"taille":"M","gravure":"E.L."}`) as « Taille : M · Gravure : E.L. ». */
  protected optionsLabel(options: unknown): string | null {
    return customOptionsLabel(options);
  }

  /** Deep-link query params for a configurable variant line (`?color=noir&size=m`). */
  protected variantQueryParams(item: CartItemDto): Record<string, string> | null {
    const opts = item.selected_options ?? [];
    if (!item.parent_path || opts.length === 0) {
      return null;
    }
    const out: Record<string, string> = {};
    for (const opt of opts) {
      out[opt.attribute_code] = opt.option_code;
    }
    return out;
  }

  protected discount(percent: number | null | undefined): string {
    return discountLabel(percent) ?? '';
  }

  protected async changeQty(itemId: string, nextQty: number): Promise<void> {
    const saved = this.cartState.cart()?.items.find((item) => item.id === itemId);
    if (saved && parseQty(saved.qty) === nextQty) {
      return; // the selector was put back on the saved quantity: nothing to save
    }
    this.errorMsg.set(null);
    try {
      await this.cartState.updateItemQty(itemId, nextQty);
      this.liveMessage.set('Panier mis à jour.');
    } catch (err) {
      this.errorMsg.set(problemMessage(err, 'Impossible de modifier la quantité. Réessayez.'));
      // The selector already shows the refused value: put the saved quantity back.
      const current = this.cartState.cart()?.items.find((item) => item.id === itemId);
      const selector = this.quantities().find((q) => q.inputId() === `qty-${itemId}`);
      if (current && selector) {
        selector.value.set(parseQty(current.qty));
      }
    }
  }

  protected async remove(itemId: string): Promise<void> {
    if (this.cartState.loading()) {
      return;
    }
    this.errorMsg.set(null);
    try {
      await this.cartState.removeItem(itemId);
      this.liveMessage.set('Article retiré du panier.');
    } catch (err) {
      this.errorMsg.set(problemMessage(err, 'Impossible de retirer cet article. Réessayez.'));
    }
  }
}

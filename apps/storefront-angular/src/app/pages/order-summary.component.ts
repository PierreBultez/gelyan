import { Component, computed, inject, input } from '@angular/core';

import type { OrderSnapshot } from '../core/cart-state.service';
import { StoreContextService } from '../core/store-context.service';
import { CartReductionsComponent } from '../ui/cart-reductions.component';
import { MediaImageComponent } from '../ui/media-image.component';

/** « Votre commande » summary from an order snapshot (confirmation and Stripe retry screens). */
@Component({
  selector: 'kp-order-summary',
  imports: [CartReductionsComponent, MediaImageComponent],
  template: `
    <h2 [id]="headingId()" class="kp-h4">Votre commande</h2>
    <ul class="kp-stack gap-3">
      @for (line of order().lines; track $index) {
        <li class="kp-sum kp-sm">
          @if (line.imageUrl; as photo) {
            <span class="kp-img kp-r-45 kp-thumb"><kp-media-image [src]="photo" sizes="64px" /></span>
          }
          <span class="flex-1">
            {{ line.name }}&nbsp;×&nbsp;{{ line.qty }}
            @if (line.selectedOptionsLabel) {
              <span class="block kp-xs kp-muted" data-testid="summary-line-options">{{ line.selectedOptionsLabel }}</span>
            }
          </span>
          <span>{{ line.totalDisplay }}</span>
        </li>
        @if (line.cartReductions?.length) {
          <li><kp-cart-reductions [reductions]="line.cartReductions ?? []" [lineQuantity]="line.qty" /></li>
        }
      }
      @if (order().shippingDisplay) {
        <li class="kp-sum kp-sm">
          <span>{{ order().shippingLabel ?? 'Livraison' }}</span><span>{{ order().shippingDisplay }}</span>
        </li>
      } @else if (order().requiresShipping === false) {
        <li class="kp-sum kp-sm" data-testid="summary-virtual-shipping">
          <span>Livraison</span><span class="kp-muted">Sans livraison (article immatériel)</span>
        </li>
      }
      @if ((order().appliedRules ?? []).length > 0) {
        <li class="kp-xs kp-muted">Remises déjà déduites des montants ci-dessus :</li>
        @for (rule of order().appliedRules ?? []; track $index) {
          <li class="kp-sum kp-sm text-sale" data-testid="summary-discount-line">
            <span>
              {{ rule.label }}
              @if (rule.couponCode) {
                <span class="kp-xs kp-muted"> ({{ rule.couponCode }})</span>
              }
            </span>
            <span>−{{ rule.totalDisplay }}</span>
          </li>
        }
      }
    </ul>
    <hr class="kp-rule" />
    <div class="kp-sum kp-sum--total">
      <span>{{ order().taxDisplay ? 'Total TTC' : 'Total' }}</span><span>{{ order().grandTotalDisplay }}</span>
    </div>
    @if (order().taxDisplay) {
      <p class="kp-sum kp-sm kp-muted -mt-2"><span>{{ order().taxRatesLabel }}</span><span>{{ order().taxDisplay }}</span></p>
    }
    @if (order().vatExemptionMention) {
      <p class="kp-sm kp-muted -mt-2" data-testid="vat-mention">{{ order().vatExemptionMention }}</p>
    }
    <hr class="kp-hair" />
    <dl class="kp-dl" style="grid-template-columns: 1fr">
      @if (order().pickupPoint; as relay) {
        <dt>Point relais ({{ relay.methodLabel }})</dt>
        <dd data-testid="confirmation-pickup-point">
          <span class="kp-strong block">{{ relay.name }}</span>
          @for (line of store.addressLines(relay.addressLines); track $index) {
            <span class="block">{{ line }}</span>
          }
        </dd>
      } @else if (order().requiresShipping !== false) {
        <dt>{{ order().shippingDisplay ? 'Livraison' : 'Adresse' }}</dt>
        <dd>{{ order().shippingAddressLine }}</dd>
      }
      @if (order().billingAddressLine || order().companyName) {
        <dt>Facturation</dt>
        <dd>
          @if (order().companyName) {
            {{ order().companyName }} ·
          }
          {{ order().billingAddressLine ?? 'même adresse' }}
        </dd>
      }
      <dt>Paiement</dt>
      <dd>{{ paymentLabel() }}</dd>
    </dl>
  `,
  host: { class: 'kp-panel kp-pad kp-stack gap-3' },
})
export class OrderSummaryComponent {
  protected readonly store = inject(StoreContextService);
  readonly order = input.required<OrderSnapshot>();
  readonly headingId = input('order-summary-title');

  protected readonly paymentLabel = computed(() => {
    const order = this.order();
    if (order.paymentTitle) {
      return order.paymentTitle;
    }
    return order.paymentMethod === 'stripe' ? 'Carte bancaire (Stripe)' : 'Virement bancaire';
  });
}

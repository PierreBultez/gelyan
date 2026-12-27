import { Component, computed, inject, input, output } from '@angular/core';
import { type CustomerDocumentDto, type CustomerOrderDetailDto } from '@gelyan/sdk-angular';

import {
  documentKindLabel,
  formatQtyLabel,
  fulfillmentStatusLabel,
  orderStatusLabel,
  paymentStatusLabel,
  shipmentStatusLabel,
} from '../../core/account-text';
import { formatDateFr } from '../../core/format';
import { StoreContextService } from '../../core/store-context.service';
import { CartReductionsComponent } from '../../ui/cart-reductions.component';
import { IconComponent } from '../../ui/icon.component';
import { MediaImageComponent } from '../../ui/media-image.component';

/**
 * One order, as the customer area and guest tracking show it (spec §5–§6). Statuses go through
 * the shared label map, dates through `fr-FR` formatting, money is rendered verbatim.
 */
@Component({
  selector: 'gelyan-order-detail-view',
  imports: [CartReductionsComponent, IconComponent, MediaImageComponent],
  template: `
    @let o = order();
    <div class="kp-stack gap-6">
      <dl class="grid gap-x-6 gap-y-2 sm:grid-cols-2">
        <div><dt class="kp-sm">Commande</dt><dd class="kp-strong" data-testid="order-number">{{ o.order_number }}</dd></div>
        <div><dt class="kp-sm">Passée le</dt><dd>{{ date(o.created_at) }}</dd></div>
        <div><dt class="kp-sm">Statut</dt><dd data-testid="order-status">{{ orderStatus(o.order_status) }}</dd></div>
        <div><dt class="kp-sm">Paiement</dt><dd>{{ paymentStatus(o.payment_status) }}</dd></div>
        <div><dt class="kp-sm">Livraison</dt><dd>{{ fulfillmentStatus(o.fulfillment_status) }}</dd></div>
        @if (o.shipping_description) {
          <div><dt class="kp-sm">Mode de livraison</dt><dd>{{ o.shipping_description }}</dd></div>
        }
      </dl>

      @if (steps(); as list) {
        <section class="kp-stack gap-4" aria-labelledby="order-steps-title">
          <h2 id="order-steps-title" class="kp-h4">Suivi</h2>
          <ol class="kp-steps" data-testid="order-steps">
            @for (step of list; track step.label; let i = $index) {
              <li class="kp-step" [class.is-done]="step.done" [class.is-todo]="!step.done">
                <span class="kp-step__dot" aria-hidden="true">
                  @if (step.done) { <kp-icon name="check" size="sm" /> } @else { {{ i + 1 }} }
                </span>
                <div>
                  <p class="kp-strong">{{ step.label }}@if (!step.done) { <span class="kp-sr"> (à venir)</span> }</p>
                  @if (step.date; as day) { <p class="kp-sm kp-muted">{{ day }}</p> }
                </div>
              </li>
            }
          </ol>
        </section>
      }

      <section class="kp-panel kp-pad kp-stack gap-3" aria-labelledby="order-lines-title">
        <h2 id="order-lines-title" class="kp-h4">Articles</h2>
        <ul class="kp-stack gap-3">
          @for (line of o.items; track $index) {
            <li class="flex justify-between gap-4 border-b border-border pb-3">
              @if (line.image_url; as photo) {
                <span class="kp-img kp-r-45 kp-thumb"><kp-media-image [src]="photo" sizes="64px" /></span>
              }
              <span class="grid flex-1 content-start gap-1">
                <span class="kp-strong">{{ line.product_name }}</span>
                @if (line.options.length > 0) {
                  <span class="kp-sm">
                    @for (opt of line.options; track $index) {
                      {{ opt.label }} : {{ opt.value }}@if (!$last) { · }
                    }
                  </span>
                }
                <span class="kp-sm">Quantité : {{ qty(line.qty) }}</span>
                <kp-cart-reductions [reductions]="line.cart_reductions" [lineQuantity]="qty(line.qty)" />
              </span>
              <span class="num whitespace-nowrap">{{ line.row_total_incl_tax_display }}</span>
            </li>
          }
        </ul>
        <dl class="grid grid-cols-[1fr_auto] gap-x-4 gap-y-1">
          <dt>Sous-total</dt><dd class="text-right">{{ o.subtotal_incl_tax_display }}</dd>
          <dt>Livraison</dt><dd class="text-right">{{ o.shipping_incl_tax_display }}</dd>
          @if ((o.applied_rules ?? []).length > 0) {
            <!-- One dt/dd group: a caption term, then one dd per rule (valid dl content, CC-05). -->
            <div class="col-span-2">
              <dt class="kp-xs kp-muted">Remises déjà déduites des montants ci-dessus :</dt>
              @for (rule of o.applied_rules ?? []; track rule.sales_rule_id) {
                <dd class="kp-sm text-sale flex justify-between gap-4" data-testid="order-discount-line">
                  <span>{{ rule.label }}@if (rule.coupon_code) { ({{ rule.coupon_code }})}</span>
                  <span class="text-right">−{{ rule.total_discount_amount_display }}</span>
                </dd>
              }
            </div>
          }
          <dt class="kp-strong">Total</dt><dd class="kp-strong text-right" data-testid="order-total">{{ o.grand_total_display }}</dd>
          <dt class="kp-sm">dont TVA</dt><dd class="kp-sm text-right">{{ o.tax_amount_display }}</dd>
        </dl>
      </section>

      <div class="grid gap-6 sm:grid-cols-2">
        @if (o.pickup_point; as relay) {
          <section aria-labelledby="order-pickup-title" data-testid="order-pickup-point">
            <h2 id="order-pickup-title" class="kp-h4">Point relais</h2>
            @if (o.shipping_description) {
              <p class="kp-sm kp-muted">{{ o.shipping_description }}</p>
            }
            <address class="not-italic">
              <strong class="kp-strong">{{ relay.name }}</strong><br />
              @for (line of relay.street_lines; track $index) {
                {{ line }}<br />
              }
              {{ relay.postcode }} {{ relay.city }}<br />
              {{ store.countryName(relay.country_code) }}
            </address>
          </section>
        } @else if (o.shipping_address_lines; as lines) {
          <section aria-labelledby="order-ship-title">
            <h2 id="order-ship-title" class="kp-h4">Adresse de livraison</h2>
            <address class="not-italic">@for (l of store.addressLines(lines); track $index) { {{ l }}<br /> }</address>
          </section>
        }
        <section aria-labelledby="order-bill-title">
          <h2 id="order-bill-title" class="kp-h4">Adresse de facturation</h2>
          <address class="not-italic">@for (l of store.addressLines(o.billing_address_lines); track $index) { {{ l }}<br /> }</address>
        </section>
      </div>

      @if (o.shipments.length > 0) {
        <section class="kp-stack gap-3" aria-labelledby="order-shipments-title">
          <h2 id="order-shipments-title" class="kp-h4">Expéditions</h2>
          <ul class="kp-stack gap-3">
            @for (s of o.shipments; track s.shipment_number) {
              <li class="grid gap-1">
                <span>Colis {{ s.shipment_number }} — {{ shipmentStatus(s.status) }}</span>
                @if (s.shipped_at) { <span class="kp-sm">Expédié le {{ date(s.shipped_at) }}</span> }
                @if (s.delivered_at) { <span class="kp-sm">Livré le {{ date(s.delivered_at) }}</span> }
                @for (t of s.tracks; track t.tracking_number) {
                  @if (t.tracking_url) {
                    <a class="kp-link" [href]="t.tracking_url" target="_blank" rel="noopener noreferrer">
                      Suivre le colis {{ t.tracking_number }}<span class="sr-only"> (nouvelle fenêtre)</span>
                    </a>
                  } @else {
                    <span class="kp-sm">Numéro de suivi : {{ t.tracking_number }}</span>
                  }
                }
              </li>
            }
          </ul>
        </section>
      }

      @if (o.documents.length > 0) {
        <section class="kp-stack gap-3" aria-labelledby="order-docs-title">
          <h2 id="order-docs-title" class="kp-h4">Factures et avoirs</h2>
          <ul class="kp-stack gap-2">
            @for (d of o.documents; track d.id) {
              <li class="flex flex-wrap items-center justify-between gap-3">
                <span>{{ kind(d.kind) }} {{ d.number }} du {{ date(d.issued_at) }} — {{ d.grand_total_display }}</span>
                @if (d.is_ready) {
                  <button class="kp-btn kp-btn--secondary" type="button" (click)="download.emit(d)">
                    Télécharger<span class="sr-only"> {{ kind(d.kind) }} {{ d.number }} (PDF)</span>
                  </button>
                } @else {
                  <span class="kp-sm">En cours de préparation</span>
                }
              </li>
            }
          </ul>
        </section>
      }
    </div>
  `,
})
export class OrderDetailViewComponent {
  readonly order = input.required<CustomerOrderDetailDto>();
  readonly download = output<CustomerDocumentDto>();
  protected readonly store = inject(StoreContextService);

  /** What is done and what comes next; nothing for an order that stopped or came back. */
  protected readonly steps = computed(() => {
    const o = this.order();
    if (o.order_status === 'canceled' || o.fulfillment_status === 'returned' || o.payment_status === 'refunded') {
      return null;
    }
    const sent = o.shipments.filter(({ shipped_at }) => shipped_at);
    const delivered = o.fulfillment_status === 'delivered';
    const shipped = delivered || o.fulfillment_status === 'shipped';
    const inPart = o.fulfillment_status === 'partially_shipped';
    const days = (dates: (string | null | undefined)[]) => dates.filter(Boolean).sort();
    const last = (dates: (string | null | undefined)[]) => this.date(days(dates).at(-1));
    return [
      { label: 'Commande enregistrée', done: true, date: this.date(o.created_at) },
      { label: 'Paiement reçu', done: ['paid', 'partially_refunded'].includes(o.payment_status), date: '' },
      // A virtual order has no delivery method, hence nothing to ship.
      ...(o.shipping_description
        ? [
            inPart
              ? { label: 'Expédiée en partie', done: true, date: this.date(days(sent.map((s) => s.shipped_at))[0]) }
              : { label: 'Expédiée', done: shipped, date: shipped ? last(sent.map((s) => s.shipped_at)) : '' },
            { label: 'Livrée', done: delivered, date: delivered ? last(sent.map((s) => s.delivered_at)) : '' },
          ]
        : []),
    ];
  });

  protected readonly orderStatus = orderStatusLabel;
  protected readonly paymentStatus = paymentStatusLabel;
  protected readonly fulfillmentStatus = fulfillmentStatusLabel;
  protected readonly shipmentStatus = shipmentStatusLabel;
  protected readonly kind = documentKindLabel;
  protected readonly qty = formatQtyLabel;
  protected date(iso: string | null | undefined): string {
    return formatDateFr(iso) ?? '';
  }
}

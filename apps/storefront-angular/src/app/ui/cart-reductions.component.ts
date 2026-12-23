import { Component, input } from '@angular/core';
import type { CartReductionDto } from '@gelyan/sdk-angular';

/**
 * Announced cart reductions of one line (`docs/specs/cart-announced-reductions.md` decision 25):
 * the rule, the prior price of one unit, how many units it reduces (P14I-017: a capped reduction
 * reaches fewer units than the line holds), the reduction and the line amount right after it.
 * Every value comes from the server verbatim; each is tied to its label by the description list.
 */
@Component({
  selector: 'kp-cart-reductions',
  template: `
    @for (reduction of reductions(); track reduction.sales_rule_id) {
      <dl class="kp-xs grid grid-cols-[1fr_auto] gap-x-3" data-testid="cart-reduction">
        <dt class="kp-strong">{{ reduction.label }}</dt>
        <dd class="text-right text-sale num">−{{ reduction.discount_amount_display }}</dd>
        <dt class="kp-muted">Articles remisés</dt>
        <dd class="text-right num" data-testid="cart-reduction-quantity">
          @if (lineQuantity(); as total) {
            {{ reduction.discounted_quantity }} sur {{ total }}
          } @else {
            {{ reduction.discounted_quantity }}
          }
        </dd>
        <dt class="kp-muted">Prix de référence (30 jours) par article</dt>
        <dd class="text-right num" data-testid="cart-reduction-reference">{{ reduction.reference_unit_price_display }}</dd>
        <dt class="kp-muted">Montant de la ligne après cette remise</dt>
        <dd class="text-right num">{{ reduction.resulting_line_amount_display }}</dd>
      </dl>
    }
  `,
})
export class CartReductionsComponent {
  readonly reductions = input<readonly CartReductionDto[]>([]);
  /** Units on the line, as the server gives them, to read « 1 sur 2 ». */
  readonly lineQuantity = input<string | number | null>(null);
}

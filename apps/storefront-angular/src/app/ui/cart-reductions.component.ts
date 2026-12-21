import { Component, input } from '@angular/core';
import type { CartReductionDto } from '@gelyan/sdk-angular';

/**
 * Announced cart reductions of one line (`docs/specs/cart-announced-reductions.md` decision 25):
 * the rule, the prior price of one unit, the reduction and the line amount right after it. Every
 * amount is a server `*_display` string; each value is tied to its label by the description list.
 */
@Component({
  selector: 'kp-cart-reductions',
  template: `
    @for (reduction of reductions(); track reduction.sales_rule_id) {
      <dl class="kp-xs grid grid-cols-[1fr_auto] gap-x-3" data-testid="cart-reduction">
        <dt class="kp-strong">{{ reduction.label }}</dt>
        <dd class="text-right text-sale num">−{{ reduction.discount_amount_display }}</dd>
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
}

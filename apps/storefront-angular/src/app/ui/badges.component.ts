import { Component, computed, input } from '@angular/core';

import { discountLabel } from '../core/format';
import { AlertComponent } from './alert.component';
import { IconComponent } from './icon.component';

/** « En stock » (check) / « Rupture » (cross, muted). Never a quantity, never urgency. */
@Component({
  selector: 'kp-stock-badge',
  imports: [IconComponent],
  template: `
    <p class="kp-stock" [class.is-out]="!inStock()">
      <kp-icon [name]="inStock() ? 'check' : 'cross'" size="sm" />{{ inStock() ? 'En stock' : 'Rupture' }}
    </p>
  `,
})
export class StockBadgeComponent {
  readonly inStock = input.required<boolean>();
}

/**
 * Promotion badge `−X %`: rendered ONLY when the API says `show_discount_badge` (Omnibus-approved).
 * The percentage is computed by the server; the frontend never derives it from prices.
 */
@Component({
  selector: 'kp-sale-badge',
  template: `
    @if (label(); as text) {
      <span class="kp-badge kp-badge--sale" [attr.aria-hidden]="decorative() ? 'true' : null">{{ text }}</span>
    }
  `,
})
export class SaleBadgeComponent {
  readonly percent = input<number | null | undefined>(null);
  /** Cards hide the badge from assistive tech and announce « Promotion −X %. » before the price. */
  readonly decorative = input(false);
  protected readonly label = computed(() => discountLabel(this.percent()));
}

/** Exact Art. L221-28 copy (README §7) for the product page, the cart line and the checkout. */
export const WITHDRAWAL_EXCLUDED_TITLE =
  'Article personnalisé : pas de droit de rétractation';
export const WITHDRAWAL_EXCLUDED_BODY =
  '(art. L221-28 du Code de la consommation). La garantie légale de conformité s’applique.';

/** Neutral L221-28 notice (`role="note"`), icon + bold title + text. */
@Component({
  selector: 'kp-withdrawal-notice',
  imports: [AlertComponent],
  template: `
    <kp-alert tone="neutral" [heading]="title">
      @if (productName()) {
        <span class="kp-strong">{{ productName() }}</span> :
      }
      {{ body }}
      @if (reason()) {
        <span class="kp-muted"> Motif : {{ reason() }}.</span>
      }
    </kp-alert>
  `,
})
export class WithdrawalNoticeComponent {
  readonly productName = input<string | null>(null);
  readonly reason = input<string | null | undefined>(null);
  protected readonly title = WITHDRAWAL_EXCLUDED_TITLE;
  protected readonly body = WITHDRAWAL_EXCLUDED_BODY;
}

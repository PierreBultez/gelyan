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

/**
 * Art. L221-28 notice (README §7). The title never names a ground: an item can be excluded because it
 * is personalised (3°), perishable (4°), a sealed hygiene good once unsealed (5°)… The ground is the
 * merchant's `withdrawal_exclusion_reason`, shown as is.
 */
export const WITHDRAWAL_EXCLUDED_TITLE = 'Pas de droit de rétractation pour cet article';
export const WITHDRAWAL_EXCLUDED_BODY =
  '(art. L221-28 du Code de la consommation). La garantie légale de conformité s’applique.';

/** `text` with exactly one final full stop (merchant text may already end with one). */
export function withFinalStop(text: string): string {
  const trimmed = text.trim();
  return /[.!?…]$/.test(trimmed) ? trimmed : `${trimmed}.`;
}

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
      @if (reasonText(); as text) {
        <span class="kp-muted"> Motif : {{ text }}</span>
      }
    </kp-alert>
  `,
})
export class WithdrawalNoticeComponent {
  readonly productName = input<string | null>(null);
  readonly reason = input<string | null | undefined>(null);
  protected readonly title = WITHDRAWAL_EXCLUDED_TITLE;
  protected readonly body = WITHDRAWAL_EXCLUDED_BODY;
  protected readonly reasonText = computed(() => {
    const reason = this.reason()?.trim();
    return reason ? withFinalStop(reason) : null;
  });
}

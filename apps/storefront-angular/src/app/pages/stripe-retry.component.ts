import { Component, ElementRef, afterNextRender, computed, inject, input, signal, viewChild } from '@angular/core';
import { RouterLink } from '@angular/router';

import { CartStateService, type OrderSnapshot } from '../core/cart-state.service';
import { EXTERNAL_REDIRECT, isSafeRedirect } from '../core/external-redirect';
import { formatDateTimeFr } from '../core/format';
import { problemMessage, problemOf } from '../core/problem';
import { AlertComponent } from '../ui/alert.component';
import { ButtonComponent } from '../ui/button.component';
import { IconComponent } from '../ui/icon.component';
import { OrderSummaryComponent } from './order-summary.component';

export { isSafeRedirect } from '../core/external-redirect';

/**
 * Why the retry screen is shown:
 * - `canceled`: Stripe cancel return (`/checkout?retry_order={id}&payment=stripe_canceled`);
 * - `initiation_failed`: `503 payment_initiation_failed` at place-order, or no usable `redirect_url`;
 * - `interrupted`: back on `/checkout` (browser « Précédent » from Stripe) while this tab's Stripe
 *   order is still pending — the cart token is spent, so the order must be paid, not re-placed.
 */
export type RetryReason = 'canceled' | 'initiation_failed' | 'interrupted';

/**
 * Stripe payment retry (spec checkout §6.3/§6.4). The order stays `pending` with its stock reserved
 * until `expires_at`; a retry calls `POST /orders/{id}/payment-attempts` with the guest tracking
 * token (from this tab's snapshot only, never from the URL) and follows `redirect_url`.
 */
@Component({
  selector: 'kp-stripe-retry',
  imports: [RouterLink, AlertComponent, ButtonComponent, IconComponent, OrderSummaryComponent],
  template: `
    <div class="kp-stack gap-1.5 border-b-2 border-border-strong pb-4">
      <h1 #heading class="kp-h1 outline-none" tabindex="-1">Paiement non finalisé</h1>
    </div>
    @if (order(); as order) {
      <div class="kp-cols kp-cols--84 kp-cols--g64 items-start pt-6">
        <div class="kp-stack gap-6">
          <kp-alert tone="warning" [heading]="headline()">
            Votre commande <strong class="kp-strong num">{{ order.orderNumber }}</strong> est enregistrée et
            ses articles sont réservés
            @if (expiry()) {
              jusqu’au {{ expiry() }}.
            } @else {
              pour une durée limitée.
            }
            Reprenez le paiement par carte pour la finaliser.
          </kp-alert>
          @if (errorMsg()) {
            <kp-alert tone="error" data-testid="retry-error">{{ errorMsg() }}</kp-alert>
          }
          <div class="flex flex-wrap gap-3">
            @if (!terminal()) {
              <button kpButton="primary" size="lg" type="button" [loading]="busy()" (click)="retry(order)">
                <kp-icon name="card" />Reprendre le paiement par carte
              </button>
            }
            <a class="kp-btn" routerLink="/">Retour à la boutique</a>
          </div>
        </div>
        <aside aria-labelledby="retry-summary">
          <kp-order-summary [order]="order" headingId="retry-summary" />
        </aside>
      </div>
    } @else {
      <kp-alert class="mt-6" tone="info" heading="Commande introuvable sur cet appareil">
        Les informations de paiement de cette commande ne sont disponibles que dans l’onglet où elle a été
        passée. Reprenez le paiement depuis cet onglet, ou contactez-nous en indiquant votre numéro de
        commande.
      </kp-alert>
      <a class="kp-btn mt-6" routerLink="/">Retour à la boutique</a>
    }
  `,
})
export class StripeRetryComponent {
  readonly order = input<OrderSnapshot | null | undefined>(null);
  readonly reason = input<RetryReason>('canceled');

  private readonly cartState = inject(CartStateService);
  private readonly redirect = inject(EXTERNAL_REDIRECT);
  private readonly heading = viewChild<ElementRef<HTMLElement>>('heading');

  protected readonly busy = signal(false);
  protected readonly errorMsg = signal<string | null>(null);
  /** Errors after which another attempt cannot succeed (no retry button any more). */
  protected readonly terminal = signal(false);

  protected readonly headline = computed(() => {
    switch (this.reason()) {
      case 'canceled':
        return 'Le paiement par carte a été interrompu';
      case 'interrupted':
        return 'Le paiement par carte n’a pas été finalisé';
      default:
        return 'Le paiement par carte n’a pas pu être lancé';
    }
  });
  protected readonly expiry = computed(() => formatDateTimeFr(this.order()?.expiresAt));

  constructor() {
    // Announce the outcome: focus the page title (same pattern as the confirmation page).
    afterNextRender(() => this.heading()?.nativeElement.focus());
  }

  protected async retry(order: OrderSnapshot): Promise<void> {
    if (this.busy()) {
      return;
    }
    this.busy.set(true);
    this.errorMsg.set(null);
    try {
      const attempt = await this.cartState.retryPayment(order);
      if (isSafeRedirect(attempt.redirect_url)) {
        this.redirect(attempt.redirect_url);
        return;
      }
      this.errorMsg.set('Le prestataire de paiement n’a pas renvoyé de page de paiement. Réessayez dans une minute.');
    } catch (err) {
      const code = problemOf(err)?.code;
      this.terminal.set(
        code === 'order_not_retryable' ||
          code === 'order_already_paid' ||
          code === 'order_expired' ||
          code === 'order_not_pending' ||
          code === 'order_expiry_window_exhausted' ||
          code === 'forbidden',
      );
      this.errorMsg.set(problemMessage(err, 'Le paiement n’a pas pu être relancé. Réessayez dans une minute.'));
    } finally {
      this.busy.set(false);
    }
  }
}

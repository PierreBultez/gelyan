import { Clipboard } from '@angular/cdk/clipboard';
import { Component, ElementRef, afterNextRender, computed, effect, inject, viewChild } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { MatSnackBar } from '@angular/material/snack-bar';
import { ActivatedRoute, RouterLink } from '@angular/router';

import { AccountService } from '../core/account.service';
import { CartStateService, type OrderSnapshot } from '../core/cart-state.service';
import { formatDateFr, formatDateTimeFr } from '../core/format';
import { SeoService } from '../core/seo.service';
import { AlertComponent } from '../ui/alert.component';
import { IconComponent } from '../ui/icon.component';
import { OrderSummaryComponent } from './order-summary.component';

const ORDER_NUMBER_PATTERN = /^[A-Za-z0-9][A-Za-z0-9-]{0,39}$/;

/**
 * Confirmation (maquette « Confirmation »): bank transfer instructions with « Copier » buttons and
 * a toast, warning with the reference and cancellation date, tracking steps; or the Stripe return
 * (`?order=…&payment=stripe_success`) where the webhook, not the redirect, settles the payment: the
 * page never claims the payment is confirmed.
 */
@Component({
  selector: 'gelyan-order-confirmation-page',
  imports: [RouterLink, AlertComponent, IconComponent, OrderSummaryComponent],
  template: `
    @if (order(); as order) {
      <div class="kp-stack gap-3 border-b-2 border-border-strong pb-5">
        <p class="kp-row kp-strong gap-2 text-success">
          <kp-icon name="success" /><span>Commande enregistrée</span>
        </p>
        <h1 #heading class="kp-h1 outline-none" tabindex="-1">Merci, {{ order.customerFirstName }}</h1>
        <p class="kp-lead">
          Commande <strong class="kp-strong num" data-testid="order-number">{{ order.orderNumber }}</strong> · récapitulatif
          envoyé à {{ order.customerEmail }}
        </p>
        <p>
          <span class="kp-badge" data-testid="payment-badge">
            <kp-icon name="clock" size="sm" />{{ badge() }}
          </span>
        </p>
      </div>

      <div class="kp-cols kp-cols--84 kp-cols--g64 items-start pt-6">
        <div class="kp-stack gap-6">
          @if (order.bankTransfer; as wire) {
            <section class="kp-panel" aria-labelledby="wire-title" data-testid="bank-transfer">
              <div class="kp-row surface-inverse gap-3 border-b-2 border-border-strong bg-surface-inverse p-4 text-text-inverse">
                <kp-icon name="bank" /><h2 id="wire-title" class="kp-h4">Payer par virement bancaire</h2>
              </div>
              <div class="kp-pad kp-stack gap-4">
                <p>Effectuez le virement depuis votre banque avec les informations ci-dessous. La commande est expédiée dès réception.</p>
                @if (wire.instructions) {
                  <p class="kp-sm kp-muted">{{ wire.instructions }}</p>
                }
                <dl class="kp-stack border-t border-border">
                  <div class="kp-wire-row">
                    <dt class="kp-overline kp-muted">Montant exact</dt>
                    <dd class="price text-2xl font-semibold">{{ wire.amount_display }}</dd>
                  </div>
                  <div class="kp-wire-row">
                    <dt class="kp-overline kp-muted">Bénéficiaire</dt>
                    <dd class="kp-strong">{{ wire.account_holder }}</dd>
                  </div>
                  @if (wire.bank_name) {
                    <div class="kp-wire-row">
                      <dt class="kp-overline kp-muted">Banque</dt>
                      <dd>{{ wire.bank_name }}</dd>
                    </div>
                  }
                  <div class="kp-wire-row">
                    <dt class="kp-overline kp-muted">IBAN</dt>
                    <dd class="kp-iban min-w-0" data-testid="iban">{{ wire.iban }}</dd>
                    <dd class="kp-wire-row__action">
                      <button type="button" class="kp-btn min-h-11 text-xs" (click)="copy(wire.iban, 'IBAN copié')">
                        <kp-icon name="copy" size="sm" />Copier<span class="kp-sr"> l’IBAN</span>
                      </button>
                    </dd>
                  </div>
                  <div class="kp-wire-row">
                    <dt class="kp-overline kp-muted">BIC</dt>
                    <dd class="kp-iban">{{ wire.bic }}</dd>
                    <dd class="kp-wire-row__action">
                      <button type="button" class="kp-btn min-h-11 text-xs" (click)="copy(wire.bic, 'BIC copié')">
                        <kp-icon name="copy" size="sm" />Copier<span class="kp-sr"> le BIC</span>
                      </button>
                    </dd>
                  </div>
                  <div class="kp-wire-row border-b-0">
                    <dt class="kp-overline kp-muted">Référence à indiquer</dt>
                    <dd class="kp-iban text-xl" data-testid="reference">{{ wire.reference }}</dd>
                    <dd class="kp-wire-row__action">
                      <button type="button" class="kp-btn min-h-11 text-xs" (click)="copy(wire.reference, 'Référence copiée')">
                        <kp-icon name="copy" size="sm" />Copier<span class="kp-sr"> la référence</span>
                      </button>
                    </dd>
                  </div>
                </dl>
                <kp-alert tone="warning" [heading]="'Indiquez la référence ' + wire.reference + ' dans le libellé du virement.'">
                  @if (cancelDate(); as date) {
                    Sans virement reçu le {{ date }}, la commande sera annulée.
                  } @else {
                    Sans virement reçu dans le délai indiqué par e-mail, la commande sera annulée.
                  }
                </kp-alert>
              </div>
            </section>
          } @else if (stripeReturn()) {
            <kp-alert tone="info" heading="Paiement en cours de confirmation" role="status">
              Vous avez validé le paiement sur la page de Stripe. La commande est confirmée dès que Stripe
              nous notifie le paiement ; vous recevez alors un e-mail.
            </kp-alert>
          }

          <section aria-labelledby="steps-title" class="kp-stack gap-4">
            <h2 id="steps-title" class="kp-h4">Suivi</h2>
            <ol class="kp-steps">
              <li class="kp-step is-done">
                <span class="kp-step__dot"><kp-icon name="check" size="sm" /></span>
                <div><p class="kp-strong">Commande enregistrée</p><p class="kp-sm kp-muted">{{ placedAt() }}</p></div>
              </li>
              <!-- The webhook, never the redirect, settles a card payment: step 2 stays « to do ». -->
              <li class="kp-step is-todo">
                <span class="kp-step__dot">2</span>
                <div>
                  <p class="kp-strong">{{ order.paymentMethod === 'stripe' ? 'Paiement confirmé' : 'Virement reçu' }}</p>
                  <p class="kp-sm kp-muted">
                    {{ order.paymentMethod === 'stripe' ? 'Confirmé par e-mail dès que Stripe nous a notifié le paiement' : '1 à 3 jours ouvrés après votre virement' }}
                  </p>
                </div>
              </li>
              <li class="kp-step is-todo">
                <span class="kp-step__dot">3</span>
                @if (order.requiresShipping === false) {
                  <div>
                    <p class="kp-strong">Mise à disposition</p>
                    <p class="kp-sm kp-muted">La boutique vous communiquera les modalités d’accès après confirmation du paiement.</p>
                  </div>
                } @else {
                  <div><p class="kp-strong">Expédiée</p><p class="kp-sm kp-muted">Un e-mail de suivi vous sera envoyé à l’expédition.</p></div>
                }
              </li>
            </ol>
          </section>
          <div class="flex flex-wrap gap-3">
            <!-- A guest gets the personal link by e-mail; the tracking page sends another on request. -->
            <a class="kp-btn kp-btn--primary" [routerLink]="trackingRoute(order)"
               [state]="account.customer() ? undefined : { order_number: order.orderNumber, email: order.customerEmail }"
               data-testid="track-order">Suivre ma commande</a>
            <a class="kp-btn kp-btn--secondary" routerLink="/">Continuer mes achats</a>
          </div>
          @if (account.customer() === null) {
            <section class="kp-panel kp-pad kp-stack gap-3" aria-labelledby="account-offer-title" data-testid="account-offer">
              <h2 id="account-offer-title" class="kp-h4">Créer un compte</h2>
              <p>Retrouvez cette commande, ses factures et vos adresses dans un espace client. Nous enverrons un lien
                 de confirmation à {{ order.customerEmail }} ; la commande sera rattachée au compte une fois l’adresse confirmée.</p>
              <a class="kp-btn kp-btn--secondary self-start" routerLink="/compte/inscription"
                 [state]="{ email: order.customerEmail, orderId: order.orderId,
                            orderToken: order.accountOfferToken || order.trackingToken || null }">Créer mon compte</a>
            </section>
          }
        </div>
        <aside aria-labelledby="order-summary-title">
          <kp-order-summary [order]="order" />
        </aside>
      </div>
    } @else if (stripeReturn() && orderParam()) {
      <div class="kp-stack gap-3 border-b-2 border-border-strong pb-5">
        <h1 class="kp-h1">Merci</h1>
        <p class="kp-lead">Commande <strong class="kp-strong num">{{ orderParam() }}</strong></p>
      </div>
      <kp-alert class="mt-6" tone="info" heading="Paiement en cours de confirmation" role="status">
        Vous avez validé le paiement sur la page de Stripe. La commande est confirmée dès que Stripe nous
        notifie le paiement ; vous recevez alors un e-mail.
      </kp-alert>
      <a class="kp-btn kp-btn--primary mt-6" routerLink="/">Continuer mes achats</a>
    } @else {
      <div class="kp-stack items-start gap-4 py-8">
        <h1 class="kp-h1">Aucune commande récente</h1>
        <p class="kp-lead">Il n’y a pas de commande récente à afficher sur cet appareil.</p>
        <a class="kp-btn kp-btn--primary" routerLink="/">Retour à l’accueil</a>
      </div>
    }
  `,
  styles: `
    .kp-wire-row {
      display: grid;
      grid-template-columns: minmax(0, 1fr) auto;
      column-gap: 12px;
      align-items: center;
      padding: 12px 0;
      border-bottom: 1px solid var(--color-border);
    }
    .kp-wire-row > dt,
    .kp-wire-row > dd:not(.kp-wire-row__action) {
      grid-column: 1;
    }
    .kp-wire-row__action {
      grid-column: 2;
      grid-row: 1 / span 2;
    }
  `,
})
export class OrderConfirmationPageComponent {
  protected readonly cartState = inject(CartStateService);
  protected readonly account = inject(AccountService);
  private readonly route = inject(ActivatedRoute);
  private readonly clipboard = inject(Clipboard);
  private readonly snackBar = inject(MatSnackBar);
  private readonly heading = viewChild<ElementRef<HTMLElement>>('heading');

  private readonly queryParams = toSignal(this.route.queryParamMap, {
    initialValue: this.route.snapshot.queryParamMap,
  });

  /** `?order=` only echoed when it looks like an order number. */
  protected readonly orderParam = computed(() => {
    const raw = this.queryParams().get('order');
    return raw && ORDER_NUMBER_PATTERN.test(raw) ? raw : null;
  });
  protected readonly stripeReturn = computed(
    () => this.queryParams().get('payment') === 'stripe_success',
  );

  /** The tab's own order snapshot; ignored when the URL names another order. */
  protected readonly order = computed(() => {
    const snapshot = this.cartState.lastOrder();
    const param = this.orderParam();
    if (!snapshot || (param && param !== snapshot.orderNumber)) {
      return null;
    }
    return snapshot;
  });

  protected readonly badge = computed(() => {
    const order = this.order();
    if (this.stripeReturn()) {
      return 'Paiement en cours de confirmation';
    }
    return order?.paymentMethod === 'stripe' ? 'En attente du paiement' : 'En attente de votre virement';
  });
  protected readonly cancelDate = computed(() => formatDateFr(this.order()?.expiresAt));
  protected readonly placedAt = computed(() => formatDateTimeFr(this.order()?.placedAt) ?? '');

  constructor() {
    inject(SeoService).setPage({ title: 'Commande enregistrée', noindex: true });
    // Move focus to the heading so screen readers announce the outcome (maquette: h1 tabindex=-1).
    afterNextRender(() => {
      this.heading()?.nativeElement.focus();
      void this.account.refresh();
    });
    // Stripe success return for this tab's order: no retry can be needed, drop the tracking token.
    effect(() => {
      const order = this.order();
      if (order && this.stripeReturn() && order.paymentMethod === 'stripe') {
        this.cartState.markPaymentReturned(order.orderNumber);
      }
    });
  }

  /** The order itself for a customer; the request form, filled by the link, for a guest. */
  protected trackingRoute(order: OrderSnapshot): string[] {
    return this.account.customer() ? ['/compte/commandes', order.orderId] : ['/suivi-commande'];
  }

  protected copy(value: string, message: string): void {
    const ok = this.clipboard.copy(value);
    this.snackBar.open(ok ? message : 'Copie impossible : sélectionnez le texte.', undefined, {
      duration: 5000,
      politeness: ok ? 'polite' : 'assertive',
      panelClass: ok ? undefined : 'kp-snack--error',
    });
  }
}

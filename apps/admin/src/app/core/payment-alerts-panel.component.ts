import { Component, computed, inject, input, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { RouterLink } from '@angular/router';
import {
  type AdminPaymentAlertDto,
  GelyanAPIService,
  type ListAdminPaymentAlertsParams,
  type PaymentAlertReasonDto,
  listAdminPaymentAlertsResource,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { formatAdminApiError } from './admin-error';

/** French labels for `PaymentAlertReasonDto` (never show raw API codes in the Admin). */
export const PAYMENT_ALERT_REASON_LABELS: Record<PaymentAlertReasonDto, string> = {
  late_webhook_after_expiry: 'Paiement reçu après annulation ou expiration de la commande',
  overpayment: 'Paiement en double ou supérieur au montant de la commande',
  currency_mismatch: 'Paiement encaissé dans une autre devise que la commande',
  unsupported_settled_currency: 'Paiement encaissé dans une devise non gérée',
  untracked_provider_refund: 'Remboursement effectué chez le prestataire sans trace dans Gelyan',
  refund_failed: 'Remboursement automatique échoué : le client n’a pas été remboursé',
  other: 'Anomalie de paiement',
};

const DATE_TIME = new Intl.DateTimeFormat('fr-FR', {
  dateStyle: 'short',
  timeStyle: 'short',
  timeZone: 'Europe/Paris',
});

/**
 * Open payment anomaly alerts (review Lot D, `m11`), install-wide or for one order.
 * Renders nothing while no alert is open.
 */
@Component({
  selector: 'gelyan-admin-payment-alerts-panel',
  imports: [MatButtonModule, RouterLink],
  template: `
    @if (alerts().length > 0) {
      <section
        class="space-y-2 rounded border border-red-300 bg-red-50 p-4 text-sm"
        role="alert"
        aria-labelledby="payment-alerts-heading"
        data-testid="payment-alerts-panel"
      >
        <h2 id="payment-alerts-heading" class="font-semibold text-red-900">
          {{ heading() }}
        </h2>
        <ul class="space-y-2">
          @for (alert of alerts(); track alert.id) {
            <li
              class="flex flex-wrap items-center justify-between gap-2 rounded border border-red-200 bg-white p-3"
            >
              <div class="space-y-0.5">
                <div class="font-medium text-slate-900">
                  {{ reasonLabel(alert) }}
                </div>
                <div class="text-xs text-slate-600">
                  {{ formatDate(alert.created_at) }}
                  @if (alert.order_number && !orderId()) {
                    · Commande
                    <a class="underline" [routerLink]="['/orders', alert.order_id]">{{
                      alert.order_number
                    }}</a>
                  }
                  @if (alert.amount_display) {
                    · {{ alert.amount_display }}
                  }
                </div>
              </div>
              <button
                mat-stroked-button
                type="button"
                [disabled]="busy()"
                (click)="acknowledge(alert)"
              >
                Marquer comme traitée
              </button>
            </li>
          }
        </ul>
        @if (error(); as message) {
          <p class="text-xs text-red-800">{{ message }}</p>
        }
      </section>
    }
  `,
})
export class PaymentAlertsPanelComponent {
  /** When set, only the alerts of this order are listed. */
  readonly orderId = input<string | undefined>(undefined);

  private readonly api = inject(GelyanAPIService);
  private readonly params = computed<ListAdminPaymentAlertsParams>(() => ({
    status: 'open',
    order_id: this.orderId(),
    limit: 20,
  }));
  protected readonly alertsResource = listAdminPaymentAlertsResource(this.params);
  protected readonly alerts = computed(() => this.alertsResource.value()?.items ?? []);
  protected readonly heading = computed(() => {
    const total = this.orderId()
      ? this.alerts().length
      : (this.alertsResource.value()?.open_total ?? 0);
    return total > 1 ? `${total} alertes de paiement à traiter` : '1 alerte de paiement à traiter';
  });
  protected readonly busy = signal(false);
  protected readonly error = signal<string | null>(null);

  protected reasonLabel(alert: AdminPaymentAlertDto): string {
    return PAYMENT_ALERT_REASON_LABELS[alert.reason] ?? PAYMENT_ALERT_REASON_LABELS.other;
  }

  protected formatDate(iso: string): string {
    return DATE_TIME.format(new Date(iso));
  }

  protected async acknowledge(alert: AdminPaymentAlertDto): Promise<void> {
    this.busy.set(true);
    this.error.set(null);
    try {
      await firstValueFrom(this.api.acknowledgeAdminPaymentAlert(alert.id));
      this.alertsResource.reload();
    } catch (err) {
      this.error.set(formatAdminApiError(err, 'Impossible de marquer cette alerte comme traitée.'));
    } finally {
      this.busy.set(false);
    }
  }
}

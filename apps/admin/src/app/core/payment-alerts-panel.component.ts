import { Component, computed, inject, input, output, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { RouterLink } from '@angular/router';
import {
  type AdminDashboardDto,
  type AdminPaymentAlertDto,
  GelyanAPIService,
  type ListAdminPaymentAlertsParams,
  type PaymentAlertReasonDto,
  listAdminPaymentAlertsResource,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { AdminAlertComponent } from '../ui/admin-alert.component';
import { formatAdminDateTime } from './admin-dates';
import { formatAdminApiError } from './admin-error';

/** French labels for `PaymentAlertReasonDto` (never show raw API codes in the Admin). */
export const PAYMENT_ALERT_REASON_LABELS: Record<PaymentAlertReasonDto, string> = {
  late_webhook_after_expiry: 'Paiement reçu après annulation ou expiration de la commande',
  overpayment: 'Paiement en double ou supérieur au montant de la commande',
  currency_mismatch: 'Paiement encaissé dans une autre devise que la commande',
  unsupported_settled_currency: 'Paiement encaissé dans une devise non gérée',
  untracked_provider_refund: 'Remboursement effectué chez le prestataire sans trace dans Gelyan',
  refund_failed: 'Remboursement automatique échoué : le client n’a pas été remboursé',
  credit_memo_refund_unknown: 'Remboursement à vérifier auprès du prestataire',
  paid_order_items_canceled: 'Montant encaissé à régulariser après annulation d’articles',
  other: 'Anomalie de paiement',
};

/**
 * Open payment anomaly alerts (review Lot D, `m11`), install-wide or for one order.
 * Renders nothing while no alert is open.
 */
@Component({
  selector: 'gelyan-admin-payment-alerts-panel',
  imports: [MatButtonModule, RouterLink, AdminAlertComponent],
  template: `
    @if (alerts().length > 0) {
      <gelyan-admin-alert family="danger" [title]="heading()" data-testid="payment-alerts-panel">
        <ul class="mt-2 space-y-2">
          @for (alert of alerts(); track alert.id) {
            <li
              class="flex flex-wrap items-center justify-between gap-2 rounded-md border border-danger-border bg-surface p-3 text-text"
            >
              <div class="space-y-0.5">
                <div class="font-medium">
                  {{ reasonLabel(alert) }}
                </div>
                <div class="text-xs text-text-muted">
                  {{ formatDate(alert.created_at) }}
                  @if (alert.order_number && !orderId()) {
                    · Commande
                    <a class="text-link underline" [routerLink]="['/orders', alert.order_id]">{{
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
          <p class="text-xs text-danger-ink">{{ message }}</p>
        }
      </gelyan-admin-alert>
    }
  `,
})
export class PaymentAlertsPanelComponent {
  /** When set, only the alerts of this order are listed. */
  readonly orderId = input<string | undefined>(undefined);
  readonly dashboard = input<Pick<AdminDashboardDto, 'payment_alerts' | 'payment_alerts_open'>>();
  readonly acknowledged = output<void>();

  private readonly api = inject(GelyanAPIService);
  private readonly params = computed<ListAdminPaymentAlertsParams | undefined>(() =>
    this.dashboard()
      ? undefined
      : {
          status: 'open',
          order_id: this.orderId(),
          limit: 20,
        },
  );
  protected readonly alertsResource = listAdminPaymentAlertsResource(this.params);
  private readonly response = computed(() =>
    this.alertsResource.hasValue() ? this.alertsResource.value() : null,
  );
  protected readonly alerts = computed(
    () => this.dashboard()?.payment_alerts ?? this.response()?.items ?? [],
  );
  protected readonly heading = computed(() => {
    const total = this.orderId()
      ? this.alerts().length
      : (this.dashboard()?.payment_alerts_open ?? this.response()?.open_total ?? 0);
    return total > 1 ? `${total} alertes de paiement à traiter` : '1 alerte de paiement à traiter';
  });
  protected readonly busy = signal(false);
  protected readonly error = signal<string | null>(null);

  protected reasonLabel(alert: AdminPaymentAlertDto): string {
    return PAYMENT_ALERT_REASON_LABELS[alert.reason] ?? PAYMENT_ALERT_REASON_LABELS.other;
  }

  protected readonly formatDate = formatAdminDateTime;

  protected async acknowledge(alert: AdminPaymentAlertDto): Promise<void> {
    this.busy.set(true);
    this.error.set(null);
    try {
      await firstValueFrom(this.api.acknowledgeAdminPaymentAlert(alert.id));
      this.alertsResource.reload();
      this.acknowledged.emit();
    } catch (err) {
      this.error.set(formatAdminApiError(err, 'Impossible de marquer cette alerte comme traitée.'));
    } finally {
      this.busy.set(false);
    }
  }
}

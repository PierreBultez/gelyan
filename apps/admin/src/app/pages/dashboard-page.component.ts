import { NgComponentOutlet } from '@angular/common';
import { Component, computed, inject } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { MatProgressBarModule } from '@angular/material/progress-bar';
import { RouterLink } from '@angular/router';
import {
  ADMIN_WIDGETS,
  type AdminWidgetExtension,
  flattenAdminExtensions,
} from '@gelyan/admin-sdk';
import { type AdminOssLegalEntityStatusDto, getAdminDashboardResource } from '@gelyan/sdk-angular';

import { AdminAuthService } from '../core/admin-auth.service';
import { formatAdminDate, formatAdminRelative } from '../core/admin-dates';
import {
  COMPLETENESS_LABELS,
  fulfillmentStatusLabel,
  NEXT_ACTION_LABELS,
  paymentStatusLabel,
  SEARCH_SERVICE_LABELS,
  STOCK_STATE_LABELS,
  STRIPE_MODE_LABELS,
  WORKER_SERVICE_LABELS,
} from '../core/admin-status-labels';
import { PaymentAlertsPanelComponent } from '../core/payment-alerts-panel.component';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminIconComponent } from '../ui/admin-icon.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';

@Component({
  selector: 'gelyan-admin-dashboard-page',
  imports: [
    RouterLink,
    NgComponentOutlet,
    MatButtonModule,
    MatProgressBarModule,
    AdminAlertComponent,
    AdminIconComponent,
    AdminStatusBadgeComponent,
    PaymentAlertsPanelComponent,
  ],
  templateUrl: './dashboard-page.component.html',
})
export class DashboardPageComponent {
  private readonly auth = inject(AdminAuthService);
  private readonly dashboard = getAdminDashboardResource();
  protected readonly data = computed(() =>
    this.dashboard.hasValue() ? this.dashboard.value() : null,
  );
  protected readonly failed = this.dashboard.error;
  protected readonly legalAlerts = computed(() => this.data()?.legal_alerts ?? []);
  protected readonly today = formatAdminDate(new Date());
  protected readonly firstName = computed(() => this.auth.admin()?.first_name ?? '');
  protected readonly relative = formatAdminRelative;
  protected readonly actions = NEXT_ACTION_LABELS;
  protected readonly paymentLabel = paymentStatusLabel;
  protected readonly fulfillmentLabel = fulfillmentStatusLabel;
  protected readonly searchLabels = SEARCH_SERVICE_LABELS;
  protected readonly workerLabels = WORKER_SERVICE_LABELS;
  protected readonly stripeLabels = STRIPE_MODE_LABELS;
  protected readonly widgets = flattenAdminExtensions(
    inject(ADMIN_WIDGETS, { optional: true }) as
      readonly (readonly AdminWidgetExtension[])[] | null,
  ).filter((widget) => widget.slot === 'dashboard');

  protected readonly todoSentence = computed(() => {
    const total = this.data()?.todo_total;
    if (total === undefined) return '';
    if (total === 0) return 'Rien à traiter.';
    return total === 1
      ? '1 action attend une décision de votre part.'
      : `${total} actions attendent une décision de votre part.`;
  });

  protected readonly products = computed(() => {
    const data = this.data();
    if (!data) return [];
    const products = new Map(
      data.low_stock.map((item) => [
        item.product_id,
        {
          id: item.product_id,
          name: item.name,
          label: STOCK_STATE_LABELS[Number(item.available_qty) <= 0 ? 'out' : 'low'],
          detail: `${item.available_qty} en stock`,
        },
      ]),
    );
    for (const item of data.incomplete_products) {
      if (!products.has(item.product_id)) {
        products.set(item.product_id, {
          id: item.product_id,
          name: item.name,
          label: { label: 'Brouillon incomplet', family: 'warn' },
          detail: item.completeness_issues.map((issue) => COMPLETENESS_LABELS[issue]).join(' · '),
        });
      }
    }
    return [...products.values()].slice(0, 5);
  });

  protected itemsPerOrderLabel(display: string): string {
    const numeric = Number(display.replace(',', '.'));
    const unit = Number.isFinite(numeric) && Math.abs(numeric) < 2 ? 'article' : 'articles';
    return `${display} ${unit} par commande`;
  }

  protected ossPercent(status: AdminOssLegalEntityStatusDto): number {
    return Number(status.percent_of_threshold);
  }

  protected ossBarValue(percent: number): number {
    return Math.max(0, Math.min(100, percent));
  }

  protected missingLabels(fields: readonly { label: string }[]): string {
    return fields.map((field) => field.label).join(', ');
  }

  protected reload(): void {
    this.dashboard.reload();
  }
}

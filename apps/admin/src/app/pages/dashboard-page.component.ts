import { Component, computed, inject } from '@angular/core';
import { RouterLink } from '@angular/router';
import { getAdminDashboardResource } from '@gelyan/sdk-angular';

import { AdminAuthService } from '../core/admin-auth.service';
import { formatAdminDate } from '../core/admin-dates';
import { PaymentAlertsPanelComponent } from '../core/payment-alerts-panel.component';
import { AdminAlertComponent } from '../ui/admin-alert.component';

/**
 * Default page (`/dashboard`, README §4.1). Sprint 5b Lot C ships the landing frame (demo banner,
 * greeting, « À traiter » count, payment alerts); Lot D builds the full dashboard of README §6.1.
 */
@Component({
  selector: 'gelyan-admin-dashboard-page',
  imports: [RouterLink, AdminAlertComponent, PaymentAlertsPanelComponent],
  template: `
    <section aria-labelledby="dashboard-heading" class="space-y-6">
      @if (dashboard.value(); as dash) {
        @if (dash.demo_mode) {
          <gelyan-admin-alert family="info" title="Mode démo actif">
            Si Stripe est activé, il fonctionne en mode test. L'IBAN affiché aux clients est fictif.
            Aucune somme réelle n'est encaissée.
          </gelyan-admin-alert>
        }
      }
      <div>
        <h1 id="dashboard-heading" class="text-lg font-semibold tracking-tight">
          Bonjour {{ firstName() }}
        </h1>
        <p class="mt-1 text-text-muted">{{ today }} · {{ toDoSentence() }}</p>
      </div>
      <gelyan-admin-payment-alerts-panel />
      <p>
        <a class="font-medium text-link underline" [routerLink]="['/orders']">Voir les commandes</a>
      </p>
    </section>
  `,
})
export class DashboardPageComponent {
  private readonly auth = inject(AdminAuthService);
  protected readonly dashboard = getAdminDashboardResource();
  protected readonly today = formatAdminDate(new Date());
  protected readonly firstName = computed(() => this.auth.admin()?.first_name ?? '');
  protected readonly toDoSentence = computed(() => {
    const total = this.dashboard.value()?.todo_total;
    if (total === undefined) {
      return 'Chargement…';
    }
    if (total === 0) {
      return 'Rien à traiter.';
    }
    return total === 1
      ? '1 action attend une décision de votre part.'
      : `${total} actions attendent une décision de votre part.`;
  });
}

import { Clipboard } from '@angular/cdk/clipboard';
import { DOCUMENT } from '@angular/common';
import { Component, computed, inject, input } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { MatSnackBar } from '@angular/material/snack-bar';
import { getAdminDashboardResource } from '@gelyan/sdk-angular';
import { formatAdminDateTime } from '../../core/admin-dates';
import { SEARCH_SERVICE_LABELS, STRIPE_MODE_LABELS } from '../../core/admin-status-labels';
import { AdminAlertComponent } from '../../ui/admin-alert.component';
import { AdminStatusBadgeComponent } from '../../ui/admin-status-badge.component';

@Component({
  selector: 'gelyan-settings-service-status',
  imports: [AdminAlertComponent, AdminStatusBadgeComponent, MatButtonModule],
  template: `
    @if (service() === 'stripe') {
      <gelyan-admin-alert family="warn" title="Logiciel de caisse : à vérifier avec votre expert-comptable">Stripe est un établissement de monnaie électronique, pas un établissement de crédit. Les encaissements Stripe ne vous dispensent donc pas automatiquement de l'obligation de logiciel de caisse certifié (BOI-TVA-DECLA-30-10-30).</gelyan-admin-alert>
      <div class="mt-4 space-y-3 rounded-lg border border-line bg-surface-2 p-4">
        <div class="flex flex-wrap items-center gap-2">
          <h3 class="font-semibold">État de Stripe</h3>
          @if (services(); as status) {
            <gelyan-admin-status-badge [family]="stripeLabels[status.stripe_mode].family" [label]="stripeLabels[status.stripe_mode].label" />
          }
        </div>
        @if (services(); as status) {
          <p>Dernière notification · {{ date(status.last_webhook_at) || 'Aucune notification reçue' }}</p>
        } @else { <p class="text-text-muted">{{ statusMessage() }}</p> }
        <div class="flex flex-wrap items-center gap-x-3 gap-y-2">
          <span class="font-medium">URL du webhook</span>
          <code class="min-w-0 break-all text-sm">{{ webhook }}</code>
          <button matButton="outlined" type="button" (click)="copy()">Copier</button>
        </div>
      </div>
    } @else {
      <section class="rounded-lg border border-line bg-surface p-4" aria-labelledby="search-health-heading">
        <div class="flex flex-wrap items-center gap-2">
          <h2 id="search-health-heading" class="font-semibold">État de l’indexation</h2>
          @if (services(); as status) {
            <gelyan-admin-status-badge [family]="searchLabels[status.search.status].family" [label]="searchLabels[status.search.status].label" />
          }
        </div>
        @if (services(); as status) {
          <dl class="mt-2 grid gap-2 sm:grid-cols-2">
            <div><dt class="text-sm text-text-muted">Dernière synchronisation</dt><dd>{{ date(status.search.last_synced_at) || 'Aucune synchronisation' }}</dd></div>
            <div><dt class="text-sm text-text-muted">Tâches en attente</dt><dd>{{ status.search.pending_jobs }}</dd></div>
          </dl>
        } @else { <p class="mt-2 text-text-muted">{{ statusMessage() }}</p> }
      </section>
    }
  `,
})
export class SettingsServiceStatusComponent {
  readonly service = input.required<'stripe' | 'search'>();
  private readonly dashboard = getAdminDashboardResource();
  private readonly clipboard = inject(Clipboard);
  private readonly snack = inject(MatSnackBar);
  protected readonly webhook = `${inject(DOCUMENT).location.origin}/api/webhooks/v1/stripe`;
  protected readonly services = computed(() => this.dashboard.hasValue() ? this.dashboard.value().services : null);
  protected readonly statusMessage = computed(() => this.dashboard.isLoading() ? 'Chargement de l’état…' : 'État indisponible.');
  protected readonly date = formatAdminDateTime;
  protected readonly searchLabels = SEARCH_SERVICE_LABELS;
  protected readonly stripeLabels = STRIPE_MODE_LABELS;

  protected copy(): void {
    this.snack.open(this.clipboard.copy(this.webhook) ? 'URL du webhook copiée.' : 'Impossible de copier l’URL du webhook.', 'Fermer', { duration: 4500 });
  }
}

import { Component, computed, inject, input, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import {
  type AdminPickupCarrierTestResponseDto,
  GelyanAPIService,
  getAdminPickupCarriersStatusResource,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { AdminAuthService } from '../../core/admin-auth.service';
import { AdminScopeService } from '../../core/admin-scope.service';
import { pickupCarrierStatusLabel } from '../../core/admin-status-labels';
import { AdminAlertComponent } from '../../ui/admin-alert.component';
import { AdminStatusBadgeComponent } from '../../ui/admin-status-badge.component';

/**
 * Displays credential readiness for a pick-up point carrier (e.g. Mondial Relay) and exposes a
 * synthetic « Tester la connexion » check (zero customer data) for configuration writers.
 */
@Component({
  selector: 'gelyan-settings-pickup-status',
  imports: [AdminAlertComponent, AdminStatusBadgeComponent, MatButtonModule],
  template: `
    <div
      class="space-y-3 rounded-lg border border-line bg-surface-2 p-4"
      data-testid="pickup-carrier-status-panel"
    >
      <div class="flex flex-wrap items-center justify-between gap-3">
        <div class="flex flex-wrap items-center gap-2">
          <h3 class="font-semibold">État de la connexion transporteur</h3>
          @if (carrierStatus(); as st) {
            @let badge = statusLabel(st.status);
            <gelyan-admin-status-badge
              [family]="badge.family"
              [label]="badge.label"
              data-testid="pickup-carrier-status-badge"
            />
          }
        </div>
        @if (canWrite()) {
          <button
            matButton="outlined"
            type="button"
            data-testid="pickup-carrier-test-btn"
            [disabled]="testing() || !carrierStatus()?.can_test_connection"
            (click)="runConnectionTest()"
          >
            {{ testing() ? 'Test en cours…' : 'Tester la connexion' }}
          </button>
        }
      </div>

      @if (carrierStatus(); as st) {
        @if (st.status === 'missing_credentials' || st.status === 'invalid_credentials') {
          <gelyan-admin-alert
            [family]="st.status === 'invalid_credentials' ? 'danger' : 'warn'"
            title="Identifiants requis"
            data-testid="pickup-carrier-credentials-alert"
          >
            {{ st.message }}
          </gelyan-admin-alert>
        } @else {
          <p class="text-sm text-text-muted">{{ st.message }}</p>
        }
      } @else if (statusResource.isLoading()) {
        <p role="status" class="text-sm text-text-muted">Vérification de l’état du transporteur…</p>
      } @else {
        <p class="text-sm text-text-muted">État du transporteur indisponible pour le moment.</p>
      }

      @if (testResult(); as res) {
        <gelyan-admin-alert
          [family]="res.ok ? 'done' : 'danger'"
          [title]="res.ok ? 'Test réussi' : 'Test en échec'"
          data-testid="pickup-carrier-test-result"
        >
          {{ res.message }}
        </gelyan-admin-alert>
      }
      @if (testError(); as err) {
        <gelyan-admin-alert family="danger" data-testid="pickup-carrier-test-error">
          {{ err }}
        </gelyan-admin-alert>
      }
    </div>
  `,
})
export class SettingsPickupStatusComponent {
  readonly carrierCode = input.required<string>();

  private readonly api = inject(GelyanAPIService);
  private readonly scope = inject(AdminScopeService);
  protected readonly canWrite = inject(AdminAuthService).canWriteConfig;

  private readonly scopeParams = computed(() => {
    const selected = this.scope.selectedScope();
    if (selected.scopeType === 'channel' && selected.scopeId) {
      return { channel_id: selected.scopeId };
    }
    if (selected.scopeType === 'store' && selected.scopeId) {
      const ch = this.scope.channels().find((c) => c.stores.some((s) => s.id === selected.scopeId));
      return {
        channel_id: ch?.id,
        store_id: selected.scopeId,
      };
    }
    return {};
  });

  protected readonly statusResource = getAdminPickupCarriersStatusResource(this.scopeParams);
  protected readonly carrierStatus = computed(() => {
    if (!this.statusResource.hasValue()) return null;
    return (
      this.statusResource
        .value()
        .carriers.find((c) => c.carrier_code === this.carrierCode()) ?? null
    );
  });

  protected readonly testing = signal(false);
  protected readonly testResult = signal<AdminPickupCarrierTestResponseDto | null>(null);
  protected readonly testError = signal<string | null>(null);
  protected readonly statusLabel = pickupCarrierStatusLabel;

  refresh(): void {
    this.testResult.set(null);
    this.testError.set(null);
    this.statusResource.reload();
  }

  protected async runConnectionTest(): Promise<void> {
    if (!this.canWrite() || this.testing()) return;
    this.testing.set(true);
    this.testResult.set(null);
    this.testError.set(null);
    try {
      const res = await firstValueFrom(
        this.api.testAdminPickupCarrier(this.carrierCode(), this.scopeParams()),
      );
      this.testResult.set(res);
    } catch {
      this.testError.set('Impossible d’exécuter le test de connexion pour le moment.');
    } finally {
      this.testing.set(false);
    }
  }
}

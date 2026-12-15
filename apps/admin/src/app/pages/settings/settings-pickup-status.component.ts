import { HttpErrorResponse } from '@angular/common/http';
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
 * Displays credential readiness for the pick-up point carrier whose module declares the settings
 * section `moduleId` (`config_module_id`), and exposes a synthetic « Tester la connexion » check
 * (zero customer data) for configuration writers. Renders nothing for a section no pick-up carrier
 * claims, so any carrier module works without a carrier-specific branch.
 */
@Component({
  selector: 'gelyan-settings-pickup-status',
  imports: [AdminAlertComponent, AdminStatusBadgeComponent, MatButtonModule],
  template: `
    @if (carrierStatus(); as st) {
    @let badge = statusLabel(st.status);
    <div
      class="space-y-3 rounded-lg border border-line bg-surface-2 p-4"
      data-testid="pickup-carrier-status-panel"
      [attr.data-carrier]="st.carrier_code"
    >
      <div class="flex flex-wrap items-center justify-between gap-3">
        <div class="flex flex-wrap items-center gap-2">
          <h3 class="font-semibold">État de la connexion {{ st.carrier_title }}</h3>
          <gelyan-admin-status-badge
            [family]="badge.family"
            [label]="badge.label"
            data-testid="pickup-carrier-status-badge"
          />
        </div>
        @if (canWrite()) {
          <button
            matButton="outlined"
            type="button"
            data-testid="pickup-carrier-test-btn"
            [attr.aria-label]="(testing() ? 'Test en cours… ' : 'Tester la connexion ') + st.carrier_title"
            [disabled]="testing() || !st.can_test_connection"
            (click)="runConnectionTest()"
          >
            {{ testing() ? 'Test en cours…' : 'Tester la connexion' }}
          </button>
        }
      </div>

      @if (globalShop(); as shop) {
        <p class="text-sm text-text-muted" data-testid="pickup-carrier-scope-note">
          État et test pour la boutique {{ shop.label }}. Choisissez un canal ou une boutique pour en vérifier un autre.
        </p>
      }

      @if (alertTitles[st.status]; as title) {
        <gelyan-admin-alert
          [family]="badge.family"
          [title]="title"
          data-testid="pickup-carrier-credentials-alert"
        >
          {{ st.message }}
        </gelyan-admin-alert>
      } @else {
        <p class="text-sm text-text-muted">{{ st.message }}</p>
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
    }
  `,
})
export class SettingsPickupStatusComponent {
  /** Settings section module id, as declared by the carrier module. */
  readonly moduleId = input.required<string>();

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
    // Global scope: name the shop that is checked instead of letting the server pick one
    // silently (P14C-017).
    const shop = this.globalShop();
    return shop ? { channel_id: shop.channelId, store_id: shop.storeId } : {};
  });

  /** Shop checked when the global scope is selected: the first channel and its first store. */
  protected readonly globalShop = computed(() => {
    const selected = this.scope.selectedScope();
    if (selected.scopeType !== 'global') return null;
    const channel = this.scope.channels()[0];
    const store = channel?.stores[0];
    return channel && store
      ? { channelId: channel.id, storeId: store.id, label: `${channel.name} · ${store.name}` }
      : null;
  });

  protected readonly statusResource = getAdminPickupCarriersStatusResource(this.scopeParams);
  protected readonly carrierStatus = computed(() => {
    if (!this.statusResource.hasValue()) return null;
    return (
      this.statusResource
        .value()
        .carriers.find((c) => c.config_module_id === this.moduleId()) ?? null
    );
  });

  protected readonly testing = signal(false);
  protected readonly testResult = signal<AdminPickupCarrierTestResponseDto | null>(null);
  protected readonly testError = signal<string | null>(null);
  protected readonly statusLabel = pickupCarrierStatusLabel;
  /** Statuses that keep the method out of checkout until the merchant acts. */
  protected readonly alertTitles: Readonly<Record<string, string | undefined>> = {
    missing_credentials: 'Identifiants requis',
    invalid_credentials: 'Identifiants requis',
    credentials_refused: 'Identifiants refusés',
    missing_product_code: 'Code produit requis',
    product_code_refused: 'Code produit refusé',
    request_refused: 'Recherche refusée',
  };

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
      const code = this.carrierStatus()?.carrier_code;
      if (!code) return;
      const res = await firstValueFrom(this.api.testAdminPickupCarrier(code, this.scopeParams()));
      this.testResult.set(res);
      // A refusal (or its end) changes whether the method is offered at checkout.
      this.statusResource.reload();
    } catch (err) {
      this.testError.set(
        err instanceof HttpErrorResponse && err.status === 429
          ? 'Trop de tests de connexion. Attendez quelques minutes avant de recommencer.'
          : 'Impossible d’exécuter le test de connexion pour le moment.',
      );
    } finally {
      this.testing.set(false);
    }
  }
}

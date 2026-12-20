import { Component, computed, inject, input } from '@angular/core';
import { getAdminLabelCarriersStatusResource } from '@gelyan/sdk-angular';

import { AdminScopeService } from '../../core/admin-scope.service';
import {
  labelCarrierStatusLabel,
  shipmentLabelFormatLabel,
} from '../../core/admin-status-labels';
import { AdminAlertComponent } from '../../ui/admin-alert.component';
import { AdminStatusBadgeComponent } from '../../ui/admin-status-badge.component';

/**
 * Label readiness of the carrier whose module declares the settings section `moduleId`
 * (`config_module_id`), scoped to the page's selected channel/store (P1.4h). Reports presence of
 * credentials (never a value), sender and contract readiness, label format and whether the carrier
 * exposes a published cancellation service. It performs no carrier call, and renders nothing for a
 * section no label-capable carrier claims.
 */
@Component({
  selector: 'gelyan-settings-label-status',
  imports: [AdminAlertComponent, AdminStatusBadgeComponent],
  template: `
    @if (carrierStatus(); as st) {
      @let badge = statusLabel(st.status);
      <div
        class="space-y-3 rounded-lg border border-line bg-surface-2 p-4"
        data-testid="label-carrier-status-panel"
        [attr.data-carrier]="st.carrier_code"
      >
        <div class="flex flex-wrap items-center gap-2">
          <h3 class="font-semibold">Étiquettes {{ st.carrier_title }}</h3>
          <gelyan-admin-status-badge
            [family]="badge.family"
            [label]="badge.label"
            data-testid="label-carrier-status-badge"
          />
        </div>

        @if (globalShop(); as shop) {
          <p class="text-sm text-text-muted" data-testid="label-carrier-scope-note">
            État pour la boutique {{ shop.label }}. Choisissez un canal ou une boutique pour en
            vérifier un autre.
          </p>
        }

        @if (alertTitles[st.status]; as title) {
          <gelyan-admin-alert
            [family]="badge.family"
            [title]="title"
            data-testid="label-carrier-status-alert"
          >
            {{ st.message }}
          </gelyan-admin-alert>
        } @else {
          <p class="text-sm text-text-muted">{{ st.message }}</p>
        }

        @if (guidance(); as help) {
          <p class="text-sm text-text-muted" data-testid="label-carrier-guidance">{{ help }}</p>
        }

        <dl class="grid gap-x-4 gap-y-1 text-sm sm:grid-cols-[auto_1fr]">
          <dt class="text-text-muted">Identifiants du transporteur</dt>
          <dd data-testid="label-credentials-presence">
            {{ st.credentials_present ? 'Présents' : 'Absents' }}
          </dd>
          <dt class="text-text-muted">Adresse d'expédition</dt>
          <dd data-testid="label-sender-configured">
            {{ st.sender_configured ? 'Configurée' : 'À renseigner' }}
          </dd>
          @if (showProductCode()) {
            <dt class="text-text-muted">Code produit du contrat</dt>
            <dd data-testid="label-product-code-configured">
              {{ st.product_code_configured ? 'Configuré' : 'À renseigner' }}
            </dd>
          }
          <dt class="text-text-muted">Format de l'étiquette</dt>
          <dd data-testid="label-format-configured">
            {{ st.format ? formatLabel(st.format) : 'Non défini' }}
          </dd>
          <dt class="text-text-muted">Annulation transporteur</dt>
          <dd data-testid="label-cancellation-available">
            {{
              st.supports_cancellation
                ? 'Disponible (service d’annulation du transporteur)'
                : 'Non disponible : annulation sur le portail du transporteur'
            }}
          </dd>
        </dl>

        <p class="text-xs text-text-muted">
          Aucun appel n'est envoyé au transporteur : cet état lit uniquement la configuration
          enregistrée pour cette boutique.
        </p>
      </div>
    }
  `,
})
export class SettingsLabelStatusComponent {
  /** Settings section module id, as declared by the carrier module. */
  readonly moduleId = input.required<string>();

  private readonly scope = inject(AdminScopeService);

  private readonly scopeParams = computed(() => {
    const selected = this.scope.selectedScope();
    if (selected.scopeType === 'channel' && selected.scopeId) {
      return { channel_id: selected.scopeId };
    }
    if (selected.scopeType === 'store' && selected.scopeId) {
      const channel = this.scope.channels().find((c) =>
        c.stores.some((s) => s.id === selected.scopeId),
      );
      return {
        channel_id: channel?.id,
        store_id: selected.scopeId,
      };
    }
    // Global scope: name the shop that is checked instead of letting the server pick one silently.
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

  protected readonly statusResource = getAdminLabelCarriersStatusResource(this.scopeParams);
  protected readonly carrierStatus = computed(() => {
    if (!this.statusResource.hasValue()) return null;
    return (
      this.statusResource
        .value()
        .carriers.find((carrier) => carrier.config_module_id === this.moduleId()) ?? null
    );
  });

  protected readonly showProductCode = computed(() => {
    const carrier = this.carrierStatus();
    return !!carrier && (carrier.carrier_code === 'chronopost' || carrier.product_code_configured);
  });

  protected readonly statusLabel = labelCarrierStatusLabel;
  protected readonly formatLabel = shipmentLabelFormatLabel;

  /**
   * Where the merchant can fix the readiness (P14H-037): credentials are server environment
   * variables, while the sender address and the contract product code live in this Livraison page.
   */
  protected readonly guidance = computed(() => {
    const status = this.carrierStatus()?.status;
    if (status === 'missing_credentials' || status === 'invalid_credentials') {
      return "Les identifiants d’étiquette sont des variables d’environnement du serveur : seul l’administrateur du serveur peut les définir ou les corriger.";
    }
    if (
      status === 'missing_sender' ||
      status === 'invalid_sender' ||
      status === 'missing_product_code' ||
      status === 'invalid_product_code'
    ) {
      return 'L’adresse d’expédition et le code produit se renseignent dans les réglages du transporteur ci-dessous, puis s’enregistrent avec le bouton « Enregistrer ».';
    }
    return null;
  });

  /** Statuses that keep labels unavailable until the merchant completes the configuration. */
  protected readonly alertTitles: Readonly<Record<string, string | undefined>> = {
    not_supported: 'Étiquettes non prises en charge',
    missing_credentials: 'Identifiants requis',
    invalid_credentials: 'Identifiants à vérifier',
    missing_sender: 'Adresse d’expédition requise',
    invalid_sender: 'Adresse d’expédition à vérifier',
    missing_product_code: 'Code produit requis',
    invalid_product_code: 'Code produit à vérifier',
    unavailable: 'Configuration d’étiquette indisponible',
  };

  refresh(): void {
    this.statusResource.reload();
  }
}

import { HttpErrorResponse } from '@angular/common/http';
import {
  Component,
  computed,
  inject,
  input,
  output,
  signal,
} from '@angular/core';
import { FormField, FormRoot, form, required } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatDialog, MatDialogModule } from '@angular/material/dialog';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatMenuModule } from '@angular/material/menu';
import { MatSelectModule } from '@angular/material/select';
import { MatSnackBar } from '@angular/material/snack-bar';
import {
  type AdminOrderDetailDto,
  type AdminShipmentDetailDto,
  type ShipmentStatusDto,
  GelyanAPIService,
  listAdminOrderShipmentsResource,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { formatAdminDateTime } from '../core/admin-dates';
import { translateAdminApiError } from '../core/admin-error';
import {
  PICKUP_VERIFICATION_LABELS,
  shipmentStatusLabel,
  shippingCarrierLabel,
  shippingCarrierOptions,
} from '../core/admin-status-labels';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';
import {
  ConfirmActionDialogComponent,
  type ConfirmActionDialogResult,
} from './confirm-action-dialog.component';
import { OrderShipmentDialogComponent } from './order-shipment-dialog.component';

/** An order line shown in the shipment dialog (physical lines are shippable). */
export interface ShippableLine {
  readonly order_item_id: string;
  readonly product_name: string;
  readonly sku: string;
  readonly product_type: string;
  readonly qty_remaining: string;
}

const TRANSITIONS: Readonly<Record<ShipmentStatusDto, readonly ShipmentStatusDto[]>> = {
  created: ['shipped', 'delivered', 'canceled'],
  shipped: ['in_transit', 'delivered', 'returned'],
  in_transit: ['delivered', 'returned'],
  delivered: ['returned'],
  returned: [],
  canceled: [],
};

const TRANSITION_LABELS: Readonly<Record<ShipmentStatusDto, string>> = {
  created: 'Créée',
  shipped: 'Expédier',
  in_transit: 'En transit',
  delivered: 'Marquer livrée',
  returned: 'Marquer retournée',
  canceled: "Annuler l'expédition",
};

/**
 * « Expéditions » panel of the order detail (spec §10.1): shipment list with French status badges,
 * tracking numbers (add/remove before delivery), status transitions and the « Nouvelle expédition »
 * dialog.
 */
@Component({
  selector: 'gelyan-admin-order-shipments-section',
  imports: [
    FormField,
    FormRoot,
    MatButtonModule,
    MatDialogModule,
    MatFormFieldModule,
    MatInputModule,
    MatMenuModule,
    MatSelectModule,
    AdminAlertComponent,
    AdminStatusBadgeComponent,
  ],
  template: `
    <section
      id="order-shipments-panel"
      class="rounded-lg border border-line bg-surface"
      aria-labelledby="order-shipments-heading"
    >
      <div class="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
        <h2 id="order-shipments-heading" class="font-semibold">Expéditions</h2>
        @if (canCreate()) {
          <button
            matButton="filled"
            type="button"
            [disabled]="busy()"
            (click)="openCreateDialog()"
            data-testid="new-shipment-button"
          >
            Nouvelle expédition
          </button>
        }
      </div>
      @if (error()) {
        <div class="px-4 pb-4">
          <gelyan-admin-alert family="danger">{{ error() }}</gelyan-admin-alert>
        </div>
      } @else if (shipments(); as shipments) {
        @if (shipments.length) {
          <ul class="divide-y divide-line border-t border-line">
            @for (shipment of shipments; track shipment.id) {
              @let status = shipmentLabel(shipment.status);
              <li class="space-y-3 p-4" [attr.data-shipment]="shipment.shipment_number">
                <div class="flex flex-wrap items-center justify-between gap-2">
                  <div class="flex flex-wrap items-center gap-2 text-sm">
                    <strong class="font-mono">{{ shipment.shipment_number }}</strong>
                    <gelyan-admin-status-badge [label]="status.label" [family]="status.family" />
                    <span class="text-text-muted">
                      {{ carrierLabel(shipment.carrier_code) }} · créée le {{ dateTime(shipment.created_at) }}
                      @if (shipment.delivered_at) {
                        · livrée le {{ dateTime(shipment.delivered_at) }}
                      }
                    </span>
                  </div>
                  @if (transitionsOf(shipment.status).length) {
                    <div class="flex flex-wrap gap-2">
                      @for (target of transitionsOf(shipment.status); track target) {
                        <button
                          matButton="outlined"
                          type="button"
                          [class.order-danger]="target === 'canceled'"
                          [disabled]="busy()"
                          [attr.data-transition]="target"
                          (click)="transition(shipment, target)"
                        >
                          {{ transitionLabel(target) }}
                        </button>
                      }
                    </div>
                  }
                </div>
                @if (shipmentPickupPoint(shipment); as relay) {
                  <div
                    class="rounded-md border border-line bg-surface-2 p-3 text-sm space-y-1"
                    data-testid="admin-shipment-pickup-point"
                  >
                    <div class="flex flex-wrap items-center gap-2">
                      <span class="font-semibold">Point relais : {{ relay.name }}</span>
                      <code class="font-mono text-xs">ID {{ relay.pointId }}</code>
                      @if (relay.isUnverified) {
                        <gelyan-admin-status-badge
                          [label]="pickupVerificationLabels.unverified.label"
                          [family]="pickupVerificationLabels.unverified.family"
                          data-testid="shipment-pickup-unverified-badge"
                        />
                      }
                    </div>
                    <p class="text-xs text-text-muted">{{ relay.addressLine }}</p>
                    <p class="text-xs text-text-muted">
                      Choisi le {{ relay.selectedAtDisplay }} ·
                      {{ relay.checkedAtDisplay ? 'Vérifié le ' + relay.checkedAtDisplay : 'Point non revérifié avant commande' }}
                    </p>
                  </div>
                }
                @if (shipment.items.length) {
                  <ul class="space-y-1 text-sm text-text-muted">
                    @for (item of shipment.items; track item.id) {
                      <li>
                        {{ item.qty }} × {{ item.product_name }}
                        <span class="font-mono text-xs">({{ item.sku }})</span>
                      </li>
                    }
                  </ul>
                }
                <div class="space-y-2">
                  <h3 class="text-xs font-semibold tracking-wide text-text-muted uppercase">
                    Numéros de suivi
                  </h3>
                  @if (shipment.tracks.length) {
                    <ul class="space-y-1">
                      @for (track of shipment.tracks; track track.id) {
                        <li class="flex flex-wrap items-center gap-2 text-sm">
                          <span class="font-mono">{{ track.tracking_number }}</span>
                          <span class="text-text-muted">{{ carrierLabel(track.carrier_code) }}</span>
                          @if (track.tracking_url) {
                            <a
                              class="text-link underline"
                              [href]="track.tracking_url"
                              target="_blank"
                              rel="noopener noreferrer"
                              >Suivi transporteur</a
                            >
                          }
                          @if (canEditTracks(shipment)) {
                            <button
                              matButton
                              type="button"
                              class="order-danger"
                              [disabled]="busy()"
                              [attr.aria-label]="'Supprimer le numéro de suivi ' + track.tracking_number"
                              (click)="removeTrack(shipment, track.id)"
                            >
                              Supprimer
                            </button>
                          }
                        </li>
                      }
                    </ul>
                  } @else {
                    <p class="text-sm text-text-muted">Aucun numéro de suivi.</p>
                  }
                  @if (canEditTracks(shipment)) {
                    @if (addingTrackFor() === shipment.id) {
                      <form
                        [formRoot]="trackForm"
                        class="flex flex-wrap items-end gap-2"
                        (ngSubmit)="submitTrack(shipment)"
                      >
                        <mat-form-field appearance="outline" subscriptSizing="dynamic" class="min-w-40 flex-1 basis-40">
                          <mat-label>Transporteur</mat-label>
                          <mat-select [formField]="trackForm.carrier">
                            @for (code of carrierOptions(shipment.carrier_code); track code) {
                              <mat-option [value]="code">{{ carrierLabel(code) }}</mat-option>
                            }
                          </mat-select>
                        </mat-form-field>
                        <mat-form-field appearance="outline" subscriptSizing="dynamic" class="min-w-40 flex-1 basis-40">
                          <mat-label>Numéro de suivi</mat-label>
                          <input
                            matInput
                            id="trackNumber"
                            type="text"
                            [formField]="trackForm.number"
                          />
                        </mat-form-field>
                        <button
                          matButton="filled"
                          type="submit"
                          [disabled]="busy() || trackForm().invalid()"
                        >
                          Ajouter
                        </button>
                        <button
                          matButton
                          type="button"
                          [disabled]="busy()"
                          (click)="addingTrackFor.set(null)"
                        >
                          Annuler
                        </button>
                      </form>
                    } @else {
                      <button
                        matButton
                        type="button"
                        [disabled]="busy()"
                        (click)="startAddingTrack(shipment)"
                      >
                        Ajouter un numéro de suivi
                      </button>
                    }
                  }
                </div>
              </li>
            }
          </ul>
        } @else {
          <p class="border-t border-line px-4 py-4 text-sm text-text-muted">
            Aucune expédition pour le moment.
            @if (virtualOnly()) {
              Tous les articles de cette commande sont virtuels et ne sont pas expédiés.
            }
          </p>
        }
      }
    </section>
  `,
})
export class OrderShipmentsSectionComponent {
  readonly orderId = input.required<string>();
  readonly order = input.required<AdminOrderDetailDto>();
  readonly changed = output<void>();

  private readonly api = inject(GelyanAPIService);
  private readonly dialog = inject(MatDialog);
  private readonly snackbar = inject(MatSnackBar);

  protected readonly shipmentsResource = listAdminOrderShipmentsResource(this.orderId);
  protected readonly shipments = computed(() =>
    this.shipmentsResource.hasValue() ? this.shipmentsResource.value().items : null,
  );
  protected readonly busy = signal(false);
  protected readonly error = signal<string | null>(null);
  protected readonly addingTrackFor = signal<string | null>(null);

  private readonly trackModel = signal({ carrier: '', number: '' });
  protected readonly trackForm = form(this.trackModel, (path) => {
    required(path.carrier);
    required(path.number);
  });

  protected readonly shipmentLabel = shipmentStatusLabel;
  protected readonly carrierLabel = shippingCarrierLabel;
  protected readonly carrierOptions = shippingCarrierOptions;
  protected readonly dateTime = formatAdminDateTime;
  protected readonly pickupVerificationLabels = PICKUP_VERIFICATION_LABELS;

  protected shipmentPickupPoint(shipment: AdminShipmentDetailDto): {
    name: string;
    pointId: string;
    addressLine: string;
    selectedAtDisplay: string;
    checkedAtDisplay: string | null;
    isUnverified: boolean;
  } | null {
    const raw = shipment.pickup_point_snapshot;
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
    const snap = raw as Record<string, unknown>;
    const pointId = typeof snap['point_id'] === 'string' ? snap['point_id'] : '';
    const name = typeof snap['name'] === 'string' ? snap['name'] : '';
    if (!pointId || !name) return null;
    const lines = Array.isArray(snap['street_lines'])
      ? snap['street_lines'].filter((item): item is string => typeof item === 'string' && item.trim().length > 0)
      : [];
    const postcode = typeof snap['postcode'] === 'string' ? snap['postcode'] : '';
    const city = typeof snap['city'] === 'string' ? snap['city'] : '';
    const country = typeof snap['country_code'] === 'string' ? snap['country_code'] : '';
    const locality = [postcode, city].filter(Boolean).join(' ');
    const addressLine = [...lines, locality, country].filter(Boolean).join(', ');
    const selectedRaw = typeof snap['selected_at'] === 'string' ? snap['selected_at'] : '';
    const checkedRaw = typeof snap['checked_at'] === 'string' ? snap['checked_at'] : null;
    return {
      name,
      pointId,
      addressLine,
      selectedAtDisplay: selectedRaw ? formatAdminDateTime(selectedRaw) : '—',
      checkedAtDisplay: checkedRaw ? formatAdminDateTime(checkedRaw) : null,
      isUnverified: !checkedRaw,
    };
  }

  /** All order lines; physical lines with quantities still to ship are shippable (spec §1.2). */
  protected readonly orderLines = computed<ShippableLine[]>(() =>
    this.order().items.map((item) => ({
      order_item_id: item.id,
      product_name: item.product_name,
      sku: item.sku,
      product_type: item.product_type,
      qty_remaining: item.qty_shippable,
    })),
  );

  /** Physical lines with quantities still to ship (virtual items are never shipped, spec §1.2). */
  protected readonly shippableLines = computed(() =>
    this.orderLines()
      .filter((line) => line.product_type !== 'virtual' && Number(line.qty_remaining) > 0),
  );

  protected readonly virtualOnly = computed(
    () =>
      this.order().items.length > 0 &&
      this.order().items.every((item) => item.product_type === 'virtual'),
  );

  protected canCreate(): boolean {
    const order = this.order();
    return (
      ['confirmed', 'completed'].includes(order.order_status) &&
      ['paid', 'partially_refunded'].includes(order.payment_status) &&
      this.shippableLines().length > 0
    );
  }

  protected transitionsOf(status: ShipmentStatusDto): readonly ShipmentStatusDto[] {
    return TRANSITIONS[status] ?? [];
  }

  protected transitionLabel(target: ShipmentStatusDto): string {
    return TRANSITION_LABELS[target];
  }

  protected canEditTracks(shipment: AdminShipmentDetailDto): boolean {
    return ['created', 'shipped', 'in_transit'].includes(shipment.status);
  }

  protected startAddingTrack(shipment: AdminShipmentDetailDto): void {
    this.trackModel.set({ carrier: shipment.carrier_code || 'autre', number: '' });
    this.addingTrackFor.set(shipment.id);
  }

  openCreateDialog(): void {
    const ref = this.dialog.open(OrderShipmentDialogComponent, {
      data: {
        orderId: this.orderId(),
        lines: this.shippableLines(),
        virtualLines: this.orderLines().filter((line) => line.product_type === 'virtual'),
        carrier: this.order().shipping_carrier_code ?? '',
      },
      width: '720px',
      maxWidth: 'calc(100vw - 32px)',
      autoFocus: 'first-tabbable',
      restoreFocus: true,
    });
    ref.afterClosed().subscribe((created) => {
      if (created) {
        this.snackbar.open('Expédition créée.', 'Fermer', { duration: 3000 });
        this.reload();
      }
    });
  }

  protected async transition(
    shipment: AdminShipmentDetailDto,
    target: ShipmentStatusDto,
  ): Promise<void> {
    if (target === 'canceled') {
      const ref = this.dialog.open<
        ConfirmActionDialogComponent,
        { title: string; message: string; confirmLabel: string },
        ConfirmActionDialogResult
      >(ConfirmActionDialogComponent, {
        data: {
          title: `Annuler l'expédition ${shipment.shipment_number} ?`,
          message:
            'Le stock réservé est réintégré et la quantité reste à expédier. Cette action est enregistrée dans l’historique.',
          confirmLabel: "Annuler l'expédition",
        },
        width: '480px',
        autoFocus: 'first-heading',
        restoreFocus: true,
      });
      const result = await firstValueFrom(ref.afterClosed());
      if (!result?.confirmed) return;
    }
    await this.run(
      () => firstValueFrom(this.api.transitionAdminShipment(shipment.id, { status: target })),
      target === 'delivered'
        ? 'Expédition marquée livrée.'
        : target === 'canceled'
          ? 'Expédition annulée, stock réintégré.'
          : 'Statut de l’expédition mis à jour.',
      'Impossible de mettre à jour cette expédition.',
    );
  }

  protected async submitTrack(shipment: AdminShipmentDetailDto): Promise<void> {
    const values = this.trackModel();
    const carrier = values.carrier.trim();
    const number = values.number.trim();
    if (!carrier || !number) return;
    const ok = await this.run(
      () =>
        firstValueFrom(
          this.api.addAdminShipmentTrack(shipment.id, {
            carrier_code: carrier,
            tracking_number: number,
          }),
        ),
      'Numéro de suivi ajouté.',
      'Impossible d’ajouter ce numéro de suivi.',
    );
    if (ok) {
      this.trackModel.set({ carrier: '', number: '' });
      this.addingTrackFor.set(null);
    }
  }

  protected async removeTrack(shipment: AdminShipmentDetailDto, trackId: string): Promise<void> {
    await this.run(
      () => firstValueFrom(this.api.deleteAdminShipmentTrack(shipment.id, trackId)),
      'Numéro de suivi supprimé.',
      'Impossible de supprimer ce numéro de suivi.',
    );
  }

  private reload(): void {
    this.shipmentsResource.reload();
    this.changed.emit();
  }

  private async run(
    action: () => Promise<unknown>,
    success: string,
    fallback: string,
  ): Promise<boolean> {
    if (this.busy()) return false;
    this.busy.set(true);
    this.error.set(null);
    try {
      await action();
      this.snackbar.open(success, 'Fermer', { duration: 3000 });
      this.reload();
      return true;
    } catch (error) {
      const message =
        error instanceof HttpErrorResponse && error.status === 403
          ? 'Votre rôle ne permet pas cette action.'
          : translateAdminApiError(error, fallback);
      this.error.set(message);
      this.snackbar.open(message, 'Fermer', { duration: 5000 });
      return false;
    } finally {
      this.busy.set(false);
    }
  }
}

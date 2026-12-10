import { HttpErrorResponse } from '@angular/common/http';
import { Component, computed, inject, signal } from '@angular/core';
import { FormField, FormRoot, applyEach, form, validate } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatCheckboxModule } from '@angular/material/checkbox';
import {
  MAT_DIALOG_DATA,
  MatDialogActions,
  MatDialogContent,
  MatDialogRef,
  MatDialogTitle,
} from '@angular/material/dialog';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatSelectModule } from '@angular/material/select';
import { MatSnackBar } from '@angular/material/snack-bar';
import {
  type CreateAdminShipmentRequestDto,
  type ShipmentItemInputDto,
  GelyanAPIService,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { normalizeAdminDecimal } from '../core/admin-decimal';
import { translateAdminApiError } from '../core/admin-error';
import { shippingCarrierLabel, shippingCarrierOptions } from '../core/admin-status-labels';
import { type ShippableLine } from './order-shipments-section.component';

export interface OrderShipmentDialogData {
  readonly orderId: string;
  readonly lines: readonly ShippableLine[];
  readonly virtualLines: readonly ShippableLine[];
  readonly carrier: string;
}

interface LineModel {
  readonly order_item_id: string;
  qty: string;
}

/**
 * « Nouvelle expédition » dialog (spec §10.1): quantities per physical order line (virtual items
 * are listed as « Article virtuel — non expédié » and excluded), optional initial tracking number
 * and « Marquer comme expédiée ».
 */
@Component({
  selector: 'gelyan-admin-order-shipment-dialog',
  imports: [
    FormField,
    FormRoot,
    MatButtonModule,
    MatCheckboxModule,
    MatDialogActions,
    MatDialogContent,
    MatDialogTitle,
    MatFormFieldModule,
    MatInputModule,
    MatSelectModule,
  ],
  template: `
    <h2 mat-dialog-title>Nouvelle expédition</h2>
    <mat-dialog-content class="space-y-4 pt-2">
      <p class="text-sm text-text-muted">
        Indiquez les quantités à expédier par article. Laissez vide pour expédier toutes les
        quantités restantes.
      </p>
      <form [formRoot]="shipmentForm" id="shipmentForm" (ngSubmit)="submit()">
        <fieldset class="space-y-2">
          <legend class="text-xs font-semibold tracking-wide text-text-muted uppercase">
            Articles à expédier
          </legend>
          @for (line of data.lines; track line.order_item_id; let i = $index) {
            <div class="flex flex-wrap items-center gap-3 rounded-md border border-line p-3">
              <div class="min-w-0 flex-1 basis-52">
                <p class="text-sm font-medium">{{ line.product_name }}</p>
                <p class="font-mono text-xs text-text-muted">
                  {{ line.sku }} · {{ line.qty_remaining }} restante(s)
                </p>
              </div>
              <mat-form-field appearance="outline" subscriptSizing="dynamic" class="w-28">
                <mat-label>Quantité</mat-label>
                <input
                  matInput
                  type="text"
                  inputmode="decimal"
                  [attr.aria-label]="'Quantité à expédier pour ' + line.product_name"
                  [formField]="shipmentForm.lines[i].qty"
                />
              </mat-form-field>
            </div>
          }
          @if (virtualLines().length) {
            <ul class="space-y-1 rounded-md bg-surface-2 p-3 text-sm text-text-muted">
              @for (line of virtualLines(); track line.order_item_id) {
                <li>{{ line.product_name }} — <em>Article virtuel — non expédié</em></li>
              }
            </ul>
          }
        </fieldset>
        <div class="grid gap-3 sm:grid-cols-2">
          <mat-form-field appearance="outline" subscriptSizing="dynamic">
            <mat-label>Transporteur</mat-label>
            <mat-select [formField]="shipmentForm.carrier">
              <mat-option value="">Transporteur de la commande</mat-option>
              @for (code of carrierOptions; track code) {
                <mat-option [value]="code">{{ carrierLabel(code) }}</mat-option>
              }
            </mat-select>
          </mat-form-field>
          <mat-form-field appearance="outline" subscriptSizing="dynamic">
            <mat-label>Numéro de suivi initial (optionnel)</mat-label>
            <input matInput type="text" [formField]="shipmentForm.tracking" />
          </mat-form-field>
        </div>
        <mat-checkbox [formField]="shipmentForm.markShipped" data-testid="mark-as-shipped">
          Marquer comme expédiée
        </mat-checkbox>
        @if (error()) {
          <p class="text-sm text-danger" role="alert">{{ error() }}</p>
        }
      </form>
    </mat-dialog-content>
    <mat-dialog-actions align="end">
      <button mat-button type="button" (click)="cancel()">Annuler</button>
      <button
        matButton="filled"
        type="button"
        form="shipmentForm"
        [disabled]="shipmentForm().invalid() || busy()"
        (click)="submit()"
        data-testid="create-shipment-submit"
      >
        Créer l'expédition
      </button>
    </mat-dialog-actions>
  `,
})
export class OrderShipmentDialogComponent {
  protected readonly data = inject<OrderShipmentDialogData>(MAT_DIALOG_DATA);
  private readonly dialogRef = inject(MatDialogRef<OrderShipmentDialogComponent, boolean>);
  private readonly api = inject(GelyanAPIService);
  private readonly snackbar = inject(MatSnackBar);

  protected readonly busy = signal(false);
  protected readonly error = signal<string | null>(null);
  protected readonly carrierOptions = shippingCarrierOptions(this.data.carrier);
  protected readonly carrierLabel = shippingCarrierLabel;

  private readonly model = signal({
    lines: this.data.lines.map((line) => ({ order_item_id: line.order_item_id, qty: '' })),
    carrier: this.data.carrier,
    tracking: '',
    markShipped: false,
  });

  protected readonly virtualLines = computed(() => this.data.virtualLines);

  protected readonly shipmentForm = form(this.model, (path) => {
    applyEach(path.lines, (linePath) => {
      validate(linePath.qty, ({ value }) => {
        const raw = value().trim();
        if (!raw) return null;
        const normalized = normalizeAdminDecimal(raw, { maxFractionDigits: 4 });
        return normalized === null || Number(normalized) <= 0
          ? { kind: 'quantity', message: 'Saisissez une quantité valide (nombre positif).' }
          : null;
      });
    });
  });

  protected async submit(): Promise<void> {
    if (this.busy() || this.shipmentForm().invalid()) return;
    const values = this.model();
    const items: ShipmentItemInputDto[] = [];
    for (let i = 0; i < values.lines.length; i++) {
      const raw = values.lines[i].qty.trim();
      if (!raw) continue;
      const qty = normalizeAdminDecimal(raw, { maxFractionDigits: 4 });
      if (qty === null) return;
      const remaining = Number(this.data.lines[i].qty_remaining);
      if (Number(qty) > remaining) {
        this.error.set(
          `La quantité pour ${this.data.lines[i].product_name} dépasse les ${this.data.lines[i].qty_remaining} restante(s).`,
        );
        return;
      }
      items.push({ order_item_id: values.lines[i].order_item_id, qty });
    }
    const payload: CreateAdminShipmentRequestDto = {
      items: items.length ? items : null,
      carrier_code: values.carrier.trim() || null,
      mark_as_shipped: values.markShipped,
      tracks: values.tracking.trim()
        ? [
            {
              carrier_code: values.carrier.trim() || this.data.carrier || 'autre',
              tracking_number: values.tracking.trim(),
            },
          ]
        : undefined,
    };
    this.busy.set(true);
    this.error.set(null);
    try {
      await firstValueFrom(this.api.createAdminOrderShipment(this.data.orderId, payload));
      this.dialogRef.close(true);
    } catch (error) {
      const message =
        error instanceof HttpErrorResponse && error.status === 403
          ? 'Votre rôle ne permet pas cette action.'
          : translateAdminApiError(error, 'Impossible de créer cette expédition.');
      this.error.set(message);
      this.snackbar.open(message, 'Fermer', { duration: 5000 });
    } finally {
      this.busy.set(false);
    }
  }

  protected cancel(): void {
    this.dialogRef.close(false);
  }
}

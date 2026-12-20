import { HttpErrorResponse } from '@angular/common/http';
import { Component, computed, inject, signal } from '@angular/core';
import { FormField, FormRoot, form, validate } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import {
  MAT_DIALOG_DATA,
  MatDialogActions,
  MatDialogContent,
  MatDialogModule,
  MatDialogRef,
  MatDialogTitle,
} from '@angular/material/dialog';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import {
  type AdminLabelPickupPointDto,
  type AdminLabelRecipientDto,
  type AdminShipmentLabelDto,
  type ShipmentLabelFormatDto,
  GelyanAPIService,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { translateAdminApiError } from '../core/admin-error';
import { shipmentLabelFormatLabel } from '../core/admin-status-labels';
import { AdminAlertComponent } from '../ui/admin-alert.component';

/** Minimum and maximum parcel weight accepted by the API (`1..=30 000` g). */
export const LABEL_MIN_WEIGHT_GRAMS = 1;
export const LABEL_MAX_WEIGHT_GRAMS = 30_000;

export interface ShipmentLabelDialogData {
  readonly shipmentId: string;
  readonly shipmentNumber: string;
  readonly recipient: AdminLabelRecipientDto | null;
  readonly pickupPoint: AdminLabelPickupPointDto | null;
  readonly format: ShipmentLabelFormatDto | null;
  /** Weight suggested from the shipment's items (0 when unknown: the field starts empty). */
  readonly suggestedWeightGrams: number;
  /** Demo mode produces a local synthetic « DÉMO » PDF without calling the carrier. */
  readonly demo?: boolean;
  /** Called when the server refused the request because the shipment state changed. */
  readonly onRefresh?: () => void;
}

/** Validate the parcel weight typed by the operator (positive integer grams, 1..=30 000). */
export function validateLabelWeight(raw: string): string | null {
  const value = raw.trim();
  if (!value) {
    return 'Indiquez le poids du colis en grammes (1 à 30 000 g).';
  }
  if (!/^\d+$/.test(value)) {
    return 'Le poids doit être un nombre entier de grammes, sans virgule ni unité.';
  }
  const grams = Number(value);
  if (!Number.isSafeInteger(grams) || grams < LABEL_MIN_WEIGHT_GRAMS || grams > LABEL_MAX_WEIGHT_GRAMS) {
    return 'Le poids doit être compris entre 1 et 30 000 g.';
  }
  return null;
}

/**
 * « Générer l'étiquette » confirmation dialog (spec §6): recipient preview (masked server-side for
 * roles without the customer-data permission), frozen pick-up point, label format and the parcel
 * weight prefilled from the shipment items.
 */
@Component({
  selector: 'gelyan-admin-shipment-label-dialog',
  imports: [
    AdminAlertComponent,
    FormField,
    FormRoot,
    MatButtonModule,
    MatDialogActions,
    MatDialogContent,
    MatDialogModule,
    MatDialogTitle,
    MatFormFieldModule,
    MatInputModule,
  ],
  template: `
    <h2 mat-dialog-title>Générer l'étiquette</h2>
    <mat-dialog-content class="space-y-4 pt-2">
      <p class="text-sm text-text-muted">
        Expédition <strong class="font-mono">{{ data.shipmentNumber }}</strong> — vérifiez le
        destinataire et le poids du colis. La préparation se fait en arrière-plan : la page se met
        à jour dès que l'étiquette est prête.
      </p>
      @if (data.demo) {
        <gelyan-admin-alert family="info" data-testid="label-dialog-demo-note">
          Mode démo : une étiquette synthétique « DÉMO » est produite localement, sans appel au
          transporteur.
        </gelyan-admin-alert>
      }

      <section
        class="space-y-1 rounded-md border border-line bg-surface-2 p-3 text-sm"
        aria-labelledby="label-recipient-heading"
        data-testid="label-recipient"
      >
        <h3 id="label-recipient-heading" class="text-xs font-semibold tracking-wide text-text-muted uppercase">
          Destinataire
        </h3>
        @if (recipient(); as r) {
          <p class="font-semibold" data-testid="label-recipient-name">{{ r.name }}</p>
          @if (r.masked) {
            <p class="text-text-muted" data-testid="label-recipient-masked">
              L'adresse, le téléphone et l'e-mail sont masqués pour votre rôle. Le transporteur
              les reçoit directement depuis la commande.
            </p>
          } @else {
            @for (line of r.addressLines; track $index) {
              <p class="text-text-muted">{{ line }}</p>
            }
            @if (r.phone) {
              <p class="text-text-muted">Téléphone : {{ r.phone }}</p>
            }
            @if (r.email) {
              <p class="break-all text-text-muted">E-mail : {{ r.email }}</p>
            }
          }
        } @else {
          <p class="text-text-muted">Les informations du destinataire sont indisponibles.</p>
        }
      </section>

      @if (pickupPoint(); as point) {
        <section
          class="space-y-1 rounded-md border border-line bg-surface-2 p-3 text-sm"
          aria-labelledby="label-pickup-heading"
          data-testid="label-pickup-point"
        >
          <h3 id="label-pickup-heading" class="text-xs font-semibold tracking-wide text-text-muted uppercase">
            Point relais figé
          </h3>
          <p class="font-semibold">{{ point.name }} <span class="font-mono text-xs">ID {{ point.point_id }}</span></p>
          <p class="text-text-muted">{{ pickupAddress(point) }}</p>
        </section>
      }

      <p class="text-sm" data-testid="label-format">
        Format de l'étiquette : <strong>{{ formatLabel }}</strong>
      </p>

      <form [formRoot]="labelForm" id="shipmentLabelForm" (ngSubmit)="submit()" class="space-y-2">
        <mat-form-field appearance="outline" subscriptSizing="dynamic" class="w-full sm:max-w-60">
          <mat-label>Poids du colis</mat-label>
          <input
            matInput
            id="labelWeight"
            type="text"
            inputmode="numeric"
            autocomplete="off"
            data-testid="label-weight-input"
            aria-describedby="label-weight-help"
            [formField]="labelForm.weight"
          />
          <span matTextSuffix>g</span>
        </mat-form-field>
        <p id="label-weight-help" class="text-xs text-text-muted">
          Poids total du colis, de 1 à 30 000 g. Pré-rempli d'après les articles de l'expédition ;
          ajustez-le si besoin.
        </p>
        @if (
          (labelForm.weight().touched() || labelForm.weight().dirty()) && labelForm.weight().invalid()
        ) {
          <p role="alert" class="text-sm text-danger-ink" data-testid="label-weight-error">
            {{ labelForm.weight().errors()[0]?.message }}
          </p>
        }
        @if (error(); as message) {
          <gelyan-admin-alert family="danger" data-testid="label-generate-error">{{ message }}</gelyan-admin-alert>
        }
      </form>
    </mat-dialog-content>
    <mat-dialog-actions align="end">
      <button mat-button type="button" [disabled]="busy()" (click)="cancel()">Annuler</button>
      <button
        matButton="filled"
        type="button"
        form="shipmentLabelForm"
        [disabled]="labelForm().invalid() || busy()"
        (click)="submit()"
        data-testid="label-generate-submit"
      >
        {{ busy() ? 'Demande en cours…' : "Générer l'étiquette" }}
      </button>
    </mat-dialog-actions>
  `,
})
export class ShipmentLabelDialogComponent {
  protected readonly data = inject<ShipmentLabelDialogData>(MAT_DIALOG_DATA);
  private readonly dialogRef = inject(
    MatDialogRef<ShipmentLabelDialogComponent, AdminShipmentLabelDto | undefined>,
  );
  private readonly api = inject(GelyanAPIService);

  protected readonly busy = signal(false);
  protected readonly error = signal<string | null>(null);
  protected readonly formatLabel = shipmentLabelFormatLabel(this.data.format);

  protected readonly pickupPoint = computed<AdminLabelPickupPointDto | null>(
    () => this.data.pickupPoint ?? this.data.recipient?.pickup_point ?? null,
  );

  protected readonly recipient = computed(() => {
    const recipient = this.data.recipient;
    if (!recipient) return null;
    if (recipient.masked) {
      // A masked preview carries no address, phone or e-mail: never render them, even defensively.
      return { masked: true, name: recipient.name, addressLines: [], phone: null, email: null };
    }
    const locality = [recipient.postcode, recipient.city].filter(Boolean).join(' ');
    const lines = [...recipient.street_lines, locality, recipient.country_code ?? ''].filter(
      (line) => !!line,
    );
    return {
      masked: false,
      name: recipient.name,
      addressLines: lines,
      phone: recipient.phone ?? null,
      email: recipient.email ?? null,
    };
  });

  private readonly model = signal({
    weight:
      this.data.suggestedWeightGrams > 0 ? String(this.data.suggestedWeightGrams) : '',
  });

  protected readonly labelForm = form(this.model, (path) => {
    validate(path.weight, ({ value }) => {
      const message = validateLabelWeight(value());
      return message ? { kind: 'weight', message } : null;
    });
  });

  protected pickupAddress(point: AdminLabelPickupPointDto): string {
    return [...point.street_lines, [point.postcode, point.city].filter(Boolean).join(' '), point.country_code]
      .filter(Boolean)
      .join(', ');
  }

  protected async submit(): Promise<void> {
    if (this.busy() || this.labelForm().invalid()) return;
    const raw = this.model().weight.trim();
    if (validateLabelWeight(raw)) return;
    const weightGrams = Number(raw);
    this.busy.set(true);
    this.error.set(null);
    // While the request is in flight, Escape and the backdrop must not close the dialog: the
    // server action continues and its result must not be lost (P14H-020). A refusal unlocks it.
    this.dialogRef.disableClose = true;
    let succeeded = false;
    try {
      const label = await firstValueFrom(
        this.api.createAdminShipmentLabel(this.data.shipmentId, { weight_grams: weightGrams }),
      );
      succeeded = true;
      this.dialogRef.close(label);
    } catch (error) {
      const message =
        error instanceof HttpErrorResponse && error.status === 403
          ? translateAdminApiError(error, 'Votre rôle ne permet pas cette action.')
          : translateAdminApiError(error, "Impossible de demander l’étiquette pour le moment.");
      this.error.set(message);
      this.data.onRefresh?.();
    } finally {
      this.busy.set(false);
      if (!succeeded) this.dialogRef.disableClose = false;
    }
  }

  protected cancel(): void {
    if (this.busy()) return;
    this.dialogRef.close(undefined);
  }
}

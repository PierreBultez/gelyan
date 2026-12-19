import { HttpErrorResponse } from '@angular/common/http';
import { Component, computed, inject, signal } from '@angular/core';
import { FormField, FormRoot, form, validate } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatCheckboxModule } from '@angular/material/checkbox';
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
  type AdminShipmentLabelDto,
  type VoidLabelModeDto,
  GelyanAPIService,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { translateAdminApiError } from '../core/admin-error';
import { shipmentLabelStatusLabel } from '../core/admin-status-labels';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';
import { LABEL_REASON_MAX_LENGTH } from './shipment-label-retry-dialog.component';

export interface ShipmentLabelVoidDialogData {
  readonly label: AdminShipmentLabelDto;
  readonly shipmentNumber: string;
  readonly carrierTitle: string;
  /**
   * `carrier`: the carrier's published cancellation service is called (a `created` label of a
   * carrier that supports cancellation). `portal`: the operator confirms the letter of transport
   * was cancelled on the carrier portal (Mondial Relay, or any uncertain label).
   */
  readonly mode: VoidLabelModeDto;
  /** Called when the server refused the cancellation or its outcome is uncertain. */
  readonly onRefresh?: () => void;
}

/**
 * « Annuler l'étiquette » confirmation (spec §6). A `created` label of a carrier with a published
 * cancellation service is cancelled through that service (`mode: 'carrier'`); every other case
 * (Mondial Relay, or an uncertain label) asks the operator to confirm the cancellation already
 * made on the carrier portal (`mode: 'portal'`). The request always carries `confirm: true`.
 */
@Component({
  selector: 'gelyan-admin-shipment-label-void-dialog',
  imports: [
    AdminAlertComponent,
    AdminStatusBadgeComponent,
    FormField,
    FormRoot,
    MatButtonModule,
    MatCheckboxModule,
    MatDialogActions,
    MatDialogContent,
    MatDialogModule,
    MatDialogTitle,
    MatFormFieldModule,
    MatInputModule,
  ],
  template: `
    <h2 mat-dialog-title>Annuler l'étiquette ?</h2>
    <mat-dialog-content class="space-y-4 pt-2">
      @if (data.mode === 'carrier') {
        <gelyan-admin-alert family="warn" title="Annulation demandée au transporteur">
          Gelyan appelle le service d'annulation de {{ data.carrierTitle }} pour cette lettre de
          transport. Le numéro de suivi créé par l'étiquette est retiré de l'expédition et le
          fichier PDF est supprimé ; le numéro de colis et l'empreinte restent conservés dans
          l'historique. L'action est enregistrée à votre nom.
        </gelyan-admin-alert>
      } @else {
        <gelyan-admin-alert family="warn" title="Annulation à confirmer sur le portail du transporteur">
          Aucun service d'annulation automatique n'est utilisé ici (transporteur sans annulation
          publiée, ou étiquette incertaine). Annulez d'abord la lettre de transport sur le portail
          de {{ data.carrierTitle }}, puis confirmez ci-dessous. Gelyan n'appelle aucun service
          d'annulation du transporteur : en confirmant, vous déclarez avoir annulé la lettre de
          transport sur le portail. Le numéro de suivi créé par l'étiquette est retiré de
          l'expédition et le fichier PDF est supprimé.
        </gelyan-admin-alert>
        @if (data.label.portal_url) {
          <p class="text-sm">
            Portail du transporteur :
            <a
              class="text-link underline"
              [href]="data.label.portal_url"
              target="_blank"
              rel="noopener noreferrer"
              data-testid="label-void-portal-link"
              >Vérifier sur le portail du transporteur</a
            >
          </p>
        }
      }

      <dl class="grid gap-x-4 gap-y-1 text-sm sm:grid-cols-[auto_1fr]">
        <dt class="text-text-muted">Expédition</dt>
        <dd class="font-mono">{{ data.shipmentNumber }}</dd>
        <dt class="text-text-muted">État de l'étiquette</dt>
        <dd>
          <gelyan-admin-status-badge [label]="status().label" [family]="status().family" />
        </dd>
        <dt class="text-text-muted">Référence transporteur</dt>
        <dd class="font-mono">{{ data.label.carrier_reference }}</dd>
        @if (data.label.parcel_number) {
          <dt class="text-text-muted">Numéro de colis</dt>
          <dd class="font-mono">{{ data.label.parcel_number }}</dd>
        }
      </dl>

      <form [formRoot]="voidForm" id="shipmentLabelVoidForm" (ngSubmit)="submit()" class="space-y-3">
        @if (data.mode === 'portal') {
          <mat-checkbox [formField]="voidForm.confirm" cdkFocusInitial data-testid="label-void-confirm">
            Je confirme avoir annulé la lettre de transport sur le portail de {{ data.carrierTitle }}.
          </mat-checkbox>
        }

        <mat-form-field appearance="outline" subscriptSizing="dynamic" class="w-full">
          <mat-label>Motif de l'annulation (optionnel)</mat-label>
          <textarea
            matInput
            rows="2"
            data-testid="label-void-reason"
            aria-describedby="label-void-reason-help"
            [formField]="voidForm.reason"
          ></textarea>
          <span matTextSuffix class="text-xs tabular-nums" aria-hidden="true">
            {{ model().reason.length }} / 500
          </span>
        </mat-form-field>
        <p id="label-void-reason-help" class="text-xs text-text-muted">
          Ce motif est conservé avec l'annulation dans l'historique de la commande.
        </p>
        @if (
          (voidForm.reason().touched() || voidForm.reason().dirty()) && voidForm.reason().invalid()
        ) {
          <p role="alert" class="text-sm text-danger-ink" data-testid="label-void-reason-error">
            {{ voidForm.reason().errors()[0]?.message }}
          </p>
        }
        @if (error(); as message) {
          <gelyan-admin-alert family="danger" data-testid="label-void-error">{{ message }}</gelyan-admin-alert>
        }
      </form>
    </mat-dialog-content>
    <mat-dialog-actions align="end">
      <button mat-button type="button" [disabled]="busy()" (click)="cancel()">Annuler</button>
      <button
        matButton="filled"
        class="admin-destructive-button"
        type="button"
        form="shipmentLabelVoidForm"
        [disabled]="busy() || voidForm().invalid() || !canConfirm()"
        (click)="submit()"
        data-testid="label-void-submit"
      >
        {{
          busy()
            ? 'Annulation en cours…'
            : data.mode === 'carrier'
              ? "Annuler l'étiquette"
              : "Confirmer l'annulation"
        }}
      </button>
    </mat-dialog-actions>
  `,
})
export class ShipmentLabelVoidDialogComponent {
  protected readonly data = inject<ShipmentLabelVoidDialogData>(MAT_DIALOG_DATA);
  private readonly dialogRef = inject(
    MatDialogRef<ShipmentLabelVoidDialogComponent, AdminShipmentLabelDto | undefined>,
  );
  private readonly api = inject(GelyanAPIService);

  protected readonly busy = signal(false);
  protected readonly error = signal<string | null>(null);
  protected readonly model = signal({ confirm: false, reason: '' });
  protected readonly status = computed(() => shipmentLabelStatusLabel(this.data.label.status));

  protected readonly voidForm = form(this.model, (path) => {
    validate(path.reason, ({ value }) =>
      value().length > LABEL_REASON_MAX_LENGTH
        ? { kind: 'reason', message: 'Le motif ne doit pas dépasser 500 caractères.' }
        : null,
    );
  });

  /** Portal mode requires the explicit portal-cancellation confirmation; carrier mode does not. */
  protected readonly canConfirm = computed(
    () => this.data.mode === 'carrier' || this.model().confirm,
  );

  protected async submit(): Promise<void> {
    if (this.busy() || this.voidForm().invalid() || !this.canConfirm()) return;
    const reason = this.model().reason.trim();
    this.busy.set(true);
    this.error.set(null);
    try {
      const label = await firstValueFrom(
        this.api.voidAdminShipmentLabel(this.data.label.id, {
          mode: this.data.mode,
          confirm: true,
          reason: reason || null,
        }),
      );
      this.dialogRef.close(label);
    } catch (error) {
      const message =
        error instanceof HttpErrorResponse && error.status === 403
          ? translateAdminApiError(error, 'Votre rôle ne permet pas cette action.')
          : translateAdminApiError(error, "Impossible d’annuler cette étiquette pour le moment.");
      this.error.set(message);
      // 409/503 refusals change what the operator can do next: reload the shipment state.
      this.data.onRefresh?.();
    } finally {
      this.busy.set(false);
    }
  }

  protected cancel(): void {
    if (this.busy()) return;
    this.dialogRef.close(undefined);
  }
}

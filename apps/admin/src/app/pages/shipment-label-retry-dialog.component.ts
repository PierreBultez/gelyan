import { HttpErrorResponse } from '@angular/common/http';
import { Component, inject, signal } from '@angular/core';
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
import { type AdminShipmentLabelDto, GelyanAPIService } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { translateAdminApiError } from '../core/admin-error';
import { AdminAlertComponent } from '../ui/admin-alert.component';

/** Maximum length of the optional operator note (API `maxLength = 500`). */
export const LABEL_REASON_MAX_LENGTH = 500;

export interface ShipmentLabelRetryDialogData {
  readonly label: AdminShipmentLabelDto;
  /**
   * Attempt version displayed when the dialog opened. It is echoed on submit so a confirmation
   * given for attempt A can never retry attempt B (P14H-016).
   */
  readonly attemptVersion: string;
  readonly shipmentNumber: string;
  readonly carrierTitle: string;
  /** Called when the server refused the retry because the label state changed. */
  readonly onRefresh?: () => void;
}

/**
 * « Relancer quand même » confirmation for an `uncertain` label (spec §6.5). Gelyan never retries
 * an uncertain label on its own: the operator must explicitly confirm that a second carrier call
 * may create another parcel, and may record an optional reason (≤ 500 characters).
 */
@Component({
  selector: 'gelyan-admin-shipment-label-retry-dialog',
  imports: [
    AdminAlertComponent,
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
    <h2 mat-dialog-title>Relancer l'étiquette incertaine ?</h2>
    <mat-dialog-content class="space-y-4 pt-2">
      <gelyan-admin-alert family="warn" title="Gelyan ne relance jamais une étiquette incertaine automatiquement">
        La demande précédente a peut-être déjà créé un colis chez {{ data.carrierTitle }}. Relancer
        appelle de nouveau le transporteur et peut créer un second colis.
      </gelyan-admin-alert>

      <dl class="grid gap-x-4 gap-y-1 text-sm sm:grid-cols-[auto_1fr]">
        <dt class="text-text-muted">Expédition</dt>
        <dd class="font-mono">{{ data.shipmentNumber }}</dd>
        <dt class="text-text-muted">Référence transporteur</dt>
        <dd class="font-mono">{{ data.label.carrier_reference }}</dd>
        <dt class="text-text-muted">Transporteur</dt>
        <dd>{{ data.carrierTitle }}</dd>
      </dl>

      @if (data.label.portal_url) {
        <p class="text-sm">
          Vérifiez d'abord sur le portail du transporteur si un colis a été créé :
          <a
            class="text-link underline"
            [href]="data.label.portal_url"
            target="_blank"
            rel="noopener noreferrer"
            data-testid="label-retry-portal-link"
            >Vérifier sur le portail du transporteur</a
          >
        </p>
      }

      <form [formRoot]="retryForm" id="shipmentLabelRetryForm" (ngSubmit)="submit()" class="space-y-3">
        <mat-checkbox
          [formField]="retryForm.confirm"
          data-testid="label-retry-confirm"
        >
          Je confirme vouloir relancer l'appel au transporteur, même si un colis a déjà pu être créé.
        </mat-checkbox>

        <mat-form-field appearance="outline" subscriptSizing="dynamic" class="w-full">
          <mat-label>Motif de la relance (optionnel)</mat-label>
          <textarea
            matInput
            rows="2"
            data-testid="label-retry-reason"
            aria-describedby="label-retry-reason-help"
            [formField]="retryForm.reason"
          ></textarea>
          <span matTextSuffix class="text-xs tabular-nums" aria-hidden="true">
            {{ model().reason.length }} / 500
          </span>
        </mat-form-field>
        <p id="label-retry-reason-help" class="text-xs text-text-muted">
          Ce motif est conservé avec la relance dans l'historique de la commande.
        </p>
        @if (
          (retryForm.reason().touched() || retryForm.reason().dirty()) && retryForm.reason().invalid()
        ) {
          <p role="alert" class="text-sm text-danger-ink" data-testid="label-retry-reason-error">
            {{ retryForm.reason().errors()[0]?.message }}
          </p>
        }
        @if (error(); as message) {
          <gelyan-admin-alert family="danger" data-testid="label-retry-error">{{ message }}</gelyan-admin-alert>
        }
      </form>
    </mat-dialog-content>
    <mat-dialog-actions align="end">
      <button mat-button type="button" [disabled]="busy()" (click)="cancel()">Annuler</button>
      <button
        matButton="filled"
        class="admin-destructive-button"
        type="button"
        form="shipmentLabelRetryForm"
        [disabled]="busy() || retryForm().invalid() || !model().confirm"
        (click)="submit()"
        data-testid="label-retry-submit"
      >
        {{ busy() ? 'Relance en cours…' : 'Relancer quand même' }}
      </button>
    </mat-dialog-actions>
  `,
})
export class ShipmentLabelRetryDialogComponent {
  protected readonly data = inject<ShipmentLabelRetryDialogData>(MAT_DIALOG_DATA);
  private readonly dialogRef = inject(
    MatDialogRef<ShipmentLabelRetryDialogComponent, AdminShipmentLabelDto | undefined>,
  );
  private readonly api = inject(GelyanAPIService);

  protected readonly busy = signal(false);
  protected readonly error = signal<string | null>(null);
  protected readonly model = signal({ confirm: false, reason: '' });

  protected readonly retryForm = form(this.model, (path) => {
    validate(path.reason, ({ value }) =>
      value().length > LABEL_REASON_MAX_LENGTH
        ? { kind: 'reason', message: 'Le motif ne doit pas dépasser 500 caractères.' }
        : null,
    );
  });

  protected async submit(): Promise<void> {
    if (this.busy() || this.retryForm().invalid() || !this.model().confirm) return;
    const reason = this.model().reason.trim();
    this.busy.set(true);
    this.error.set(null);
    // Lock Escape/backdrop while the request is in flight; unlock on refusal (P14H-020).
    this.dialogRef.disableClose = true;
    let succeeded = false;
    try {
      const label = await firstValueFrom(
        this.api.retryAdminShipmentLabel(this.data.label.id, {
          attempt_version: this.data.attemptVersion,
          confirm: true,
          reason: reason || null,
        }),
      );
      succeeded = true;
      this.dialogRef.close(label);
    } catch (error) {
      const message =
        error instanceof HttpErrorResponse && error.status === 403
          ? translateAdminApiError(error, 'Votre rôle ne permet pas cette action.')
          : translateAdminApiError(error, "Impossible de relancer cette étiquette pour le moment.");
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

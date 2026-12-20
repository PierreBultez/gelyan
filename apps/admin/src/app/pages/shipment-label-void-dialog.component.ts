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

import { adminProblemCode, translateAdminApiError } from '../core/admin-error';
import { shipmentLabelStatusLabel } from '../core/admin-status-labels';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';
import { LABEL_REASON_MAX_LENGTH } from './shipment-label-retry-dialog.component';

export interface ShipmentLabelVoidDialogData {
  readonly label: AdminShipmentLabelDto;
  /**
   * Attempt version displayed when the dialog opened. Both the carrier call and the explicit
   * portal reconciliation echo it so a confirmation given for attempt A can never void attempt B
   * (P14H-016).
   */
  readonly attemptVersion: string;
  readonly shipmentNumber: string;
  readonly carrierTitle: string;
  /**
   * Initial mode. `carrier`: the carrier's published cancellation service is called (a `created`
   * label of a carrier that supports cancellation). `portal`: the operator confirms the letter of
   * transport was cancelled on the carrier portal (Mondial Relay, an uncertain label, or an
   * explicit portal reconciliation after an ambiguous Chronopost cancellation).
   */
  readonly mode: VoidLabelModeDto;
  /** Called when the server refused the cancellation or its outcome is uncertain. */
  readonly onRefresh?: () => void;
}

/**
 * « Annuler l'étiquette » confirmation (spec §6). A `created` label of a carrier with a published
 * cancellation service is cancelled through that service (`mode: 'carrier'`); every other case
 * (Mondial Relay, an uncertain label, or the explicit reconciliation entry point) asks the
 * operator to confirm the cancellation made on the carrier portal (`mode: 'portal'`).
 *
 * When a carrier cancellation is ambiguous (`label_cancel_uncertain`) or refused
 * (`label_cancel_refused`), the dialog offers an explicit « Réconcilier sur le portail » step: the
 * operator verifies on the carrier portal and confirms the portal cancellation (`mode: 'portal'`)
 * with no second carrier call (P14H-021). While a request is in flight, Escape and the backdrop
 * cannot close the dialog; a refusal unlocks it again (P14H-020). The request always carries
 * `confirm: true`.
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
    <h2 mat-dialog-title>{{ title() }}</h2>
    <mat-dialog-content class="space-y-4 pt-2">
      @if (effectiveMode() === 'carrier') {
        <gelyan-admin-alert family="warn" title="Annulation demandée au transporteur">
          Gelyan appelle le service d'annulation de {{ data.carrierTitle }} pour cette lettre de
          transport. Le numéro de suivi créé par l'étiquette est retiré de l'expédition et le
          fichier PDF est supprimé ; le numéro de colis et l'empreinte restent conservés dans
          l'historique. L'action est enregistrée à votre nom.
        </gelyan-admin-alert>
      } @else if (reconciling()) {
        <gelyan-admin-alert
          family="warn"
          title="Réconcilier l'annulation sur le portail du transporteur"
          data-testid="label-void-reconcile"
        >
          L'annulation n'a pas été confirmée par Gelyan. Vérifiez sur le portail de
          {{ data.carrierTitle }} que la lettre de transport est bien annulée. Si c'est le cas,
          confirmez-le ci-dessous : Gelyan n'enverra aucun nouvel appel au transporteur, retirera le
          numéro de suivi créé par l'étiquette de l'expédition et supprimera le fichier PDF. Le
          numéro de colis et l'empreinte restent conservés dans l'historique.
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
      } @else {
        <gelyan-admin-alert family="warn" title="Annulation à confirmer sur le portail du transporteur">
          Aucun service d'annulation automatique n'est appelé ici. Annulez d'abord la lettre de
          transport sur le portail de {{ data.carrierTitle }}, puis confirmez ci-dessous. Gelyan
          n'appelle aucun service d'annulation du transporteur : en confirmant, vous déclarez avoir
          annulé la lettre de transport sur le portail. Le numéro de suivi créé par l'étiquette est
          retiré de l'expédition et le fichier PDF est supprimé.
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
        @if (effectiveMode() === 'portal') {
          <mat-checkbox [formField]="voidForm.confirm" data-testid="label-void-confirm">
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
            : effectiveMode() === 'carrier'
              ? "Annuler l'étiquette"
              : reconciling()
                ? "Confirmer l'annulation sur le portail"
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
  /** Set after an ambiguous or refused carrier cancellation: explicit portal reconciliation. */
  protected readonly reconciling = signal(false);
  protected readonly status = computed(() => shipmentLabelStatusLabel(this.data.label.status));

  /** Current mode: carrier cancellation, or explicit portal confirmation (P14H-021). */
  protected readonly effectiveMode = computed<VoidLabelModeDto>(() =>
    this.reconciling() ? 'portal' : this.data.mode,
  );
  protected readonly title = computed(() =>
    this.effectiveMode() === 'carrier'
      ? "Annuler l'étiquette ?"
      : "Confirmer l'annulation sur le portail ?",
  );

  protected readonly voidForm = form(this.model, (path) => {
    validate(path.reason, ({ value }) =>
      value().length > LABEL_REASON_MAX_LENGTH
        ? { kind: 'reason', message: 'Le motif ne doit pas dépasser 500 caractères.' }
        : null,
    );
  });

  /** Portal mode requires the explicit portal-cancellation confirmation; carrier mode does not. */
  protected readonly canConfirm = computed(
    () => this.effectiveMode() === 'carrier' || this.model().confirm,
  );

  protected async submit(): Promise<void> {
    if (this.busy() || this.voidForm().invalid() || !this.canConfirm()) return;
    const mode = this.effectiveMode();
    const reason = this.model().reason.trim();
    this.busy.set(true);
    this.error.set(null);
    // Lock Escape/backdrop while the request is in flight; unlock on refusal (P14H-020).
    this.dialogRef.disableClose = true;
    let succeeded = false;
    try {
      const label = await firstValueFrom(
        this.api.voidAdminShipmentLabel(this.data.label.id, {
          attempt_version: this.data.attemptVersion,
          mode,
          confirm: true,
          reason: reason || null,
        }),
      );
      succeeded = true;
      this.dialogRef.close(label);
    } catch (error) {
      const code = adminProblemCode(error);
      const message =
        error instanceof HttpErrorResponse && error.status === 403
          ? translateAdminApiError(error, 'Votre rôle ne permet pas cette action.')
          : translateAdminApiError(error, "Impossible d’annuler cette étiquette pour le moment.");
      this.error.set(message);
      // An ambiguous or refused carrier cancellation can be reconciled after checking the carrier
      // portal: the operator must then explicitly confirm the portal cancellation (mode portal),
      // which sends no second carrier call (P14H-021).
      if (
        mode === 'carrier' &&
        (code === 'label_cancel_uncertain' || code === 'label_cancel_refused')
      ) {
        this.reconciling.set(true);
        this.model.update((current) => ({ ...current, confirm: false }));
      }
      // 409/503 refusals change what the operator can do next: reload the shipment state.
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

import { HttpErrorResponse } from '@angular/common/http';
import { Component, computed, inject, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import {
  MAT_DIALOG_DATA,
  MatDialogActions,
  MatDialogContent,
  MatDialogModule,
  MatDialogRef,
  MatDialogTitle,
} from '@angular/material/dialog';
import { type BulkOrderLabelsResponseDto, GelyanAPIService } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { translateAdminApiError } from '../core/admin-error';
import { AdminAlertComponent } from '../ui/admin-alert.component';

export interface BulkLabelOrderRef {
  readonly id: string;
  readonly order_number: string;
}

export interface BulkLabelDialogData {
  readonly orders: readonly BulkLabelOrderRef[];
}

/** Orders listed in the confirmation summary before « et N autres ». */
const SUMMARY_LIMIT = 8;

/**
 * Bulk label generation confirmation from the orders list (spec §6). One label and one job are
 * requested per eligible shipment: there is no grouped carrier call. The dialog returns the
 * per-shipment report; refusals stay visible inside the dialog.
 */
@Component({
  selector: 'gelyan-admin-bulk-label-dialog',
  imports: [
    AdminAlertComponent,
    MatButtonModule,
    MatDialogActions,
    MatDialogContent,
    MatDialogModule,
    MatDialogTitle,
  ],
  template: `
    <h2 mat-dialog-title>Générer les étiquettes</h2>
    <mat-dialog-content class="space-y-4 pt-2">
      <p class="text-sm">
        Vous allez demander les étiquettes de
        <strong>{{ data.orders.length }}</strong>
        {{ data.orders.length === 1 ? 'commande sélectionnée' : 'commandes sélectionnées' }}.
      </p>
      <p class="text-sm text-text-muted">
        Chaque expédition éligible reçoit sa propre étiquette et sa propre tâche de génération :
        aucun appel groupé n'est envoyé au transporteur. Le rapport indique, expédition par
        expédition, ce qui a été demandé ou refusé.
      </p>
      <ul class="space-y-0.5 rounded-md border border-line bg-surface-2 p-3 font-mono text-sm">
        @for (order of summaryOrders(); track order.id) {
          <li>{{ order.order_number }}</li>
        }
        @if (hiddenOrders() > 0) {
          <li class="font-sans text-text-muted">et {{ hiddenOrders() }} autre{{ hiddenOrders() > 1 ? 's' : '' }} commande{{ hiddenOrders() > 1 ? 's' : '' }}</li>
        }
      </ul>
      <gelyan-admin-alert family="info">
        Une étiquette déjà demandée, créée ou incertaine n'est jamais dupliquée : le rapport la
        signale comme déjà existante. Les commandes sans expédition ou dont l'expédition n'est pas
        éligible apparaissent comme refusées.
      </gelyan-admin-alert>
      @if (error(); as message) {
        <gelyan-admin-alert family="danger" data-testid="bulk-label-error">{{ message }}</gelyan-admin-alert>
      }
    </mat-dialog-content>
    <mat-dialog-actions align="end">
      <button mat-button type="button" [disabled]="busy()" (click)="cancel()">Annuler</button>
      <button
        matButton="filled"
        type="button"
        [disabled]="busy()"
        (click)="submit()"
        data-testid="bulk-label-submit"
      >
        {{ busy() ? 'Génération en cours…' : 'Générer les étiquettes' }}
      </button>
    </mat-dialog-actions>
  `,
})
export class BulkLabelDialogComponent {
  protected readonly data = inject<BulkLabelDialogData>(MAT_DIALOG_DATA);
  private readonly dialogRef = inject(
    MatDialogRef<BulkLabelDialogComponent, BulkOrderLabelsResponseDto | undefined>,
  );
  private readonly api = inject(GelyanAPIService);

  protected readonly busy = signal(false);
  protected readonly error = signal<string | null>(null);
  protected readonly summaryOrders = computed(() => this.data.orders.slice(0, SUMMARY_LIMIT));
  protected readonly hiddenOrders = computed(() =>
    Math.max(0, this.data.orders.length - SUMMARY_LIMIT),
  );

  protected async submit(): Promise<void> {
    if (this.busy() || !this.data.orders.length) return;
    this.busy.set(true);
    this.error.set(null);
    // While the bulk request is in flight, Escape and the backdrop must not discard the report;
    // a refusal unlocks the dialog (P14H-020).
    this.dialogRef.disableClose = true;
    let succeeded = false;
    try {
      const response = await firstValueFrom(
        this.api.createAdminOrderLabelsBulk({
          order_ids: this.data.orders.map((order) => order.id),
        }),
      );
      succeeded = true;
      this.dialogRef.close(response);
    } catch (error) {
      const message =
        error instanceof HttpErrorResponse && error.status === 403
          ? translateAdminApiError(error, 'Votre rôle ne permet pas cette action.')
          : translateAdminApiError(
              error,
              'Impossible de générer les étiquettes pour le moment. Réessayez dans quelques instants.',
            );
      this.error.set(message);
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

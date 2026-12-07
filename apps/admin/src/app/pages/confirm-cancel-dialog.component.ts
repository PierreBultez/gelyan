import { Component, inject, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import {
  MAT_DIALOG_DATA,
  MatDialogActions,
  MatDialogContent,
  MatDialogRef,
  MatDialogTitle,
} from '@angular/material/dialog';

export interface ConfirmCancelDialogData {
  orderNumber: string;
}

export interface ConfirmCancelDialogResult {
  confirmed: boolean;
  reason: string;
}

@Component({
  selector: 'gelyan-confirm-cancel-dialog',
  imports: [MatButtonModule, MatDialogActions, MatDialogContent, MatDialogTitle],
  template: `
    <h2 mat-dialog-title>Annuler la commande {{ data.orderNumber }} ?</h2>
    <mat-dialog-content class="space-y-3 pt-2">
      <p class="text-sm text-text">
        Possible tant qu'aucune facture n'est émise. Le stock réservé est libéré.
      </p>
      <div>
        <label for="cancelReason" class="block text-xs font-medium">
          Motif d'annulation (optionnel)
        </label>
        <input
          id="cancelReason"
          type="text"
          [value]="reason()"
          (input)="onReasonInput($event)"
          placeholder="ex. Demande client / virement non reçu"
          class="mt-1 w-full rounded-md border border-control px-3 py-2 text-sm"
        />
      </div>
    </mat-dialog-content>
    <mat-dialog-actions align="end">
      <button mat-button type="button" (click)="close(false)">Conserver</button>
      <button matButton="filled" class="admin-destructive-button" type="button" (click)="close(true)">
        Confirmer l'annulation
      </button>
    </mat-dialog-actions>
  `,
})
export class ConfirmCancelDialogComponent {
  protected readonly data = inject<ConfirmCancelDialogData>(MAT_DIALOG_DATA);
  private readonly dialogRef = inject(
    MatDialogRef<ConfirmCancelDialogComponent, ConfirmCancelDialogResult>,
  );

  protected readonly reason = signal('');

  protected onReasonInput(event: Event): void {
    this.reason.set((event.target as HTMLInputElement).value);
  }

  protected close(confirmed: boolean): void {
    this.dialogRef.close({
      confirmed,
      reason: this.reason().trim(),
    });
  }
}

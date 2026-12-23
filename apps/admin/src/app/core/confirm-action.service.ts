import { Component, inject, Service } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import {
  MAT_DIALOG_DATA,
  MatDialog,
  MatDialogActions,
  MatDialogContent,
  MatDialogRef,
  MatDialogTitle,
} from '@angular/material/dialog';
import { firstValueFrom } from 'rxjs';

export interface ConfirmActionOptions {
  /** Dialog title, phrased as a question (e.g. « Supprimer l'attribut « couleur » ? »). */
  title: string;
  /** What will happen, in plain words (and whether it can be undone). */
  message: string;
  /** Label of the confirming button (e.g. « Supprimer définitivement »). */
  confirmLabel: string;
  /** `true` for destructive actions (red button). */
  destructive?: boolean;
  /** Label of the dismissing button (default « Annuler »). */
  cancelLabel?: string;
}

@Component({
  selector: 'gelyan-confirm-action-dialog',
  imports: [MatButtonModule, MatDialogActions, MatDialogContent, MatDialogTitle],
  template: `
    <h2 mat-dialog-title>{{ data.title }}</h2>
    <mat-dialog-content>
      <p class="text-sm whitespace-pre-line text-slate-700">{{ data.message }}</p>
    </mat-dialog-content>
    <mat-dialog-actions align="end">
      <button mat-button type="button" (click)="close(false)">
        {{ data.cancelLabel ?? 'Annuler' }}
      </button>
      <button
        mat-flat-button
        type="button"
        [color]="data.destructive ? 'warn' : 'primary'"
        (click)="close(true)"
      >
        {{ data.confirmLabel }}
      </button>
    </mat-dialog-actions>
  `,
})
export class ConfirmActionDialogComponent {
  protected readonly data = inject<ConfirmActionOptions>(MAT_DIALOG_DATA);
  private readonly dialogRef = inject(MatDialogRef<ConfirmActionDialogComponent, boolean>);

  protected close(confirmed: boolean): void {
    this.dialogRef.close(confirmed);
  }
}

/**
 * Asks the operator to confirm an irreversible or high-impact catalog action (deletions, store
 * root change, category moves that rewrite URLs and generate 301s, ending a running price).
 */
@Service()
export class ConfirmActionService {
  private readonly dialog = inject(MatDialog);

  async confirm(options: ConfirmActionOptions): Promise<boolean> {
    const ref = this.dialog.open<ConfirmActionDialogComponent, ConfirmActionOptions, boolean>(
      ConfirmActionDialogComponent,
      { data: options, autoFocus: 'first-tabbable', restoreFocus: true },
    );
    return (await firstValueFrom(ref.afterClosed())) === true;
  }
}

import { Component, computed, inject, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import {
  MAT_DIALOG_DATA,
  MatDialogActions,
  MatDialogContent,
  MatDialogRef,
  MatDialogTitle,
} from '@angular/material/dialog';

export interface ConfirmActionDialogData {
  title: string;
  message: string;
  confirmLabel: string;
  /** Optional free-text input shown under the message (e.g. a statutory mention). */
  inputLabel?: string;
  inputInitialValue?: string;
  inputRequired?: boolean;
  destructive?: boolean;
}

export interface ConfirmActionDialogResult {
  confirmed: boolean;
  value: string;
}

/** Generic confirmation dialog for irreversible financial / fiscal Admin actions. */
@Component({
  selector: 'gelyan-confirm-action-dialog',
  imports: [MatButtonModule, MatDialogActions, MatDialogContent, MatDialogTitle],
  template: `
    <h2 mat-dialog-title>{{ data.title }}</h2>
    <mat-dialog-content class="space-y-3 pt-2">
      <p class="text-sm text-slate-700">{{ data.message }}</p>
      @if (data.inputLabel) {
        <div>
          <label for="confirmActionInput" class="block text-xs font-medium text-slate-700">
            {{ data.inputLabel }}{{ data.inputRequired ? ' *' : '' }}
          </label>
          <input
            id="confirmActionInput"
            type="text"
            [value]="value()"
            (input)="onInput($event)"
            [attr.aria-required]="data.inputRequired ? 'true' : null"
            class="mt-1 w-full rounded border border-slate-300 px-3 py-2 text-sm text-slate-900"
          />
        </div>
      }
    </mat-dialog-content>
    <mat-dialog-actions align="end">
      <button mat-button type="button" (click)="close(false)">Annuler</button>
      <button
        mat-flat-button
        [color]="data.destructive ? 'warn' : 'primary'"
        type="button"
        [disabled]="!canConfirm()"
        (click)="close(true)"
      >
        {{ data.confirmLabel }}
      </button>
    </mat-dialog-actions>
  `,
})
export class ConfirmActionDialogComponent {
  protected readonly data = inject<ConfirmActionDialogData>(MAT_DIALOG_DATA);
  private readonly dialogRef = inject(
    MatDialogRef<ConfirmActionDialogComponent, ConfirmActionDialogResult>,
  );

  protected readonly value = signal(this.data.inputInitialValue ?? '');
  protected readonly canConfirm = computed(
    () => !this.data.inputRequired || this.value().trim().length > 0,
  );

  protected onInput(event: Event): void {
    this.value.set((event.target as HTMLInputElement).value);
  }

  protected close(confirmed: boolean): void {
    this.dialogRef.close({ confirmed, value: this.value().trim() });
  }
}

import { Component, inject } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { MAT_DIALOG_DATA, MatDialogModule } from '@angular/material/dialog';

@Component({
  selector: 'gelyan-order-contract-dialog',
  imports: [MatButtonModule, MatDialogModule],
  template: `
    <h2 mat-dialog-title>Instantané contractuel</h2>
    <!-- Scrollable at narrow widths: keyboard users must be able to reach and scroll it (WCAG 2.1.1). -->
    <mat-dialog-content tabindex="0" role="region" aria-label="Détail de l'instantané contractuel">
      <dl class="space-y-2">
        @for (field of fields; track $index) {
          <div class="grid gap-1 border-b border-line py-2 sm:grid-cols-2">
            <dt class="font-semibold">{{ field.label }}</dt>
            <dd class="wrap-anywhere">{{ field.value }}</dd>
          </div>
        }
      </dl>
    </mat-dialog-content>
    <mat-dialog-actions align="end"
      ><button matButton type="button" mat-dialog-close>Fermer</button></mat-dialog-actions
    >
  `,
})
export class OrderContractDialogComponent {
  protected readonly fields = inject<readonly { label: string; value: string }[]>(MAT_DIALOG_DATA);
}

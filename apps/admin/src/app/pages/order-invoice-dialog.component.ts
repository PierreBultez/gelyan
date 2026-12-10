import { HttpErrorResponse } from '@angular/common/http';
import { Component, inject, signal } from '@angular/core';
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
import { MatSnackBar } from '@angular/material/snack-bar';
import {
  type InvoiceItemInputDto,
  type IssueAdminInvoiceRequestDto,
  GelyanAPIService,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { normalizeAdminDecimal } from '../core/admin-decimal';
import { translateAdminApiError } from '../core/admin-error';

export interface InvoiceableLine {
  readonly order_item_id: string;
  readonly product_name: string;
  readonly sku: string;
  readonly product_type: string;
  readonly qty_remaining: string;
}

export interface OrderInvoiceDialogData {
  readonly orderId: string;
  readonly lines: readonly InvoiceableLine[];
}

/**
 * « Émettre une facture » dialog (spec §10.1): full invoice (empty quantities) or partial, with
 * the shipping charge included on the final invoice.
 */
@Component({
  selector: 'gelyan-admin-order-invoice-dialog',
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
  ],
  template: `
    <h2 mat-dialog-title>Émettre une facture</h2>
    <mat-dialog-content class="space-y-4 pt-2">
      <p class="text-sm text-text-muted">
        La facture est immuable dès son émission et un PDF Factur-X est généré en arrière-plan.
        Laissez les quantités vides pour facturer toutes les quantités restantes.
      </p>
      <form [formRoot]="invoiceForm" id="invoiceForm" (ngSubmit)="submit()">
        <fieldset class="space-y-2">
          <legend class="text-xs font-semibold tracking-wide text-text-muted uppercase">
            Articles à facturer
          </legend>
          @for (line of data.lines; track line.order_item_id; let i = $index) {
            <div class="flex flex-wrap items-center gap-3 rounded-md border border-line p-3">
              <div class="min-w-0 flex-1 basis-52">
                <p class="text-sm font-medium">{{ line.product_name }}</p>
                <p class="font-mono text-xs text-text-muted">
                  {{ line.sku }} · {{ line.qty_remaining }} à facturer
                  @if (line.product_type === 'virtual') {
                    · <em>Article virtuel</em>
                  }
                </p>
              </div>
              <mat-form-field appearance="outline" subscriptSizing="dynamic" class="w-28">
                <mat-label>Quantité</mat-label>
                <input
                  matInput
                  type="text"
                  inputmode="decimal"
                  [attr.aria-label]="'Quantité à facturer pour ' + line.product_name"
                  [formField]="invoiceForm.lines[i].qty"
                />
              </mat-form-field>
            </div>
          }
        </fieldset>
        <mat-checkbox [formField]="invoiceForm.includeShipping" data-testid="include-shipping">
          Inclure les frais de port sur cette facture
        </mat-checkbox>
        <mat-form-field appearance="outline" subscriptSizing="dynamic" class="block">
          <mat-label>Note imprimée sur la facture (optionnelle)</mat-label>
          <textarea matInput rows="2" [formField]="invoiceForm.notes"></textarea>
        </mat-form-field>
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
        form="invoiceForm"
        [disabled]="invoiceForm().invalid() || busy()"
        (click)="submit()"
        data-testid="issue-invoice-submit"
      >
        Émettre la facture
      </button>
    </mat-dialog-actions>
  `,
})
export class OrderInvoiceDialogComponent {
  protected readonly data = inject<OrderInvoiceDialogData>(MAT_DIALOG_DATA);
  private readonly dialogRef = inject(MatDialogRef<OrderInvoiceDialogComponent, boolean>);
  private readonly api = inject(GelyanAPIService);
  private readonly snackbar = inject(MatSnackBar);

  protected readonly busy = signal(false);
  protected readonly error = signal<string | null>(null);

  private readonly model = signal({
    lines: this.data.lines.map((line) => ({ order_item_id: line.order_item_id, qty: '' })),
    includeShipping: true,
    notes: '',
  });

  protected readonly invoiceForm = form(this.model, (path) => {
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
    if (this.busy() || this.invoiceForm().invalid()) return;
    const values = this.model();
    const items: InvoiceItemInputDto[] = [];
    for (let i = 0; i < values.lines.length; i++) {
      const raw = values.lines[i].qty.trim();
      if (!raw) continue;
      const qty = normalizeAdminDecimal(raw, { maxFractionDigits: 4 });
      if (qty === null) return;
      if (Number(qty) > Number(this.data.lines[i].qty_remaining)) {
        this.error.set(
          `La quantité pour ${this.data.lines[i].product_name} dépasse les ${this.data.lines[i].qty_remaining} à facturer.`,
        );
        return;
      }
      items.push({ order_item_id: values.lines[i].order_item_id, qty });
    }
    const payload: IssueAdminInvoiceRequestDto = {
      items: items.length ? items : null,
      include_shipping: values.includeShipping,
      notes: values.notes.trim() || null,
    };
    this.busy.set(true);
    this.error.set(null);
    try {
      await firstValueFrom(this.api.issueAdminOrderInvoice(this.data.orderId, payload));
      this.dialogRef.close(true);
    } catch (error) {
      const message =
        error instanceof HttpErrorResponse && error.status === 403
          ? 'Votre rôle ne permet pas cette action.'
          : translateAdminApiError(error, 'Impossible d’émettre cette facture.');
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

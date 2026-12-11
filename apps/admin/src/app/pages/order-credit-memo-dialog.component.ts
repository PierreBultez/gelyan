import { HttpErrorResponse } from '@angular/common/http';
import { Component, computed, inject, signal } from '@angular/core';
import { FormField, FormRoot, applyEach, form, required, validate } from '@angular/forms/signals';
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
import { MatRadioModule } from '@angular/material/radio';
import { MatSelectModule } from '@angular/material/select';
import { MatSnackBar } from '@angular/material/snack-bar';
import {
  type AdminInvoiceDetailDto,
  type AdminOrderDetailDto,
  type CreateAdminCreditMemoRequestDto,
  type CreditMemoItemInputDto,
  type RefundModeDto,
  GelyanAPIService,
  listAdminTaxClassesResource,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { normalizeAdminDecimal } from '../core/admin-decimal';
import { translateAdminApiError } from '../core/admin-error';

export interface OrderCreditMemoDialogData {
  readonly orderId: string;
  readonly withdrawalId?: string | null;
  readonly order: AdminOrderDetailDto;
  readonly invoices: readonly AdminInvoiceDetailDto[];
}

interface CreditLineModel {
  readonly order_item_id: string;
  qty: string;
  returnToStock: boolean;
}

/**
 * « Créer un avoir » dialog (spec §10.1): parent invoice selector, quantities per line with
 * « Remettre en stock » (physical items only), shipping refund, optional signed adjustment with
 * label + VAT class, `online` (Stripe) vs `offline` (virement) refund mode, and a live summary.
 * Money is never computed here: the summary lists quantities and the raw entered amounts.
 */
@Component({
  selector: 'gelyan-admin-order-credit-memo-dialog',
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
    MatRadioModule,
    MatSelectModule,
  ],
  template: `
    <h2 mat-dialog-title>Créer un avoir</h2>
    <mat-dialog-content class="space-y-4 pt-2">
      <p class="text-sm text-text-muted">
        L'avoir est immuable dès son émission et un PDF Factur-X (note de crédit) est généré en
        arrière-plan.
      </p>
      <form [formRoot]="creditForm" id="creditForm" (ngSubmit)="submit()">
        <mat-form-field appearance="outline" subscriptSizing="dynamic" class="block">
          <mat-label>Facture concernée</mat-label>
          <mat-select
            [value]="model().invoiceId"
            (selectionChange)="selectInvoice($event.value)"
            data-testid="invoice-select"
          >
            @for (invoice of data.invoices; track invoice.id) {
              <mat-option [value]="invoice.id">
                {{ invoice.invoice_number }} · {{ invoice.grand_total_display }}
              </mat-option>
            }
          </mat-select>
        </mat-form-field>

        <fieldset class="space-y-2">
          <legend class="text-xs font-semibold tracking-wide text-text-muted uppercase">
            Lignes à rembourser
          </legend>
          @for (line of creditableLines(); track line; let i = $index) {
            <div class="flex flex-wrap items-center gap-3 rounded-md border border-line p-3">
              <div class="min-w-0 flex-1 basis-52">
                <p class="text-sm font-medium">{{ line.product_name }}</p>
                <p class="font-mono text-xs text-text-muted">
                  {{ line.sku }} · {{ line.qty_remaining }} remboursable(s)
                  @if (line.product_type === 'virtual') {
                    · <em>Article virtuel — non remis en stock</em>
                  }
                </p>
              </div>
              <mat-form-field appearance="outline" subscriptSizing="dynamic" class="w-28">
                <mat-label>Quantité</mat-label>
                <input
                  matInput
                  type="text"
                  inputmode="decimal"
                  [attr.aria-label]="'Quantité à rembourser pour ' + line.product_name"
                  [formField]="creditForm.lines[i].qty"
                />
                <mat-error>
                  @for (issue of creditForm.lines[i].qty().errors(); track issue.kind) {
                    {{ issue.message }}
                  }
                </mat-error>
              </mat-form-field>
              @if (line.product_type && line.product_type !== 'virtual') {
                <mat-checkbox [formField]="creditForm.lines[i].returnToStock">
                  Remettre en stock
                </mat-checkbox>
              }
            </div>
          } @empty {
            <p class="text-sm text-text-muted">Aucune quantité à rembourser sur cette facture.</p>
          }
        </fieldset>

        <mat-form-field appearance="outline" subscriptSizing="dynamic" class="block w-full">
          <mat-label>Remboursement des frais de port HT (0 par défaut)</mat-label>
          <input
            matInput
            type="text"
            inputmode="decimal"
            [formField]="creditForm.shippingRefund"
          />
        </mat-form-field>

        <fieldset class="space-y-3 rounded-md border border-line p-3">
          <legend class="text-xs font-semibold tracking-wide text-text-muted uppercase">
            Ajustement (optionnel)
          </legend>
          <mat-checkbox [formField]="creditForm.adjustmentEnabled" data-testid="adjustment-enabled">
            Ajouter un ajustement positif (geste commercial) ou négatif (frais conservés)
          </mat-checkbox>
          @if (model().adjustmentEnabled) {
            <div class="grid gap-3 sm:grid-cols-3">
              <mat-form-field appearance="outline" subscriptSizing="dynamic">
                <mat-label>Montant HT (+ ou −)</mat-label>
                <input
                  matInput
                  type="text"
                  inputmode="decimal"
                  [formField]="creditForm.adjustmentAmount"
                />
              </mat-form-field>
              <mat-form-field appearance="outline" subscriptSizing="dynamic" class="sm:col-span-2">
                <mat-label>Libellé de l'ajustement</mat-label>
                <input matInput type="text" [formField]="creditForm.adjustmentLabel" />
              </mat-form-field>
              <mat-form-field appearance="outline" subscriptSizing="dynamic" class="sm:col-span-3">
                <mat-label>Classe de TVA de l'ajustement</mat-label>
                <mat-select [formField]="creditForm.adjustmentTaxClassId">
                  @for (taxClass of productTaxClasses(); track taxClass.id) {
                    <mat-option [value]="taxClass.id">{{ taxClass.name }}</mat-option>
                  }
                </mat-select>
              </mat-form-field>
            </div>
          }
        </fieldset>

        <fieldset class="space-y-2">
          <legend class="text-xs font-semibold tracking-wide text-text-muted uppercase">
            Mode de remboursement
          </legend>
          <mat-radio-group
            [formField]="creditForm.refundMode"
            aria-label="Mode de remboursement"
            class="flex flex-col gap-1"
          >
            <mat-radio-button value="online" data-testid="refund-online" [disabled]="!supportsOnlineRefund">
              En ligne (Stripe) — remboursement automatique sur le paiement d'origine
            </mat-radio-button>
            <mat-radio-button value="offline" data-testid="refund-offline">
              Hors ligne (virement) — à confirmer manuellement une fois le virement effectué
            </mat-radio-button>
          </mat-radio-group>
          @if (model().refundMode === 'offline') {
            <mat-checkbox [formField]="creditForm.offlineSettled">
              Le virement de remboursement a déjà été effectué
            </mat-checkbox>
            @if (model().offlineSettled) {
              <mat-form-field appearance="outline" subscriptSizing="dynamic" class="block">
                <mat-label>Référence bancaire (optionnelle)</mat-label>
                <input matInput type="text" [formField]="creditForm.bankReference" />
              </mat-form-field>
            }
          }
        </fieldset>

        <mat-form-field appearance="outline" subscriptSizing="dynamic" class="block">
          <mat-label>Motif de l'avoir (optionnel)</mat-label>
          <textarea matInput rows="2" [formField]="creditForm.reason"></textarea>
        </mat-form-field>

        <aside
          class="rounded-md bg-surface-2 p-3 text-sm"
          aria-label="Récapitulatif de l'avoir"
          data-testid="credit-memo-summary"
        >
          <h3 class="font-semibold">Récapitulatif</h3>
          <ul class="mt-1 space-y-1 text-text-muted">
            <li>Facture : {{ summary().invoice }}</li>
            <li>Quantité totale à rembourser : {{ summary().totalQty }}</li>
            <li>Lignes remises en stock : {{ summary().restocked }}</li>
            <li>Frais de port remboursés (HT) : {{ summary().shippingRefund }}</li>
            <li>
              Ajustement : {{ summary().adjustment }}
              @if (summary().adjustmentLabel) {
                ({{ summary().adjustmentLabel }})
              }
            </li>
            <li>Mode de remboursement : {{ summary().mode }}</li>
            @if (model().refundMode === 'offline' && model().offlineSettled) {
              <li>Virement déjà effectué</li>
            }
          </ul>
        </aside>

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
        form="creditForm"
        [disabled]="creditForm().invalid() || busy() || !hasContent()"
        (click)="submit()"
        data-testid="create-credit-memo-submit"
      >
        Émettre l'avoir
      </button>
    </mat-dialog-actions>
  `,
})
export class OrderCreditMemoDialogComponent {
  protected readonly data = inject<OrderCreditMemoDialogData>(MAT_DIALOG_DATA);
  private readonly dialogRef = inject(MatDialogRef<OrderCreditMemoDialogComponent, boolean>);
  private readonly api = inject(GelyanAPIService);
  private readonly snackbar = inject(MatSnackBar);

  private readonly taxClasses = listAdminTaxClassesResource();
  protected readonly productTaxClasses = computed(() => {
    const response = this.taxClasses.hasValue() ? this.taxClasses.value() : null;
    return (response?.items ?? []).filter((taxClass) => taxClass.class_type === 'product');
  });

  protected readonly busy = signal(false);
  protected readonly error = signal<string | null>(null);

  protected readonly supportsOnlineRefund = this.capturedProvider() === 'stripe';

  protected readonly model = signal({
    invoiceId: this.data.invoices[0]?.id ?? '',
    lines: [] as CreditLineModel[],
    shippingRefund: '',
    adjustmentEnabled: false,
    adjustmentAmount: '',
    adjustmentLabel: '',
    adjustmentTaxClassId: '',
    refundMode: (this.supportsOnlineRefund ? 'online' : 'offline') as RefundModeDto,
    offlineSettled: false,
    bankReference: '',
    reason: '',
  });

  private readonly orderItems = new Map(this.data.order.items.map((item) => [item.id, item]));
  private readonly creditableByInvoice = new Map(this.data.invoices.map((invoice) => [
    invoice.id,
    invoice.items
      .filter((item) => Number(item.qty_creditable) > 0)
      .map((item) => ({
        order_item_id: item.order_item_id,
        product_name: item.product_name,
        sku: item.sku,
        product_type: this.orderItems.get(item.order_item_id)?.product_type,
        qty_remaining: item.qty_creditable,
      })),
  ]));
  protected readonly creditableLines = computed(
    () => this.creditableByInvoice.get(this.model().invoiceId) ?? [],
  );

  protected readonly creditForm = form(this.model, (path) => {
    required(path.invoiceId);
    validate(path.refundMode, ({ value }) =>
      value() === 'online' && !this.supportsOnlineRefund
        ? { kind: 'refundMode', message: 'Ce paiement doit être remboursé hors ligne.' }
        : null,
    );
    applyEach(path.lines, (linePath) => {
      validate(linePath.qty, ({ value, valueOf }) => {
        const raw = value().trim();
        if (!raw) return null;
        const normalized = normalizeAdminDecimal(raw, { maxFractionDigits: 4 });
        if (normalized === null || Number(normalized) <= 0) {
          return { kind: 'quantity', message: 'Saisissez une quantité strictement positive.' };
        }
        const line = this.creditableLines().find(
          (item) => item.order_item_id === valueOf(linePath.order_item_id),
        );
        if (!line || Number(normalized) > Number(line.qty_remaining)) {
          return { kind: 'quantityLimit', message: 'La quantité remboursable est dépassée.' };
        }
        return null;
      });
    });
    validate(path.shippingRefund, ({ value }) => {
      const raw = value().trim();
      if (!raw) return null;
      const normalized = normalizeAdminDecimal(raw, { maxFractionDigits: 2 });
      return normalized === null || Number(normalized) < 0
        ? { kind: 'decimal', message: 'Saisissez un montant HT valide (zéro ou positif).' }
        : null;
    });
    validate(path.adjustmentAmount, ({ value }) => {
      if (!this.model().adjustmentEnabled) return null;
      const raw = value().trim();
      if (!raw) return null;
      const normalized = normalizeAdminDecimal(raw, { allowSign: true, maxFractionDigits: 2 });
      return normalized === null || Number(normalized) === 0
        ? { kind: 'decimal', message: 'Saisissez un montant non nul (positif ou négatif).' }
        : null;
    });
    validate(path.adjustmentLabel, ({ value }) => {
      if (!this.model().adjustmentEnabled) return null;
      return value().trim() ? null : { kind: 'required', message: 'Le libellé est obligatoire.' };
    });
  });

  constructor() {
    this.selectInvoice(this.model().invoiceId);
  }

  protected selectInvoice(invoiceId: string): void {
    this.creditForm().reset({
      ...this.model(),
      invoiceId,
      lines: (this.creditableByInvoice.get(invoiceId) ?? []).map((line) => ({
        order_item_id: line.order_item_id,
        qty: '',
        returnToStock: false,
      })),
      shippingRefund: '',
      adjustmentEnabled: false,
      adjustmentAmount: '',
      adjustmentLabel: '',
      adjustmentTaxClassId: '',
      offlineSettled: false,
      bankReference: '',
    });
    this.error.set(null);
  }

  private capturedProvider(): string | undefined {
    const order = this.data.order;
    const anomalyPayments = new Set(
      order.refunds.filter((refund) => !refund.credit_memo_id).map((refund) => refund.order_payment_id),
    );
    return order.payments.find((payment) =>
      ['captured', 'partially_refunded', 'refunded'].includes(payment.status) &&
      payment.amount_captured.amount === order.total_paid.amount &&
      payment.currency_code === order.total_paid.currency &&
      !anomalyPayments.has(payment.id),
    )?.provider_code;
  }

  protected hasContent(): boolean {
    const model = this.model();
    const qtyLines = model.lines.filter((line) => line.qty.trim()).length;
    const shipping = normalizeAdminDecimal(model.shippingRefund.trim(), { maxFractionDigits: 2 });
    const adjustment =
      model.adjustmentEnabled && model.adjustmentAmount.trim()
        ? normalizeAdminDecimal(model.adjustmentAmount.trim(), {
            allowSign: true,
            maxFractionDigits: 2,
          })
        : null;
    return qtyLines > 0 || (shipping !== null && Number(shipping) > 0) || (adjustment !== null && Number(adjustment) !== 0);
  }

  /** Live summary: quantities and raw entered amounts only — money is never computed here. */
  protected readonly summary = computed(() => {
    const model = this.model();
    const invoice = this.data.invoices.find((candidate) => candidate.id === model.invoiceId);
    let totalQty = 0;
    let restocked = 0;
    for (let i = 0; i < model.lines.length; i++) {
      const raw = model.lines[i].qty.trim();
      if (!raw) continue;
      const normalized = normalizeAdminDecimal(raw, { maxFractionDigits: 4 });
      if (normalized !== null) {
        totalQty += Number(normalized);
        if (model.lines[i].returnToStock) restocked += 1;
      }
    }
    const shipping = model.shippingRefund.trim() || '0';
    const adjustment = model.adjustmentEnabled
      ? model.adjustmentAmount.trim() || '0'
      : 'aucun';
    return {
      invoice: invoice ? invoice.invoice_number : '—',
      totalQty: String(totalQty),
      restocked: String(restocked),
      shippingRefund: `${shipping} HT`,
      adjustment,
      adjustmentLabel: model.adjustmentEnabled ? model.adjustmentLabel.trim() : '',
      mode:
        model.refundMode === 'online' ? 'En ligne (Stripe)' : 'Hors ligne (virement)',
    };
  });

  protected async submit(): Promise<void> {
    if (this.busy() || this.creditForm().invalid() || !this.hasContent()) return;
    const values = this.model();
    const items: CreditMemoItemInputDto[] = [];
    for (const [index, item] of values.lines.entries()) {
      const raw = item.qty.trim();
      if (!raw) continue;
      const qty = normalizeAdminDecimal(raw, { maxFractionDigits: 4 });
      if (qty === null) return;
      const line = this.creditableLines()[index];
      items.push({
        order_item_id: item.order_item_id,
        qty,
        return_to_stock: !!line.product_type && line.product_type !== 'virtual' && item.returnToStock,
      });
    }
    const shipping = values.shippingRefund.trim()
      ? normalizeAdminDecimal(values.shippingRefund.trim(), { maxFractionDigits: 2 })
      : '0';
    const payload: CreateAdminCreditMemoRequestDto = {
      invoice_id: values.invoiceId,
      ...(this.data.withdrawalId ? { withdrawal_id: this.data.withdrawalId } : {}),
      items,
      shipping_refund_excl_tax: shipping,
      refund_mode: values.refundMode,
      ...(values.refundMode === 'offline' && values.offlineSettled
        ? { mark_offline_settled: true, bank_reference: values.bankReference.trim() || null }
        : {}),
      reason: values.reason.trim() || null,
      adjustment:
        values.adjustmentEnabled && values.adjustmentAmount.trim()
          ? {
              amount_excl_tax: normalizeAdminDecimal(values.adjustmentAmount.trim(), {
                allowSign: true,
                maxFractionDigits: 2,
              })!,
              label: values.adjustmentLabel.trim(),
              tax_class_id: values.adjustmentTaxClassId || null,
            }
          : null,
    };
    this.busy.set(true);
    this.error.set(null);
    try {
      await firstValueFrom(this.api.createAdminOrderCreditMemo(this.data.orderId, payload));
      this.dialogRef.close(true);
    } catch (error) {
      const message =
        error instanceof HttpErrorResponse && error.status === 403
          ? 'Votre rôle ne permet pas cette action.'
          : translateAdminApiError(error, 'Impossible d’émettre cet avoir.');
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

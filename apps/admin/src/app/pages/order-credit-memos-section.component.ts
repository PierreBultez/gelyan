import { HttpErrorResponse } from '@angular/common/http';
import { Component, computed, inject, input, output, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { MatDialog, MatDialogModule } from '@angular/material/dialog';
import { MatSnackBar } from '@angular/material/snack-bar';
import {
  type AdminCreditMemoDetailDto,
  type AdminOrderDetailDto,
  GelyanAPIService,
  listAdminOrderCreditMemosResource,
  listAdminOrderInvoicesResource,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { formatAdminDate } from '../core/admin-dates';
import { AdminAuthService } from '../core/admin-auth.service';
import { pdfReadinessLabel, refundStatusLabel } from '../core/admin-status-labels';
import { AdminPdfDownloadService } from '../core/admin-pdf-download.service';
import { translateAdminApiError } from '../core/admin-error';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminIconComponent } from '../ui/admin-icon.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';
import {
  ConfirmActionDialogComponent,
  type ConfirmActionDialogResult,
} from './confirm-action-dialog.component';
import { OrderCreditMemoDialogComponent } from './order-credit-memo-dialog.component';

/**
 * « Avoirs & Remboursements » panel of the order detail (spec §10.1): issued credit memos with
 * number, parent invoice, `grand_total_display`, `payment_refunds` badge (« Remboursé »,
 * « En attente », « Échec »), confirm/retry refund actions and the Credit Note PDF download.
 */
@Component({
  selector: 'gelyan-admin-order-credit-memos-section',
  imports: [
    MatButtonModule,
    MatDialogModule,
    AdminAlertComponent,
    AdminIconComponent,
    AdminStatusBadgeComponent,
  ],
  template: `
    <section
      id="order-credit-memos-panel"
      class="rounded-lg border border-line bg-surface"
      aria-labelledby="order-credit-memos-heading"
    >
      <div class="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
        <h2 id="order-credit-memos-heading" class="font-semibold">Avoirs &amp; Remboursements</h2>
        @if (canCreate()) {
          <button
            matButton="filled"
            type="button"
            [disabled]="busy()"
            (click)="openCreateDialog()"
            data-testid="create-credit-memo-button"
          >
            Créer un avoir
          </button>
        }
      </div>
      @if (error(); as message) {
        <div class="px-4 pb-4">
          <gelyan-admin-alert family="danger">{{ message }}</gelyan-admin-alert>
        </div>
      }
      @if (creditMemos(); as memos) {
        @if (memos.length) {
          <ul class="divide-y divide-line border-t border-line">
            @for (memo of memos; track memo.id) {
              @let pdf = pdfLabel(memo.pdf_ready);
              @let refund = memo.refund ? refundLabel(memo.refund.status) : null;
              <li
                class="flex flex-wrap items-center justify-between gap-3 p-4"
                [id]="'credit-memo-' + memo.id"
                [attr.data-credit-memo]="memo.credit_memo_number"
              >
                <div class="min-w-0 space-y-1 text-sm">
                  <div class="flex flex-wrap items-center gap-2">
                    <strong class="font-mono">{{ memo.credit_memo_number }}</strong>
                    @if (refund; as status) {
                      <gelyan-admin-status-badge [label]="status.label" [family]="status.family" />
                    }
                    <gelyan-admin-status-badge [label]="pdf.label" [family]="pdf.family" />
                  </div>
                  <p class="text-text-muted">
                    Émis le {{ date(memo.issued_at) }} · facture
                    <span class="font-mono">{{ memo.invoice_number }}</span> ·
                    <span class="tabular-nums">{{ memo.grand_total_display }}</span>
                  </p>
                </div>
                <div class="flex flex-wrap gap-2">
                  @if (canConfirmRefund(memo)) {
                    <button
                      matButton="outlined"
                      type="button"
                      [disabled]="busy()"
                      (click)="confirmRefund(memo)"
                    >
                      Confirmer le remboursement
                    </button>
                  }
                  @if (canRetryRefund(memo)) {
                    <button
                      matButton="outlined"
                      type="button"
                      [disabled]="busy()"
                      (click)="retryRefund(memo)"
                    >
                      Réessayer
                    </button>
                  }
                  <button
                    matButton="outlined"
                    type="button"
                    [disabled]="busy()"
                    [attr.data-pdf-button]="memo.credit_memo_number"
                    (click)="downloadPdf(memo)"
                  >
                    <gelyan-admin-icon name="receipt" /> Télécharger l'avoir (PDF)
                  </button>
                </div>
              </li>
            }
          </ul>
        } @else {
          <p class="border-t border-line px-4 py-4 text-sm text-text-muted">
            Aucun avoir émis pour le moment.
          </p>
        }
      }
    </section>
  `,
})
export class OrderCreditMemosSectionComponent {
  readonly orderId = input.required<string>();
  readonly withdrawalId = input<string | null>(null);
  readonly order = input.required<AdminOrderDetailDto>();
  readonly changed = output<void>();

  private readonly api = inject(GelyanAPIService);
  private readonly auth = inject(AdminAuthService);
  private readonly dialog = inject(MatDialog);
  private readonly snackbar = inject(MatSnackBar);
  private readonly pdf = inject(AdminPdfDownloadService);

  protected readonly memosResource = listAdminOrderCreditMemosResource(this.orderId);
  protected readonly creditMemos = computed(() =>
    this.memosResource.hasValue() ? this.memosResource.value().items : null,
  );
  private readonly invoicesResource = listAdminOrderInvoicesResource(this.orderId);
  protected readonly invoices = computed(() =>
    this.invoicesResource.hasValue() ? this.invoicesResource.value().items : [],
  );
  protected readonly busy = signal(false);
  protected readonly error = signal<string | null>(null);

  protected readonly pdfLabel = pdfReadinessLabel;
  protected readonly refundLabel = refundStatusLabel;
  protected readonly date = formatAdminDate;

  refreshInvoices(): void {
    this.invoicesResource.reload();
  }

  protected canCreate(): boolean {
    const order = this.order();
    return (
      this.auth.canWritePayments() &&
      ['confirmed', 'completed'].includes(order.order_status) &&
      ['paid', 'partially_refunded', 'refunded'].includes(order.payment_status) &&
      !this.invoicesResource.isLoading() &&
      this.invoices().length > 0
    );
  }

  protected canConfirmRefund(memo: AdminCreditMemoDetailDto): boolean {
    return this.auth.canWritePayments() && memo.refund?.status === 'pending' && memo.refund.refund_mode === 'offline';
  }

  protected canRetryRefund(memo: AdminCreditMemoDetailDto): boolean {
    return this.auth.canWritePayments() && memo.refund?.status === 'failed' && memo.refund.refund_mode === 'online';
  }

  protected openCreateDialog(): void {
    if (!this.canCreate()) return;
    const ref = this.dialog.open(OrderCreditMemoDialogComponent, {
      data: {
        orderId: this.orderId(),
        withdrawalId: this.withdrawalId(),
        order: this.order(),
        invoices: this.invoices(),
      },
      width: '820px',
      maxWidth: 'calc(100vw - 32px)',
      autoFocus: 'first-tabbable',
      restoreFocus: true,
    });
    ref.afterClosed().subscribe((created) => {
      if (created) {
        this.snackbar.open('Avoir émis. Le PDF Factur-X est généré en arrière-plan.', 'Fermer', {
          duration: 4000,
        });
        this.reload();
      }
    });
  }

  protected async confirmRefund(memo: AdminCreditMemoDetailDto): Promise<void> {
    if (!this.canConfirmRefund(memo) || !memo.refund) return;
    const ref = this.dialog.open<
      ConfirmActionDialogComponent,
      { title: string; message: string; confirmLabel: string; inputLabel: string },
      ConfirmActionDialogResult
    >(ConfirmActionDialogComponent, {
      data: {
        title: `Confirmer le remboursement de l'avoir ${memo.credit_memo_number} ?`,
        message: `Confirmez que le remboursement de ${memo.grand_total_display} a bien été effectué (virement). Cette confirmation est définitive.`,
        confirmLabel: 'Confirmer le remboursement',
        inputLabel: 'Référence bancaire (optionnelle)',
      },
      width: '480px',
      autoFocus: '#confirmActionInput',
      restoreFocus: true,
    });
    const result = await firstValueFrom(ref.afterClosed());
    if (!result?.confirmed) return;
    await this.run(
      () =>
        firstValueFrom(
          this.api.confirmAdminPaymentRefund(memo.refund!.id, {
            bank_reference: result.value || null,
            comment: 'Remboursement confirmé depuis la fiche commande',
          }),
        ),
      'Remboursement confirmé.',
      'Impossible de confirmer ce remboursement.',
    );
  }

  protected async retryRefund(memo: AdminCreditMemoDetailDto): Promise<void> {
    if (!this.canRetryRefund(memo) || !memo.refund) return;
    await this.run(
      () => firstValueFrom(this.api.retryAdminPaymentRefund(memo.refund!.id)),
      'Le remboursement en ligne est relancé.',
      'Impossible de relancer ce remboursement.',
    );
  }

  protected async downloadPdf(memo: AdminCreditMemoDetailDto): Promise<void> {
    if (this.busy()) return;
    this.busy.set(true);
    try {
      await this.pdf.downloadCreditMemoPdf(memo, () => {
        this.snackbar.open(
          "Le PDF de l'avoir est encore en cours de génération. Réessayez dans quelques secondes.",
          'Fermer',
          { duration: 5000 },
        );
        this.memosResource.reload();
      });
    } catch (error) {
      const message =
        error instanceof HttpErrorResponse && error.status === 403
          ? 'Votre rôle ne permet pas ce téléchargement.'
          : "Impossible de télécharger ce PDF pour le moment.";
      this.error.set(message);
      this.snackbar.open(message, 'Fermer', { duration: 5000 });
    } finally {
      this.busy.set(false);
    }
  }

  private reload(): void {
    this.memosResource.reload();
    this.refreshInvoices();
    this.changed.emit();
  }

  private async run(
    action: () => Promise<unknown>,
    success: string,
    fallback: string,
  ): Promise<boolean> {
    if (this.busy()) return false;
    this.busy.set(true);
    this.error.set(null);
    try {
      await action();
      this.snackbar.open(success, 'Fermer', { duration: 3000 });
      this.reload();
      return true;
    } catch (error) {
      const message =
        error instanceof HttpErrorResponse && error.status === 403
          ? 'Votre rôle ne permet pas cette action.'
          : translateAdminApiError(error, fallback);
      this.error.set(message);
      this.snackbar.open(message, 'Fermer', { duration: 5000 });
      return false;
    } finally {
      this.busy.set(false);
    }
  }
}

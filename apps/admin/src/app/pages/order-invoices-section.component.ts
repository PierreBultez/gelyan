import { HttpErrorResponse } from '@angular/common/http';
import { Component, computed, inject, input, output, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { MatDialog, MatDialogModule } from '@angular/material/dialog';
import { MatSnackBar } from '@angular/material/snack-bar';
import {
  type AdminInvoiceDetailDto,
  type AdminOrderDetailDto,
  listAdminOrderInvoicesResource,
} from '@gelyan/sdk-angular';

import { formatAdminDate } from '../core/admin-dates';
import { AdminAuthService } from '../core/admin-auth.service';
import { pdfReadinessLabel } from '../core/admin-status-labels';
import { AdminPdfDownloadService } from '../core/admin-pdf-download.service';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminIconComponent } from '../ui/admin-icon.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';
import { OrderInvoiceDialogComponent, type InvoiceableLine } from './order-invoice-dialog.component';

/**
 * « Factures » panel of the order detail (spec §10.1): issued invoices with number, `fr-FR` date,
 * `grand_total_display`, PDF Factur-X readiness badge and download button, plus the
 * « Émettre une facture » dialog while uninvoiced quantities remain.
 */
@Component({
  selector: 'gelyan-admin-order-invoices-section',
  imports: [
    MatButtonModule,
    MatDialogModule,
    AdminAlertComponent,
    AdminIconComponent,
    AdminStatusBadgeComponent,
  ],
  template: `
    <section
      id="order-invoices-panel"
      class="rounded-lg border border-line bg-surface"
      aria-labelledby="order-invoices-heading"
    >
      <div class="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
        <h2 id="order-invoices-heading" class="font-semibold">Factures</h2>
        @if (canIssue()) {
          <button
            matButton="filled"
            type="button"
            [disabled]="busy()"
            (click)="openIssueDialog()"
            data-testid="issue-invoice-button"
          >
            Émettre une facture
          </button>
        }
      </div>
      @if (error(); as message) {
        <div class="px-4 pb-4">
          <gelyan-admin-alert family="danger">{{ message }}</gelyan-admin-alert>
        </div>
      }
      @if (invoices(); as invoices) {
        @if (invoices.length) {
          <ul class="divide-y divide-line border-t border-line">
            @for (invoice of invoices; track invoice.id) {
              @let pdf = pdfLabel(invoice.pdf_ready);
              <li
                class="flex flex-wrap items-center justify-between gap-3 p-4"
                [attr.data-invoice]="invoice.invoice_number"
              >
                <div class="min-w-0 space-y-1 text-sm">
                  <div class="flex flex-wrap items-center gap-2">
                    <strong class="font-mono">{{ invoice.invoice_number }}</strong>
                    <gelyan-admin-status-badge [label]="pdf.label" [family]="pdf.family" />
                  </div>
                  <p class="text-text-muted">
                    Émise le {{ date(invoice.issued_at) }} ·
                    <span class="tabular-nums">{{ invoice.grand_total_display }}</span>
                  </p>
                </div>
                <button
                  matButton="outlined"
                  type="button"
                  [disabled]="busy()"
                  [attr.data-pdf-button]="invoice.invoice_number"
                  (click)="downloadPdf(invoice)"
                >
                  <gelyan-admin-icon name="invoice" /> Télécharger Factur-X (PDF)
                </button>
              </li>
            }
          </ul>
        } @else {
          <p class="border-t border-line px-4 py-4 text-sm text-text-muted">
            Aucune facture émise pour le moment.
          </p>
        }
      }
    </section>
  `,
})
export class OrderInvoicesSectionComponent {
  readonly orderId = input.required<string>();
  readonly order = input.required<AdminOrderDetailDto>();
  readonly changed = output<void>();

  private readonly dialog = inject(MatDialog);
  private readonly auth = inject(AdminAuthService);
  private readonly snackbar = inject(MatSnackBar);
  private readonly pdf = inject(AdminPdfDownloadService);

  protected readonly invoicesResource = listAdminOrderInvoicesResource(this.orderId);
  protected readonly invoices = computed(() =>
    this.invoicesResource.hasValue() ? this.invoicesResource.value().items : null,
  );
  protected readonly busy = signal(false);
  protected readonly error = signal<string | null>(null);

  protected readonly pdfLabel = pdfReadinessLabel;
  protected readonly date = formatAdminDate;

  /** Lines with uninvoiced quantities (physical and virtual, spec §1.2). */
  protected readonly invoiceableLines = computed<InvoiceableLine[]>(() =>
    this.order()
      .items.map((item) => ({
        order_item_id: item.id,
        product_name: item.product_name,
        sku: item.sku,
        product_type: item.product_type,
        qty_remaining: String(
          Math.max(0, Number(item.qty_ordered) - Number(item.qty_canceled) - Number(item.qty_invoiced)),
        ),
      }))
      .filter((line) => Number(line.qty_remaining) > 0),
  );

  protected canIssue(): boolean {
    const order = this.order();
    return (
      this.auth.canWritePayments() &&
      ['confirmed', 'on_hold', 'completed'].includes(order.order_status) &&
      ['paid', 'partially_refunded'].includes(order.payment_status) &&
      this.invoiceableLines().length > 0
    );
  }

  openIssueDialog(): void {
    if (!this.canIssue()) return;
    const ref = this.dialog.open(OrderInvoiceDialogComponent, {
      data: { orderId: this.orderId(), lines: this.invoiceableLines() },
      width: '720px',
      maxWidth: 'calc(100vw - 32px)',
      autoFocus: 'first-tabbable',
      restoreFocus: true,
    });
    ref.afterClosed().subscribe((created) => {
      if (created) {
        this.snackbar.open('Facture émise. Le PDF Factur-X est généré en arrière-plan.', 'Fermer', {
          duration: 4000,
        });
        this.reload();
      }
    });
  }

  protected async downloadPdf(invoice: AdminInvoiceDetailDto): Promise<void> {
    if (this.busy()) return;
    this.busy.set(true);
    try {
      await this.pdf.downloadInvoicePdf(invoice, () => {
        this.snackbar.open(
          'Le PDF Factur-X est encore en cours de génération. Réessayez dans quelques secondes.',
          'Fermer',
          { duration: 5000 },
        );
        this.invoicesResource.reload();
      });
    } catch (error) {
      const message =
        error instanceof HttpErrorResponse && error.status === 403
          ? 'Votre rôle ne permet pas ce téléchargement.'
          : 'Impossible de télécharger ce PDF pour le moment.';
      this.error.set(message);
      this.snackbar.open(message, 'Fermer', { duration: 5000 });
    } finally {
      this.busy.set(false);
    }
  }

  private reload(): void {
    this.invoicesResource.reload();
    this.changed.emit();
  }
}

import { HttpErrorResponse } from '@angular/common/http';
import { DOCUMENT } from '@angular/common';
import { Service, inject } from '@angular/core';
import { type AdminCreditMemoSummaryDto, type AdminInvoiceSummaryDto, GelyanAPIService } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { adminProblemCode } from './admin-error';

export interface PdfDownloadOutcome {
  readonly ok: boolean;
  /** True when the server answered `409 urn:gelyan:error:pdf_not_ready` (worker still rendering). */
  readonly notReady: boolean;
}

/**
 * One-click Factur-X PDF/A-3 download for invoices and credit memos (spec §9.1). The PDF is sealed
 * asynchronously by the worker: while rendering, the API answers `409 pdf_not_ready`, which is
 * surfaced through `onNotReady` (snackbar + list refresh) instead of an error.
 */
@Service()
export class AdminPdfDownloadService {
  private readonly api = inject(GelyanAPIService);
  private readonly document = inject(DOCUMENT);

  async downloadInvoicePdf(
    invoice: Pick<AdminInvoiceSummaryDto, 'id' | 'invoice_number'>,
    onNotReady?: () => void,
  ): Promise<PdfDownloadOutcome> {
    return this.download(
      () => firstValueFrom(this.api.downloadAdminInvoicePdf(invoice.id)),
      `${invoice.invoice_number}.pdf`,
      onNotReady,
    );
  }

  async downloadCreditMemoPdf(
    creditMemo: Pick<AdminCreditMemoSummaryDto, 'id' | 'credit_memo_number'>,
    onNotReady?: () => void,
  ): Promise<PdfDownloadOutcome> {
    return this.download(
      () => firstValueFrom(this.api.downloadAdminCreditMemoPdf(creditMemo.id)),
      `${creditMemo.credit_memo_number}.pdf`,
      onNotReady,
    );
  }

  private async download(
    fetchPdf: () => Promise<Blob>,
    fileName: string,
    onNotReady?: () => void,
  ): Promise<PdfDownloadOutcome> {
    try {
      const blob = await fetchPdf();
      const url = URL.createObjectURL(blob);
      const anchor = this.document.createElement('a');
      anchor.href = url;
      anchor.download = fileName;
      this.document.body.appendChild(anchor);
      try {
        anchor.click();
      } finally {
        anchor.remove();
        setTimeout(() => URL.revokeObjectURL(url), 0);
      }
      return { ok: true, notReady: false };
    } catch (error) {
      if (
        error instanceof HttpErrorResponse &&
        adminProblemCode(error) === 'pdf_not_ready'
      ) {
        onNotReady?.();
        return { ok: false, notReady: true };
      }
      throw error;
    }
  }
}

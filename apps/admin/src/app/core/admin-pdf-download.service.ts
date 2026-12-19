import { DOCUMENT } from '@angular/common';
import { Service, inject } from '@angular/core';
import {
  type AdminCreditMemoSummaryDto,
  type AdminInvoiceSummaryDto,
  type AdminShipmentLabelDto,
  GelyanAPIService,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { adminBlobProblemCode, translateAdminProblemCode } from './admin-error';

export interface PdfDownloadOutcome {
  readonly ok: boolean;
  /** True when the server answered `409 urn:gelyan:error:pdf_not_ready` (worker still rendering). */
  readonly notReady: boolean;
}

export interface LabelDownloadOutcome {
  readonly ok: boolean;
  /** RFC 9457 code read from the response body (`label_not_ready`, `label_file_deleted`, …). */
  readonly code: string | null;
  /** French wording ready to display; `null` on success. */
  readonly message: string | null;
}

const LABEL_DOWNLOAD_FALLBACK = "Impossible de télécharger l’étiquette. Réessayez dans quelques instants.";

/** Safe download filename built from the parcel number, else the label id. */
export function shipmentLabelFileName(
  label: Pick<AdminShipmentLabelDto, 'id' | 'parcel_number'>,
): string {
  const parcel = (label.parcel_number ?? '').replace(/[^0-9A-Za-z_-]/g, '_').slice(0, 64);
  return `${parcel ? `etiquette-${parcel}` : `etiquette-${label.id}`}.pdf`;
}

/**
 * One-click Factur-X PDF/A-3 download for invoices and credit memos (spec §9.1). The PDF is sealed
 * asynchronously by the worker: while rendering, the API answers `409 pdf_not_ready`, which is
 * surfaced through `onNotReady` (snackbar + list refresh) instead of an error.
 *
 * Also downloads carrier shipping labels (P1.4h): the file is digest-checked by the API and a
 * `409` body (`label_not_ready`, `label_file_deleted`, `label_integrity_failed`) arrives as a
 * `Blob`, which is parsed before the French message is chosen.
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

  /**
   * Download a created shipping label PDF. Never throws: a refused download (including a `409`
   * whose problem body arrived as a Blob) resolves with a French message instead.
   */
  async downloadShipmentLabel(
    label: Pick<AdminShipmentLabelDto, 'id' | 'parcel_number'>,
  ): Promise<LabelDownloadOutcome> {
    try {
      const blob = await firstValueFrom(this.api.downloadAdminShipmentLabelFile(label.id));
      this.saveBlob(blob, shipmentLabelFileName(label));
      return { ok: true, code: null, message: null };
    } catch (error) {
      const code = await adminBlobProblemCode(error);
      return {
        ok: false,
        code,
        message: translateAdminProblemCode(code, LABEL_DOWNLOAD_FALLBACK),
      };
    }
  }

  private async download(
    fetchPdf: () => Promise<Blob>,
    fileName: string,
    onNotReady?: () => void,
  ): Promise<PdfDownloadOutcome> {
    try {
      const blob = await fetchPdf();
      this.saveBlob(blob, fileName);
      return { ok: true, notReady: false };
    } catch (error) {
      // A blob download turns the `application/problem+json` body into a Blob: parse it first.
      if ((await adminBlobProblemCode(error)) === 'pdf_not_ready') {
        onNotReady?.();
        return { ok: false, notReady: true };
      }
      throw error;
    }
  }

  private saveBlob(blob: Blob, fileName: string): void {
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
  }
}

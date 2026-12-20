import { HttpErrorResponse } from '@angular/common/http';
import { TestBed } from '@angular/core/testing';
import { GelyanAPIService } from '@gelyan/sdk-angular';
import { of, throwError } from 'rxjs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { AdminPdfDownloadService, shipmentLabelFileName } from './admin-pdf-download.service';

function pdfNotReady(): HttpErrorResponse {
  return new HttpErrorResponse({
    status: 409,
    error: { type: 'urn:gelyan:error:pdf_not_ready', title: 'PDF not ready' },
  });
}

describe('AdminPdfDownloadService', () => {
  let service: AdminPdfDownloadService;
  let api: {
    downloadAdminInvoicePdf: ReturnType<typeof vi.fn>;
    downloadAdminCreditMemoPdf: ReturnType<typeof vi.fn>;
    downloadAdminShipmentLabelFile: ReturnType<typeof vi.fn>;
  };
  let createdUrls: string[];
  let revokedUrls: string[];
  let clicks: number;
  let anchor: HTMLAnchorElement;

  beforeEach(() => {
    vi.useFakeTimers();
    createdUrls = [];
    revokedUrls = [];
    clicks = 0;
    vi.stubGlobal('URL', {
      ...URL,
      createObjectURL: vi.fn((blob: Blob) => {
        createdUrls.push(String(blob.size));
        return 'blob:mock';
      }),
      revokeObjectURL: vi.fn((url: string) => {
        revokedUrls.push(url);
      }),
    });
    anchor = document.createElement('a');
    vi.spyOn(anchor, 'click').mockImplementation(() => {
      clicks += 1;
    });
    vi.spyOn(document, 'createElement').mockImplementation((tag: string) =>
      tag === 'a' ? anchor : document.createElement(tag),
    );
    api = {
      downloadAdminInvoicePdf: vi.fn(),
      downloadAdminCreditMemoPdf: vi.fn(),
      downloadAdminShipmentLabelFile: vi.fn(),
    };
    TestBed.configureTestingModule({
      providers: [{ provide: GelyanAPIService, useValue: api }],
    });
    service = TestBed.inject(AdminPdfDownloadService);
  });

  afterEach(async () => {
    await vi.runOnlyPendingTimersAsync();
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it('downloads the invoice PDF under its document number', async () => {
    api.downloadAdminInvoicePdf.mockReturnValue(of(new Blob(['%PDF-1.7'])));
    const outcome = await service.downloadInvoicePdf({ id: 'inv-1', invoice_number: 'INV-2026-000001' });
    expect(outcome).toEqual({ ok: true, notReady: false });
    expect(api.downloadAdminInvoicePdf).toHaveBeenCalledWith('inv-1');
    expect(anchor.download).toBe('INV-2026-000001.pdf');
    expect(clicks).toBe(1);
    expect(revokedUrls).toEqual([]);
    await vi.runOnlyPendingTimersAsync();
    expect(revokedUrls).toEqual(['blob:mock']);
  });

  it('downloads the credit memo PDF under its document number', async () => {
    api.downloadAdminCreditMemoPdf.mockReturnValue(of(new Blob(['%PDF-1.7'])));
    const outcome = await service.downloadCreditMemoPdf({ id: 'cm-1', credit_memo_number: 'CM-2026-000001' });
    expect(outcome.ok).toBe(true);
    expect(anchor.download).toBe('CM-2026-000001.pdf');
  });

  it('treats 409 pdf_not_ready as a soft state and calls onNotReady without throwing', async () => {
    api.downloadAdminInvoicePdf.mockReturnValue(throwError(() => pdfNotReady()));
    const onNotReady = vi.fn();
    const outcome = await service.downloadInvoicePdf(
      { id: 'inv-2', invoice_number: 'INV-2026-000002' },
      onNotReady,
    );
    expect(outcome).toEqual({ ok: false, notReady: true });
    expect(onNotReady).toHaveBeenCalledOnce();
    expect(clicks).toBe(0);
  });

  it('rethrows unexpected errors without the not-ready path', async () => {
    const failure = new HttpErrorResponse({ status: 500, error: { type: 'urn:gelyan:error:boom' } });
    api.downloadAdminCreditMemoPdf.mockReturnValue(throwError(() => failure));
    const onNotReady = vi.fn();
    await expect(
      service.downloadCreditMemoPdf({ id: 'cm-2', credit_memo_number: 'CM-2026-000002' }, onNotReady),
    ).rejects.toBe(failure);
    expect(onNotReady).not.toHaveBeenCalled();
  });

  it('builds a safe label filename from the parcel number, falling back to the label id', () => {
    expect(shipmentLabelFileName({ id: 'lbl-1', parcel_number: 'MR-998877' })).toBe(
      'etiquette-MR-998877.pdf',
    );
    expect(shipmentLabelFileName({ id: 'lbl-1', parcel_number: null })).toBe('etiquette-lbl-1.pdf');
    expect(shipmentLabelFileName({ id: 'lbl-1', parcel_number: 'XY/123 456' })).toBe(
      'etiquette-XY_123_456.pdf',
    );
  });

  it('downloads a created shipping label PDF under its parcel number', async () => {
    api.downloadAdminShipmentLabelFile.mockReturnValue(of(new Blob(['%PDF-1.7'])));
    const outcome = await service.downloadShipmentLabel({
      id: 'lbl-1',
      parcel_number: 'MR-998877',
    });
    expect(outcome).toEqual({ ok: true, code: null, message: null });
    expect(api.downloadAdminShipmentLabelFile).toHaveBeenCalledWith('lbl-1');
    expect(anchor.download).toBe('etiquette-MR-998877.pdf');
    expect(clicks).toBe(1);
    await vi.runOnlyPendingTimersAsync();
    expect(revokedUrls).toEqual(['blob:mock']);
  });

  it.each([
    ['label_not_ready', 'pas encore prête'],
    ['label_file_deleted', 'supprimé'],
    ['label_integrity_failed', 'altéré'],
  ])(
    'parses a 409 %s whose problem body arrived as a Blob and returns a French message',
    async (code, expected) => {
      const error = new HttpErrorResponse({
        status: 409,
        error: new Blob([JSON.stringify({ type: `urn:gelyan:error:${code}` })], {
          type: 'application/problem+json',
        }),
      });
      api.downloadAdminShipmentLabelFile.mockReturnValue(throwError(() => error));
      const outcome = await service.downloadShipmentLabel({
        id: 'lbl-2',
        parcel_number: null,
      });
      expect(outcome.ok).toBe(false);
      expect(outcome.code).toBe(code);
      expect(outcome.message).toContain(expected);
      expect(outcome.message).not.toContain(code);
      expect(clicks).toBe(0);
    },
  );

  it('resolves an unexpected label download failure with a French fallback instead of throwing', async () => {
    api.downloadAdminShipmentLabelFile.mockReturnValue(
      throwError(
        () =>
          new HttpErrorResponse({
            status: 500,
            error: new Blob([JSON.stringify({ type: 'urn:gelyan:error:boom' })], {
              type: 'application/problem+json',
            }),
          }),
      ),
    );
    const outcome = await service.downloadShipmentLabel({ id: 'lbl-3', parcel_number: 'X' });
    expect(outcome.ok).toBe(false);
    expect(outcome.code).toBe('boom');
    expect(outcome.message).toContain('Impossible de télécharger l’étiquette');
    expect(clicks).toBe(0);
  });
});

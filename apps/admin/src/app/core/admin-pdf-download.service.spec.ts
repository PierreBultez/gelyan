import { HttpErrorResponse } from '@angular/common/http';
import { TestBed } from '@angular/core/testing';
import { GelyanAPIService } from '@gelyan/sdk-angular';
import { of, throwError } from 'rxjs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { AdminPdfDownloadService } from './admin-pdf-download.service';

function pdfNotReady(): HttpErrorResponse {
  return new HttpErrorResponse({
    status: 409,
    error: { type: 'urn:gelyan:error:pdf_not_ready', title: 'PDF not ready' },
  });
}

describe('AdminPdfDownloadService', () => {
  let service: AdminPdfDownloadService;
  let api: { downloadAdminInvoicePdf: ReturnType<typeof vi.fn>; downloadAdminCreditMemoPdf: ReturnType<typeof vi.fn> };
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
});

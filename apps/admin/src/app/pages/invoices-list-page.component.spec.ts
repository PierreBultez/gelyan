import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter, Router } from '@angular/router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { AdminPdfDownloadService } from '../core/admin-pdf-download.service';
import { InvoicesListPageComponent } from './invoices-list-page.component';

const LIST = {
  items: [
    {
      id: 'inv-1',
      invoice_number: 'INV-2026-000001',
      order_id: 'order-1',
      order_number: 'ORD-2026-000042',
      customer_name: 'Alice Martin',
      customer_email: 'alice@example.invalid',
      issued_at: '2026-06-01T10:00:00Z',
      grand_total_display: '89,90 €',
      grand_total: '89.90',
      pdf_ready: true,
      currency_code: 'EUR',
      legal_entity_id: 'le-1',
      e_invoice_status: 'not_submitted',
    },
  ],
  page: 1,
  per_page: 25,
  total: 1,
};

describe('InvoicesListPageComponent', () => {
  let http: HttpTestingController;
  let pdf: { downloadInvoicePdf: ReturnType<typeof vi.fn> };

  beforeEach(() => {
    pdf = { downloadInvoicePdf: vi.fn().mockResolvedValue({ ok: true, notReady: false }) };
    TestBed.configureTestingModule({
      imports: [InvoicesListPageComponent],
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        provideRouter([]),
        { provide: AdminPdfDownloadService, useValue: pdf },
      ],
    });
    http = TestBed.inject(HttpTestingController);
  });

  afterEach(() => http.verify());

  async function create() {
    const fixture = TestBed.createComponent(InvoicesListPageComponent);
    fixture.detectChanges();
    const req = http.expectOne((r) => r.url === '/api/admin/v1/invoices');
    expect(req.request.params.get('per_page')).toBe('25');
    req.flush(LIST);
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    return fixture;
  }

  it('renders the invoice row with French date, display total, order link and PDF badge', async () => {
    const fixture = await create();
    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('INV-2026-000001');
    expect(text).toContain('1 juin 2026');
    expect(text).toContain('89,90 €');
    expect(text).toContain('Alice Martin');
    expect(text).toContain('PDF Factur-X prêt');
    const link = fixture.nativeElement.querySelector('a[href="/orders/order-1"]');
    expect(link?.textContent).toContain('ORD-2026-000042');
    fixture.destroy();
  });

  it('maps the q and pdf_ready filters to query params', async () => {
    const fixture = await create();
    const router = TestBed.inject(Router);
    const navigate = vi.spyOn(router, 'navigate').mockResolvedValue(true);
    const component = fixture.componentInstance as unknown as {
      changeFilters(patch: Record<string, unknown>): Promise<void>;
    };
    await component.changeFilters({ q: 'INV-2026', pdf_ready: true, page: 0 });
    expect(navigate).toHaveBeenCalledWith([], {
      relativeTo: expect.anything(),
      queryParams: { q: 'INV-2026', pdf_ready: 'true' },
      queryParamsHandling: 'merge',
      replaceUrl: true,
    });
    fixture.destroy();
  });

  it('downloads the PDF from the row action', async () => {
    const fixture = await create();
    const component = fixture.componentInstance as unknown as {
      downloadPdf(invoice: unknown): Promise<void>;
    };
    await component.downloadPdf(LIST.items[0]);
    expect(pdf.downloadInvoicePdf).toHaveBeenCalledWith(LIST.items[0], expect.any(Function));
    fixture.destroy();
  });
});

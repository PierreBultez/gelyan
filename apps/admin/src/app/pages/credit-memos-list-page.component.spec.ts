import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter, Router } from '@angular/router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { AdminPdfDownloadService } from '../core/admin-pdf-download.service';
import { CreditMemosListPageComponent } from './credit-memos-list-page.component';

const LIST = {
  items: [
    {
      id: 'cm-1',
      credit_memo_number: 'CM-2026-000001',
      invoice_id: 'inv-1',
      invoice_number: 'INV-2026-000001',
      order_id: 'order-1',
      order_number: 'ORD-2026-000042',
      customer_name: 'Alice Martin',
      customer_email: 'alice@example.invalid',
      issued_at: '2026-06-02T10:00:00Z',
      grand_total_display: '44,95 €',
      grand_total: '44.95',
      pdf_ready: true,
      refund_status: 'succeeded',
      currency_code: 'EUR',
      legal_entity_id: 'le-1',
    },
  ],
  page: 1,
  per_page: 25,
  total: 1,
};

describe('CreditMemosListPageComponent', () => {
  let http: HttpTestingController;
  let pdf: { downloadCreditMemoPdf: ReturnType<typeof vi.fn> };

  beforeEach(() => {
    pdf = { downloadCreditMemoPdf: vi.fn().mockResolvedValue({ ok: true, notReady: false }) };
    TestBed.configureTestingModule({
      imports: [CreditMemosListPageComponent],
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
    const fixture = TestBed.createComponent(CreditMemosListPageComponent);
    fixture.detectChanges();
    http.expectOne((r) => r.url === '/api/admin/v1/credit-memos').flush(LIST);
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    return fixture;
  }

  it('renders the credit memo row with refund badge, parent invoice and order link', async () => {
    const fixture = await create();
    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('CM-2026-000001');
    expect(text).toContain('INV-2026-000001');
    expect(text).toContain('2 juin 2026');
    expect(text).toContain('44,95 €');
    expect(text).toContain('Remboursé');
    expect(text).toContain('PDF Factur-X prêt');
    expect(text).not.toContain('succeeded');
    const link = fixture.nativeElement.querySelector('a[href="/orders/order-1"]');
    expect(link?.textContent).toContain('ORD-2026-000042');
    fixture.destroy();
  });

  it('maps the search filter to the q query param', async () => {
    const fixture = await create();
    const router = TestBed.inject(Router);
    const navigate = vi.spyOn(router, 'navigate').mockResolvedValue(true);
    const component = fixture.componentInstance as unknown as {
      changeFilters(patch: Record<string, unknown>): Promise<void>;
    };
    await component.changeFilters({ q: 'CM-2026', page: 0 });
    expect(navigate).toHaveBeenCalledWith([], {
      relativeTo: expect.anything(),
      queryParams: { q: 'CM-2026' },
      queryParamsHandling: 'merge',
      replaceUrl: true,
    });
    fixture.destroy();
  });

  it('downloads the credit note PDF from the row action', async () => {
    const fixture = await create();
    const component = fixture.componentInstance as unknown as {
      downloadPdf(memo: unknown): Promise<void>;
    };
    await component.downloadPdf(LIST.items[0]);
    expect(pdf.downloadCreditMemoPdf).toHaveBeenCalledWith(LIST.items[0], expect.any(Function));
    fixture.destroy();
  });
});

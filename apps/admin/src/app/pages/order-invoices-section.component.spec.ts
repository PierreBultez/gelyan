import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { MatDialog } from '@angular/material/dialog';
import { provideRouter } from '@angular/router';
import { type AdminOrderDetailDto, GelyanAPIService } from '@gelyan/sdk-angular';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { AdminPdfDownloadService } from '../core/admin-pdf-download.service';
import { AdminAuthService } from '../core/admin-auth.service';
import { OrderInvoicesSectionComponent } from './order-invoices-section.component';

function makeOrder(overrides: Record<string, unknown> = {}): AdminOrderDetailDto {
  return {
    id: 'order-1',
    order_number: 'ORD-2026-000042',
    order_status: 'confirmed',
    payment_status: 'paid',
    fulfillment_status: 'unfulfilled',
    items: [
      {
        id: 'oi-1',
        product_name: 'Hoodie',
        sku: 'KPG-HOODIE-001',
        product_type: 'simple',
        qty_ordered: '2',
        qty_canceled: '0',
        qty_shipped: '0',
        qty_invoiced: '1',
        qty_refunded: '0',
      },
    ],
    ...overrides,
  } as unknown as AdminOrderDetailDto;
}

const INVOICES = {
  items: [
    {
      id: 'inv-1',
      invoice_number: 'INV-2026-000001',
      order_id: 'order-1',
      order_number: 'ORD-2026-000042',
      issued_at: '2026-06-01T10:00:00Z',
      grand_total_display: '89,90 €',
      grand_total: '89.90',
      pdf_ready: true,
      pdf_sha256: 'abc',
      currency_code: 'EUR',
      legal_entity_id: 'le-1',
      e_invoice_status: 'not_submitted',
      items: [],
      buyer_snapshot: {},
      seller_snapshot: {},
      tax_breakdown_snapshot: {},
      subtotal_excl_tax: '0',
      subtotal_excl_tax_display: '0,00 €',
      discount_amount: '0',
      discount_amount_display: '0,00 €',
      shipping_excl_tax: '0',
      shipping_excl_tax_display: '0,00 €',
      shipping_tax_amount: '0',
      shipping_tax_amount_display: '0,00 €',
      tax_amount: '0',
      tax_amount_display: '0,00 €',
      rounding_amount: '0',
      rounding_amount_display: '0,00 €',
      retention_until: '2037-01-01T00:00:00Z',
    },
  ],
};

describe('OrderInvoicesSectionComponent', () => {
  let http: HttpTestingController;
  let pdf: { downloadInvoicePdf: ReturnType<typeof vi.fn> };
  let canWritePayments: boolean;

  beforeEach(() => {
    canWritePayments = true;
    pdf = { downloadInvoicePdf: vi.fn().mockResolvedValue({ ok: true, notReady: false }) };
    TestBed.configureTestingModule({
      imports: [OrderInvoicesSectionComponent],
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        provideRouter([]),
        { provide: AdminPdfDownloadService, useValue: pdf },
        { provide: AdminAuthService, useValue: { canWritePayments: () => canWritePayments } },
      ],
    });
    http = TestBed.inject(HttpTestingController);
  });

  afterEach(() => http.verify());

  async function create(order: AdminOrderDetailDto) {
    const fixture = TestBed.createComponent(OrderInvoicesSectionComponent);
    fixture.componentRef.setInput('orderId', order.id);
    fixture.componentRef.setInput('order', order);
    fixture.detectChanges();
    http.expectOne((r) => r.url === '/api/admin/v1/orders/order-1/invoices').flush(INVOICES);
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    return fixture;
  }

  it('lists invoices with number, fr-FR date, display total and PDF badge', async () => {
    const fixture = await create(makeOrder());
    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('INV-2026-000001');
    expect(text).toContain('89,90 €');
    expect(text).toContain('PDF Factur-X prêt');
    expect(text).toContain('1 juin 2026');
    expect(text).not.toContain('pdf_ready');
    fixture.destroy();
  });

  it('offers « Émettre une facture » while quantities remain uninvoiced', async () => {
    const fixture = await create(makeOrder());
    expect(fixture.nativeElement.querySelector('[data-testid="issue-invoice-button"]')).not.toBeNull();
    fixture.destroy();

    const done = await create(
      makeOrder({
        items: [
          {
            id: 'oi-1',
            product_name: 'Hoodie',
            sku: 'KPG-HOODIE-001',
            product_type: 'simple',
            qty_ordered: '2',
            qty_canceled: '0',
            qty_shipped: '0',
            qty_invoiced: '2',
            qty_refunded: '0',
          },
        ],
      }),
    );
    expect(done.nativeElement.querySelector('[data-testid="issue-invoice-button"]')).toBeNull();
    done.destroy();
  });

  it('opens the issue dialog from the section button', async () => {
    const fixture = await create(makeOrder());
    const dialog = TestBed.inject(MatDialog);
    (fixture.nativeElement.querySelector('[data-testid="issue-invoice-button"]') as HTMLButtonElement).click();
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    expect(dialog.openDialogs.length).toBe(1);
    dialog.openDialogs[0].close(false);
    fixture.destroy();
  });

  it.each(['on_hold', 'completed'])('allows authorized admins to invoice %s orders', async (order_status) => {
    const fixture = await create(makeOrder({ order_status, payment_status: 'partially_refunded' }));
    expect(fixture.nativeElement.querySelector('[data-testid="issue-invoice-button"]')).not.toBeNull();
    fixture.destroy();
  });

  it('keeps invoice reads available when the admin cannot issue invoices', async () => {
    canWritePayments = false;
    const fixture = await create(makeOrder());
    expect(fixture.nativeElement.querySelector('[data-testid="issue-invoice-button"]')).toBeNull();
    expect(fixture.nativeElement.querySelector('[data-invoice]')).not.toBeNull();
    fixture.componentInstance.openIssueDialog();
    expect(TestBed.inject(MatDialog).openDialogs).toHaveLength(0);
    fixture.destroy();
  });

  it('downloads the Factur-X PDF through the shared service', async () => {
    const fixture = await create(makeOrder());
    const component = fixture.componentInstance as unknown as {
      downloadPdf(invoice: unknown): Promise<void>;
    };
    await component.downloadPdf(INVOICES.items[0]);
    expect(pdf.downloadInvoicePdf).toHaveBeenCalledWith(
      INVOICES.items[0],
      expect.any(Function),
    );
    fixture.destroy();
  });

  it('reloads the list when the PDF is not ready (409 path callback)', async () => {
    const fixture = await create(makeOrder());
    pdf.downloadInvoicePdf.mockResolvedValue({ ok: false, notReady: true });
    const component = fixture.componentInstance as unknown as {
      downloadPdf(invoice: unknown): Promise<void>;
    };
    await component.downloadPdf(INVOICES.items[0]);
    const onNotReady = pdf.downloadInvoicePdf.mock.calls[0][1] as () => void;
    onNotReady();
    await new Promise((resolve) => setTimeout(resolve, 0));
    const req = http.expectOne((r) => r.url === '/api/admin/v1/orders/order-1/invoices');
    req.flush(INVOICES);
    fixture.destroy();
  });

  it('keeps the SDK service wired', () => {
    expect(TestBed.inject(GelyanAPIService)).toBeTruthy();
  });
});

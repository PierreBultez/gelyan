import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { MatDialog } from '@angular/material/dialog';
import { provideRouter } from '@angular/router';
import { type AdminOrderDetailDto, GelyanAPIService } from '@gelyan/sdk-angular';
import { of } from 'rxjs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { AdminPdfDownloadService } from '../core/admin-pdf-download.service';
import { AdminAuthService } from '../core/admin-auth.service';
import { OrderCreditMemosSectionComponent } from './order-credit-memos-section.component';

function makeOrder(): AdminOrderDetailDto {
  return {
    id: 'order-1',
    order_number: 'ORD-2026-000042',
    order_status: 'confirmed',
    payment_status: 'partially_refunded',
    fulfillment_status: 'delivered',
    items: [
      {
        id: 'oi-1',
        product_name: 'Hoodie',
        sku: 'KPG-HOODIE-001',
        product_type: 'simple',
        qty_ordered: '2',
        qty_canceled: '0',
        qty_shipped: '2',
        qty_invoiced: '2',
        qty_refunded: '1',
      },
    ],
  } as unknown as AdminOrderDetailDto;
}

const INVOICES = {
  items: [
    { id: 'inv-1', invoice_number: 'INV-2026-000001', pdf_ready: true, items: [{ order_item_id: 'oi-1' }] },
  ],
};

function memo(refund: Record<string, unknown> | null) {
  return {
    id: 'cm-1',
    credit_memo_number: 'CM-2026-000001',
    invoice_id: 'inv-1',
    invoice_number: 'INV-2026-000001',
    order_id: 'order-1',
    order_number: 'ORD-2026-000042',
    issued_at: '2026-06-02T10:00:00Z',
    grand_total_display: '44,95 €',
    grand_total: '44.95',
    pdf_ready: false,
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
    adjustment_amount: '0',
    adjustment_amount_display: '0,00 €',
    adjustment_tax_amount: '0',
    adjustment_tax_amount_display: '0,00 €',
    adjustment_tax_rate: '0',
    adjustment_vat_category_code: 'S',
    tax_amount: '0',
    tax_amount_display: '0,00 €',
    retention_until: '2037-01-01T00:00:00Z',
    refund,
  };
}

const MEMOS = { items: [memo({ id: 'ref-1', status: 'pending', refund_mode: 'offline', amount_display: '44,95 €' })] };

describe('OrderCreditMemosSectionComponent', () => {
  let http: HttpTestingController;
  let pdf: { downloadCreditMemoPdf: ReturnType<typeof vi.fn> };
  let canWritePayments: boolean;

  beforeEach(() => {
    canWritePayments = true;
    pdf = { downloadCreditMemoPdf: vi.fn().mockResolvedValue({ ok: true, notReady: false }) };
    TestBed.configureTestingModule({
      imports: [OrderCreditMemosSectionComponent],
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

  async function create() {
    const fixture = TestBed.createComponent(OrderCreditMemosSectionComponent);
    fixture.componentRef.setInput('orderId', 'order-1');
    fixture.componentRef.setInput('order', makeOrder());
    fixture.detectChanges();
    http.expectOne((r) => r.url === '/api/admin/v1/orders/order-1/credit-memos').flush(MEMOS);
    http.expectOne((r) => r.url === '/api/admin/v1/orders/order-1/invoices').flush(INVOICES);
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    return fixture;
  }

  it('shows credit memos while hiding financial mutations from a read-only role', async () => {
    canWritePayments = false;
    const fixture = await create();
    expect(fixture.nativeElement.querySelector('[data-credit-memo]')).not.toBeNull();
    expect(fixture.nativeElement.querySelector('[data-testid="create-credit-memo-button"]')).toBeNull();
    expect(fixture.nativeElement.textContent).not.toContain('Confirmer le remboursement');
    fixture.destroy();
  });

  it('lists credit memos with refund badge « En attente » and pending PDF badge', async () => {
    const fixture = await create();
    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('CM-2026-000001');
    expect(text).toContain('INV-2026-000001');
    expect(text).toContain('44,95 €');
    expect(text).toContain('En attente');
    expect(text).toContain('PDF en cours de génération');
    expect(text).not.toContain('refund_mode');
    fixture.destroy();
  });

  it('shows « Confirmer le remboursement » for a pending offline refund and posts the confirmation', async () => {
    const fixture = await create();
    const component = fixture.componentInstance as unknown as {
      canConfirmRefund(m: unknown): boolean;
      canRetryRefund(m: unknown): boolean;
      confirmRefund(m: never): Promise<void>;
      dialog: unknown;
    };
    const row = MEMOS.items[0] as never;
    expect(component.canConfirmRefund(row)).toBe(true);
    expect(component.canRetryRefund(row)).toBe(false);
    expect(
      component.canConfirmRefund(memo({ id: 'r', status: 'pending', refund_mode: 'online' }) as never),
    ).toBe(false);
    expect(
      component.canRetryRefund(memo({ id: 'r', status: 'failed', refund_mode: 'online' }) as never),
    ).toBe(true);

    let openedWith: string | null = null;
    component.dialog = {
      open: (_component: unknown, config: { data: { title: string } }) => {
        openedWith = config.data.title;
        return { afterClosed: () => of({ confirmed: true, value: 'VIR-123' }) };
      },
    };
    const pending = component.confirmRefund(row);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(openedWith).toBe("Confirmer le remboursement de l'avoir CM-2026-000001 ?");
    const req = http.expectOne(
      (r) => r.url === '/api/admin/v1/payment-refunds/ref-1/confirm' && r.method === 'POST',
    );
    expect(req.request.body).toEqual({
      bank_reference: 'VIR-123',
      comment: 'Remboursement confirmé depuis la fiche commande',
    });
    req.flush({});
    await pending;
    await new Promise((resolve) => setTimeout(resolve, 0));
    http.expectOne((r) => r.url === '/api/admin/v1/orders/order-1/credit-memos').flush(MEMOS);
    http.expectOne((r) => r.url === '/api/admin/v1/orders/order-1/invoices').flush(INVOICES);
    fixture.destroy();
  });

  it('retries a failed online refund', async () => {
    const fixture = await create();
    const failed = { items: [memo({ id: 'ref-9', status: 'failed', refund_mode: 'online' })] };
    const component = fixture.componentInstance as unknown as {
      canRetryRefund(m: unknown): boolean;
      retryRefund(m: never): Promise<void>;
    };
    const row = failed.items[0] as never;
    expect(component.canRetryRefund(row)).toBe(true);
    const pending = component.retryRefund(row);
    await new Promise((resolve) => setTimeout(resolve, 0));
    const req = http.expectOne(
      (r) => r.url === '/api/admin/v1/payment-refunds/ref-9/retry' && r.method === 'POST',
    );
    req.flush({});
    await pending;
    await new Promise((resolve) => setTimeout(resolve, 0));
    http.expectOne((r) => r.url === '/api/admin/v1/orders/order-1/credit-memos').flush(failed);
    http.expectOne((r) => r.url === '/api/admin/v1/orders/order-1/invoices').flush(INVOICES);
    fixture.destroy();
  });

  it('downloads the avoir PDF through the shared service', async () => {
    const fixture = await create();
    const component = fixture.componentInstance as unknown as {
      downloadPdf(m: unknown): Promise<void>;
    };
    await component.downloadPdf(MEMOS.items[0]);
    expect(pdf.downloadCreditMemoPdf).toHaveBeenCalledWith(MEMOS.items[0], expect.any(Function));
    fixture.destroy();
  });

  it('offers « Créer un avoir » when the order is paid and has invoices', async () => {
    const fixture = await create();
    expect(fixture.nativeElement.querySelector('[data-testid="create-credit-memo-button"]')).not.toBeNull();
    fixture.destroy();
  });
});

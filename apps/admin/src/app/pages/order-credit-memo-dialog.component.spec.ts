import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { MAT_DIALOG_DATA, MatDialogRef } from '@angular/material/dialog';
import { provideRouter } from '@angular/router';
import { type AdminOrderDetailDto } from '@gelyan/sdk-angular';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import {
  OrderCreditMemoDialogComponent,
  type OrderCreditMemoDialogData,
} from './order-credit-memo-dialog.component';

const ORDER = {
  id: 'order-1',
  total_paid: { amount: '89.90', currency: 'EUR' },
  payments: [{
    id: 'payment-1',
    status: 'captured',
    provider_code: 'stripe',
    currency_code: 'EUR',
    amount_captured: { amount: '89.90', currency: 'EUR' },
  }],
  refunds: [],
  items: [
    {
      id: 'oi-1',
      product_name: 'Hoodie',
      sku: 'KPG-HOODIE-001',
      product_type: 'simple',
      qty_ordered: '2',
      qty_invoiced: '2',
      qty_refunded: '0',
    },
    {
      id: 'oi-2',
      product_name: 'E-book',
      sku: 'KPG-EBOOK-001',
      product_type: 'virtual',
      qty_ordered: '1',
      qty_invoiced: '1',
      qty_refunded: '0',
    },
  ],
} as unknown as AdminOrderDetailDto;

const DATA: OrderCreditMemoDialogData = {
  orderId: 'order-1',
  order: ORDER,
  invoices: [
    {
      id: 'inv-1',
      invoice_number: 'INV-2026-000001',
      grand_total_display: '89,90 €',
      items: [
        { order_item_id: 'oi-1', qty: '1', qty_creditable: '1', product_name: 'Hoodie', sku: 'KPG-HOODIE-001' },
        { order_item_id: 'oi-2', qty: '1', qty_creditable: '1', product_name: 'E-book', sku: 'KPG-EBOOK-001' },
      ],
    } as never,
    {
      id: 'inv-2',
      invoice_number: 'INV-2026-000002',
      grand_total_display: '24,90 €',
      items: [
        { order_item_id: 'oi-1', qty: '1', qty_creditable: '0.5', product_name: 'Hoodie', sku: 'KPG-HOODIE-001' },
      ],
    } as never,
  ],
};

const TAX_CLASSES = {
  items: [
    { id: 'tc-20', code: 'product_standard', name: 'Taux normal', class_type: 'product' },
    { id: 'tc-55', code: 'product_reduced_5_5', name: 'Taux réduit', class_type: 'product' },
    { id: 'tc-cust', code: 'customer_retail', name: 'Particuliers', class_type: 'customer' },
  ],
};

describe('OrderCreditMemoDialogComponent', () => {
  let http: HttpTestingController;
  let data: OrderCreditMemoDialogData;

  beforeEach(() => {
    data = DATA;
    TestBed.configureTestingModule({
      imports: [OrderCreditMemoDialogComponent],
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        provideRouter([]),
        { provide: MAT_DIALOG_DATA, useFactory: () => data },
        { provide: MatDialogRef, useValue: { close: vi.fn() } },
      ],
    });
    http = TestBed.inject(HttpTestingController);
  });

  afterEach(() => http.verify());

  async function create() {
    const fixture = TestBed.createComponent(OrderCreditMemoDialogComponent);
    fixture.detectChanges();
    http.expectOne((r) => r.url === '/api/admin/v1/tax-classes').flush(TAX_CLASSES);
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    return fixture;
  }

  it('only offers product tax classes for the adjustment', async () => {
    const fixture = await create();
    const component = fixture.componentInstance as unknown as {
      productTaxClasses(): { id: string; class_type: string }[];
    };
    expect(component.productTaxClasses().map((c) => c.id)).toEqual(['tc-20', 'tc-55']);
    fixture.destroy();
  });

  it('builds a live summary without computing money', async () => {
    const fixture = await create();
    const component = fixture.componentInstance as unknown as {
      model: {
        (): {
          lines: { qty: string; returnToStock: boolean }[];
          shippingRefund: string;
          adjustmentEnabled: boolean;
          adjustmentAmount: string;
          adjustmentLabel: string;
          refundMode: string;
        };
        update(fn: (m: never) => never): void;
      };
      summary(): {
        invoice: string;
        totalQty: string;
        restocked: string;
        shippingRefund: string;
        adjustment: string;
        adjustmentLabel: string;
        mode: string;
      };
    };
    component.model.update((m) => ({
      ...(m as object),
      lines: (m as { lines: { qty: string; returnToStock: boolean }[] }).lines.map((line, i) =>
        i === 0 ? { ...line, qty: '1', returnToStock: true } : line,
      ),
      shippingRefund: '5,90',
      adjustmentEnabled: true,
      adjustmentAmount: '-2',
      adjustmentLabel: 'Geste commercial',
      refundMode: 'offline',
    }) as never);
    fixture.detectChanges();
    const summary = component.summary();
    expect(summary.invoice).toBe('INV-2026-000001');
    expect(summary.totalQty).toBe('1');
    expect(summary.restocked).toBe('1');
    expect(summary.shippingRefund).toBe('5,90 HT');
    expect(summary.adjustment).toBe('-2');
    expect(summary.adjustmentLabel).toBe('Geste commercial');
    expect(summary.mode).toBe('Hors ligne (virement)');
    fixture.destroy();
  });

  it('posts the credit memo with restock only on physical lines', async () => {
    const fixture = await create();
    const component = fixture.componentInstance as unknown as {
      model: {
        (): {
          invoiceId: string;
          lines: { qty: string; returnToStock: boolean }[];
          shippingRefund: string;
          adjustmentEnabled: boolean;
          adjustmentAmount: string;
          adjustmentLabel: string;
          adjustmentTaxClassId: string;
          refundMode: 'online' | 'offline';
          reason: string;
        };
      };
      submit(): Promise<void>;
    };
    component.model().lines[0].qty = '1';
    component.model().lines[0].returnToStock = true;
    component.model().lines[1].qty = '1';
    component.model().lines[1].returnToStock = true;
    component.model().shippingRefund = '5,90';
    component.model().adjustmentEnabled = true;
    component.model().adjustmentAmount = '-2,00';
    component.model().adjustmentLabel = 'Frais de dossier conservés';
    component.model().adjustmentTaxClassId = 'tc-20';
    component.model().refundMode = 'online';
    component.model().reason = 'Retour client';
    const pending = component.submit();
    const req = http.expectOne(
      (r) => r.url === '/api/admin/v1/orders/order-1/credit-memos' && r.method === 'POST',
    );
    expect(req.request.body).toEqual({
      invoice_id: 'inv-1',
      items: [
        { order_item_id: 'oi-1', qty: '1', return_to_stock: true },
        { order_item_id: 'oi-2', qty: '1', return_to_stock: false },
      ],
      shipping_refund_excl_tax: '5.90',
      refund_mode: 'online',
      reason: 'Retour client',
      adjustment: {
        amount_excl_tax: '-2.00',
        label: 'Frais de dossier conservés',
        tax_class_id: 'tc-20',
      },
    });
    req.flush({ id: 'cm-1' });
    await pending;
    expect(TestBed.inject(MatDialogRef).close).toHaveBeenCalledWith(true);
    fixture.destroy();
  });

  it('refuses to submit an empty credit memo', async () => {
    const fixture = await create();
    const component = fixture.componentInstance as unknown as {
      hasContent(): boolean;
      submit(): Promise<void>;
    };
    expect(component.hasContent()).toBe(false);
    await component.submit();
    http.expectNone((r) => r.method === 'POST');
    fixture.destroy();
  });

  it('resets quantities on invoice change and enforces the selected invoice balance', async () => {
    const fixture = await create();
    const component = fixture.componentInstance as unknown as {
      selectInvoice(id: string): void;
      creditableLines(): { order_item_id: string; qty_remaining: string }[];
      hasContent(): boolean;
      submit(): Promise<void>;
    };
    const quantity = (): HTMLInputElement => fixture.nativeElement.querySelector('input[inputmode=decimal]');
    quantity().value = '1';
    quantity().dispatchEvent(new Event('input'));
    fixture.detectChanges();
    expect(component.hasContent()).toBe(true);

    component.selectInvoice('inv-2');
    fixture.detectChanges();
    await fixture.whenStable();
    fixture.detectChanges();
    expect(component.creditableLines().map((line) => [line.order_item_id, line.qty_remaining]))
      .toEqual([['oi-1', '0.5']]);
    expect(quantity().value).toBe('');
    quantity().value = '0,5001';
    quantity().dispatchEvent(new Event('input'));
    await component.submit();
    http.expectNone((r) => r.method === 'POST');
    quantity().value = '0,5';
    quantity().dispatchEvent(new Event('input'));
    const pending = component.submit();
    const req = http.expectOne((r) => r.method === 'POST');
    expect(req.request.body).toMatchObject({
      invoice_id: 'inv-2',
      items: [{ order_item_id: 'oi-1', qty: '0.5' }],
    });
    req.flush({ id: 'cm-2' });
    await pending;
    fixture.destroy();
  });

  it('links the credit memo to the case when it was opened from a withdrawal', async () => {
    data = { ...DATA, withdrawalId: 'case-73' };
    const fixture = await create();
    const qty: HTMLInputElement = fixture.nativeElement.querySelector('input[inputmode=decimal]');
    qty.value = '1';
    qty.dispatchEvent(new Event('input'));
    const component = fixture.componentInstance as unknown as { submit(): Promise<void> };
    const pending = component.submit();
    const request = http.expectOne({ method: 'POST', url: '/api/admin/v1/orders/order-1/credit-memos' });
    expect(request.request.body.withdrawal_id).toBe('case-73');
    request.flush({ id: 'linked-credit' });
    await pending;
    fixture.destroy();
  });

  it('only offers offline refunds for a bank transfer and can record an already settled refund', async () => {
    data = {
      ...DATA,
      order: { ...ORDER, payments: [{ ...ORDER.payments[0], provider_code: 'bank_transfer' }] },
    };
    const fixture = await create();
    const root: HTMLElement = fixture.nativeElement;
    expect(root.querySelector<HTMLInputElement>('[data-testid="refund-online"] input')?.disabled).toBe(true);
    expect(root.querySelector<HTMLInputElement>('[data-testid="refund-offline"] input')?.checked).toBe(true);
    const qty = root.querySelector<HTMLInputElement>('input[inputmode=decimal]')!;
    qty.value = '1';
    qty.dispatchEvent(new Event('input'));
    const settled = [...root.querySelectorAll('mat-checkbox')].find((checkbox) =>
      checkbox.textContent?.includes('Le virement de remboursement a déjà été effectué'),
    );
    settled?.querySelector('input')?.click();
    fixture.detectChanges();
    const reference = [...root.querySelectorAll('mat-form-field')].find((field) =>
      field.textContent?.includes('Référence bancaire'),
    )?.querySelector('input');
    expect(reference).toBeDefined();
    reference!.value = 'VIR-RET-001';
    reference!.dispatchEvent(new Event('input'));
    const component = fixture.componentInstance as unknown as { submit(): Promise<void> };
    const pending = component.submit();
    const req = http.expectOne((r) => r.method === 'POST');
    expect(req.request.body).toMatchObject({
      refund_mode: 'offline',
      mark_offline_settled: true,
      bank_reference: 'VIR-RET-001',
    });
    req.flush({ id: 'cm-3' });
    await pending;
    fixture.destroy();
  });
});

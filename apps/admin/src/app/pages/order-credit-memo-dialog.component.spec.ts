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
        { order_item_id: 'oi-1' },
        { order_item_id: 'oi-2' },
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

  beforeEach(() => {
    TestBed.configureTestingModule({
      imports: [OrderCreditMemoDialogComponent],
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        provideRouter([]),
        { provide: MAT_DIALOG_DATA, useValue: DATA },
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
        i === 0 ? { qty: '1', returnToStock: true } : line,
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
});

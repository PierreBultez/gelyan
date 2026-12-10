import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { MAT_DIALOG_DATA, MatDialogRef } from '@angular/material/dialog';
import { provideRouter } from '@angular/router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import {
  OrderInvoiceDialogComponent,
  type OrderInvoiceDialogData,
} from './order-invoice-dialog.component';

const DATA: OrderInvoiceDialogData = {
  orderId: 'order-1',
  lines: [
    { order_item_id: 'oi-1', product_name: 'Hoodie', sku: 'KPG-HOODIE-001', product_type: 'simple', qty_remaining: '2' },
    { order_item_id: 'oi-2', product_name: 'E-book', sku: 'KPG-EBOOK-001', product_type: 'virtual', qty_remaining: '1' },
  ],
};

describe('OrderInvoiceDialogComponent', () => {
  let http: HttpTestingController;

  beforeEach(() => {
    TestBed.configureTestingModule({
      imports: [OrderInvoiceDialogComponent],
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

  function create() {
    const fixture = TestBed.createComponent(OrderInvoiceDialogComponent);
    fixture.detectChanges();
    return fixture;
  }

  it('lists physical and virtual lines and posts a partial invoice', async () => {
    const fixture = create();
    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('Article virtuel');
    const component = fixture.componentInstance as unknown as {
      model: { (): { lines: { qty: string }[]; includeShipping: boolean; notes: string } };
      submit(): Promise<void>;
    };
    component.model().lines[0].qty = '1';
    component.model().includeShipping = false;
    const pending = component.submit();
    const req = http.expectOne(
      (r) => r.url === '/api/admin/v1/orders/order-1/invoices' && r.method === 'POST',
    );
    expect(req.request.body).toEqual({
      items: [{ order_item_id: 'oi-1', qty: '1' }],
      include_shipping: false,
      notes: null,
    });
    req.flush({ id: 'inv-1' });
    await pending;
    expect(TestBed.inject(MatDialogRef).close).toHaveBeenCalledWith(true);
    fixture.destroy();
  });

  it('omitting items invoices all remaining quantities', async () => {
    const fixture = create();
    const component = fixture.componentInstance as unknown as { submit(): Promise<void> };
    const pending = component.submit();
    const req = http.expectOne(
      (r) => r.url === '/api/admin/v1/orders/order-1/invoices' && r.method === 'POST',
    );
    expect(req.request.body.items).toBeNull();
    expect(req.request.body.include_shipping).toBe(true);
    req.flush({ id: 'inv-1' });
    await pending;
    fixture.destroy();
  });

  it('blocks a quantity above the remaining invoicable quantity', async () => {
    const fixture = create();
    const component = fixture.componentInstance as unknown as {
      model: { (): { lines: { qty: string }[] } };
      error: { (): string | null };
      submit(): Promise<void>;
    };
    component.model().lines[1].qty = '3';
    await component.submit();
    expect(component.error()).toContain('dépasse les 1 à facturer');
    http.expectNone((r) => r.method === 'POST');
    fixture.destroy();
  });
});

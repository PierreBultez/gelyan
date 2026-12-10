import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { MAT_DIALOG_DATA, MatDialogRef } from '@angular/material/dialog';
import { provideRouter } from '@angular/router';
import { GelyanAPIService } from '@gelyan/sdk-angular';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { OrderShipmentDialogComponent, type OrderShipmentDialogData } from './order-shipment-dialog.component';

const DATA: OrderShipmentDialogData = {
  orderId: 'order-1',
  lines: [
    { order_item_id: 'oi-1', product_name: 'Hoodie', sku: 'KPG-HOODIE-001', product_type: 'simple', qty_remaining: '2' },
  ],
  virtualLines: [
    { order_item_id: 'oi-2', product_name: 'E-book', sku: 'KPG-EBOOK-001', product_type: 'virtual', qty_remaining: '1' },
  ],
  carrier: 'colissimo',
};

describe('OrderShipmentDialogComponent', () => {
  let http: HttpTestingController;

  beforeEach(() => {
    TestBed.configureTestingModule({
      imports: [OrderShipmentDialogComponent],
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
    const fixture = TestBed.createComponent(OrderShipmentDialogComponent);
    fixture.detectChanges();
    return fixture;
  }

  it('marks virtual items as « Article virtuel — non expédié » and excludes them from the form', () => {
    const fixture = create();
    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('Article virtuel — non expédié');
    expect(text).toContain('E-book');
    const inputs = fixture.nativeElement.querySelectorAll('input[inputmode="decimal"]');
    expect(inputs.length).toBe(1);
    fixture.destroy();
  });

  it('posts only the filled quantities with the tracking number and mark_as_shipped flag', async () => {
    const fixture = create();
    const component = fixture.componentInstance as unknown as {
      model: { (): { lines: { qty: string }[]; carrier: string; tracking: string; markShipped: boolean } };
      submit(): Promise<void>;
    };
    component.model().lines[0].qty = '1';
    component.model().tracking = 'FR123';
    component.model().markShipped = true;
    const pending = component.submit();
    const req = http.expectOne(
      (r) => r.url === '/api/admin/v1/orders/order-1/shipments' && r.method === 'POST',
    );
    expect(req.request.body).toEqual({
      items: [{ order_item_id: 'oi-1', qty: '1' }],
      carrier_code: 'colissimo',
      mark_as_shipped: true,
      tracks: [{ carrier_code: 'colissimo', tracking_number: 'FR123' }],
    });
    req.flush({ id: 'shp-1' });
    await pending;
    expect(TestBed.inject(MatDialogRef).close).toHaveBeenCalledWith(true);
    fixture.destroy();
  });

  it('sends null items to ship all remaining quantities when no quantity is entered', async () => {
    const fixture = create();
    const component = fixture.componentInstance as unknown as { submit(): Promise<void> };
    const pending = component.submit();
    const req = http.expectOne(
      (r) => r.url === '/api/admin/v1/orders/order-1/shipments' && r.method === 'POST',
    );
    expect(req.request.body.items).toBeNull();
    req.flush({ id: 'shp-1' });
    await pending;
    fixture.destroy();
  });

  it('rejects a quantity above the remaining stock with a French message', async () => {
    const fixture = create();
    const component = fixture.componentInstance as unknown as {
      model: { (): { lines: { qty: string }[] } };
      error: { (): string | null };
      submit(): Promise<void>;
    };
    component.model().lines[0].qty = '5';
    await component.submit();
    expect(component.error()).toContain('dépasse les 2 restante(s)');
    http.expectNone((r) => r.method === 'POST');
    fixture.destroy();
  });

  it('exposes the API service for typing sanity', () => {
    expect(TestBed.inject(GelyanAPIService)).toBeTruthy();
  });
});

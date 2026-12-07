import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { Component, input } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';

import { OrdersListPageComponent } from './orders-list-page.component';
import { PaymentAlertsPanelComponent } from '../core/payment-alerts-panel.component';

/** The payment alerts panel has its own spec; pages render it as an inert stub here. */
@Component({ selector: 'gelyan-admin-payment-alerts-panel', template: '' })
class PaymentAlertsPanelStubComponent {
  readonly orderId = input<string | undefined>(undefined);
}

describe('OrdersListPageComponent', () => {
  let httpMock: HttpTestingController;

  beforeEach(async () => {
    await TestBed.configureTestingModule({
      imports: [OrdersListPageComponent],
      providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting()],
    })
      .overrideComponent(OrdersListPageComponent, {
        remove: { imports: [PaymentAlertsPanelComponent] },
        add: { imports: [PaymentAlertsPanelStubComponent] },
      })
      .compileComponents();
    httpMock = TestBed.inject(HttpTestingController);
  });

  afterEach(() => {
    httpMock.verify();
  });

  it('displays all 3 orthogonal order axes and anomaly badge from /api/admin/v1/orders', async () => {
    const fixture = TestBed.createComponent(OrdersListPageComponent);
    fixture.detectChanges();

    const req = httpMock.expectOne('/api/admin/v1/orders?limit=50&offset=0');
    req.flush({
      total: 1,
      items: [
        {
          id: '0193c9d1-8f5a-7a32-9b1c-4d5e6f7a8b9c',
          order_number: 'ORD-2026-000001',
          customer_email: 'alice@example.invalid',
          customer_first_name: 'Alice',
          customer_last_name: 'Martin',
          order_status: 'pending',
          payment_status: 'pending',
          fulfillment_status: 'unfulfilled',
          grand_total: { amount: '89.90', currency: 'EUR' },
          grand_total_display: '89,90\u202F€',
          total_paid: { amount: '0.00', currency: 'EUR' },
          has_payment_anomaly: true,
          created_at: '2026-06-01T10:00:00Z',
        },
      ],
    });

    await fixture.whenStable();
    fixture.detectChanges();

    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('ORD-2026-000001');
    expect(text).toContain('pending');
    expect(text).toContain('unfulfilled');
    expect(text).toContain('89,90\u202F€');
    expect(text).toContain('Anomalie / Remboursement');
    expect(text).not.toContain('89,90\u202F€ EUR');
  });

  it('filters orders across the 3 orthogonal axes via query parameters', async () => {
    const fixture = TestBed.createComponent(OrdersListPageComponent);
    fixture.detectChanges();

    httpMock
      .expectOne('/api/admin/v1/orders?limit=50&offset=0')
      .flush({ total: 0, items: [] });

    await fixture.whenStable();
    fixture.detectChanges();

    const orderSelect = fixture.nativeElement.querySelector(
      '#filter-order-status',
    ) as HTMLSelectElement;
    orderSelect.value = 'on_hold';
    orderSelect.dispatchEvent(new Event('change'));
    fixture.detectChanges();

    const filteredReq = httpMock.expectOne(
      '/api/admin/v1/orders?limit=50&offset=0&order_status=on_hold',
    );
    expect(filteredReq.request.method).toBe('GET');
    filteredReq.flush({ total: 0, items: [] });

    await fixture.whenStable();
  });
});

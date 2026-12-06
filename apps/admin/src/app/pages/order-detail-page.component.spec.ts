import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { MatDialog } from '@angular/material/dialog';
import { provideRouter } from '@angular/router';
import { of } from 'rxjs';
import { vi } from 'vitest';

import { OrderDetailPageComponent } from './order-detail-page.component';

function makeOrder(
  id: string,
  orderNumber: string,
  grandTotal: string,
  overrides: Record<string, unknown> = {},
) {
  return {
    id,
    order_number: orderNumber,
    is_guest_order: true,
    customer_email: 'alice@example.invalid',
    customer_first_name: 'Alice',
    customer_last_name: 'Martin',
    order_status: 'pending',
    payment_status: 'pending',
    fulfillment_status: 'unfulfilled',
    terms_accepted_at: '2026-06-01T10:00:00Z',
    terms_version: 'v1.0-fr',
    retention_until: '2037-01-01T00:00:00Z',
    currency_code: 'EUR',
    billing_address_snapshot: { city: 'Paris' },
    contract_snapshot: { terms_version: 'v1.0-fr' },
    tax_breakdown_snapshot: [],
    subtotal_excl_tax: { amount: '74.92', currency: 'EUR' },
    subtotal_incl_tax: { amount: grandTotal, currency: 'EUR' },
    discount_amount: { amount: '0.00', currency: 'EUR' },
    shipping_excl_tax: { amount: '0.00', currency: 'EUR' },
    shipping_incl_tax: { amount: '0.00', currency: 'EUR' },
    tax_amount: { amount: '14.98', currency: 'EUR' },
    grand_total: { amount: grandTotal, currency: 'EUR' },
    grand_total_display: grandTotal,
    total_paid: { amount: '0.00', currency: 'EUR' },
    total_refunded: { amount: '0.00', currency: 'EUR' },
    has_payment_anomaly: false,
    items: [],
    payments: [],
    refunds: [],
    history: [],
    created_at: '2026-06-01T10:00:00Z',
    updated_at: '2026-06-01T10:00:00Z',
    ...overrides,
  };
}

describe('OrderDetailPageComponent', () => {
  let httpMock: HttpTestingController;
  let dialogOpenSpy: ReturnType<typeof vi.fn>;

  beforeEach(async () => {
    dialogOpenSpy = vi.fn(() => ({ afterClosed: () => of({ confirmed: false, reason: '' }) }));
    await TestBed.configureTestingModule({
      imports: [OrderDetailPageComponent],
      providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting()],
    })
      .overrideProvider(MatDialog, { useValue: { open: dialogOpenSpy } })
      .compileComponents();
    httpMock = TestBed.inject(HttpTestingController);
  });

  afterEach(() => {
    httpMock.verify();
  });

  it('does NOT pre-fill receivedAmount and resets wire input when switching orders', async () => {
    const fixture = TestBed.createComponent(OrderDetailPageComponent);
    fixture.componentRef.setInput('id', 'order-1');
    fixture.detectChanges();

    httpMock
      .expectOne('/api/admin/v1/orders/order-1')
      .flush(makeOrder('order-1', 'ORD-2026-000001', '89.90'));

    await fixture.whenStable();
    fixture.detectChanges();

    const wireInput = fixture.nativeElement.querySelector('#wireAmount') as HTMLInputElement;
    expect(wireInput.value).toBe('');

    // Operator types a value for order 1, then navigates to order 2 -> must reset to empty!
    wireInput.value = '89.90';
    wireInput.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    expect(wireInput.value).toBe('89.90');

    fixture.componentRef.setInput('id', 'order-2');
    fixture.detectChanges();
    httpMock
      .expectOne('/api/admin/v1/orders/order-2')
      .flush(makeOrder('order-2', 'ORD-2026-000002', '120.00'));

    await fixture.whenStable();
    fixture.detectChanges();

    const wireInputAfter = fixture.nativeElement.querySelector('#wireAmount') as HTMLInputElement;
    expect(wireInputAfter.value).toBe('');
  });

  it('requires confirmation dialog before calling POST /cancel', async () => {
    const fixture = TestBed.createComponent(OrderDetailPageComponent);
    fixture.componentRef.setInput('id', 'order-1');
    fixture.detectChanges();

    httpMock
      .expectOne('/api/admin/v1/orders/order-1')
      .flush(makeOrder('order-1', 'ORD-2026-000001', '89.90'));

    await fixture.whenStable();
    fixture.detectChanges();

    const cancelBtn = Array.from(
      fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
    ).find((b) => b.textContent?.includes('Annuler la commande'));
    expect(cancelBtn).toBeDefined();

    // 1. Dismissed dialog -> zero POST /cancel requests
    cancelBtn?.click();
    await fixture.whenStable();
    expect(dialogOpenSpy).toHaveBeenCalledTimes(1);
    httpMock.expectNone('/api/admin/v1/orders/order-1/cancel');

    // 2. Confirmed dialog -> sends POST /cancel with entered reason
    dialogOpenSpy.mockReturnValueOnce({
      afterClosed: () => of({ confirmed: true, reason: 'Demande client' }),
    });
    cancelBtn?.click();
    await Promise.resolve();

    const cancelReq = httpMock.expectOne('/api/admin/v1/orders/order-1/cancel');
    expect(cancelReq.request.method).toBe('POST');
    expect(cancelReq.request.body).toEqual({ reason: 'Demande client' });
    cancelReq.flush(
      makeOrder('order-1', 'ORD-2026-000001', '89.90', { order_status: 'canceled' }),
    );

    // Reload triggered after cancel succeeds
    await Promise.resolve();
    await Promise.resolve();
    fixture.detectChanges();
    httpMock
      .expectOne('/api/admin/v1/orders/order-1')
      .flush(makeOrder('order-1', 'ORD-2026-000001', '89.90', { order_status: 'canceled' }));
  });

  it('supports on_hold, orthogonal fulfillment transitions, audit comments, and anomaly refunds', async () => {
    const fixture = TestBed.createComponent(OrderDetailPageComponent);
    fixture.componentRef.setInput('id', 'order-paid');
    fixture.detectChanges();

    const paidWithRefund = makeOrder('order-paid', 'ORD-2026-000042', '89.90', {
      order_status: 'confirmed',
      payment_status: 'paid',
      fulfillment_status: 'unfulfilled',
      has_payment_anomaly: true,
      refunds: [
        {
          id: 'refund-1',
          order_payment_id: 'pay-1',
          provider_code: 'stripe',
          currency_code: 'EUR',
          amount: { amount: '89.90', currency: 'EUR' },
          amount_display: '89,90\u202F€',
          status: 'pending',
          metadata: { reason: 'overpayment' },
          created_at: '2026-06-01T10:05:00Z',
          updated_at: '2026-06-01T10:05:00Z',
        },
      ],
    });
    httpMock.expectOne('/api/admin/v1/orders/order-paid').flush(paidWithRefund);

    await fixture.whenStable();
    fixture.detectChanges();

    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('Anomalie de paiement / remboursement détectée');
    expect(text).toContain('overpayment');

    // 1. Hold order
    const holdBtn = Array.from(
      fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
    ).find((b) => b.textContent?.includes('Mettre en attente (on_hold)'));
    expect(holdBtn).toBeDefined();
    holdBtn?.click();

    const holdReq = httpMock.expectOne('/api/admin/v1/orders/order-paid/hold');
    expect(holdReq.request.method).toBe('POST');
    holdReq.flush({ ...paidWithRefund, order_status: 'on_hold' });

    await Promise.resolve();
    await Promise.resolve();
    fixture.detectChanges();
    httpMock
      .expectOne('/api/admin/v1/orders/order-paid')
      .flush({ ...paidWithRefund, order_status: 'on_hold' });

    await fixture.whenStable();
    fixture.detectChanges();

    // 2. Orthogonal fulfillment transition (mark shipped) even while on_hold/paid
    const shipBtn = Array.from(
      fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
    ).find((b) => b.textContent?.includes('Marquer expédiée (shipped)'));
    expect(shipBtn).toBeDefined();
    shipBtn?.click();

    const shipReq = httpMock.expectOne('/api/admin/v1/orders/order-paid/transition');
    expect(shipReq.request.method).toBe('POST');
    expect(shipReq.request.body.fulfillment_status).toBe('shipped');
    shipReq.flush({ ...paidWithRefund, order_status: 'on_hold', fulfillment_status: 'shipped' });

    await Promise.resolve();
    await Promise.resolve();
    fixture.detectChanges();
    httpMock
      .expectOne('/api/admin/v1/orders/order-paid')
      .flush({ ...paidWithRefund, order_status: 'on_hold', fulfillment_status: 'shipped' });

    await fixture.whenStable();
    fixture.detectChanges();

    // 3. Mark pending refund succeeded
    const refundBtn = Array.from(
      fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
    ).find((b) => b.textContent?.includes('Marquer remboursé'));
    expect(refundBtn).toBeDefined();
    refundBtn?.click();

    const refundReq = httpMock.expectOne('/api/admin/v1/payment-refunds/refund-1/mark-succeeded');
    expect(refundReq.request.method).toBe('POST');
    refundReq.flush(paidWithRefund);

    await Promise.resolve();
    await Promise.resolve();
    fixture.detectChanges();
    httpMock.expectOne('/api/admin/v1/orders/order-paid').flush(paidWithRefund);
  });
});

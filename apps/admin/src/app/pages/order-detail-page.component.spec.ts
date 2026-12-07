import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { signal, Component, input } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { MatDialog } from '@angular/material/dialog';
import { provideRouter } from '@angular/router';
import { of } from 'rxjs';
import { vi } from 'vitest';

import { AdminAuthService } from '../core/admin-auth.service';
import { OrderDetailPageComponent } from './order-detail-page.component';
import { PaymentAlertsPanelComponent } from '../core/payment-alerts-panel.component';

/** The payment alerts panel has its own spec; pages render it as an inert stub here. */
@Component({ selector: 'gelyan-admin-payment-alerts-panel', template: '' })
class PaymentAlertsPanelStubComponent {
  readonly orderId = input<string | undefined>(undefined);
}

function fakeAuth(role: string) {
  const privileged = role === 'super_admin' || role === 'admin';
  return {
    admin: signal({ role_code: role }),
    canWriteConfig: signal(privileged),
    canWritePayments: signal(privileged),
    canWriteCatalogSchema: signal(privileged),
  };
}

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
    subtotal_excl_tax_display: '74,92\u202F€',
    subtotal_incl_tax_display: `${grandTotal}\u202F€`,
    discount_amount_display: '0,00\u202F€',
    shipping_excl_tax_display: '0,00\u202F€',
    shipping_incl_tax_display: '0,00\u202F€',
    tax_amount_display: '14,98\u202F€',
    total_paid_display: '0,00\u202F€',
    total_refunded_display: '0,00\u202F€',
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
    payments: [
      {
        id: `${id}-pay-1`,
        attempt_number: 1,
        provider_code: 'bank_transfer',
        method_title: 'Virement bancaire',
        currency_code: 'EUR',
        amount_authorized: { amount: '0.00', currency: 'EUR' },
        amount_captured: { amount: '0.00', currency: 'EUR' },
        amount_captured_display: '0,00\u202F€',
        amount_refunded: { amount: '0.00', currency: 'EUR' },
        status: 'pending',
        created_at: '2026-06-01T10:00:00Z',
      },
    ],
    refunds: [],
    history: [],
    created_at: '2026-06-01T10:00:00Z',
    updated_at: '2026-06-01T10:00:00Z',
    ...overrides,
  };
}

async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 6; i++) {
    await Promise.resolve();
  }
}

describe('OrderDetailPageComponent', () => {
  let httpMock: HttpTestingController;
  let dialogOpenSpy: ReturnType<typeof vi.fn>;

  async function setup(role = 'admin'): Promise<void> {
    dialogOpenSpy = vi.fn(() => ({ afterClosed: () => of({ confirmed: false, reason: '' }) }));
    await TestBed.configureTestingModule({
      imports: [OrderDetailPageComponent],
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: AdminAuthService, useValue: fakeAuth(role) },
      ],
    })
      .overrideProvider(MatDialog, { useValue: { open: dialogOpenSpy } })
      .overrideComponent(OrderDetailPageComponent, {
        remove: { imports: [PaymentAlertsPanelComponent] },
        add: { imports: [PaymentAlertsPanelStubComponent] },
      })
      .compileComponents();
    httpMock = TestBed.inject(HttpTestingController);
  }

  afterEach(() => {
    httpMock.verify();
  });

  it('does NOT pre-fill receivedAmount and resets wire input when switching orders', async () => {
    await setup();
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
    await setup();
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

  it('supports on_hold, shows no manual fulfillment control, audit comments, and anomaly refunds', async () => {
    await setup();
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
          provider_code: 'bank_transfer',
          currency_code: 'EUR',
          amount: { amount: '89.90', currency: 'EUR' },
          amount_display: '89,90\u202F€',
          status: 'pending',
          can_mark_succeeded: true,
          metadata: { reason: 'late_wire_after_expiry' },
          created_at: '2026-06-01T10:05:00Z',
          updated_at: '2026-06-01T10:05:00Z',
        },
        {
          id: 'refund-2',
          order_payment_id: 'pay-2',
          provider_code: 'stripe',
          currency_code: 'EUR',
          amount: { amount: '89.90', currency: 'EUR' },
          amount_display: '89,90\u202F€',
          status: 'pending',
          can_mark_succeeded: false,
          metadata: { reason: 'overpayment' },
          created_at: '2026-06-01T10:06:00Z',
          updated_at: '2026-06-01T10:06:00Z',
        },
      ],
    });
    httpMock.expectOne('/api/admin/v1/orders/order-paid').flush(paidWithRefund);

    await fixture.whenStable();
    fixture.detectChanges();

    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('Anomalie de paiement / remboursement détectée');
    // Admin amounts are rendered from server-side locale `*_display` fields (never raw `.amount` + ISO).
    expect(text).toContain('74,92\u202F€');
    expect(text).not.toContain('74.92 EUR');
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

    // 2. No manual fulfillment control in P0: a paid order waits for shipments (P1.2), the API
    //    refuses manual status changes (`409 fulfillment_requires_shipments`).
    const shipBtn = Array.from(
      fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
    ).find((b) => /expédiée|expédition partielle|livrée|retournée/i.test(b.textContent ?? ''));
    expect(shipBtn).toBeUndefined();
    const note = fixture.nativeElement.querySelector(
      '[data-testid="shipments-pending-note"]',
    ) as HTMLElement | null;
    expect(note?.textContent).toContain('expéditions (P1.2)');
    httpMock.expectNone('/api/admin/v1/orders/order-paid/transition');

    // 3. Mark pending refund succeeded: only the bank-transfer refund offers the button (Lot D,
    //    `m3`); the Stripe refund still `pending` belongs to the worker and shows a note instead.
    const refundButtons = Array.from(
      fixture.nativeElement.querySelectorAll('button') as NodeListOf<HTMLButtonElement>,
    ).filter((b) => b.textContent?.includes('Marquer remboursé'));
    expect(refundButtons).toHaveLength(1);
    const refundBtn = refundButtons[0];
    const inProgress = fixture.nativeElement.querySelectorAll(
      '[data-testid="refund-in-progress-note"]',
    ) as NodeListOf<HTMLElement>;
    expect(inProgress).toHaveLength(1);
    expect(inProgress[0].textContent).toContain('Remboursement en cours chez le prestataire');

    // Dismissed confirmation -> zero POST /mark-succeeded.
    refundBtn?.click();
    await fixture.whenStable();
    httpMock.expectNone('/api/admin/v1/payment-refunds/refund-1/mark-succeeded');

    dialogOpenSpy.mockReturnValueOnce({
      afterClosed: () => of({ confirmed: true, value: 're_manual_1' }),
    });
    refundBtn?.click();
    await flushMicrotasks();

    const refundReq = httpMock.expectOne('/api/admin/v1/payment-refunds/refund-1/mark-succeeded');
    expect(refundReq.request.method).toBe('POST');
    expect(refundReq.request.body.provider_refund_id).toBe('re_manual_1');
    refundReq.flush(paidWithRefund);

    await Promise.resolve();
    await Promise.resolve();
    fixture.detectChanges();
    httpMock.expectOne('/api/admin/v1/orders/order-paid').flush(paidWithRefund);
  });

  it('hides refund settlement and late-wire recording from the operator role (M11)', async () => {
    await setup('operator');
    const fixture = TestBed.createComponent(OrderDetailPageComponent);
    fixture.componentRef.setInput('id', 'order-canceled');
    fixture.detectChanges();

    httpMock.expectOne('/api/admin/v1/orders/order-canceled').flush(
      makeOrder('order-canceled', 'ORD-2026-000050', '89.90', {
        order_status: 'canceled',
        refunds: [
          {
            id: 'refund-9',
            order_payment_id: 'pay-9',
            provider_code: 'bank_transfer',
            currency_code: 'EUR',
            amount: { amount: '89.90', currency: 'EUR' },
            amount_display: '89,90\u202F€',
            status: 'pending',
            can_mark_succeeded: true,
            metadata: { reason: 'late_wire_after_expiry' },
            created_at: '2026-06-01T10:05:00Z',
            updated_at: '2026-06-01T10:05:00Z',
          },
        ],
      }),
    );
    await fixture.whenStable();
    fixture.detectChanges();

    const text = fixture.nativeElement.textContent as string;
    expect(text).not.toContain('Marquer remboursé');
    // A bank-transfer refund is settled by the merchant, never "in progress at the provider".
    expect(text).not.toContain('Remboursement en cours chez le prestataire');
    expect(text).not.toContain('Virement tardif après annulation');
  });

  it('hides bank transfer confirmation form from the operator role (S2)', async () => {
    await setup('operator');
    const fixture = TestBed.createComponent(OrderDetailPageComponent);
    fixture.componentRef.setInput('id', 'order-wire-pending');
    fixture.detectChanges();

    httpMock
      .expectOne('/api/admin/v1/orders/order-wire-pending')
      .flush(makeOrder('order-wire-pending', 'ORD-2026-000051', '89.90'));
    await fixture.whenStable();
    fixture.detectChanges();

    expect(fixture.nativeElement.querySelector('#wireAmount')).toBeNull();
    const note = fixture.nativeElement.querySelector(
      '[data-testid="wire-confirm-role-note"]',
    ) as HTMLElement | null;
    expect(note?.textContent).toContain('super_admin');
  });
});

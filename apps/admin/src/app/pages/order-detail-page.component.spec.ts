import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { signal, Component, input } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { MatDialog } from '@angular/material/dialog';
import { OverlayContainer } from '@angular/cdk/overlay';
import { provideAdminWidgets } from '@gelyan/admin-sdk';
import { provideRouter } from '@angular/router';
import { of } from 'rxjs';
import { vi } from 'vitest';

import { AdminAuthService } from '../core/admin-auth.service';
import { AdminOrderUpdatesService } from '../core/admin-order-updates.service';
import { OrderContractDialogComponent } from './order-contract-dialog.component';
import { OrderCreditMemosSectionComponent } from './order-credit-memos-section.component';
import { OrderInvoicesSectionComponent } from './order-invoices-section.component';
import { OrderShipmentsSectionComponent } from './order-shipments-section.component';
import { OrderDetailPageComponent } from './order-detail-page.component';
import { PaymentAlertsPanelComponent } from '../core/payment-alerts-panel.component';

/** The payment alerts panel has its own spec; pages render it as an inert stub here. */
@Component({ selector: 'gelyan-admin-payment-alerts-panel', template: '' })
class PaymentAlertsPanelStubComponent {
  readonly orderId = input<string | undefined>(undefined);
}

/** The P1.2 post-payment sections have their own specs; the order page renders them as inert stubs here. */
@Component({ selector: 'gelyan-admin-order-shipments-section', template: '' })
class OrderShipmentsSectionStubComponent {
  readonly orderId = input.required<string>();
  readonly order = input.required<unknown>();
}

@Component({ selector: 'gelyan-admin-order-invoices-section', template: '' })
class OrderInvoicesSectionStubComponent {
  readonly orderId = input.required<string>();
  readonly order = input.required<unknown>();
}

@Component({ selector: 'gelyan-admin-order-credit-memos-section', template: '' })
class OrderCreditMemosSectionStubComponent {
  readonly withdrawalId = input<string | null>(null);
  readonly orderId = input.required<string>();
  readonly order = input.required<unknown>();
}

@Component({ template: '<p>Widget de suivi</p>' })
class OrderSidebarWidget {}

function fakeAuth(role: string) {
  const privileged = role === 'super_admin' || role === 'admin';
  return {
    admin: signal({ role_code: role }),
    canWriteConfig: signal(privileged),
    canWritePayments: signal(privileged),
    canManageMailQueue: signal(false),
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
    next_action: 'confirm_bank_transfer',
    store_name: 'Boutique France',
    expires_at: '2026-06-08T10:00:00Z',
    amount_due_display: '89,90\u202F€',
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
        provideAdminWidgets({
          id: 'tracking',
          title: 'Suivi',
          slot: 'order_sidebar',
          component: OrderSidebarWidget,
        }),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: AdminAuthService, useValue: fakeAuth(role) },
      ],
    })
      .overrideProvider(MatDialog, { useValue: { open: dialogOpenSpy } })
      .overrideComponent(OrderDetailPageComponent, {
        remove: {
          imports: [
            PaymentAlertsPanelComponent,
            OrderShipmentsSectionComponent,
            OrderInvoicesSectionComponent,
            OrderCreditMemosSectionComponent,
          ],
        },
        add: {
          imports: [
            PaymentAlertsPanelStubComponent,
            OrderShipmentsSectionStubComponent,
            OrderInvoicesSectionStubComponent,
            OrderCreditMemosSectionStubComponent,
          ],
        },
      })
      .compileComponents();
    httpMock = TestBed.inject(HttpTestingController);
  }

  afterEach(() => {
    httpMock.verify();
  });

  it.each([
    ['resume_on_hold', 'on_hold', 'paid', 'unfulfilled', ['Lever la suspension']],
    ['complete', 'confirmed', 'paid', 'delivered', ['Marquer la commande terminée']],
    ['none', 'canceled', 'unpaid', 'unfulfilled', []],
  ])('shows the primary action for %s', async (action, status, payment, fulfillment, expected) => {
    await setup('super_admin');
    const fixture = TestBed.createComponent(OrderDetailPageComponent);
    fixture.componentRef.setInput('id', 'order-action');
    fixture.detectChanges();
    httpMock.expectOne('/api/admin/v1/orders/order-action').flush(
      makeOrder('order-action', 'ORD-1', '89,90\u202F€', {
        next_action: action,
        order_status: status,
        payment_status: payment,
        fulfillment_status: fulfillment,
      }),
    );
    await fixture.whenStable();
    fixture.detectChanges();
    const buttons = (fixture.nativeElement as HTMLElement).querySelectorAll(
      'header button[matButton="filled"]',
    );
    expect([...buttons].map((button) => button.textContent?.trim())).toEqual(expected);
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

    const actions = (fixture.nativeElement as HTMLElement).querySelector<HTMLButtonElement>(
      'button[aria-haspopup="menu"]',
    )!;
    const selectCancel = () => {
      actions.click();
      fixture.detectChanges();
      const menu = TestBed.inject(OverlayContainer).getContainerElement();
      [...menu.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')]
        .find((button) => button.textContent?.includes('Annuler la commande'))!
        .click();
      fixture.detectChanges();
    };

    // 1. Dismissed dialog -> zero POST /cancel requests
    selectCancel();
    await fixture.whenStable();
    expect(dialogOpenSpy).toHaveBeenCalledTimes(1);
    httpMock.expectNone('/api/admin/v1/orders/order-1/cancel');

    // 2. Confirmed dialog -> sends POST /cancel with entered reason
    dialogOpenSpy.mockReturnValueOnce({
      afterClosed: () => of({ confirmed: true, reason: 'Demande client' }),
    });
    selectCancel();
    await Promise.resolve();

    const cancelReq = httpMock.expectOne('/api/admin/v1/orders/order-1/cancel');
    expect(cancelReq.request.method).toBe('POST');
    expect(cancelReq.request.body).toEqual({ reason: 'Demande client' });
    cancelReq.flush(makeOrder('order-1', 'ORD-2026-000001', '89.90', { order_status: 'canceled' }));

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
      next_action: 'prepare_shipment',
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
    expect(text).toContain('Anomalie de paiement');
    // Admin amounts are rendered from server-side locale `*_display` fields (never raw `.amount` + ISO).
    expect(text).toContain('14,98\u202F€');
    expect(text).not.toContain('74.92 EUR');
    expect(text).toContain('Paiement en double');
    expect(text).not.toContain('overpayment');

    // 1. Hold order
    (fixture.nativeElement as HTMLElement)
      .querySelector<HTMLButtonElement>('button[aria-haspopup="menu"]')!
      .click();
    fixture.detectChanges();
    const menu = TestBed.inject(OverlayContainer).getContainerElement();
    dialogOpenSpy.mockReturnValueOnce({
      afterClosed: () => of({ confirmed: true, value: 'Adresse à vérifier' }),
    });
    [...menu.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')]
      .find((button) => button.textContent?.includes('Suspendre la commande'))!
      .click();
    await flushMicrotasks();

    const holdReq = httpMock.expectOne('/api/admin/v1/orders/order-paid/hold');
    expect(holdReq.request.body).toEqual({ reason: 'Adresse à vérifier' });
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
    expect(note?.textContent).toContain('La préparation des expéditions sera disponible');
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
    expect(fixture.nativeElement.querySelector('#lateWireAmount')).toBeNull();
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
    expect(note?.textContent).toContain('administrateurs autorisés');
  });

  it('focuses the payment field from the primary action, confirms the exact amount and invalidates the queue', async () => {
    await setup('super_admin');
    const fixture = TestBed.createComponent(OrderDetailPageComponent);
    fixture.componentRef.setInput('id', 'order-wire');
    fixture.detectChanges();
    const order = makeOrder('order-wire', 'ORD-1', '89,90\u202F€');
    httpMock.expectOne('/api/admin/v1/orders/order-wire').flush(order);
    await fixture.whenStable();
    fixture.detectChanges();
    const host = fixture.nativeElement as HTMLElement;
    expect(host.textContent).toContain('Prochaine étape : vérifier votre relevé bancaire');
    expect(host.textContent).toContain('Saisissez le montant lu sur votre relevé.');
    const primary = [...host.querySelectorAll<HTMLButtonElement>('header button')].find((button) =>
      button.textContent?.includes('Confirmer la réception du virement'),
    )!;
    primary.click();
    const amount = host.querySelector<HTMLInputElement>('#wireAmount')!;
    expect(document.activeElement).toBe(amount);
    amount.value = '89,90';
    amount.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    amount.form!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    await flushMicrotasks();
    const confirmation = httpMock.expectOne(
      '/api/admin/v1/orders/order-wire/confirm-bank-transfer',
    );
    expect(confirmation.request.body.received_amount).toEqual({ amount: '89.90', currency: 'EUR' });
    confirmation.flush(order);
    await flushMicrotasks();
    fixture.detectChanges();
    httpMock.expectOne('/api/admin/v1/orders/order-wire').flush({
      ...order,
      next_action: 'prepare_shipment',
      order_status: 'confirmed',
      payment_status: 'paid',
    });
    await fixture.whenStable();
    fixture.detectChanges();
    expect(TestBed.inject(AdminOrderUpdatesService).revision()).toBe(1);
    expect(host.textContent).not.toContain('vérifier votre relevé bancaire');
    expect(host.textContent).toContain("Prochaine étape : préparer l'expédition");
  });

  it('records a late wire for a canceled order with customer-facing wording', async () => {
    await setup('super_admin');
    const fixture = TestBed.createComponent(OrderDetailPageComponent);
    fixture.componentRef.setInput('id', 'order-late');
    fixture.detectChanges();
    const order = makeOrder('order-late', 'ORD-2', '89,90\u202F€', {
      order_status: 'canceled',
      next_action: 'none',
    });
    httpMock.expectOne('/api/admin/v1/orders/order-late').flush(order);
    await fixture.whenStable();
    fixture.detectChanges();
    const host = fixture.nativeElement as HTMLElement;
    expect(host.textContent).toContain('Virement reçu après annulation');
    expect(host.textContent).not.toMatch(/payment_refunds|order_payments/);
    const amount = host.querySelector<HTMLInputElement>('#lateWireAmount')!;
    const reference = host.querySelector<HTMLInputElement>('#lateWireRef')!;
    amount.value = '89,90';
    reference.value = 'REF-123';
    amount.dispatchEvent(new Event('input'));
    reference.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    dialogOpenSpy.mockReturnValueOnce({ afterClosed: () => of({ confirmed: true }) });
    amount.form!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
    await flushMicrotasks();
    const request = httpMock.expectOne('/api/admin/v1/orders/order-late/late-wire-refund');
    expect(request.request.body.bank_reference).toBe('REF-123');
    request.flush(order);
    await flushMicrotasks();
    fixture.detectChanges();
    httpMock.expectOne('/api/admin/v1/orders/order-late').flush(order);
    await fixture.whenStable();
    fixture.detectChanges();
    expect(host.textContent).toContain('Le remboursement reste à effectuer.');
    expect(host.textContent).not.toMatch(/payment_refunds|order_payments/);
  });

  it('renders the merged French timeline, shared sidebar extensions and the contract dialog data', async () => {
    await setup();
    const fixture = TestBed.createComponent(OrderDetailPageComponent);
    fixture.componentRef.setInput('id', 'order-history');
    fixture.detectChanges();
    const pending = {
      order_status: 'pending',
      payment_status: 'pending',
      fulfillment_status: 'unfulfilled',
    };
    const order = makeOrder('order-history', 'ORD-3', '89,90\u202F€', {
      contract_snapshot: { terms_version: '1.0', seller: { legal_name: 'Atelier Test' } },
      history: [
        {
          ...pending,
          id: 'h1',
          actor_display: 'Boutique',
          created_at: '2026-06-01T10:00:00Z',
          comment: 'Order placed',
        },
        {
          ...pending,
          id: 'h2',
          actor_display: 'Émilie Martin',
          created_at: '2026-06-02T10:00:00Z',
          comment: 'Adresse confirmée.',
        },
        {
          ...pending,
          id: 'h3',
          actor_display: 'Émilie Martin',
          created_at: '2026-06-03T10:00:00Z',
          order_status: 'on_hold',
        },
      ],
      tax_breakdown_snapshot: [
        { rate_display: '5,5 %', taxable_amount_display: '20,00 €', vat_amount_display: '1,10 €' },
      ],
    });
    httpMock.expectOne('/api/admin/v1/orders/order-history').flush(order);
    await fixture.whenStable();
    fixture.detectChanges();
    const host = fixture.nativeElement as HTMLElement;
    expect(host.querySelector('aside')?.textContent).toContain('Widget de suivi');
    expect(host.querySelector('ol li:first-child')?.textContent).toContain('Commande suspendue');
    expect(host.querySelector('ol li:nth-child(2)')?.textContent).toContain('Adresse confirmée.');
    expect(host.querySelector('ol li:nth-child(2)')?.textContent).toContain('Émilie Martin');
    expect(host.querySelector('ol li:last-child')?.textContent).toContain('Commande passée');
    expect(host.querySelector('details')?.textContent).toContain('1,10 €');
    expect(host.querySelector('pre')).toBeNull();
    [...host.querySelectorAll('button')]
      .find((button) => button.textContent?.includes("Voir l'instantané contractuel"))!
      .click();
    expect(dialogOpenSpy).toHaveBeenLastCalledWith(
      OrderContractDialogComponent,
      expect.objectContaining({
        data: expect.arrayContaining([{ label: 'Vendeur', value: 'Atelier Test' }]),
      }),
    );
  });

  it('hides « Marquer la commande terminée » for shipped orders and allows it for delivered or returned orders', async () => {
    await setup();
    const fixture = TestBed.createComponent(OrderDetailPageComponent);
    const component = fixture.componentInstance as unknown as {
      canComplete: (order: unknown) => boolean;
    };

    const shipped = makeOrder('order-shipped', 'ORD-SHIP', '50,00\u202F€', {
      order_status: 'confirmed',
      payment_status: 'paid',
      fulfillment_status: 'shipped',
      next_action: 'none',
    });
    const delivered = makeOrder('order-delivered', 'ORD-DELIV', '50,00\u202F€', {
      order_status: 'confirmed',
      payment_status: 'paid',
      fulfillment_status: 'delivered',
      next_action: 'none',
    });
    const returned = makeOrder('order-returned', 'ORD-RET', '50,00\u202F€', {
      order_status: 'confirmed',
      payment_status: 'refunded',
      fulfillment_status: 'returned',
      next_action: 'none',
    });

    expect(component.canComplete(shipped)).toBe(false);
    expect(component.canComplete(delivered)).toBe(true);
    expect(component.canComplete(returned)).toBe(true);

    // Also verify the « Autres actions » menu for the shipped order does not include « Marquer la commande terminée »
    fixture.componentRef.setInput('id', 'order-shipped');
    fixture.detectChanges();
    httpMock.expectOne('/api/admin/v1/orders/order-shipped').flush(shipped);
    await fixture.whenStable();
    fixture.detectChanges();
    const host = fixture.nativeElement as HTMLElement;
    host.querySelector<HTMLButtonElement>('#order-more-actions')!.click();
    fixture.detectChanges();
    const overlay = TestBed.inject(OverlayContainer).getContainerElement();
    expect(overlay.textContent).toContain('Suspendre la commande');
    expect(overlay.textContent).not.toContain('Marquer la commande terminée');
  });

  it('renders human-readable variant selected_options on order lines without raw JSON', async () => {
    await setup();
    const fixture = TestBed.createComponent(OrderDetailPageComponent);
    fixture.componentRef.setInput('id', 'order-var');
    fixture.detectChanges();

    const orderWithVariant = makeOrder('order-var', 'ORD-2026-000099', '79.90', {
      items: [
        {
          id: 'item-var',
          product_id: 'prod-var',
          product_type: 'simple',
          sku: 'KPG-HOODIE-CFG-NOIR-L',
          product_name: 'Hoodie Essentiel Kopang — Noir / L',
          qty_ordered: '1',
          qty_invoiced: '0',
          qty_shipped: '0',
          qty_refunded: '0',
          qty_canceled: '0',
          unit_price_excl_tax: { amount: '66.58', currency: 'EUR' },
          unit_price_incl_tax: { amount: '79.90', currency: 'EUR' },
          unit_price_incl_tax_display: '79,90\u202F€',
          tax_rate_percent: '20.00',
          rate_display: '20\u202F%',
          row_discount_amount: { amount: '0.00', currency: 'EUR' },
          row_tax_amount: { amount: '13.32', currency: 'EUR' },
          row_total_excl_tax: { amount: '66.58', currency: 'EUR' },
          row_total_incl_tax: { amount: '79.90', currency: 'EUR' },
          row_total_incl_tax_display: '79,90\u202F€',
          selected_options: [
            { attribute_code: 'color', attribute_label: 'Couleur', option_code: 'noir', option_label: 'Noir', swatch_type: 'color', swatch_value: '#111111' },
            { attribute_code: 'size', attribute_label: 'Taille', option_code: 'l', option_label: 'L', swatch_type: 'text', swatch_value: 'L' },
          ],
        },
      ],
    });
    httpMock.expectOne('/api/admin/v1/orders/order-var').flush(orderWithVariant);
    await fixture.whenStable();
    fixture.detectChanges();

    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('Couleur : Noir');
    expect(text).toContain('Taille : L');
    expect(text).not.toContain('attribute_code');
  });
});

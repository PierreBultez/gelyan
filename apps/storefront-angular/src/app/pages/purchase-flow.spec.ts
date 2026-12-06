import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { ActivatedRoute, Router, convertToParamMap, provideRouter } from '@angular/router';
import { of } from 'rxjs';
import { vi } from 'vitest';

import { writeStoredCartToken, clearStoredCartToken } from '../core/api-origin';
import type { OrderSnapshot } from '../core/cart-state.service';
import { EXTERNAL_REDIRECT } from '../core/external-redirect';
import {
  cartFixture,
  cartItemFixture,
  flushBootstrap,
  problem,
  settle,
  vatExemptCartFixture,
} from '../testing/fixtures';
import { CartPageComponent } from './cart-page.component';
import { CheckoutPageComponent } from './checkout-page.component';
import { OrderConfirmationPageComponent } from './order-confirmation-page.component';

const N = ' ';
const SNAPSHOT_KEY = 'gelyan_last_order_confirmation';

const rates = [
  {
    carrier_code: 'standard',
    carrier_title: 'Standard',
    method_code: 'fr_colis_suivi',
    method_title: 'Colis suivi France',
    amount: { amount: '5.90', currency: 'EUR' },
    amount_display: `5,90${N}€`,
    price_tax_included: true,
    estimated_days_min: 2,
    estimated_days_max: 3,
    description: null,
  },
];

function snapshot(overrides: Partial<OrderSnapshot> = {}): OrderSnapshot {
  return {
    orderId: 'order-1',
    orderNumber: 'ORD-2026-000042',
    trackingToken: 'trk-secret',
    paymentMethod: 'stripe',
    paymentStatus: 'pending',
    expiresAt: '2026-12-06T11:00:00Z',
    placedAt: '2026-12-06T10:20:00Z',
    redirectUrl: null,
    bankTransfer: null,
    customerFirstName: 'Erik',
    customerEmail: 'erik@example.test',
    shippingAddressLine: 'Erik Lund, 12 rue des Fjords, 35000 Rennes, France',
    companyName: null,
    lines: [{ name: 'Hoodie', qty: 1, totalDisplay: `89,90${N}€`, withdrawalExcluded: false }],
    shippingLabel: 'Colis suivi France',
    shippingDisplay: `5,90${N}€`,
    grandTotalDisplay: `95,80${N}€`,
    taxDisplay: `15,97${N}€`,
    taxRatesLabel: `dont TVA 20${N}%`,
    vatExemptionMention: null,
    ...overrides,
  };
}

function setup(queryParams: Record<string, string> = {}) {
  const redirect = vi.fn();
  TestBed.configureTestingModule({
    providers: [
      provideRouter([]),
      provideHttpClient(),
      provideHttpClientTesting(),
      { provide: EXTERNAL_REDIRECT, useValue: redirect },
      {
        provide: ActivatedRoute,
        useValue: {
          queryParamMap: of(convertToParamMap(queryParams)),
          snapshot: { queryParamMap: convertToParamMap(queryParams) },
        },
      },
    ],
  });
  const router = TestBed.inject(Router);
  vi.spyOn(router, 'navigate').mockResolvedValue(true);
  return { httpMock: TestBed.inject(HttpTestingController), redirect, router };
}

const cartResponse = (cart = cartFixture()) => ({ cart_token: 'tok', cart });

beforeEach(() => {
  sessionStorage.clear();
  writeStoredCartToken('tok');
});
afterEach(() => {
  TestBed.inject(HttpTestingController).verify();
  clearStoredCartToken();
});

describe('CartPageComponent', () => {
  it('shows the shipping line « à l’étape suivante », Total TTC and « dont TVA »', async () => {
    const { httpMock } = setup();
    const fixture = TestBed.createComponent(CartPageComponent);
    fixture.detectChanges();
    httpMock.expectOne('/api/store/v1/cart').flush(cartResponse());
    await settle(fixture);
    const el: HTMLElement = fixture.nativeElement;
    expect(el.querySelector('[data-testid=shipping-line]')?.textContent).toContain('Choix à l’étape suivante');
    expect(el.querySelector('[data-testid=grand-total]')?.textContent).toBe(`89,90${N}€`);
    expect(el.querySelector('[data-testid=vat-line]')?.textContent).toContain(`dont TVA 20${N}%`);
    expect(el.querySelector('[data-testid=vat-mention]')).toBeNull();
  });

  it('shows the Art. 293 B mention and NO « dont TVA » line for an exempt seller', async () => {
    const { httpMock } = setup();
    const fixture = TestBed.createComponent(CartPageComponent);
    fixture.detectChanges();
    httpMock.expectOne('/api/store/v1/cart').flush(cartResponse(vatExemptCartFixture()));
    await settle(fixture);
    const el: HTMLElement = fixture.nativeElement;
    expect(el.querySelector('[data-testid=vat-mention]')?.textContent).toContain('TVA non applicable, art. 293 B du CGI');
    expect(el.querySelector('[data-testid=vat-line]')).toBeNull();
    expect(el.textContent).not.toContain('dont TVA');
  });

  it('shows the L221-28 notice on an excluded line and the selected shipping amount', async () => {
    const { httpMock } = setup();
    const fixture = TestBed.createComponent(CartPageComponent);
    fixture.detectChanges();
    httpMock.expectOne('/api/store/v1/cart').flush(
      cartResponse(
        cartFixture({
          shipping_carrier_code: 'standard',
          shipping_method_code: 'fr_colis_suivi',
          shipping_incl_tax_display: `5,90${N}€`,
          items: [cartItemFixture({ is_withdrawal_excluded: true, product_name: 'Ceinture gravée' })],
        }),
      ),
    );
    await settle(fixture);
    const el: HTMLElement = fixture.nativeElement;
    expect(el.querySelector('[data-testid=cart-line] [role=note]')?.textContent).toContain('art. L221-28');
    expect(el.querySelector('[data-testid=shipping-line]')?.textContent).toContain(`5,90${N}€`);
  });
});

/** Render the checkout, answer `/cart` and `/cart/shipping-rates`, fill a valid form. */
async function openCheckout(cart = cartFixture()) {
  const ctx = setup();
  const fixture = TestBed.createComponent(CheckoutPageComponent);
  fixture.detectChanges();
  flushBootstrap(ctx.httpMock);
  ctx.httpMock.expectOne('/api/store/v1/cart').flush(cartResponse(cart));
  await settle(fixture);
  if (cart.requires_shipping) {
    ctx.httpMock.expectOne('/api/store/v1/cart/shipping-rates').flush({ rates });
    await settle(fixture);
  }
  const el: HTMLElement = fixture.nativeElement;
  const type = (id: string, value: string) => {
    const input = el.querySelector<HTMLInputElement>(`#${id}`)!;
    input.value = value;
    input.dispatchEvent(new Event('input'));
  };
  type('email', 'erik@example.test');
  type('firstName', 'Erik');
  type('lastName', 'Lund');
  type('street1', '12 rue des Fjords');
  type('city', 'Rennes');
  type('postcode', '35000');
  el.querySelector<HTMLInputElement>('#terms')!.click();
  await settle(fixture);
  // Postcode change → debounced PATCH /cart/destination.
  await new Promise((r) => setTimeout(r, 350));
  const destination = ctx.httpMock.match('/api/store/v1/cart/destination');
  for (const req of destination) {
    req.flush(cartResponse({ ...cart, destination_postcode: '35000' }));
  }
  await settle(fixture);
  for (const req of ctx.httpMock.match('/api/store/v1/cart/shipping-rates')) {
    req.flush({ rates });
  }
  await settle(fixture);
  const submit = async () => {
    el.querySelector<HTMLButtonElement>('button[type=submit]')!.click();
    await settle(fixture);
  };
  return { ...ctx, fixture, el, submit };
}

const withShipping = (overrides = {}) =>
  cartFixture({
    shipping_carrier_code: 'standard',
    shipping_method_code: 'fr_colis_suivi',
    shipping_incl_tax_display: `5,90${N}€`,
    grand_total: { amount: '95.80', currency: 'EUR' },
    grand_total_display: `95,80${N}€`,
    ...overrides,
  });

describe('CheckoutPageComponent', () => {
  it('uses the Art. L221-14 submit wording', async () => {
    const { el } = await openCheckout(withShipping());
    expect(el.querySelector('button[type=submit]')?.textContent?.trim()).toBe('Commande avec obligation de paiement');
  });

  it('blocks the order until a shipping method is chosen for physical goods (no API call)', async () => {
    const { el, submit, httpMock } = await openCheckout();
    await submit();
    httpMock.expectNone('/api/store/v1/checkout/place-order');
    expect(el.querySelector('#shipping-error')?.textContent).toContain('Choisissez un mode de livraison');
  });

  it('selects a rate with PATCH /cart/shipping and shows it in the summary', async () => {
    const { el, fixture, httpMock } = await openCheckout();
    el.querySelector<HTMLInputElement>('[data-testid=shipping-option] input')!.click();
    const req = httpMock.expectOne('/api/store/v1/cart/shipping');
    expect(req.request.body).toEqual({ carrier_code: 'standard', method_code: 'fr_colis_suivi' });
    req.flush(cartResponse(withShipping()));
    await settle(fixture);
    expect(el.querySelector('[data-testid=summary-shipping]')?.textContent).toContain(`5,90${N}€`);
    expect(el.querySelector('[data-testid=grand-total]')?.textContent).toBe(`95,80${N}€`);
  });

  it('handles 422 shipping_method_required by reloading cart and rates', async () => {
    const { el, submit, httpMock, fixture } = await openCheckout(withShipping());
    await submit();
    const place = httpMock.expectOne('/api/store/v1/checkout/place-order');
    expect(place.request.body.shipping_method_code).toBe('fr_colis_suivi');
    expect(place.request.body.expected_grand_total).toEqual({ amount: '95.80', currency: 'EUR' });
    place.flush(problem('shipping_method_required', 422), { status: 422, statusText: 'Unprocessable' });
    await settle(fixture);
    httpMock.expectOne('/api/store/v1/cart').flush(cartResponse(cartFixture()));
    await settle(fixture);
    httpMock.expectOne('/api/store/v1/cart/shipping-rates').flush({ rates });
    await settle(fixture);
    expect(el.querySelector('#shipping-error')?.textContent).toContain('Choisissez un mode de livraison');
  });

  it('handles 409 price_changed by refreshing the summary before a new attempt', async () => {
    const { el, submit, httpMock, fixture } = await openCheckout(withShipping());
    await submit();
    httpMock
      .expectOne('/api/store/v1/checkout/place-order')
      .flush(problem('price_changed', 409), { status: 409, statusText: 'Conflict' });
    await settle(fixture);
    httpMock
      .expectOne('/api/store/v1/cart')
      .flush(cartResponse(withShipping({ grand_total: { amount: '99.80', currency: 'EUR' }, grand_total_display: `99,80${N}€` })));
    await settle(fixture);
    httpMock.expectOne('/api/store/v1/cart/shipping-rates').flush({ rates });
    await settle(fixture);
    expect(el.querySelector('[data-testid=checkout-error]')?.textContent).toContain('Le montant de votre commande a changé');
    expect(el.querySelector('[data-testid=grand-total]')?.textContent).toBe(`99,80${N}€`);
  });

  it('places a bank transfer order and opens the confirmation', async () => {
    const { submit, httpMock, fixture, router } = await openCheckout(withShipping());
    await submit();
    const place = httpMock.expectOne('/api/store/v1/checkout/place-order');
    expect(place.request.body.payment_provider_code).toBe('bank_transfer');
    expect(place.request.body.terms_accepted).toBe(true);
    place.flush({
      order_id: 'order-1',
      order_number: 'ORD-2026-000042',
      tracking_token: 'trk',
      order_status: 'pending',
      payment_status: 'pending',
      fulfillment_status: 'unfulfilled',
      grand_total: { amount: '95.80', currency: 'EUR' },
      grand_total_display: `95,80${N}€`,
      expires_at: '2026-12-13T10:00:00Z',
      redirect_url: null,
      bank_transfer_instructions: null,
    });
    await settle(fixture);
    expect(router.navigate).toHaveBeenCalledWith(['/order-confirmation'], { queryParams: { order: 'ORD-2026-000042' } });
    expect(JSON.parse(sessionStorage.getItem(SNAPSHOT_KEY)!).trackingToken).toBe('trk');
  });

  it('redirects to the Stripe Checkout Session for card payment', async () => {
    const { el, submit, httpMock, fixture, redirect } = await openCheckout(withShipping());
    el.querySelector<HTMLInputElement>('[data-testid=pay-stripe] input')!.click();
    await settle(fixture);
    await submit();
    const place = httpMock.expectOne('/api/store/v1/checkout/place-order');
    expect(place.request.body.payment_provider_code).toBe('stripe');
    place.flush({
      order_id: 'order-1',
      order_number: 'ORD-2026-000042',
      tracking_token: 'trk',
      order_status: 'pending',
      payment_status: 'pending',
      fulfillment_status: 'unfulfilled',
      grand_total: { amount: '95.80', currency: 'EUR' },
      grand_total_display: `95,80${N}€`,
      expires_at: '2026-12-06T11:00:00Z',
      redirect_url: 'https://checkout.stripe.com/c/pay/cs_test_1',
      bank_transfer_instructions: null,
    });
    await settle(fixture);
    expect(redirect).toHaveBeenCalledWith('https://checkout.stripe.com/c/pay/cs_test_1');
  });

  it('offers a Stripe retry when the order is created but payment_initiation_failed (503)', async () => {
    const { el, submit, httpMock, fixture } = await openCheckout(withShipping());
    el.querySelector<HTMLInputElement>('[data-testid=pay-stripe] input')!.click();
    await settle(fixture);
    await submit();
    httpMock.expectOne('/api/store/v1/checkout/place-order').flush(
      problem('payment_initiation_failed', 503, { order_id: 'order-1', order_number: 'ORD-2026-000042', tracking_token: 'trk' }),
      { status: 503, statusText: 'Service Unavailable' },
    );
    await settle(fixture);
    expect(el.querySelector('h1')?.textContent).toContain('Paiement non finalisé');
    expect(el.textContent).toContain('ORD-2026-000042');
    expect(el.textContent).toContain('Reprendre le paiement par carte');
  });
});

describe('Stripe cancel return / retry', () => {
  async function openRetry(stored: OrderSnapshot | null) {
    if (stored) {
      sessionStorage.setItem(SNAPSHOT_KEY, JSON.stringify(stored));
    }
    const ctx = setup({ retry_order: 'order-1', payment: 'stripe_canceled' });
    const fixture = TestBed.createComponent(CheckoutPageComponent);
    fixture.detectChanges();
    flushBootstrap(ctx.httpMock);
    await settle(fixture);
    const el: HTMLElement = fixture.nativeElement;
    const retry = async () => {
      [...el.querySelectorAll('button')].find((b) => b.textContent?.includes('Reprendre'))!.click();
      await settle(fixture);
    };
    return { ...ctx, fixture, el, retry };
  }

  it('creates a new payment attempt with the tracking token and follows redirect_url', async () => {
    const { retry, httpMock, fixture, redirect, el } = await openRetry(snapshot());
    expect(el.textContent).toContain('Le paiement par carte a été interrompu');
    await retry();
    const req = httpMock.expectOne('/api/store/v1/orders/order-1/payment-attempts');
    expect(req.request.body).toEqual({ tracking_token: 'trk-secret', payment_provider_code: 'stripe' });
    req.flush({
      order_id: 'order-1',
      order_number: 'ORD-2026-000042',
      order_payment_id: 'pay-2',
      attempt_number: 2,
      provider_code: 'stripe',
      provider_transaction_id: 'cs_test_2',
      redirect_url: 'https://checkout.stripe.com/c/pay/cs_test_2',
      order_expires_at: '2026-12-06T11:31:00Z',
      session_expires_at: '2026-12-06T11:26:00Z',
    });
    await settle(fixture);
    expect(redirect).toHaveBeenCalledWith('https://checkout.stripe.com/c/pay/cs_test_2');
  });

  it('keeps the retry button on payment_attempt_in_progress', async () => {
    const { retry, httpMock, fixture, el } = await openRetry(snapshot());
    await retry();
    httpMock
      .expectOne('/api/store/v1/orders/order-1/payment-attempts')
      .flush(problem('payment_attempt_in_progress', 409), { status: 409, statusText: 'Conflict' });
    await settle(fixture);
    expect(el.querySelector('[data-testid=retry-error]')?.textContent).toContain('déjà en cours');
    expect(el.textContent).toContain('Reprendre le paiement par carte');
  });

  it('explains payment_processing without opening a duplicate session', async () => {
    const { retry, httpMock, fixture, el, redirect } = await openRetry(snapshot());
    await retry();
    httpMock
      .expectOne('/api/store/v1/orders/order-1/payment-attempts')
      .flush(problem('payment_processing', 409), { status: 409, statusText: 'Conflict' });
    await settle(fixture);
    expect(el.querySelector('[data-testid=retry-error]')?.textContent).toContain('en cours de traitement');
    expect(redirect).not.toHaveBeenCalled();
  });

  it('removes the retry button once order_expiry_window_exhausted', async () => {
    const { retry, httpMock, fixture, el } = await openRetry(snapshot());
    await retry();
    httpMock
      .expectOne('/api/store/v1/orders/order-1/payment-attempts')
      .flush(problem('order_expiry_window_exhausted', 409), { status: 409, statusText: 'Conflict' });
    await settle(fixture);
    expect(el.querySelector('[data-testid=retry-error]')?.textContent).toContain('délai de réservation');
    expect(el.textContent).not.toContain('Reprendre le paiement par carte');
  });

  it('explains that the order cannot be resumed from another device (no snapshot)', async () => {
    const { el } = await openRetry(null);
    expect(el.textContent).toContain('Commande introuvable sur cet appareil');
  });
});

describe('OrderConfirmationPageComponent', () => {
  function open(queryParams: Record<string, string>, stored: OrderSnapshot | null) {
    if (stored) {
      sessionStorage.setItem(SNAPSHOT_KEY, JSON.stringify(stored));
    }
    setup(queryParams);
    const fixture = TestBed.createComponent(OrderConfirmationPageComponent);
    fixture.detectChanges();
    return fixture.nativeElement as HTMLElement;
  }

  it('shows bank transfer instructions, reference warning and cancellation date', () => {
    const el = open(
      { order: 'ORD-2026-000042' },
      snapshot({
        paymentMethod: 'bank_transfer',
        expiresAt: '2026-12-12T22:00:00Z',
        bankTransfer: {
          account_holder: 'Kopang Demo SAS',
          bank_name: 'Banque Démo',
          iban: 'FR7600000000000000000000000',
          bic: 'KPNGFR00XXX',
          reference: 'ORD-2026-000042',
          amount_display: `95,80${N}€`,
          currency: 'EUR',
          instructions: '',
        },
      }),
    );
    expect(el.querySelector('h1')?.textContent).toContain('Merci, Erik');
    expect(el.querySelector('[data-testid=iban]')?.textContent).toBe('FR7600000000000000000000000');
    expect(el.textContent).toContain('Indiquez la référence ORD-2026-000042 dans le libellé du virement.');
    expect(el.textContent).toContain('Sans virement reçu le 12 décembre 2026, la commande sera annulée.');
    expect(el.textContent).toContain(`95,80${N}€`);
    expect(el.querySelectorAll('button').length).toBe(3);
  });

  it('handles the Stripe success return (webhook settles the payment)', () => {
    const el = open({ order: 'ORD-2026-000042', payment: 'stripe_success' }, snapshot());
    expect(el.querySelector('[data-testid=payment-badge]')?.textContent).toContain('Paiement en cours de confirmation');
    expect(el.textContent).toContain('Paiement transmis');
    expect(el.querySelector('[data-testid=bank-transfer]')).toBeNull();
  });

  it('never shows another order snapshot than the one in the URL', () => {
    const el = open({ order: 'ORD-2026-999999', payment: 'stripe_success' }, snapshot());
    expect(el.textContent).not.toContain('Erik');
    expect(el.textContent).toContain('ORD-2026-999999');
  });
});

import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { ActivatedRoute, Router, convertToParamMap, provideRouter } from '@angular/router';
import { of } from 'rxjs';
import { vi } from 'vitest';

import { clearStoredCartToken, writeStoredCartToken } from '../core/api-origin';
import { CHECKOUT_ANSWER_TIMEOUT_MS, CartStateService, type OrderSnapshot } from '../core/cart-state.service';
import { EXTERNAL_REDIRECT } from '../core/external-redirect';
import { problemMessage } from '../core/problem';
import { StoreContextService } from '../core/store-context.service';
import {
  bootstrapFixture,
  cartFixture,
  cartItemFixture,
  failBootstrap,
  flushBootstrap,
  problem,
  settle,
  vatExemptCartFixture,
  guestAccountProvider,
  nextRequest,
} from '../testing/fixtures';
import { CartPageComponent } from './cart-page.component';
import { CheckoutPageComponent } from './checkout-page.component';
import { OrderConfirmationPageComponent } from './order-confirmation-page.component';

const N = '\u202F';
const SNAPSHOT_KEY = 'gelyan_last_order_confirmation';
const HOUR = 60 * 60 * 1000;
const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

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
    expiresAt: new Date(Date.now() + HOUR).toISOString(),
    placedAt: new Date(Date.now() - 60_000).toISOString(),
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
      // Guest shopper: the account session lookup is covered by account.service.spec.ts.
      guestAccountProvider(),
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

const placed = (overrides: Record<string, unknown> = {}) => ({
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
  ...overrides,
});

beforeEach(() => {
  sessionStorage.clear();
  writeStoredCartToken('tok');
});
afterEach(() => {
  TestBed.inject(HttpTestingController).verify();
  clearStoredCartToken();
});

describe('CartPageComponent', () => {
  async function openCart(cart = cartFixture()) {
    const ctx = setup();
    const fixture = TestBed.createComponent(CartPageComponent);
    fixture.detectChanges();
    flushBootstrap(ctx.httpMock);
    ctx.httpMock.expectOne('/api/store/v1/cart').flush(cartResponse(cart));
    await settle(fixture);
    return { ...ctx, fixture, el: fixture.nativeElement as HTMLElement };
  }

  it('shows the shipping line « à l’étape suivante », Total TTC and « dont TVA »', async () => {
    const { el } = await openCart();
    expect(el.querySelector('[data-testid=shipping-line]')?.textContent).toContain('Choix à l’étape suivante');
    expect(el.querySelector('[data-testid=grand-total]')?.textContent).toBe(`89,90${N}€`);
    expect(el.querySelector('[data-testid=vat-line]')?.textContent).toContain(`dont TVA 20${N}%`);
    expect(el.querySelector('[data-testid=vat-mention]')).toBeNull();
  });

  it('shows the Art. 293 B mention and NO « dont TVA » line for an exempt seller', async () => {
    const { el } = await openCart(vatExemptCartFixture());
    expect(el.querySelector('[data-testid=vat-mention]')?.textContent).toContain('TVA non applicable, art. 293 B du CGI');
    expect(el.querySelector('[data-testid=vat-line]')).toBeNull();
    expect(el.textContent).not.toContain('dont TVA');
  });

  it('keeps « dont TVA » AND shows a per-rate exemption mention (export / reverse charge)', async () => {
    const base = cartFixture();
    const { el } = await openCart(
      cartFixture({
        tax_breakdown: [
          ...base.tax_breakdown,
          {
            vat_category_code: 'G',
            name: 'Export',
            rate: '0.0000',
            taxable_amount: '10.00',
            vat_amount: '0.00',
            gross_total: '10.00',
            exemption_mention: 'Exonération de TVA, art. 262 I du CGI',
            exemption_reason_code: 'VATEX-EU-G',
          },
        ],
      }),
    );
    expect(el.querySelector('[data-testid=vat-line]')).not.toBeNull();
    expect(el.querySelector('[data-testid=vat-mention]')?.textContent).toContain('art. 262 I du CGI');
  });

  it('shows the line options, its Omnibus reference and the L221-28 notice with the merchant ground', async () => {
    const { el } = await openCart(
      cartFixture({
        shipping_carrier_code: 'standard',
        shipping_method_code: 'fr_colis_suivi',
        shipping_incl_tax_display: `5,90${N}€`,
        items: [
          cartItemFixture({
            is_withdrawal_excluded: true,
            withdrawal_exclusion_reason: 'Bien confectionné selon vos spécifications (art. L221-28 3°).',
            product_name: 'Ceinture gravée',
            custom_options: { gravure: 'E.L.', taille: '95' },
            omnibus: {
              is_on_sale: true,
              show_discount_badge: true,
              discount_percent: 20,
              current_price: { amount: '31.90', currency: 'EUR' },
              current_price_display: `31,90${N}€`,
              reference_price: { amount: '39.90', currency: 'EUR' },
              reference_price_display: `39,90${N}€`,
            },
          } as never),
        ],
      }),
    );
    const line = el.querySelector('[data-testid=cart-line]')!;
    expect(line.querySelector('[data-testid=line-options]')?.textContent).toContain('Gravure : E.L. · Taille : 95');
    expect(line.querySelector('[data-testid=line-omnibus]')?.textContent).toContain(`Prix antérieur (30 j.) : 39,90${N}€`);
    expect(line.querySelector('[role=note]')?.textContent).toContain('Pas de droit de rétractation pour cet article');
    expect(line.querySelector('[role=note]')?.textContent).toContain('Motif : Bien confectionné');
    expect(el.querySelector('[data-testid=shipping-line]')?.textContent).toContain(`5,90${N}€`);
  });

  it('shows unavailable lines excluded from totals, blocks checkout and removes them', async () => {
    const { el, httpMock, fixture } = await openCart(
      cartFixture({
        has_unavailable_items: true,
        items: [cartItemFixture(), cartItemFixture({ id: 'item-2', product_name: 'Bonnet retiré', is_available: false })],
      }),
    );
    expect(el.textContent).toContain('Indisponible, exclu du total');
    expect(el.textContent).toContain('Retirez l’article indisponible pour commander');
    expect(el.querySelector('a[href="/checkout"]')).toBeNull();
    const removeButtons = [...el.querySelectorAll('button')].filter((b) => b.textContent?.includes('Retirer'));
    removeButtons[1]!.click();
    httpMock.expectOne((r) => r.method === 'DELETE' && r.url === '/api/store/v1/cart/items/item-2').flush(cartResponse());
    await settle(fixture);
    expect(el.textContent).not.toContain('Indisponible, exclu du total');
    expect(el.querySelector('a[href="/checkout"]')).not.toBeNull();
  });

  it('keeps the focus on « + » while saving and puts the saved quantity back after an error', async () => {
    const { el, httpMock, fixture } = await openCart();
    const plus = el.querySelector<HTMLButtonElement>('button[aria-label^="Augmenter"]')!;
    plus.focus();
    plus.click();
    fixture.detectChanges();
    const req = httpMock.expectOne((r) => r.method === 'PATCH' && r.url === '/api/store/v1/cart/items/item-1');
    expect(req.request.body).toEqual({ qty: '2' });
    expect(plus.disabled).toBe(false);
    expect(plus.getAttribute('aria-disabled')).toBe('true');
    expect(document.activeElement).toBe(plus);
    req.flush(problem('out_of_stock', 409), { status: 409, statusText: 'Conflict' });
    await settle(fixture);
    expect(el.querySelector<HTMLInputElement>('#qty-item-1')!.value).toBe('1');
    expect(el.textContent).toContain('n’est plus disponible dans la quantité demandée');
  });
});

/** Render the checkout, answer `/cart` and `/cart/shipping-rates`, fill a valid form. */
async function openCheckout(cart = cartFixture(), bootstrap: Parameters<typeof flushBootstrap>[1] = {}) {
  const ctx = setup();
  const fixture = TestBed.createComponent(CheckoutPageComponent);
  fixture.detectChanges();
  flushBootstrap(ctx.httpMock, bootstrap);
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
  // Postcode keystrokes → ONE debounced PATCH /cart/destination with the final value.
  ctx.httpMock.expectNone('/api/store/v1/cart/destination');
  await wait(350);
  const destination = ctx.httpMock.expectOne('/api/store/v1/cart/destination');
  expect(destination.request.body).toEqual({ country_code: 'FR', postcode: '35000' });
  destination.flush(cartResponse({ ...cart, destination_postcode: '35000' }));
  await settle(fixture);
  if (cart.requires_shipping) {
    ctx.httpMock.expectOne('/api/store/v1/cart/shipping-rates').flush({ rates });
    await settle(fixture);
  }
  const submit = async () => {
    el.querySelector<HTMLButtonElement>('button[type=submit]')!.click();
    await settle(fixture);
  };
  return { ...ctx, fixture, el, type, submit };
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
  it('uses the Art. L221-14 submit wording and offers only the enabled payment modules', async () => {
    const { el } = await openCheckout(withShipping(), {
      payment_methods: [{ code: 'bank_transfer', title: 'Virement bancaire' }],
    });
    expect(el.querySelector('button[type=submit]')?.textContent?.trim()).toBe('Commande avec obligation de paiement');
    expect(el.querySelector('[data-testid=pay-bank-transfer]')).not.toBeNull();
    expect(el.querySelector('[data-testid=pay-stripe]')).toBeNull();
    expect(el.querySelector<HTMLInputElement>('[data-testid=pay-bank-transfer] input')!.checked).toBe(true);
  });

  it('takes no order when no CGV version is published (terms_version = null)', async () => {
    const ctx = setup();
    const fixture = TestBed.createComponent(CheckoutPageComponent);
    fixture.detectChanges();
    flushBootstrap(ctx.httpMock, { terms_version: null });
    ctx.httpMock.expectOne('/api/store/v1/cart').flush(cartResponse(withShipping()));
    await settle(fixture);
    ctx.httpMock.expectOne('/api/store/v1/cart/shipping-rates').flush({ rates });
    await settle(fixture);
    const el: HTMLElement = fixture.nativeElement;
    expect(el.querySelector('[data-testid=checkout-closed]')?.textContent).toContain('conditions générales de vente ne sont pas publiées');
    expect(el.querySelector('form')).toBeNull();
  });

  it('keeps the destination already saved on the cart when it is in memory (no PATCH to FR)', async () => {
    const ctx = setup();
    const gpCart = withShipping({ destination_country: 'GP', destination_postcode: '97110' });
    // The cart page already loaded the cart (GP destination saved by an earlier checkout visit).
    const loaded = TestBed.inject(CartStateService).loadCart();
    ctx.httpMock.expectOne('/api/store/v1/cart').flush(cartResponse(gpCart));
    await loaded;
    const fixture = TestBed.createComponent(CheckoutPageComponent);
    fixture.detectChanges();
    flushBootstrap(ctx.httpMock);
    await settle(fixture);
    ctx.httpMock.expectOne('/api/store/v1/cart/shipping-rates').flush({ rates });
    await settle(fixture);
    await wait(350);
    ctx.httpMock.expectNone('/api/store/v1/cart/destination');
    expect(fixture.nativeElement.querySelector('#postcode').value).toBe('97110');
  });

  it('sends a country change at once (DOM GP) and the shipping method stays required', async () => {
    const { fixture, httpMock } = await openCheckout(withShipping());
    (fixture.componentInstance as unknown as { model: { update: (fn: (m: object) => object) => void } }).model.update(
      (m) => ({ ...m, countryCode: 'GP', postcode: '97110' }),
    );
    fixture.detectChanges();
    const req = httpMock.expectOne('/api/store/v1/cart/destination');
    expect(req.request.body).toEqual({ country_code: 'GP', postcode: '97110' });
    req.flush(cartResponse(withShipping({ destination_country: 'GP', destination_postcode: '97110', shipping_carrier_code: null, shipping_method_code: null })));
    await settle(fixture);
    httpMock.expectOne('/api/store/v1/cart/shipping-rates').flush({ rates: [] });
    await settle(fixture);
    expect(fixture.nativeElement.querySelector('#shipping-error')?.textContent).toContain('n’est plus proposé');
  });

  it('blocks the order until a shipping method is chosen (summary + inline error, no API call)', async () => {
    const { el, submit, httpMock } = await openCheckout();
    await submit();
    httpMock.expectNone('/api/store/v1/checkout/place-order');
    expect(el.querySelector('#shipping-error')?.textContent).toContain('Choisissez un mode de livraison');
    expect(el.querySelector('[data-testid=error-summary]')?.textContent).toContain('Choisissez un mode de livraison.');
  });

  it('requires the CGV: the summary links the unchecked box and no order is sent', async () => {
    const { el, submit, httpMock, fixture } = await openCheckout(withShipping());
    el.querySelector<HTMLInputElement>('#terms')!.click();
    await settle(fixture);
    await submit();
    httpMock.expectNone('/api/store/v1/checkout/place-order');
    const summary = el.querySelector('[data-testid=error-summary]')!;
    expect(summary.querySelector('a[href="#terms"]')?.textContent).toContain('Acceptez les conditions générales de vente');
    expect(el.querySelector('#terms')?.getAttribute('aria-invalid')).toBe('true');
  });

  it('marks invalid fields with aria-invalid and describes them by their error', async () => {
    const { el, submit, fixture, type } = await openCheckout(withShipping());
    type('email', 'pas-un-email');
    await settle(fixture);
    await submit();
    const emailInput = el.querySelector('#email')!;
    expect(emailInput.getAttribute('aria-invalid')).toBe('true');
    expect(emailInput.getAttribute('aria-describedby')).toBe('email-hint email-error');
    expect(el.querySelector('#street1')?.getAttribute('aria-invalid')).toBeNull();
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

  it('runs a pending postcode sync before placing the order', async () => {
    const { submit, httpMock, fixture, type } = await openCheckout(withShipping());
    type('postcode', '35200');
    await settle(fixture);
    await submit(); // within the 300 ms debounce
    const dest = httpMock.expectOne('/api/store/v1/cart/destination');
    expect(dest.request.body).toEqual({ country_code: 'FR', postcode: '35200' });
    httpMock.expectNone('/api/store/v1/checkout/place-order');
    dest.flush(cartResponse(withShipping({ destination_postcode: '35200' })));
    await settle(fixture);
    httpMock.expectOne('/api/store/v1/cart/shipping-rates').flush({ rates });
    await settle(fixture);
    const place = httpMock.expectOne('/api/store/v1/checkout/place-order');
    expect(place.request.body.shipping_address.postcode).toBe('35200');
    place.flush(placed());
    await settle(fixture);
  });

  it('explains an address the shop never answered, frees the methods, and orders after « Réessayer » (P15D-005)', async () => {
    const { el, submit, type, httpMock, fixture } = await openCheckout(withShipping());
    const DESTINATION = '/api/store/v1/cart/destination';
    const alert = () => el.querySelector<HTMLElement>('[data-testid=destination-error]');
    const radio = () => el.querySelector<HTMLInputElement>('#shipping input[type=radio]')!;
    vi.useFakeTimers();
    try {
      type('postcode', '35200');
      fixture.detectChanges();
      await vi.advanceTimersByTimeAsync(400);
      httpMock.expectOne(DESTINATION);
      await vi.advanceTimersByTimeAsync(CHECKOUT_ANSWER_TIMEOUT_MS + 10);
      fixture.detectChanges();
    } finally {
      vi.useRealTimers();
    }
    expect(alert()?.textContent).toContain('ne répond pas');
    expect(radio().disabled).toBe(false);

    // The order asks again: costs of another address are never confirmed.
    await submit();
    httpMock.expectNone('/api/store/v1/checkout/place-order');
    httpMock.expectOne(DESTINATION).flush(null, { status: 503, statusText: 'x' });
    await settle(fixture);
    httpMock.expectNone('/api/store/v1/checkout/place-order');
    expect(alert()).not.toBeNull();

    alert()!.querySelector('button')!.click();
    httpMock.expectOne(DESTINATION).flush(cartResponse(withShipping({ destination_postcode: '35200' })));
    await settle(fixture);
    httpMock.expectOne('/api/store/v1/cart/shipping-rates').flush({ rates });
    await settle(fixture);
    expect(alert()).toBeNull();
    await submit();
    httpMock.expectOne('/api/store/v1/checkout/place-order').flush(placed());
    await settle(fixture);
  });

  it('handles 422 shipping_method_required by reloading cart and rates', async () => {
    const { el, submit, httpMock, fixture } = await openCheckout(withShipping());
    await submit();
    httpMock
      .expectOne('/api/store/v1/checkout/place-order')
      .flush(problem('shipping_method_required', 422), { status: 422, statusText: 'Unprocessable Entity' });
    await settle(fixture);
    httpMock.expectOne('/api/store/v1/cart').flush(cartResponse(cartFixture()));
    await settle(fixture);
    httpMock.expectOne('/api/store/v1/cart/shipping-rates').flush({ rates });
    await settle(fixture);
    expect(el.querySelector('#shipping-error')?.textContent).toContain('Choisissez un mode de livraison');
  });

  it('handles 409 price_changed: refreshes the summary and puts the cart back on the sent address', async () => {
    const { el, submit, httpMock, fixture } = await openCheckout(withShipping());
    await submit();
    httpMock
      .expectOne('/api/store/v1/checkout/place-order')
      .flush(problem('price_changed', 409), { status: 409, statusText: 'Conflict' });
    await settle(fixture);
    // The server cart drifted to another destination: realign it on the form before a new attempt.
    httpMock
      .expectOne('/api/store/v1/cart')
      .flush(cartResponse(withShipping({ destination_country: 'BE', destination_postcode: null, grand_total_display: `97,10${N}€` })));
    await settle(fixture);
    const realign = httpMock.expectOne('/api/store/v1/cart/destination');
    expect(realign.request.body).toEqual({ country_code: 'FR', postcode: '35000' });
    realign.flush(cartResponse(withShipping({ destination_postcode: '35000' })));
    await settle(fixture);
    httpMock.expectOne('/api/store/v1/cart/shipping-rates').flush({ rates });
    await settle(fixture);
    expect(el.querySelector('[data-testid=checkout-error]')?.textContent).toContain('Le montant de votre commande a changé');
    expect(el.querySelector('[data-testid=grand-total]')?.textContent).toBe(`95,80${N}€`);
  });

  it('places a bank transfer order with the published CGV version and the machine total', async () => {
    const { submit, httpMock, fixture, router } = await openCheckout(withShipping());
    await submit();
    const place = httpMock.expectOne('/api/store/v1/checkout/place-order');
    expect(place.request.body.payment_provider_code).toBe('bank_transfer');
    expect(place.request.body.terms_accepted).toBe(true);
    expect(place.request.body.terms_version).toBe('demo-v1.0-fr');
    expect(place.request.body.expected_grand_total).toEqual({ amount: '95.80', currency: 'EUR' });
    expect(place.request.body.billing_address).toEqual(place.request.body.shipping_address);
    place.flush(placed());
    await settle(fixture);
    expect(router.navigate).toHaveBeenCalledWith(['/order-confirmation'], { queryParams: { order: 'ORD-2026-000042' } });
    expect(JSON.parse(sessionStorage.getItem(SNAPSHOT_KEY)!).trackingToken).toBe('trk');
  });

  it('keeps the form when the CGV cannot be checked again, and orders only once they are', async () => {
    const { el, submit, httpMock, fixture } = await openCheckout(withShipping());
    TestBed.inject(StoreContextService).refresh();
    fixture.detectChanges();
    failBootstrap(httpMock);
    await settle(fixture);
    const unverified = () => el.querySelector('[data-testid=terms-unverified]');
    expect(unverified()?.textContent).toContain('Votre saisie est conservée');
    expect(el.querySelector<HTMLInputElement>('#email')!.value).toBe('erik@example.test');

    // Submitting tries again by itself; still down, nothing is ordered.
    el.querySelector<HTMLButtonElement>('button[type=submit]')!.click();
    await nextRequest(fixture, httpMock, (r) => r.url.endsWith('/bootstrap')).then((r) =>
      r.flush(null, { status: 503, statusText: 'Service Unavailable' }));
    await settle(fixture);
    httpMock.expectNone('/api/store/v1/checkout/place-order');
    expect(unverified()).not.toBeNull();

    unverified()!.querySelector('button')!.click();
    fixture.detectChanges();
    flushBootstrap(httpMock);
    await settle(fixture);
    expect(unverified()).toBeNull();
    await submit();
    expect(httpMock.expectOne('/api/store/v1/checkout/place-order').request.body.terms_version).toBe('demo-v1.0-fr');
  });

  it('waits for a slow check of the CGV before ordering', async () => {
    const { el, httpMock, fixture } = await openCheckout(withShipping());
    TestBed.inject(StoreContextService).refresh();
    fixture.detectChanges();
    el.querySelector<HTMLButtonElement>('button[type=submit]')!.click();
    await wait(30);
    httpMock.expectNone('/api/store/v1/checkout/place-order');
    flushBootstrap(httpMock);
    await settle(fixture);
    httpMock.expectOne('/api/store/v1/checkout/place-order');
  });

  it('gives the button back when the check of the CGV never answers, and orders only on a new submit', async () => {
    const { el, submit, httpMock, fixture } = await openCheckout(withShipping());
    const bootstrap = (r: { url: string }) => r.url.endsWith('/bootstrap');
    const unverified = () => el.querySelector<HTMLElement>('[data-testid=terms-unverified]');
    const button = () => el.querySelector<HTMLButtonElement>('button[type=submit]')!;
    /** Runs `act`, then lets 8 s pass without any answer. */
    const silence = async (act: () => void) => {
      vi.useFakeTimers();
      try {
        act();
        await vi.advanceTimersByTimeAsync(7_000);
        fixture.detectChanges();
        expect(button().getAttribute('aria-busy')).toBe(act === send ? 'true' : null);
        await vi.advanceTimersByTimeAsync(1_500);
        fixture.detectChanges();
      } finally {
        vi.useRealTimers();
      }
    };
    const send = () => button().click();

    TestBed.inject(StoreContextService).refresh();
    fixture.detectChanges();
    const silent = httpMock.expectOne(bootstrap);
    await silence(send);
    expect(unverified()?.textContent).toContain('Réessayer');
    expect(button().getAttribute('aria-busy')).toBeNull();
    expect(el.querySelector<HTMLInputElement>('#email')!.value).toBe('erik@example.test');
    expect(el.querySelector<HTMLInputElement>('#terms')!.checked).toBe(true);
    // The request is given up: a late answer has nobody left to order for.
    expect(silent.cancelled).toBe(true);
    httpMock.expectNone('/api/store/v1/checkout/place-order');

    // « Réessayer » asks again, and is bounded too.
    await silence(() => unverified()!.querySelector('button')!.click());
    expect(httpMock.expectOne(bootstrap).cancelled).toBe(true);
    expect(unverified()).not.toBeNull();

    unverified()!.querySelector('button')!.click();
    (await nextRequest(fixture, httpMock, bootstrap)).flush(bootstrapFixture());
    await settle(fixture);
    expect(unverified()).toBeNull();
    httpMock.expectNone('/api/store/v1/checkout/place-order');
    await submit();
    httpMock.expectOne('/api/store/v1/checkout/place-order');
  });

  it('asks to accept the CGV again when they change while the page is open', async () => {
    const { el, submit, httpMock, fixture } = await openCheckout(withShipping());
    TestBed.inject(StoreContextService).refresh();
    fixture.detectChanges();
    flushBootstrap(httpMock, { terms_version: 'v2' });
    await settle(fixture);
    expect(el.querySelector<HTMLInputElement>('#terms')!.checked).toBe(false);
    expect(el.querySelector('[data-testid=checkout-error]')?.textContent).toContain('viennent de changer');
    await submit();
    httpMock.expectNone('/api/store/v1/checkout/place-order');
    el.querySelector<HTMLInputElement>('#terms')!.click();
    await submit();
    expect(httpMock.expectOne('/api/store/v1/checkout/place-order').request.body.terms_version).toBe('v2');
  });

  it('sends a separate billing address when « Adresse de facturation identique » is unticked', async () => {
    const { el, submit, httpMock, fixture, type } = await openCheckout(withShipping());
    const same = [...el.querySelectorAll<HTMLLabelElement>('label.kp-check')]
      .find((l) => l.textContent?.includes('Adresse de facturation identique'))!
      .querySelector('input')!;
    expect(same.checked).toBe(true);
    same.click();
    await settle(fixture);
    type('billingFirstName', 'Atelier');
    type('billingLastName', 'Lund');
    type('billingStreet1', '3 quai des Indes');
    type('billingPostcode', '56100');
    type('billingCity', 'Lorient');
    await settle(fixture);
    await submit();
    const place = httpMock.expectOne('/api/store/v1/checkout/place-order');
    expect(place.request.body.billing_address).toMatchObject({ street_line1: '3 quai des Indes', postcode: '56100', city: 'Lorient' });
    expect(place.request.body.shipping_address).toMatchObject({ postcode: '35000', city: 'Rennes' });
    place.flush(placed());
    await settle(fixture);
    expect(JSON.parse(sessionStorage.getItem(SNAPSHOT_KEY)!).billingAddressLine).toContain('3 quai des Indes');
  });

  it('redirects to the Stripe Checkout Session for card payment', async () => {
    const { el, submit, httpMock, fixture, redirect } = await openCheckout(withShipping());
    el.querySelector<HTMLInputElement>('[data-testid=pay-stripe] input')!.click();
    await settle(fixture);
    await submit();
    const place = httpMock.expectOne('/api/store/v1/checkout/place-order');
    expect(place.request.body.payment_provider_code).toBe('stripe');
    place.flush(placed({ redirect_url: 'https://checkout.stripe.com/c/pay/cs_test_1' }));
    await settle(fixture);
    expect(redirect).toHaveBeenCalledWith('https://checkout.stripe.com/c/pay/cs_test_1');
    expect(el.querySelector('[data-testid=redirecting]')).not.toBeNull();
    expect(el.textContent).not.toContain('Paiement non finalisé');
  });

  it('never follows a non-Stripe redirect: the committed order gets the retry screen', async () => {
    const { el, submit, httpMock, fixture, redirect, router } = await openCheckout(withShipping());
    el.querySelector<HTMLInputElement>('[data-testid=pay-stripe] input')!.click();
    await settle(fixture);
    await submit();
    httpMock.expectOne('/api/store/v1/checkout/place-order').flush(placed({ redirect_url: 'https://evil.example/pay' }));
    await settle(fixture);
    expect(redirect).not.toHaveBeenCalled();
    expect(router.navigate).not.toHaveBeenCalled();
    expect(el.querySelector('h1')?.textContent).toContain('Paiement non finalisé');
    expect(el.textContent).toContain('n’a pas pu être lancé');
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

  it('back from Stripe (« Précédent »): the pending order of this tab is resumed, not an empty cart', async () => {
    sessionStorage.setItem(SNAPSHOT_KEY, JSON.stringify(snapshot()));
    clearStoredCartToken(); // spent by place-order
    const ctx = setup();
    const fixture = TestBed.createComponent(CheckoutPageComponent);
    fixture.detectChanges();
    flushBootstrap(ctx.httpMock);
    ctx.httpMock.expectOne('/api/store/v1/cart').flush({ cart_token: null, cart: cartFixture({ items: [] }) });
    await settle(fixture);
    const el: HTMLElement = fixture.nativeElement;
    expect(el.querySelector('h1')?.textContent).toContain('Paiement non finalisé');
    expect(el.textContent).toContain('Le paiement par carte n’a pas été finalisé');
    expect(el.textContent).not.toContain('Votre panier est vide');
  });
});

describe('Stripe cancel return / retry', () => {
  async function openRetry(stored: OrderSnapshot | null, payment = 'stripe_canceled') {
    if (stored) {
      sessionStorage.setItem(SNAPSHOT_KEY, JSON.stringify(stored));
    }
    const ctx = setup({ retry_order: 'order-1', payment });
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
    expect(document.activeElement?.textContent).toContain('Paiement non finalisé');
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

  it('ignores a retry URL without the Stripe cancel marker', async () => {
    const { el } = await openRetry(snapshot(), 'other');
    expect(el.textContent).toContain('Commande introuvable sur cet appareil');
    expect(el.textContent).not.toContain('trk-secret');
  });
});

describe('OrderConfirmationPageComponent', () => {
  function open(queryParams: Record<string, string>, stored: OrderSnapshot | null) {
    if (stored) {
      sessionStorage.setItem(SNAPSHOT_KEY, JSON.stringify(stored));
    }
    const { httpMock } = setup(queryParams);
    const fixture = TestBed.createComponent(OrderConfirmationPageComponent);
    fixture.detectChanges();
    flushBootstrap(httpMock);
    fixture.detectChanges();
    return fixture.nativeElement as HTMLElement;
  }

  it('rehydrates the bank transfer instructions from sessionStorage (page reload)', () => {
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

  it('P1.4i: shows the frozen reference of an announced reduction under its line', () => {
    const el = open(
      { order: 'ORD-2026-000042' },
      snapshot({
        lines: [
          {
            name: 'Hoodie',
            qty: 1,
            totalDisplay: `71,92${N}€`,
            withdrawalExcluded: false,
            cartReductions: [
              {
                sales_rule_id: 'rule-1',
                label: 'Noël -20 %',
                discount_amount: { amount: '17.98', currency: 'EUR' },
                discount_amount_display: `17,98${N}€`,
                discounted_quantity: '1',
                reference_unit_price: { amount: '89.90', currency: 'EUR' },
                reference_unit_price_display: `89,90${N}€`,
                resulting_line_amount: { amount: '71.92', currency: 'EUR' },
                resulting_line_amount_display: `71,92${N}€`,
              },
            ],
          },
        ],
      }),
    );
    const block = el.querySelector('[data-testid=cart-reduction]')!;
    expect(block.textContent).toContain('Prix de référence (30 jours) par article');
    expect(block.querySelector('[data-testid=cart-reduction-reference]')?.textContent).toBe(`89,90${N}€`);
    expect(block.textContent).toContain(`−17,98${N}€`);
  });

  it('handles the Stripe success return without claiming the payment is confirmed; drops the tracking token', () => {
    const el = open({ order: 'ORD-2026-000042', payment: 'stripe_success' }, snapshot());
    expect(el.querySelector('[data-testid=payment-badge]')?.textContent).toContain('Paiement en cours de confirmation');
    expect(el.textContent).toContain('dès que Stripe nous notifie le paiement');
    expect(el.querySelectorAll('.kp-step.is-done')).toHaveLength(1);
    expect(el.querySelector('[data-testid=bank-transfer]')).toBeNull();
    const stored = JSON.parse(sessionStorage.getItem(SNAPSHOT_KEY)!);
    expect(stored.trackingToken).toBe('');
    expect(stored.paymentReturned).toBe(true);
  });

  it('keeps the account offer proof after the Stripe return and never puts the address in the URL', () => {
    const el = open({ order: 'ORD-2026-000042', payment: 'stripe_success' }, snapshot());
    const stored = JSON.parse(sessionStorage.getItem(SNAPSHOT_KEY)!);
    expect(stored.trackingToken).toBe('');
    expect(stored.accountOfferToken).toBe('trk-secret');
    const link = el.querySelector<HTMLAnchorElement>('[data-testid=account-offer] a')!;
    expect(link.getAttribute('href')).toBe('/compte/inscription');
    const router = TestBed.inject(Router);
    const go = vi.spyOn(router, 'navigateByUrl').mockResolvedValue(true);
    link.click();
    expect(go).toHaveBeenCalledTimes(1);
    expect(go.mock.calls[0]![1]?.state).toEqual({
      email: 'erik@example.test',
      orderId: 'order-1',
      orderToken: 'trk-secret',
    });
  });

  it('never shows another order snapshot than the one in the URL', () => {
    const el = open({ order: 'ORD-2026-999999', payment: 'stripe_success' }, snapshot());
    expect(el.textContent).not.toContain('Erik');
    expect(el.textContent).toContain('ORD-2026-999999');
  });

  it('forgets a snapshot older than 14 days', () => {
    const el = open({ order: 'ORD-2026-000042' }, snapshot({ placedAt: new Date(Date.now() - 15 * 24 * HOUR).toISOString() }));
    expect(el.textContent).toContain('Aucune commande récente');
    expect(sessionStorage.getItem(SNAPSHOT_KEY)).toBeNull();
  });
});

describe('CartStateService', () => {
  it('only the latest cart request may replace the cart (out-of-order responses)', async () => {
    const { httpMock } = setup();
    const state = TestBed.inject(CartStateService);
    const first = state.updateDestination('FR', '75001');
    const second = state.updateItemQty('item-1', 2);
    const r1 = httpMock.expectOne('/api/store/v1/cart/destination');
    const r2 = httpMock.expectOne('/api/store/v1/cart/items/item-1');
    r2.flush(cartResponse(cartFixture({ destination_country: 'GP', destination_postcode: '97110' })));
    r1.flush(cartResponse(cartFixture({ destination_country: 'FR', destination_postcode: '75001' })));
    await second;
    expect(await first).toBeNull();
    expect(state.cart()?.destination_country).toBe('GP');
    expect(state.loading()).toBe(false);
  });

  it('a delivery method waits for the destination in progress, and the reverse (P1.5d)', async () => {
    const { httpMock } = setup();
    const state = TestBed.inject(CartStateService);
    const DESTINATION = '/api/store/v1/cart/destination';
    const SHIPPING = '/api/store/v1/cart/shipping';
    const destination = state.updateDestination('FR', '69001');
    const method = state.selectShipping('standard', 'home');
    // Sent together, the server could apply the destination last and drop the method.
    httpMock.expectNone(SHIPPING);
    httpMock.expectOne(DESTINATION).flush(null, { status: 503, statusText: 'x' });
    await expect(destination).rejects.toBeDefined();
    await vi.waitFor(() => {
      httpMock.expectOne(SHIPPING).flush(cartResponse(cartFixture({ shipping_carrier_code: 'standard', shipping_method_code: 'home' })));
    });
    await method;
    expect(state.cart()?.shipping_method_code).toBe('home');

    const again = state.selectShipping('standard', 'home');
    const next = state.updateDestination('FR', '13001');
    httpMock.expectNone(DESTINATION);
    httpMock.expectOne(SHIPPING).flush(cartResponse(cartFixture()));
    await again;
    await vi.waitFor(() => {
      httpMock.expectOne(DESTINATION).flush(cartResponse(cartFixture({ destination_postcode: '13001' })));
    });
    expect((await next)?.destination_postcode).toBe('13001');
  });

  it('a silent address does not hold the delivery method, and only the newest address waits (P15D-005)', async () => {
    const { httpMock } = setup();
    const state = TestBed.inject(CartStateService);
    const DESTINATION = '/api/store/v1/cart/destination';
    vi.useFakeTimers();
    try {
      const silent = state.updateDestination('FR', '69001');
      const failure = silent.catch((err: unknown) => err);
      const replaced = state.updateDestination('FR', '13001');
      const newest = state.updateDestination('FR', '44000');
      const method = state.selectShipping('standard', 'home');
      const held = httpMock.expectOne(DESTINATION);
      await vi.advanceTimersByTimeAsync(CHECKOUT_ANSWER_TIMEOUT_MS + 10);
      expect(held.cancelled).toBe(true);
      expect(problemMessage(await failure, 'x')).toContain('ne répond pas');
      const sent = httpMock.expectOne(DESTINATION);
      expect(sent.request.body).toEqual({ country_code: 'FR', postcode: '44000' });
      sent.flush(cartResponse(cartFixture({ destination_postcode: '44000' })));
      await vi.advanceTimersByTimeAsync(1);
      httpMock.expectOne('/api/store/v1/cart/shipping').flush(cartResponse(cartFixture()));
      await vi.advanceTimersByTimeAsync(1);
      expect(await replaced).toBeNull();
      await Promise.all([newest, method]);
    } finally {
      vi.useRealTimers();
    }
  });
});

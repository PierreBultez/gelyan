import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import type { CartDto } from '@gelyan/sdk-angular';

import { clearStoredCartToken, writeStoredCartToken } from '../core/api-origin';
import { cartFixture, flushBootstrap, guestAccountProvider, problem, settle } from '../testing/fixtures';
import { CheckoutPageComponent } from './checkout-page.component';

const N = ' ';
const PLACE_ORDER = '/api/store/v1/checkout/place-order';
const RATES = '/api/store/v1/cart/shipping-rates';
const home = {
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
  is_pickup_point: false,
  pickup_countries: [],
};

const couponCart: Partial<CartDto> = {
  destination_country: 'FR',
  destination_postcode: '75001',
  shipping_carrier_code: 'standard',
  shipping_method_code: 'fr_colis_suivi',
  coupon_code: 'UNIQUE10',
  coupon_status: { status: 'applied', code: 'UNIQUE10' },
  applied_rules: [
    {
      sales_rule_id: 'rule-1',
      label: 'Bon unique -10 €',
      coupon_code: 'UNIQUE10',
      discount_amount: { amount: '10.00', currency: 'EUR' },
      discount_amount_display: `10,00${N}€`,
      shipping_discount_amount: { amount: '0.00', currency: 'EUR' },
      shipping_discount_amount_display: `0,00${N}€`,
      total_discount_amount: { amount: '10.00', currency: 'EUR' },
      total_discount_amount_display: `10,00${N}€`,
    },
  ],
};

async function openCheckout() {
  TestBed.configureTestingModule({
    providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting(), guestAccountProvider()],
  });
  const http = TestBed.inject(HttpTestingController);
  const fixture = TestBed.createComponent(CheckoutPageComponent);
  document.body.appendChild(fixture.nativeElement);
  fixture.detectChanges();
  flushBootstrap(http);
  await settle(fixture);
  http.expectOne('/api/store/v1/cart').flush({ cart_token: 'tok', cart: cartFixture(couponCart) });
  await settle(fixture);
  for (const r of http.match(RATES)) r.flush({ rates: [home] });
  await settle(fixture);
  return { http, fixture, el: fixture.nativeElement as HTMLElement };
}

async function submitCheckout(el: HTMLElement, fixture: Parameters<typeof settle>[0]): Promise<void> {
    for (const [id, value] of Object.entries({
      email: 'a@example.test',
      firstName: 'Erik',
      lastName: 'Lund',
      street1: '1 rue A',
      city: 'Paris',
    })) {
      const input = el.querySelector<HTMLInputElement>(`#${id}`);
      if (!input) continue;
      input.value = value;
      input.dispatchEvent(new Event('input'));
    }
    el.querySelector<HTMLInputElement>('#terms')!.click();
    await settle(fixture);
    el.querySelector<HTMLButtonElement>('button[type=submit]')!.click();
    await settle(fixture);

}

describe('Checkout — coupon summary and exhaustion (P1.4e review)', () => {
  beforeEach(() => writeStoredCartToken('tok'));
  afterEach(() => {
    clearStoredCartToken();
    document.body.replaceChildren();
  });

  it('CR-01: lists rules as already deducted, never as a second subtraction', async () => {
    const { http, el } = await openCheckout();
    const discounts = el.querySelector('[data-testid="checkout-discounts"]');
    expect(discounts?.textContent).toContain('Remises déjà déduites');
    expect(discounts?.textContent).toContain(`−10,00${N}€`);
    http.verify();
  });

  it('CR-02: removes a code exhausted at order time and explains the new total', async () => {
    const { http, fixture, el } = await openCheckout();
    await submitCheckout(el, fixture);

    http
      .expectOne(PLACE_ORDER)
      .flush(problem('coupon_usage_exhausted', 409), { status: 409, statusText: 'Conflict' });
    await settle(fixture);
    http.expectOne({ method: 'DELETE', url: '/api/store/v1/cart/coupon' }).flush({
      cart_token: 'tok',
      cart: cartFixture({ ...couponCart, coupon_code: undefined, coupon_status: undefined, applied_rules: [] }),
    });
    await settle(fixture);
    for (const r of http.match(RATES)) r.flush({ rates: [home] });
    await settle(fixture);

    expect(el.textContent).toContain('a été retiré de votre panier');
    expect(el.querySelector('[data-testid="checkout-discounts"]')).toBeNull();
  });

  it('CC-04: an automatic offer at its limit keeps the code and reloads the cart', async () => {
    const { http, fixture, el } = await openCheckout();
    await submitCheckout(el, fixture);

    http
      .expectOne(PLACE_ORDER)
      .flush(problem('promotion_usage_exhausted', 409), { status: 409, statusText: 'Conflict' });
    await settle(fixture);
    http.expectNone({ method: 'DELETE', url: '/api/store/v1/cart/coupon' });
    for (const r of http.match((req) => req.method === 'GET' && req.url.startsWith('/api/store/v1/cart'))) {
      r.flush({ cart_token: 'tok', cart: cartFixture(couponCart) });
    }
    await settle(fixture);
    for (const r of http.match(RATES)) r.flush({ rates: [home] });
    await settle(fixture);

    expect(el.textContent).toContain('Une offre de votre panier a atteint sa limite');
    expect(el.textContent).not.toContain('a été retiré');
  });
});

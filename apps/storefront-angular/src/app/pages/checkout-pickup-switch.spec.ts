import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import type { CartDto } from '@gelyan/sdk-angular';

import { clearStoredCartToken, writeStoredCartToken } from '../core/api-origin';
import { cartFixture, flushBootstrap, guestAccountProvider, problem, settle } from '../testing/fixtures';
import { CheckoutPageComponent } from './checkout-page.component';

const RATES = '/api/store/v1/cart/shipping-rates';
const SHIPPING = '/api/store/v1/cart/shipping';
const POINTS = '/api/store/v1/pickup-points';

const relayRate = (carrier: string, method: string, title: string) => ({
  carrier_code: carrier,
  carrier_title: title,
  method_code: method,
  method_title: title,
  amount: { amount: '4.90', currency: 'EUR' },
  amount_display: '4,90 €',
  price_tax_included: true,
  estimated_days_min: 2,
  estimated_days_max: 3,
  description: null,
  is_pickup_point: true,
  pickup_countries: ['FR'],
});
const RATE_LIST = [
  relayRate('chronopost', 'pickup', 'Chronopost Pickup'),
  relayRate('mondial_relay', 'relay', 'Point Relais Mondial Relay'),
];
const cartOn = (carrier: string, method: string): { cart_token: string; cart: CartDto } => ({
  cart_token: 'tok',
  cart: cartFixture({
    destination_country: 'FR',
    destination_postcode: '75011',
    shipping_carrier_code: carrier,
    shipping_method_code: method,
  }),
});
const POINT = {
  id: '000101',
  carrier_code: 'chronopost',
  method_code: 'pickup',
  name: 'EPICERIE OBERKAMPF PICKUP',
  street_lines: ['21 rue Oberkampf'],
  postcode: '75011',
  city: 'PARIS',
  country_code: 'FR',
  distance_meters: 280,
  distance_display: '280 m',
  point_kind: 'shop',
  point_kind_label: 'Commerce',
  opening_hours: [],
  closures: [],
  wheelchair_accessible: null,
};

/** Checkout on Chronopost Pickup, with Mondial Relay offered next to it. */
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
  http.expectOne('/api/store/v1/cart').flush(cartOn('chronopost', 'pickup'));
  await settle(fixture);
  for (const r of http.match(RATES)) r.flush({ rates: RATE_LIST });
  await settle(fixture);

  const el = fixture.nativeElement as HTMLElement;
  const get = <T extends HTMLElement>(testId: string) => el.querySelector<T>(`[data-testid=${testId}]`)!;
  const postcode = get<HTMLInputElement>('pickup-postcode');
  postcode.value = '75011';
  postcode.dispatchEvent(new Event('input'));
  await settle(fixture);
  return {
    http,
    fixture,
    get,
    searches: () => http.match((req) => req.url === POINTS),
    /** Pick Mondial Relay; the caller answers the returned `PUT /cart/shipping` when it wants. */
    pickMondialRelay: () => {
      el.querySelectorAll<HTMLInputElement>('input[name="shipping"]')[1].click();
      fixture.detectChanges();
      return http.expectOne((req) => req.method === 'PUT' && req.url === SHIPPING);
    },
  };
}

describe('Checkout pick-up search while the delivery method is changing', () => {
  beforeEach(() => writeStoredCartToken('tok'));
  afterEach(() => {
    clearStoredCartToken();
    document.body.replaceChildren();
  });

  it('never searches the carrier just left, by click or by Enter', async () => {
    const { http, fixture, get, searches, pickMondialRelay } = await openCheckout();
    const put = pickMondialRelay();

    get('pickup-search-btn').click();
    get('pickup-postcode').dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter' }));
    await settle(fixture);
    expect(searches().map((r) => r.request.params.get('carrier'))).toEqual([]);

    // Accessible pending state: the button stays focusable and the live region explains the wait.
    expect(get('pickup-search-btn').getAttribute('aria-disabled')).toBe('true');
    expect(get('pickup-search-btn').getAttribute('aria-busy')).toBe('true');
    expect(get('pickup-live-status').textContent).toContain('Changement de mode de livraison en cours');

    put.flush(cartOn('mondial_relay', 'relay'));
    await settle(fixture);
    expect(get('pickup-search-btn').getAttribute('aria-disabled')).toBeNull();
    expect(get('pickup-live-status').textContent?.trim()).toBe('');
    get('pickup-search-btn').click();
    const search = http.expectOne((req) => req.url === POINTS);
    expect(search.request.params.get('carrier')).toBe('mondial_relay');
    expect(search.request.params.get('method')).toBe('relay');
  });

  it('never confirms a point of the carrier just left', async () => {
    const { http, fixture, get, searches, pickMondialRelay } = await openCheckout();
    get('pickup-search-btn').click();
    searches()[0].flush({ postcode: '75011', country_code: 'FR', points: [POINT] });
    await settle(fixture);
    get('pickup-point-card').querySelector('input')!.click();
    await settle(fixture);

    pickMondialRelay();
    get('pickup-confirm-btn').click();
    get('pickup-point-card')
      .querySelector('input')!
      .dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter' }));
    await settle(fixture);
    http.expectNone((req) => req.method === 'PUT' && req.url === SHIPPING);
  });

  it('searches the kept carrier again when the change is refused', async () => {
    const { http, fixture, get, pickMondialRelay } = await openCheckout();
    pickMondialRelay().flush(problem('internal', 500), { status: 500, statusText: 'Error' });
    await settle(fixture);
    for (const r of http.match(RATES)) r.flush({ rates: RATE_LIST });
    await settle(fixture);
    get('pickup-search-btn').click();
    const search = http.expectOne((req) => req.url === POINTS);
    expect(search.request.params.get('carrier')).toBe('chronopost');
  });
});

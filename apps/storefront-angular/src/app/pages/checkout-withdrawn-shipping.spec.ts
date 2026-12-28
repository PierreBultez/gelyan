import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { ComponentFixture, TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import type { CartDto } from '@gelyan/sdk-angular';

import { clearStoredCartToken, writeStoredCartToken } from '../core/api-origin';
import { cartFixture, flushBootstrap, guestAccountProvider, problem, settle } from '../testing/fixtures';
import { CheckoutPageComponent } from './checkout-page.component';

const PLACE_ORDER = '/api/store/v1/checkout/place-order';
const RATES = '/api/store/v1/cart/shipping-rates';
const WITHDRAWN = 'Ce mode de livraison n’est plus proposé. Choisissez-en un autre.';
const home = {
  carrier_code: 'standard',
  carrier_title: 'Standard',
  method_code: 'fr_colis_suivi',
  method_title: 'Colis suivi France',
  amount: { amount: '5.90', currency: 'EUR' },
  amount_display: '5,90 €',
  price_tax_included: true,
  estimated_days_min: 2,
  estimated_days_max: 3,
  description: null,
  is_pickup_point: false,
  pickup_countries: [],
};

/** Checkout whose saved method (`chronopost/pickup`) is absent from the offered rates. */
async function openCheckout(rates: unknown[], cart: Partial<CartDto> = {}) {
  TestBed.configureTestingModule({
    providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting(), guestAccountProvider()],
  });
  const http = TestBed.inject(HttpTestingController);
  const fixture = TestBed.createComponent(CheckoutPageComponent);
  document.body.appendChild(fixture.nativeElement);
  fixture.detectChanges();
  flushBootstrap(http);
  await settle(fixture);
  http.expectOne('/api/store/v1/cart').flush({
    cart_token: 'tok',
    cart: cartFixture({
      destination_country: 'FR',
      destination_postcode: '75001',
      shipping_carrier_code: 'chronopost',
      shipping_method_code: 'pickup',
      ...cart,
    }),
  });
  await settle(fixture);
  for (const r of http.match(RATES)) r.flush({ rates });
  await settle(fixture);
  return { http, fixture, el: fixture.nativeElement as HTMLElement };
}

async function submitCompleteForm(fixture: ComponentFixture<unknown>, el: HTMLElement): Promise<void> {
  for (const [id, value] of Object.entries({
    email: 'a@example.test',
    firstName: 'Erik',
    lastName: 'Lund',
    street1: '1 rue A',
    city: 'Paris',
    pickupFirstName: 'Erik',
    pickupLastName: 'Lund',
    pickupPhone: '06 44 55 66 77',
  })) {
    const input = el.querySelector<HTMLInputElement>(`#${id}`);
    if (!input) continue; // the recipient fields exist only for a pick-up method
    input.value = value;
    input.dispatchEvent(new Event('input'));
  }
  el.querySelector<HTMLInputElement>('#terms')!.click();
  await settle(fixture);
  el.querySelector<HTMLButtonElement>('button[type=submit]')!.click();
  await settle(fixture);
}

/** A second checkout in the same test, after the first one's test bed is reset. */
async function openCheckoutAgain(cart: Partial<CartDto>) {
  TestBed.resetTestingModule();
  document.body.replaceChildren();
  const opened = await openCheckout([home], cart);
  return {
    ...opened,
    component: opened.fixture.componentInstance as unknown as { refreshRates(): Promise<void> },
  };
}

describe('Checkout when the chosen delivery method is withdrawn (P1.4c)', () => {
  beforeEach(() => writeStoredCartToken('tok'));
  afterEach(() => {
    clearStoredCartToken();
    document.body.replaceChildren();
  });

  it('a refused choice unticks its box and says so (P1.5d)', async () => {
    const { http, fixture, el } = await openCheckout([home], { shipping_carrier_code: null, shipping_method_code: null });
    const radio = el.querySelector<HTMLInputElement>('input[name="shipping"]')!;
    radio.click();
    await settle(fixture);
    expect(radio.checked).toBe(true);
    http.expectOne('/api/store/v1/cart/shipping').flush(problem('shipping_method_unavailable', 422), {
      status: 422, statusText: 'Unprocessable Entity',
    });
    await settle(fixture);
    for (const r of http.match(RATES)) r.flush({ rates: [home] });
    await settle(fixture);
    expect(el.querySelector('#shipping-error')).not.toBeNull();
    expect(el.querySelector('input[name="shipping"]:checked')).toBeNull();
  });

  it('REV-05: explains it and never sends a complete order', async () => {
    const { http, fixture, el } = await openCheckout([home]);
    expect(el.querySelector('#shipping-error')?.textContent).toContain(WITHDRAWN);
    expect(el.querySelector('#shipping')?.getAttribute('aria-describedby')).toBe('shipping-error');
    expect(el.querySelector('input[name="shipping"]:checked')).toBeNull();

    await submitCompleteForm(fixture, el);
    expect(el.querySelector('#shipping-error')?.textContent).toContain(WITHDRAWN);
    http.expectNone(PLACE_ORDER);
  });

  it('REV-18: never sends a complete order when no method is left', async () => {
    const { http, fixture, el } = await openCheckout([]);
    await submitCompleteForm(fixture, el);
    http.expectNone(PLACE_ORDER);
    const message = el.querySelector('#shipping-error')?.textContent ?? '';
    expect(message).toContain('aucun autre n’est disponible');
    expect(message).not.toContain('Choisissez-en un autre');
  });

  it('REV-18: an account refused while ordering sends back to the remaining methods', async () => {
    const chronopost = {
      ...home,
      carrier_code: 'chronopost',
      method_code: 'pickup',
      method_title: 'Chronopost Pickup',
      is_pickup_point: true,
      pickup_countries: ['FR'],
    };
    const { http, fixture, el } = await openCheckout([chronopost, home], {
      pickup_point_snapshot: {
        carrier_code: 'chronopost',
        method_code: 'pickup',
        point_id: '000101',
        name: 'EPICERIE PICKUP',
        street_lines: ['21 rue Oberkampf'],
        postcode: '75011',
        city: 'PARIS',
        country_code: 'FR',
        opening_hours: [],
        closures: [],
      } as unknown as CartDto['pickup_point_snapshot'],
    });
    await submitCompleteForm(fixture, el);
    http.expectOne(PLACE_ORDER).flush(problem('pickup_point_unavailable', 409), { status: 409, statusText: 'Conflict' });
    await settle(fixture);
    // The API clears a method it no longer offers when the cart is read again.
    http.expectOne('/api/store/v1/cart').flush({
      cart_token: 'tok',
      cart: cartFixture({ destination_country: 'FR', destination_postcode: '75001' }),
    });
    await settle(fixture);
    for (const r of http.match(RATES)) r.flush({ rates: [home] });
    await settle(fixture);
    await new Promise((done) => setTimeout(done, 20));
    expect(el.querySelector('#shipping-error')?.textContent).toContain(WITHDRAWN);
    expect(document.activeElement?.id).toBe('shipping');
  });

  it('REV-27: never sends an order while the methods cannot be reloaded', async () => {
    const { http, fixture, el } = await openCheckout([home]);
    el.querySelector<HTMLInputElement>('input[name="shipping"]')!.click();
    await settle(fixture);
    http.expectOne('/api/store/v1/cart/shipping').flush(
      problem('invalid_shipping_method', 422),
      { status: 422, statusText: 'Unprocessable' },
    );
    await settle(fixture);
    http.expectOne(RATES).flush(problem('internal', 500), { status: 500, statusText: 'Error' });
    await settle(fixture);
    await submitCompleteForm(fixture, el);
    http.expectNone(PLACE_ORDER);
    expect(el.querySelector('#shipping-error')?.textContent).toContain('ne peuvent pas être chargés');
  });

  it('REV-30: an older reload that fails late does not block the order', async () => {
    const { http, fixture, el } = await openCheckout([home]);
    const component = fixture.componentInstance as unknown as { refreshRates(): Promise<void> };
    void component.refreshRates();
    void component.refreshRates();
    const [older, latest] = http.match(RATES);
    latest.flush({ rates: [home] });
    await settle(fixture);
    older.flush(problem('internal', 500), { status: 500, statusText: 'Error' });
    await settle(fixture);
    expect(el.textContent).not.toContain('ne peuvent pas être chargés');
    expect(el.querySelector('input[name="shipping"]')).not.toBeNull();
  });

  it('P14C-003: an order waits for the reload in flight and follows its answer', async () => {
    const homeCart = { shipping_carrier_code: 'standard', shipping_method_code: 'fr_colis_suivi' };
    const { http, fixture, el } = await openCheckout([home], homeCart);
    const component = fixture.componentInstance as unknown as { refreshRates(): Promise<void> };

    // The method is withdrawn by the reload: no order at all.
    void component.refreshRates();
    await submitCompleteForm(fixture, el);
    http.expectNone(PLACE_ORDER);
    http.expectOne(RATES).flush({ rates: [] });
    await settle(fixture);
    http.expectNone(PLACE_ORDER);

    // Still offered: exactly one order, sent after the answer.
    const ok = await openCheckoutAgain(homeCart);
    void ok.component.refreshRates();
    await submitCompleteForm(ok.fixture, ok.el);
    ok.http.expectNone(PLACE_ORDER);
    ok.http.expectOne(RATES).flush({ rates: [home] });
    await settle(ok.fixture);
    expect(ok.http.match(PLACE_ORDER)).toHaveLength(1);
  });

  it('P14C-003: a reload that fails while ordering blocks the order', async () => {
    const homeCart = { shipping_carrier_code: 'standard', shipping_method_code: 'fr_colis_suivi' };
    const { http, fixture, el } = await openCheckout([home], homeCart);
    const component = fixture.componentInstance as unknown as { refreshRates(): Promise<void> };
    void component.refreshRates();
    await submitCompleteForm(fixture, el);
    http.expectOne(RATES).flush(problem('internal', 500), { status: 500, statusText: 'Error' });
    await settle(fixture);
    http.expectNone(PLACE_ORDER);
    expect(el.querySelector('#shipping-error')?.textContent).toContain('ne peuvent pas être chargés');
  });

  it('REV-09: does not blame the address when nothing is offered', async () => {
    const { el } = await openCheckout([]);
    const alert = el.querySelector('#shipping')?.textContent ?? '';
    expect(alert).toContain('Aucun mode de livraison n’est disponible');
    expect(alert).not.toContain('Choisissez une autre adresse');
  });
});

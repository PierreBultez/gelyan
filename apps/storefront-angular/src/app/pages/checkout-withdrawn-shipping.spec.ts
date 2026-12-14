import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';

import { clearStoredCartToken, writeStoredCartToken } from '../core/api-origin';
import { cartFixture, flushBootstrap, guestAccountProvider, settle } from '../testing/fixtures';
import { CheckoutPageComponent } from './checkout-page.component';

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
async function openCheckout(rates: unknown[]) {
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
    }),
  });
  await settle(fixture);
  for (const r of http.match(RATES)) r.flush({ rates });
  await settle(fixture);
  return { http, fixture, el: fixture.nativeElement as HTMLElement };
}

describe('Checkout when the chosen delivery method is withdrawn (P1.4c)', () => {
  beforeEach(() => writeStoredCartToken('tok'));
  afterEach(() => {
    clearStoredCartToken();
    document.body.replaceChildren();
  });

  it('REV-05: explains it and never sends the order', async () => {
    const { http, fixture, el } = await openCheckout([home]);
    expect(el.querySelector('#shipping-error')?.textContent).toContain(WITHDRAWN);
    expect(el.querySelector('#shipping')?.getAttribute('aria-describedby')).toBe('shipping-error');
    expect(el.querySelector('input[name="shipping"]:checked')).toBeNull();

    el.querySelector('form')!.dispatchEvent(new Event('submit', { cancelable: true }));
    await settle(fixture);
    expect(el.querySelector('#shipping-error')?.textContent).toContain(WITHDRAWN);
    expect(el.textContent).toContain('Choisissez un mode de livraison.');
    http.expectNone('/api/store/v1/checkout/place-order');
  });

  it('REV-09: does not blame the address when nothing is offered', async () => {
    const { el } = await openCheckout([]);
    const alert = el.querySelector('#shipping')?.textContent ?? '';
    expect(alert).toContain('Aucun mode de livraison n’est disponible');
    expect(alert).not.toContain('Choisissez une autre adresse');
  });
});

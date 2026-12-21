import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import type { CartDto } from '@gelyan/sdk-angular';

import { clearStoredCartToken, writeStoredCartToken } from '../core/api-origin';
import { cartFixture, flushBootstrap, guestAccountProvider, problem, settle } from '../testing/fixtures';
import { CheckoutPageComponent } from './checkout-page.component';

const N = ' ';
const PLACE_ORDER = '/api/store/v1/checkout/place-order';
const RATES = '/api/store/v1/cart/shipping-rates';

const rule = (label: string, amount: string) => ({
  sales_rule_id: 'rule-1',
  label,
  coupon_code: 'NOEL20',
  discount_amount: { amount, currency: 'EUR' },
  discount_amount_display: `${amount.replace('.', ',')}${N}€`,
  shipping_discount_amount: { amount: '0.00', currency: 'EUR' },
  shipping_discount_amount_display: `0,00${N}€`,
  total_discount_amount: { amount, currency: 'EUR' },
  total_discount_amount_display: `${amount.replace('.', ',')}${N}€`,
});

/** A virtual cart: nothing to deliver. */
const virtualCart = (label: string, revision: string): Partial<CartDto> => ({
  requires_shipping: false,
  destination_country: 'FR',
  destination_postcode: '75001',
  coupon_code: 'NOEL20',
  coupon_status: { status: 'applied', code: 'NOEL20' },
  applied_rules: [rule(label, '17.98')],
  pricing_revision: revision,
});

async function openCheckout(cart: Partial<CartDto>) {
  TestBed.configureTestingModule({
    providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting(), guestAccountProvider()],
  });
  const http = TestBed.inject(HttpTestingController);
  const fixture = TestBed.createComponent(CheckoutPageComponent);
  document.body.appendChild(fixture.nativeElement);
  fixture.detectChanges();
  flushBootstrap(http);
  await settle(fixture);
  http.expectOne('/api/store/v1/cart').flush({ cart_token: 'tok', cart: cartFixture(cart) });
  await settle(fixture);
  for (const r of http.match(RATES)) r.flush({ rates: [] });
  await settle(fixture);
  return { http, fixture, el: fixture.nativeElement as HTMLElement };
}

async function submit(el: HTMLElement, fixture: Parameters<typeof settle>[0], fill: boolean): Promise<void> {
  if (fill) {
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
  }
  el.querySelector<HTMLButtonElement>('button[type=submit]')!.click();
  await settle(fixture);
}

describe('Checkout — announced reductions (P1.4i review)', () => {
  beforeEach(() => writeStoredCartToken('tok'));
  afterEach(() => {
    clearStoredCartToken();
    document.body.replaceChildren();
  });

  it('P14I-018: a refused revision without delivery is explained at the top and focused', async () => {
    const { http, fixture, el } = await openCheckout(virtualCart('Noël -20 %', 'rev-1'));
    await submit(el, fixture, true);
    const first = http.expectOne(PLACE_ORDER);
    expect(first.request.body.pricing_revision).toBe('rev-1');
    first.flush(problem('cart_changed', 409), { status: 409, statusText: 'Conflict' });
    await settle(fixture);
    for (const r of http.match((req) => req.method === 'GET' && req.url === '/api/store/v1/cart')) {
      r.flush({ cart_token: 'tok', cart: cartFixture(virtualCart('Noël (nouveau nom)', 'rev-2')) });
    }
    await settle(fixture);
    await new Promise((resolve) => setTimeout(resolve));
    http.expectNone(RATES);

    const alert = el.querySelector<HTMLElement>('[data-testid="checkout-error"]');
    expect(alert?.textContent).toContain('ont changé entre-temps');
    expect(alert?.getAttribute('role')).toBe('alert');
    expect(document.activeElement?.id).toBe('checkout-error');
    expect(el.querySelector('[data-testid="checkout-discounts"]')?.textContent).toContain('Noël (nouveau nom)');

    await submit(el, fixture, false);
    expect(http.expectOne(PLACE_ORDER).request.body.pricing_revision).toBe('rev-2');
  });

  it('P14I-033: a reduction that starts or stops applying is announced once, politely', async () => {
    const pending: Partial<CartDto> = {
      ...virtualCart('Noël -20 %', 'rev-1'),
      requires_shipping: true,
      coupon_status: { status: 'not_applicable', code: 'NOEL20', reason: { code: 'pending_destination' } },
      applied_rules: [],
    };
    const { fixture, el } = await openCheckout(pending);
    const region = el.querySelector('[data-testid="checkout-reduction-announcement"]');
    expect(region?.getAttribute('role')).toBe('status');
    expect(region?.getAttribute('aria-live')).toBe('polite');
    expect(region?.textContent?.trim()).toBe('');
    const focused = document.activeElement;

    // The cart a destination sync returns, as the cart state stores it.
    const cart = (
      fixture.componentInstance as unknown as { cartState: { cartSignal: { set: (c: CartDto) => void } } }
    ).cartState.cartSignal;
    cart.set(
      cartFixture({ ...pending, coupon_status: { status: 'applied', code: 'NOEL20' }, applied_rules: [rule('Noël -20 %', '17.98')], grand_total_display: `71,92${N}€` }),
    );
    await settle(fixture);
    expect(region?.textContent).toContain(`Remises appliquées : Noël -20 % −17,98${N}€.`);
    expect(region?.textContent).toContain(`Nouveau total : 71,92${N}€.`);
    expect(document.activeElement).toBe(focused);

    // The same reductions again (another keystroke): nothing new to announce.
    const announced = region?.textContent;
    cart.set(
      cartFixture({ ...pending, coupon_status: { status: 'applied', code: 'NOEL20' }, applied_rules: [rule('Noël -20 %', '17.98')], grand_total_display: `71,92${N}€` }),
    );
    await settle(fixture);
    expect(region?.textContent).toBe(announced);

    cart.set(cartFixture({ ...pending, grand_total_display: `89,90${N}€` }));
    await settle(fixture);
    expect(region?.textContent).toContain('Aucune remise ne s’applique plus.');
    expect(region?.textContent).toContain(`Nouveau total : 89,90${N}€.`);
  });
});

import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';

import { couponNotApplicableMessage } from '../core/cart-state.service';
import {
  cartFixture,
  cartItemFixture,
  flushBootstrap,
  guestAccountProvider,
  problem,
  settle,
} from '../testing/fixtures';
import { CartPageComponent } from './cart-page.component';

const N = '\u202F';

async function openCart(cart = cartFixture()) {
  TestBed.configureTestingModule({
    providers: [
      provideRouter([]),
      provideHttpClient(),
      provideHttpClientTesting(),
      guestAccountProvider(),
    ],
  });
  const http = TestBed.inject(HttpTestingController);
  const fixture = TestBed.createComponent(CartPageComponent);
  fixture.detectChanges();
  flushBootstrap(http);
  http.expectOne('/api/store/v1/cart').flush({ cart_token: 'tok-1', cart });
  await settle(fixture);
  return { http, fixture, el: fixture.nativeElement as HTMLElement };
}

describe('CartPageComponent — coupon codes (P1.4e)', () => {
  afterEach(() => {
    TestBed.inject(HttpTestingController).verify();
  });

  it('applies, replaces, and removes a coupon code with aria-live announcements and verbatim display amounts', async () => {
    const { http, fixture, el } = await openCart();

    const input = el.querySelector<HTMLInputElement>('[data-testid="coupon-input"]')!;
    const form = input.closest('form')!;

    // 1. Apply first coupon
    input.value = 'BIENVENUE10';
    input.dispatchEvent(new Event('input'));
    form.dispatchEvent(new Event('submit'));
    fixture.detectChanges();

    const applyReq = http.expectOne({ method: 'POST', url: '/api/store/v1/cart/coupon' });
    expect(applyReq.request.body).toEqual({ code: 'BIENVENUE10' });
    applyReq.flush({
      cart_token: 'tok-1',
      cart: cartFixture({
        coupon_code: 'BIENVENUE10',
        coupon_status: { status: 'applied', code: 'BIENVENUE10' },
        applied_rules: [
          {
            sales_rule_id: 'rule-1',
            label: 'Bienvenue -10 %',
            coupon_code: 'BIENVENUE10',
            discount_amount: { amount: '8.99', currency: 'EUR' },
            discount_amount_display: `8,99${N}€`,
            shipping_discount_amount: { amount: '0.00', currency: 'EUR' },
            shipping_discount_amount_display: `0,00${N}€`,
            total_discount_amount: { amount: '8.99', currency: 'EUR' },
            total_discount_amount_display: `8,99${N}€`,
          },
        ],
        grand_total_display: `80,91${N}€`,
      }),
    });
    await settle(fixture);

    const discountLine = el.querySelector('[data-testid="cart-discount-line"]')!;
    expect(discountLine.textContent).toContain('Bienvenue -10 %');
    expect(discountLine.textContent).toContain('BIENVENUE10');
    expect(discountLine.textContent).toContain(`−8,99${N}€`);
    // Review CR-01: the subtotal is already net, so the rules are listed as already deducted.
    expect(el.querySelector('[data-testid="cart-discounts"]')?.textContent).toContain('Remises déjà déduites');
    expect(el.querySelector('[data-testid="coupon-live"]')?.textContent).toContain('appliqué');
    expect(el.querySelector('[data-testid="coupon-active-bar"]')?.textContent).toContain('BIENVENUE10');

    // 2. Replace with a second coupon
    input.value = 'ETE15';
    input.dispatchEvent(new Event('input'));
    form.dispatchEvent(new Event('submit'));
    fixture.detectChanges();

    const replaceReq = http.expectOne({ method: 'POST', url: '/api/store/v1/cart/coupon' });
    expect(replaceReq.request.body).toEqual({ code: 'ETE15' });
    replaceReq.flush({
      cart_token: 'tok-1',
      cart: cartFixture({
        coupon_code: 'ETE15',
        coupon_status: { status: 'applied', code: 'ETE15' },
        applied_rules: [
          {
            sales_rule_id: 'rule-2',
            label: 'Offre été',
            coupon_code: 'ETE15',
            discount_amount: { amount: '15.00', currency: 'EUR' },
            discount_amount_display: `15,00${N}€`,
            shipping_discount_amount: { amount: '0.00', currency: 'EUR' },
            shipping_discount_amount_display: `0,00${N}€`,
            total_discount_amount: { amount: '15.00', currency: 'EUR' },
            total_discount_amount_display: `15,00${N}€`,
          },
        ],
      }),
    });
    await settle(fixture);

    expect(el.querySelector('[data-testid="coupon-live"]')?.textContent).toContain('remplacé par ETE15');
    expect(el.querySelector('[data-testid="cart-discount-line"]')?.textContent).toContain(`−15,00${N}€`);

    // 3. Remove active coupon
    const removeBtn = el.querySelector<HTMLButtonElement>('[data-testid="coupon-remove-btn"]')!;
    removeBtn.click();
    fixture.detectChanges();

    const delReq = http.expectOne({ method: 'DELETE', url: '/api/store/v1/cart/coupon' });
    delReq.flush({
      cart_token: 'tok-1',
      cart: cartFixture({ coupon_code: undefined, coupon_status: undefined, applied_rules: [] }),
    });
    await settle(fixture);

    expect(el.querySelector('[data-testid="coupon-active-bar"]')).toBeNull();
    expect(el.querySelector('[data-testid="cart-discount-line"]')).toBeNull();
    expect(el.querySelector('[data-testid="coupon-live"]')?.textContent).toContain('retiré');
  });

  it('shows French reasons when a valid coupon is not applicable', async () => {
    const { el } = await openCart(
      cartFixture({
        coupon_code: 'SEUIL100',
        coupon_status: {
          status: 'not_applicable',
          code: 'SEUIL100',
          reason: {
            code: 'minimum_subtotal',
            missing_amount: { amount: '10.10', currency: 'EUR' },
            missing_amount_display: `10,10${N}€`,
          },
        },
        applied_rules: [],
      }),
    );

    const banner = el.querySelector('[data-testid="coupon-not-applicable"]')!;
    expect(banner.textContent).toContain('SEUIL100');
    expect(banner.textContent).toContain(`10,10${N}€`);
     // P14E-022: a kept but unapplied code is never shown as active.
    const bar = el.querySelector('[data-testid="coupon-active-bar"]')!;
    expect(bar.textContent).toContain('Code enregistré, pas encore appliqué');
    expect(bar.textContent).not.toContain('Code actif');
  });

  it('P14E-007: shows the 30-day reference price of an announced reduction per line', async () => {
    const { el } = await openCart(
      cartFixture({
        items: [
          cartItemFixture({
            row_discount_amount: { amount: '8.99', currency: 'EUR' },
            row_discount_amount_display: `8,99${N}€`,
            cart_reference_unit_price: { amount: '79.90', currency: 'EUR' },
            cart_reference_unit_price_display: `79,90${N}€`,
          }),
        ],
      }),
    );
    const reference = el.querySelector('[data-testid="line-reference-price"]')!;
    expect(reference.textContent).toContain('Prix de référence');
    expect(reference.textContent).toContain(`79,90${N}€`);
  });

  it('P14E-021: never announces a success when the answer carries no code', async () => {
    const { http, fixture, el } = await openCart();
    const input = el.querySelector<HTMLInputElement>('[data-testid="coupon-input"]')!;
    input.value = 'DERNIER';
    input.dispatchEvent(new Event('input'));
    input.closest('form')!.dispatchEvent(new Event('submit'));
    fixture.detectChanges();
    http
      .expectOne({ method: 'POST', url: '/api/store/v1/cart/coupon' })
      .flush({ cart_token: 'tok-1', cart: cartFixture({ coupon_code: undefined, applied_rules: [] }) });
    await settle(fixture);
    expect(el.querySelector('[data-testid="coupon-live"]')?.textContent).not.toMatch(/^Code promo .*appliqué/);
    expect(el.querySelector('[data-testid="coupon-error"]')?.textContent).toContain('n’a pas pu être appliqué');
  });

  it('displays French messages for coupon_invalid, coupon_expired, and 429 too_many_attempts', async () => {
    const { http, fixture, el } = await openCart();

    const input = el.querySelector<HTMLInputElement>('[data-testid="coupon-input"]')!;
    const form = input.closest('form')!;

    input.value = 'INCONNU';
    input.dispatchEvent(new Event('input'));
    form.dispatchEvent(new Event('submit'));
    fixture.detectChanges();

    http.expectOne('/api/store/v1/cart/coupon').flush(
      problem('coupon_invalid', 422),
      { status: 422, statusText: 'Unprocessable Entity' },
    );
    await settle(fixture);

    expect(el.querySelector('[data-testid="coupon-error"]')?.textContent).toContain('n’est pas valide');
    expect(input.getAttribute('aria-invalid')).toBe('true');

    input.value = 'EXPIRE';
    input.dispatchEvent(new Event('input'));
    form.dispatchEvent(new Event('submit'));
    fixture.detectChanges();

    http.expectOne('/api/store/v1/cart/coupon').flush(
      problem('coupon_expired', 422),
      { status: 422, statusText: 'Unprocessable Entity' },
    );
    await settle(fixture);

    expect(el.querySelector('[data-testid="coupon-error"]')?.textContent).toContain('expiré');

    input.value = 'INCONNU11';
    input.dispatchEvent(new Event('input'));
    form.dispatchEvent(new Event('submit'));
    fixture.detectChanges();

    http.expectOne('/api/store/v1/cart/coupon').flush(
      problem('too_many_attempts', 429, { retry_after_seconds: 1800 }),
      { status: 429, statusText: 'Too Many Requests' },
    );
    await settle(fixture);

    expect(el.querySelector('[data-testid="coupon-error"]')?.textContent?.toLowerCase()).toContain(
      'trop de tentatives',
    );
  });
});

describe('couponNotApplicableMessage (P1.4e)', () => {
  it('formats all five coupon not_applicable reasons in French for both cart and checkout summaries', () => {
    expect(couponNotApplicableMessage({ status: 'applied', code: 'OK10' })).toBeNull();
    expect(
      couponNotApplicableMessage({
        status: 'not_applicable',
        code: 'MIN3',
        reason: { code: 'minimum_quantity', min_qty: 3, current_qty: 1 },
      }),
    ).toContain('minimum 3 articles éligibles requis (1 actuellement)');
    expect(
      couponNotApplicableMessage({
        status: 'not_applicable',
        code: 'PULLS',
        reason: { code: 'no_eligible_items' },
      }),
    ).toContain('aucun article');
    expect(
      couponNotApplicableMessage({
        status: 'not_applicable',
        code: 'FRONLY',
        reason: { code: 'destination' },
      }),
    ).toContain('pays de livraison sélectionné');
    expect(
      couponNotApplicableMessage({
        status: 'not_applicable',
        code: 'FRONLY',
        reason: { code: 'pending_destination' },
      }),
    ).toContain('en attente');
    expect(
      couponNotApplicableMessage({
        status: 'not_applicable',
        code: 'CUMUL',
        reason: { code: 'not_combinable' },
      }),
    ).toContain('ne se cumule pas');
  });
});

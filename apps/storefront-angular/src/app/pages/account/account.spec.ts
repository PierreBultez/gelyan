import { provideHttpClient, withInterceptors } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { GelyanAPIService } from '@gelyan/sdk-angular';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { AccountService, adjustmentNotice } from '../../core/account.service';
import { cartTokenInterceptor, clearStoredCartToken, readStoredCartToken, writeStoredCartToken } from '../../core/api-origin';
import {
  addressLine,
  formatQtyLabel,
  orderStatusLabel,
  policyMessage,
  takeLinkToken,
} from '../../core/account-text';
import { flushBootstrap, settle } from '../../testing/fixtures';

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));
import { TrackingPageComponent } from './tracking-page.component';

function setup() {
  TestBed.configureTestingModule({
    providers: [
      provideRouter([]),
      provideHttpClient(withInterceptors([cartTokenInterceptor])),
      provideHttpClientTesting(),
    ],
  });
  http = TestBed.inject(HttpTestingController);
  return http;
}

const profile = {
  id: 'c-1',
  email: 'alice@example.test',
  first_name: 'Alice',
  last_name: 'Martin',
  phone: null,
  company_name: null,
  siren: null,
  vat_number: null,
  email_verified: true,
  email_change_pending: false,
};

beforeEach(() => clearStoredCartToken());
let http: HttpTestingController | null = null;
afterEach(() => {
  http?.verify();
  http = null;
  clearStoredCartToken();
  history.replaceState(null, '', '/');
});

describe('account copy', () => {
  it('maps status codes to French labels and never shows a raw code', () => {
    expect(orderStatusLabel('confirmed')).toBe('Confirmée');
    expect(orderStatusLabel('unknown_code')).toBe('En cours');
  });

  it('explains every password rule in French', () => {
    expect(policyMessage(['common_password'])).toContain('trop courant');
    expect(policyMessage(['contains_email'])).toContain('adresse e-mail');
    expect(policyMessage('garbage')).toContain('8 caractères');
  });

  it('formats quantities without touching money', () => {
    expect(formatQtyLabel('2.0000')).toBe('2');
    expect(formatQtyLabel('1.5000')).toBe('1,5');
  });

  it('joins an address on one line, skipping empty parts', () => {
    expect(addressLine({
      first_name: 'Alice', last_name: 'Martin', company: null, street_line1: '1 rue de la Paix',
      street_line2: '', postcode: '75002', city: 'Paris', country_code: 'FR', phone: null,
    })).toBe('Alice Martin, 1 rue de la Paix, 75002 Paris, FR');
  });

  it('announces cart changes once per kind', () => {
    const notice = adjustmentNotice([
      { kind: 'quantity_reduced', product_name: 'Hoodie', new_qty: '1.0000', old_qty: '3.0000' },
      { kind: 'shipping_method_reset', product_name: null, new_qty: null, old_qty: null },
      { kind: 'shipping_method_reset', product_name: null, new_qty: null, old_qty: null },
    ] as never);
    expect(notice).toBe(
      'Votre panier a été mis à jour : la quantité de Hoodie passe à 1 selon le stock disponible ; choisissez à nouveau votre mode de livraison.',
    );
    expect(adjustmentNotice([])).toBe('');
  });

  it('reads the link token from the fragment and removes it from the address bar', () => {
    history.replaceState(null, '', '/suivi-commande?x=1#t=abc-123');
    expect(takeLinkToken()).toBe('abc-123');
    expect(location.hash).toBe('');
    expect(location.search).toBe('?x=1');
    expect(takeLinkToken()).toBeNull();
  });
});

describe('AccountService', () => {
  it('asks /customer/me once and treats 401 as signed out', async () => {
    const http = setup();
    const account = TestBed.inject(AccountService);
    const first = account.refresh();
    const second = account.refresh();
    http.expectOne('/api/store/v1/customer/me').flush(
      { type: 'urn:gelyan:error:authentication_required', status: 401 },
      { status: 401, statusText: 'Unauthorized' },
    );
    expect(await first).toBeNull();
    expect(await second).toBeNull();
    expect(account.signedIn()).toBe(false);
  });

  it('adopts the merged cart token at sign-in and announces the changes', async () => {
    const http = setup();
    writeStoredCartToken('guest-token');
    const account = TestBed.inject(AccountService);
    const done = account.applySignIn({
      customer: profile,
      cart_token: 'account-token',
      cart_adjustments: [{ kind: 'price_changed', product_name: 'Hoodie', new_qty: null, old_qty: null }],
    } as never);
    const cartReq = http.expectOne('/api/store/v1/cart');
    expect(cartReq.request.headers.get('X-Cart-Token')).toBe('account-token');
    cartReq.flush({ cart_token: 'account-token', cart: null });
    await done;
    expect(readStoredCartToken()).toBe('account-token');
    expect(account.customer()?.first_name).toBe('Alice');
    expect(account.cartNotice()).toContain('le prix de Hoodie a changé');
  });

  it('keeps the browser cart token when the sign-in brings no new one', async () => {
    const http = setup();
    writeStoredCartToken('guest-token');
    const account = TestBed.inject(AccountService);
    const done = account.applySignIn({ customer: profile, cart_token: null, cart_adjustments: [] } as never);
    const cartReq = http.expectOne('/api/store/v1/cart');
    expect(cartReq.request.headers.get('X-Cart-Token')).toBe('guest-token');
    cartReq.flush({ cart_token: 'guest-token', cart: null });
    await done;
    expect(readStoredCartToken()).toBe('guest-token');
  });

  it('leaves the cart with the account at logout: this browser forgets its cart token', async () => {
    const http = setup();
    writeStoredCartToken('account-token');
    const account = TestBed.inject(AccountService);
    const done = account.logout();
    const logoutReq = http.expectOne((r) => r.method === 'DELETE' && r.url === '/api/store/v1/customer/sessions/current');
    // The server keeps the browser's cart with the account before the token is forgotten.
    expect(logoutReq.request.headers.get('X-Cart-Token')).toBe('account-token');
    logoutReq.flush(null, { status: 204, statusText: 'No Content' });
    await Promise.resolve();
    await Promise.resolve();
    const cartReq = http.match('/api/store/v1/cart');
    for (const r of cartReq) {
      expect(r.request.headers.has('X-Cart-Token')).toBe(false);
      r.flush({ cart_token: 'fresh', cart: null });
    }
    await done;
    expect(account.customer()).toBeNull();
  });

  it('sends the guest cart token on sign-in so the server can merge it', () => {
    const http = setup();
    writeStoredCartToken('guest-token');
    const api = TestBed.inject(GelyanAPIService);
    // Any sign-in endpoint carries the guest cart; other customer endpoints never do.
    api.loginCustomer({ email: 'a@example.test', password: 'x' }).subscribe();
    api.getCustomerProfile().subscribe();
    expect(http.expectOne('/api/store/v1/customer/sessions').request.headers.get('X-Cart-Token')).toBe('guest-token');
    expect(http.expectOne('/api/store/v1/customer/me').request.headers.has('X-Cart-Token')).toBe(false);
  });
});

describe('TrackingPageComponent', () => {
  it('posts the fragment token in a body and shows one message for any wrong link', async () => {
    const http = setup();
    history.replaceState(null, '', '/suivi-commande#t=wrong-token');
    const fixture = TestBed.createComponent(TrackingPageComponent);
    fixture.detectChanges();
    await tick();
    flushBootstrap(http);
    const req = http.expectOne('/api/store/v1/order-tracking/lookup');
    expect(req.request.method).toBe('POST');
    expect(req.request.body).toEqual({ token: 'wrong-token' });
    expect(req.request.urlWithParams).not.toContain('wrong-token');
    expect(location.hash).toBe('');
    req.flush({ type: 'urn:gelyan:error:tracking_link_invalid', status: 404 }, { status: 404, statusText: 'Not Found' });
    await settle(fixture);
    const el = fixture.nativeElement as HTMLElement;
    expect(el.querySelector('[data-testid=tracking-invalid]')?.textContent).toContain('n’est pas valable ou a expiré');
    expect(el.querySelector('#track-number')).not.toBeNull();
  });

  it('asks for a new link and gives the same answer whatever the server knows', async () => {
    const http = setup();
    const fixture = TestBed.createComponent(TrackingPageComponent);
    fixture.detectChanges();
    await tick();
    flushBootstrap(http);
    await settle(fixture);
    const el = fixture.nativeElement as HTMLElement;
    const number = el.querySelector<HTMLInputElement>('#track-number')!;
    const email = el.querySelector<HTMLInputElement>('#track-email')!;
    number.value = 'ORD-2026-000042';
    number.dispatchEvent(new Event('input'));
    email.value = 'bob@example.test';
    email.dispatchEvent(new Event('input'));
    el.querySelector<HTMLFormElement>('form')!.dispatchEvent(new Event('submit', { cancelable: true }));
    await tick();
    const req = http.expectOne('/api/store/v1/order-tracking/links');
    expect(req.request.body).toEqual({ order_number: 'ORD-2026-000042', email: 'bob@example.test' });
    req.flush({ status: 'accepted' }, { status: 202, statusText: 'Accepted' });
    await settle(fixture);
    expect(el.querySelector('[data-testid=tracking-sent]')?.textContent).toContain('Si ces informations correspondent');
  });
});

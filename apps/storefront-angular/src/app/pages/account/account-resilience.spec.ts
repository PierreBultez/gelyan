import { HttpErrorResponse, provideHttpClient, withInterceptors } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { Component } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { Router, provideRouter } from '@angular/router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { AccountService } from '../../core/account.service';
import { cartTokenInterceptor, clearStoredCartToken, readStoredCartToken, writeStoredCartToken } from '../../core/api-origin';
import { problemOfDownload } from '../../core/problem';
import { CartNoticeComponent } from '../../layout/cart-notice.component';
import { flushBootstrap, settle } from '../../testing/fixtures';
import { AccountAddressesComponent, AccountAreaComponent, AccountDashboardComponent, AccountOrderComponent, AccountOrdersComponent } from './account-area.component';
import { TrackingPageComponent } from './tracking-page.component';

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

@Component({ template: '' })
class BlankComponent {}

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

const address = {
  id: 'a-1',
  is_default_billing: true,
  is_default_shipping: true,
  address: {
    first_name: 'Alice', last_name: 'Martin', company: null, street_line1: '1 rue de la Paix',
    street_line2: 'Appartement 12', city: 'Paris', region: 'Île-de-France', postcode: '75002', country_code: 'FR', phone: null,
  },
};

const unavailable = { status: 503, statusText: 'Service Unavailable' };
const problem503 = { type: 'urn:gelyan:error:service_unavailable', status: 503 };

let http: HttpTestingController | null = null;
function setup() {
  TestBed.configureTestingModule({
    providers: [
      provideRouter([
        { path: '', component: BlankComponent },
        { path: 'cart', component: BlankComponent },
        { path: 'checkout', component: BlankComponent },
        { path: 'compte/connexion', component: BlankComponent },
      ]),
      provideHttpClient(withInterceptors([cartTokenInterceptor])),
      provideHttpClientTesting(),
    ],
  });
  http = TestBed.inject(HttpTestingController);
  return http;
}

beforeEach(() => clearStoredCartToken());
afterEach(() => {
  http?.verify();
  http = null;
  clearStoredCartToken();
  history.replaceState(null, '', '/');
});

describe('AccountService sign-out and session state (P14A-006, P14A-009, P14A-020)', () => {
  it('keeps the session state and the cart token when the sign-out did not reach the server', async () => {
    const http = setup();
    writeStoredCartToken('cart-token');
    const account = TestBed.inject(AccountService);
    account.setCustomer(profile as never);
    const done = account.logout();
    http.expectOne('/api/store/v1/customer/sessions/current').error(new ProgressEvent('offline'), { status: 0 });
    expect(await done).toBe('failed');
    expect(account.customer()?.email).toBe('alice@example.test');
    expect(readStoredCartToken()).toBe('cart-token');
  });

  it('treats 401 as already signed out', async () => {
    const http = setup();
    const account = TestBed.inject(AccountService);
    account.setCustomer(profile as never);
    const done = account.logout();
    http.expectOne('/api/store/v1/customer/sessions/current').flush(
      { type: 'urn:gelyan:error:authentication_required', status: 401 },
      { status: 401, statusText: 'Unauthorized' },
    );
    await tick();
    for (const r of http.match('/api/store/v1/cart')) r.flush({ cart_token: 'x', cart: null });
    expect(await done).toBe('signed_out');
    expect(account.customer()).toBeNull();
  });

  it('says so when the cart started while signed in could not be kept', async () => {
    const http = setup();
    writeStoredCartToken('cart-token');
    const account = TestBed.inject(AccountService);
    account.setCustomer(profile as never);
    const done = account.logout();
    http.expectOne('/api/store/v1/customer/sessions/current').flush({ cart_kept: false });
    await tick();
    for (const r of http.match('/api/store/v1/cart')) r.flush({ cart_token: 'x', cart: null });
    expect(await done).toBe('signed_out');
    expect(readStoredCartToken()).not.toBe('cart-token');
    expect(account.cartNotice()).toContain('n’a pas pu être conservé');
  });

  it('a failed profile check is not a sign-out and is retried; only 401 signs out', async () => {
    const http = setup();
    const account = TestBed.inject(AccountService);
    const first = account.refresh();
    http.expectOne('/api/store/v1/customer/me').flush(problem503, unavailable);
    expect(await first).toBeUndefined();
    const second = account.refresh();
    http.expectOne('/api/store/v1/customer/me').flush(profile);
    expect((await second)?.email).toBe('alice@example.test');
    // Signed in, then the server is down: the known state stays.
    const third = account.refresh(true);
    http.expectOne('/api/store/v1/customer/me').flush(problem503, unavailable);
    expect((await third)?.email).toBe('alice@example.test');
    const fourth = account.refresh(true);
    http.expectOne('/api/store/v1/customer/me').flush(
      { type: 'urn:gelyan:error:authentication_required', status: 401 },
      { status: 401, statusText: 'Unauthorized' },
    );
    expect(await fourth).toBeNull();
  });

  it('revalidates the session when the tab becomes visible again', async () => {
    const http = setup();
    const account = TestBed.inject(AccountService);
    account.setCustomer(profile as never);
    vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('visible');
    document.dispatchEvent(new Event('visibilitychange'));
    http.expectOne('/api/store/v1/customer/me').flush(
      { type: 'urn:gelyan:error:authentication_required', status: 401 },
      { status: 401, statusText: 'Unauthorized' },
    );
    await tick();
    expect(account.customer()).toBeNull();
    vi.restoreAllMocks();
  });
});

describe('Account shell', () => {
  it('announces a failed sign-out, hides the account and stays; a retry then leaves', async () => {
    const http = setup();
    const router = TestBed.inject(Router);
    const account = TestBed.inject(AccountService);
    const fixture = TestBed.createComponent(AccountAreaComponent);
    fixture.detectChanges();
    await tick();
    flushBootstrap(http);
    http.expectOne('/api/store/v1/customer/me').flush(profile);
    await settle(fixture);
    const el = fixture.nativeElement as HTMLElement;
    el.querySelector<HTMLButtonElement>('[data-testid=logout]')!.click();
    http.expectOne('/api/store/v1/customer/sessions/current').flush(problem503, unavailable);
    await settle(fixture);
    expect(el.querySelector('[data-testid=logout-error]')?.textContent).toContain('n’a pas pu être confirmée');
    expect(el.querySelector('nav[aria-label="Mon compte"]')).toBeNull();
    expect(account.customer()).not.toBeNull();
    const navigate = vi.spyOn(router, 'navigateByUrl');
    el.querySelector<HTMLButtonElement>('[data-testid=logout-error] button')!.click();
    http.expectOne('/api/store/v1/customer/sessions/current').flush({ cart_kept: true });
    await tick();
    for (const r of http.match('/api/store/v1/cart')) r.flush({ cart_token: 'x', cart: null });
    await settle(fixture);
    expect(navigate).toHaveBeenCalledWith('/');
  });

  it('shows an unavailable state, not the sign-in page, when the profile cannot be read', async () => {
    const http = setup();
    const router = TestBed.inject(Router);
    const navigate = vi.spyOn(router, 'navigate');
    const fixture = TestBed.createComponent(AccountAreaComponent);
    fixture.detectChanges();
    await tick();
    flushBootstrap(http);
    http.expectOne('/api/store/v1/customer/me').flush(problem503, unavailable);
    await settle(fixture);
    const el = fixture.nativeElement as HTMLElement;
    expect(el.querySelector('[data-testid=account-unavailable]')).not.toBeNull();
    expect(navigate).not.toHaveBeenCalled();
  });
});

describe('Cart notice in the app shell (P14A-010)', () => {
  it('follows the customer to the checkout, is announced once and is gone after the next navigation', async () => {
    setup();
    const router = TestBed.inject(Router);
    const account = TestBed.inject(AccountService);
    const fixture = TestBed.createComponent(CartNoticeComponent);
    fixture.detectChanges();
    const done = account.applySignIn({
      customer: profile,
      cart_token: null,
      cart_adjustments: [{ kind: 'quantity_reduced', product_name: 'Hoodie', new_qty: '1.0000', previous_qty: '3.0000' }],
    } as never);
    for (const r of http!.match('/api/store/v1/cart')) r.flush({ cart_token: 'x', cart: null });
    await done;
    await router.navigateByUrl('/checkout');
    await settle(fixture);
    const el = fixture.nativeElement as HTMLElement;
    expect(el.querySelector('[data-testid=cart-adjustments]')?.textContent).toContain('passe à 1');
    expect(el.querySelector('[data-testid=cart-adjustments-visible]')).not.toBeNull();
    await router.navigateByUrl('/cart');
    await settle(fixture);
    expect(el.querySelector('[data-testid=cart-adjustments-visible]')).toBeNull();
    expect(account.cartNotice()).toBe('');
  });
});

describe('Customer area read failures (P14A-007, P14A-008)', () => {
  it('the dashboard shows a load error with a retry, never an empty account', async () => {
    const http = setup();
    const fixture = TestBed.createComponent(AccountDashboardComponent);
    fixture.detectChanges();
    await tick();
    flushBootstrap(http);
    http.expectOne((r) => r.url === '/api/store/v1/customer/orders').flush(problem503, unavailable);
    http.expectOne('/api/store/v1/customer/addresses').flush(problem503, unavailable);
    await settle(fixture);
    const el = fixture.nativeElement as HTMLElement;
    expect(el.textContent).not.toContain('pas encore commandé');
    expect(el.textContent).not.toContain('Aucune adresse');
    el.querySelector<HTMLButtonElement>('[data-testid=dashboard-orders-error] button')!.click();
    http.expectOne((r) => r.url === '/api/store/v1/customer/orders').flush({ orders: [], page: 1, page_size: 20, total: 0 });
    http.expectOne('/api/store/v1/customer/addresses').flush([]);
    await settle(fixture);
    expect(el.textContent).toContain('pas encore commandé');
    expect(el.textContent).toContain('Aucune adresse');
  });

  it('a failed page of orders shows an error and retries that page', async () => {
    const http = setup();
    const fixture = TestBed.createComponent(AccountOrdersComponent);
    fixture.detectChanges();
    await tick();
    flushBootstrap(http);
    http.expectOne((r) => r.url === '/api/store/v1/customer/orders').flush(problem503, unavailable);
    await settle(fixture);
    const el = fixture.nativeElement as HTMLElement;
    expect(el.querySelector('[data-testid=orders-error]')).not.toBeNull();
    expect(el.textContent).not.toContain('pas encore commandé');
    el.querySelector<HTMLButtonElement>('[data-testid=orders-error] button')!.click();
    const retry = http.expectOne((r) => r.url === '/api/store/v1/customer/orders');
    expect(retry.request.params.get('page')).toBe('1');
    retry.flush({ orders: [], page: 1, page_size: 20, total: 0 });
    await settle(fixture);
    expect(el.textContent).toContain('pas encore commandé');
  });

  it('an address action that failed is never announced as done', async () => {
    const http = setup();
    const fixture = TestBed.createComponent(AccountAddressesComponent);
    fixture.detectChanges();
    await tick();
    flushBootstrap(http);
    http.expectOne('/api/store/v1/customer/addresses').flush([{ ...address, is_default_billing: false }]);
    await settle(fixture);
    const el = fixture.nativeElement as HTMLElement;
    [...el.querySelectorAll('button')].find((b) => b.textContent?.includes('Utiliser par défaut'))!.click();
    http.expectOne((r) => r.url.endsWith('/default')).flush(problem503, unavailable);
    await settle(fixture);
    expect(el.querySelector('[role=status]')?.textContent?.trim()).toBe('');
    expect(el.querySelector('[data-testid=addresses-action-error]')?.textContent).toContain('n’a pas été modifiée');
    window.confirm = () => true;
    [...el.querySelectorAll('button')].find((b) => b.textContent?.includes('Supprimer'))!.click();
    http.expectOne((r) => r.method === 'DELETE').flush(problem503, unavailable);
    await settle(fixture);
    expect(el.querySelector('[role=status]')?.textContent?.trim()).toBe('');
    expect(el.querySelector('[data-testid=addresses-action-error]')?.textContent).toContain('n’a pas été supprimée');
    expect(el.querySelectorAll('[data-testid=saved-address]').length).toBe(1);
    vi.restoreAllMocks();
  });

  it('a failed address list is an error state with a retry', async () => {
    const http = setup();
    const fixture = TestBed.createComponent(AccountAddressesComponent);
    fixture.detectChanges();
    await tick();
    flushBootstrap(http);
    http.expectOne('/api/store/v1/customer/addresses').flush(problem503, unavailable);
    await settle(fixture);
    const el = fixture.nativeElement as HTMLElement;
    expect(el.textContent).not.toContain('Aucune adresse');
    expect(el.textContent).not.toContain('Ajouter une adresse');
    el.querySelector<HTMLButtonElement>('[data-testid=addresses-error] button')!.click();
    http.expectOne('/api/store/v1/customer/addresses').flush([]);
    await settle(fixture);
    expect(el.textContent).toContain('Aucune adresse');
  });

  it('editing an address keeps its region and second line (P14A-030)', async () => {
    const http = setup();
    const fixture = TestBed.createComponent(AccountAddressesComponent);
    fixture.detectChanges();
    await tick();
    flushBootstrap(http);
    http.expectOne('/api/store/v1/customer/addresses').flush([address]);
    await settle(fixture);
    const el = fixture.nativeElement as HTMLElement;
    [...el.querySelectorAll('button')].find((b) => b.textContent?.includes('Modifier'))!.click();
    await settle(fixture);
    const phone = el.querySelector<HTMLInputElement>('#addr-phone')!;
    phone.value = '0600000000';
    phone.dispatchEvent(new Event('input'));
    el.querySelector<HTMLFormElement>('#address-form')!.dispatchEvent(new Event('submit', { cancelable: true }));
    await tick();
    const put = http.expectOne((r) => r.method === 'PUT' && r.url === '/api/store/v1/customer/addresses/a-1');
    expect(put.request.body.address).toMatchObject({ region: 'Île-de-France', street_line2: 'Appartement 12', phone: '0600000000' });
    expect(put.request.body).toMatchObject({ is_default_billing: true, is_default_shipping: true });
    put.flush(address);
    await settle(fixture);
    http.expectOne('/api/store/v1/customer/addresses').flush([address]);
    await settle(fixture);
  });

  it('the tracking form is filled by the confirmation page, never by the address (P15D-025)', async () => {
    const http = setup();
    history.replaceState({ order_number: 'ORD-2026-000042', email: 'erik@example.test' }, '');
    try {
      const fixture = TestBed.createComponent(TrackingPageComponent);
      fixture.detectChanges();
      flushBootstrap(http);
      await settle(fixture);
      const el = fixture.nativeElement as HTMLElement;
      expect(el.querySelector<HTMLInputElement>('#track-number')!.value).toBe('ORD-2026-000042');
      expect(el.querySelector<HTMLInputElement>('#track-email')!.value).toBe('erik@example.test');
    } finally {
      history.replaceState(null, '');
    }
  });

  it('a missing order is « introuvable », a failed read offers a retry', async () => {
    const http = setup();
    const fixture = TestBed.createComponent(AccountOrderComponent);
    fixture.componentRef.setInput('id', 'o-1');
    fixture.detectChanges();
    await tick();
    flushBootstrap(http);
    http.expectOne('/api/store/v1/customer/orders/o-1').flush(problem503, unavailable);
    await settle(fixture);
    const el = fixture.nativeElement as HTMLElement;
    expect(el.textContent).not.toContain('introuvable');
    el.querySelector<HTMLButtonElement>('[data-testid=order-error] button')!.click();
    http.expectOne('/api/store/v1/customer/orders/o-1').flush(
      { type: 'urn:gelyan:error:not_found', status: 404 },
      { status: 404, statusText: 'Not Found' },
    );
    await settle(fixture);
    expect(el.textContent).toContain('introuvable');
  });
});

describe('Download errors arrive as blobs (P14A-025)', () => {
  const blobError = (body: string, type: string, status: number) =>
    new HttpErrorResponse({ error: new Blob([body], { type }), status, statusText: 'x' });

  it('decodes a problem+json blob', async () => {
    const p = await problemOfDownload(
      blobError(JSON.stringify({ type: 'urn:gelyan:error:pdf_not_ready', status: 409 }), 'application/problem+json', 409),
    );
    expect(p?.code).toBe('pdf_not_ready');
    expect(p?.status).toBe(409);
  });

  it('gives null for a non-JSON body', async () => {
    expect(await problemOfDownload(blobError('<html>bad gateway</html>', 'text/html', 502))).toBeNull();
  });
});

describe('TrackingPageComponent resilience (P14A-024, P14A-060, P14A-025)', () => {
  const order = (n: string) => ({
    id: n, order_number: n, created_at: '2026-12-01T10:00:00Z', order_status: 'confirmed', payment_status: 'paid',
    fulfillment_status: 'unfulfilled', items: [], shipments: [], billing_address_lines: ['Alice Martin'], shipping_address_lines: null,
    documents: [{ id: `inv-${n}`, kind: 'invoice', number: `F-${n}`, issued_at: '2026-12-01T10:00:00Z', is_ready: true, grand_total_display: '10,00 €' }],
    grand_total_display: '10,00 €', subtotal_incl_tax_display: '10,00 €', shipping_incl_tax_display: '0,00 €', tax_amount_display: '1,67 €',
    discount_amount_display: '0,00 €', payment_provider_code: null, shipping_description: null,
  });

  async function open(fragment: string) {
    const http = setup();
    history.replaceState(null, '', `/suivi-commande#t=${fragment}`);
    const fixture = TestBed.createComponent(TrackingPageComponent);
    fixture.detectChanges();
    await tick();
    flushBootstrap(http);
    return { http, fixture, el: fixture.nativeElement as HTMLElement };
  }

  it('a server failure keeps the link and offers a retry', async () => {
    const { http, fixture, el } = await open('good-token');
    http.expectOne('/api/store/v1/order-tracking/lookup').flush(problem503, unavailable);
    await settle(fixture);
    expect(el.querySelector('[data-testid=tracking-invalid]')).toBeNull();
    expect(el.querySelector('[data-testid=tracking-unavailable]')).not.toBeNull();
    el.querySelector<HTMLButtonElement>('[data-testid=tracking-unavailable] button')!.click();
    const retry = http.expectOne('/api/store/v1/order-tracking/lookup');
    expect(retry.request.body).toEqual({ token: 'good-token' });
    retry.flush(order('ORD-1'));
    await settle(fixture);
    expect(el.textContent).toContain('ORD-1');
  });

  it('a slower answer to an earlier link never replaces the order of the latest link', async () => {
    const { http, fixture, el } = await open('first');
    const first = http.expectOne('/api/store/v1/order-tracking/lookup');
    history.replaceState(null, '', '/suivi-commande#t=second');
    window.dispatchEvent(new HashChangeEvent('hashchange'));
    await tick();
    const second = http.expectOne((r) => r.url === '/api/store/v1/order-tracking/lookup' && r.body.token === 'second');
    second.flush(order('ORD-2'));
    await settle(fixture);
    first.flush(order('ORD-1'));
    await settle(fixture);
    expect(el.textContent).toContain('ORD-2');
    expect(el.textContent).not.toContain('ORD-1');
    // The download uses the token of the order on screen, and decodes a 409 blob.
    [...el.querySelectorAll('button')].find((b) => b.textContent?.includes('F-ORD-2') || b.textContent?.includes('Télécharger'))!.click();
    const dl = http.expectOne((r) => r.url.includes('/order-tracking/documents/'));
    expect(dl.request.body.token).toBe('second');
    dl.flush(new Blob([JSON.stringify({ type: 'urn:gelyan:error:pdf_not_ready', status: 409 })], { type: 'application/problem+json' }), {
      status: 409, statusText: 'Conflict',
    });
    await tick();
    await settle(fixture);
    expect(el.textContent).toContain('en cours de préparation');
  });

  it('a stale error after a newer success is ignored', async () => {
    const { http, fixture, el } = await open('first');
    const first = http.expectOne('/api/store/v1/order-tracking/lookup');
    history.replaceState(null, '', '/suivi-commande#t=second');
    window.dispatchEvent(new HashChangeEvent('hashchange'));
    await tick();
    http.expectOne((r) => r.url === '/api/store/v1/order-tracking/lookup' && r.body.token === 'second').flush(order('ORD-2'));
    await settle(fixture);
    first.flush({ type: 'urn:gelyan:error:tracking_link_invalid', status: 404 }, { status: 404, statusText: 'Not Found' });
    await settle(fixture);
    expect(el.textContent).toContain('ORD-2');
    expect(el.querySelector('[data-testid=tracking-invalid]')).toBeNull();
  });
});

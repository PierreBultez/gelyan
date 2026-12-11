import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { type Type } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { Meta } from '@angular/platform-browser';
import { provideRouter } from '@angular/router';

import { SiteFooterComponent } from '../layout/site-footer.component';
import { flushBootstrap, settle } from '../testing/fixtures';
import { PrivacyDownloadPageComponent, PrivacyVerificationPageComponent } from './privacy-capability-page.component';
import { PrivacyRequestPageComponent } from './privacy-request-page.component';

async function render<T>(component: Type<T>) {
  TestBed.configureTestingModule({
    providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting()],
  });
  const httpMock = TestBed.inject(HttpTestingController);
  const fixture = TestBed.createComponent(component);
  fixture.detectChanges();
  flushBootstrap(httpMock);
  await settle(fixture);
  return { fixture, el: fixture.nativeElement as HTMLElement, httpMock };
}

function type(el: HTMLElement, selector: string, value: string) {
  const input = el.querySelector<HTMLInputElement>(selector)!;
  input.value = value;
  input.dispatchEvent(new Event('input'));
}

describe('Privacy rights (P1.3c)', () => {
  afterEach(() => {
    TestBed.inject(HttpTestingController).verify();
    history.replaceState(null, '', '/');
  });

  it('the footer links to the privacy rights page', async () => {
    const { el } = await render(SiteFooterComponent);
    expect(el.querySelector('[data-testid=privacy-rights-link]')?.getAttribute('href')).toBe('/confidentialite');
  });

  it('requires a right before sending, then shows the generic acknowledgment', async () => {
    const { fixture, el, httpMock } = await render(PrivacyRequestPageComponent);
    expect(TestBed.inject(Meta).getTag('name="robots"')?.content).toBe('noindex');
    type(el, 'input[autocomplete=given-name]', 'Léa');
    type(el, 'input[autocomplete=family-name]', 'Martin');
    type(el, 'input[type=email]', 'lea@example.invalid');
    el.querySelector<HTMLFormElement>('form')!.dispatchEvent(new Event('submit'));
    await settle(fixture);
    expect(el.querySelector('#privacy-errors')?.textContent).toContain('Vérifiez');
    httpMock.expectNone(r => r.url.endsWith('/api/store/v1/privacy/requests'));

    const erasure = el.querySelectorAll<HTMLInputElement>('input[type=checkbox]')[2];
    erasure.click();
    await settle(fixture);
    el.querySelector<HTMLFormElement>('form')!.dispatchEvent(new Event('submit'));
    await settle(fixture);
    const req = httpMock.expectOne(r => r.url.endsWith('/api/store/v1/privacy/requests'));
    expect(req.request.method).toBe('POST');
    expect(req.request.body).toEqual({
      rights: ['erasure'], given_name: 'Léa', family_name: 'Martin', reply_email: 'lea@example.invalid',
      order_references: null, details: null,
    });
    req.flush({
      received_at: '2026-12-11T10:00:00Z', received_at_display: '11 décembre 2026 à 11:00',
      response_due_at: '2027-01-11T10:00:00Z', response_due_display: '11 janvier 2027',
      verification_minutes: 30,
    }, { status: 202, statusText: 'Accepted' });
    await settle(fixture);
    const ack = el.querySelector('[data-testid=privacy-ack]')!;
    expect(ack.textContent).toContain('30 minutes');
    expect(ack.textContent).toContain('11 janvier 2027');
    expect(el.querySelector('form')).toBeNull();
  });

  it('opening a verification link consumes nothing and removes the token from the address bar', async () => {
    history.replaceState(null, '', '/confidentialite/verification#tok-123');
    const { fixture, el, httpMock } = await render(PrivacyVerificationPageComponent);
    expect(window.location.hash).toBe('');
    httpMock.expectNone(r => r.url.includes('/privacy/'));
    el.querySelector<HTMLButtonElement>('button')!.click();
    const req = httpMock.expectOne(r => r.url.endsWith('/api/store/v1/privacy/verifications'));
    expect(req.request.body).toEqual({ token: 'tok-123' });
    expect(req.request.urlWithParams).not.toContain('tok-123');
    req.flush({ status: 'verified' });
    await settle(fixture);
    expect(el.querySelector('[data-testid=privacy-verified]')).not.toBeNull();
  });

  it('an unavailable link offers a new request', async () => {
    history.replaceState(null, '', '/confidentialite/verification#used');
    const { fixture, el, httpMock } = await render(PrivacyVerificationPageComponent);
    el.querySelector<HTMLButtonElement>('button')!.click();
    httpMock.expectOne(r => r.url.endsWith('/privacy/verifications'))
      .flush({ type: 'urn:gelyan:error:privacy_link_unavailable' }, { status: 409, statusText: 'Conflict' });
    await settle(fixture);
    expect(el.querySelector('[data-testid=privacy-unavailable] a')?.getAttribute('href')).toBe('/confidentialite');
  });

  it('a page opened without a token explains the link is unusable', async () => {
    history.replaceState(null, '', '/confidentialite/telechargement');
    const { el } = await render(PrivacyDownloadPageComponent);
    expect(el.querySelector('[data-testid=privacy-unavailable]')).not.toBeNull();
    expect(el.querySelector('button')).toBeNull();
  });
});

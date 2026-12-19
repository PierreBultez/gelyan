import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';

import { StoreContextService } from '../core/store-context.service';
import { flushBootstrap, settle } from '../testing/fixtures';
import { ContactFormComponent } from './contact-form.component';

async function render() {
  TestBed.configureTestingModule({
    providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting()],
  });
  const httpMock = TestBed.inject(HttpTestingController);
  const fixture = TestBed.createComponent(ContactFormComponent);
  fixture.detectChanges();
  flushBootstrap(httpMock, { contact_retention_handled_days: 30, contact_retention_unhandled_days: 60 });
  await settle(fixture);
  const token = httpMock.expectOne((r) => r.url.includes('/api/store/v1/contact-form-token'));
  expect(token.request.params.get('store')).toBe('default_fr');
  token.flush({ token: 'signed-token', min_fill_seconds: 0 });
  await settle(fixture);
  return { fixture, el: fixture.nativeElement as HTMLElement, httpMock };
}

function type(el: HTMLElement, selector: string, value: string) {
  const input = el.querySelector<HTMLInputElement | HTMLTextAreaElement>(selector)!;
  input.value = value;
  input.dispatchEvent(new Event('input'));
}

describe('ContactFormComponent (P1.4g)', () => {
  afterEach(() => TestBed.inject(HttpTestingController).verify());

  it('shows the GDPR notice with the store retention and announces missing fields', async () => {
    const { fixture, el, httpMock } = await render();
    expect(el.textContent).toContain('30 jours');
    expect(el.textContent).toContain('60 jours');
    expect(el.textContent).toContain('Politique de confidentialité');
    expect(el.textContent).toContain('mesures précontractuelles ou intérêt légitime');
    expect(el.querySelector('form')!.nextElementSibling?.textContent).toContain('Les informations saisies');
    el.querySelector<HTMLFormElement>('form')!.dispatchEvent(new Event('submit'));
    await settle(fixture);
    expect(el.querySelector('#contact-errors')?.textContent).toContain('Vérifiez');
    httpMock.expectNone((r) => r.url.endsWith('/api/store/v1/contact-messages'));
  });

  it('accepts 5,000 Unicode scalar characters like the server', async () => {
    const { fixture, el, httpMock } = await render();
    type(el, 'input[autocomplete=name]', 'Léa Martin');
    type(el, 'input[type=email]', 'lea@example.invalid');
    type(el, 'textarea[rows="6"]', '😀'.repeat(5000));
    el.querySelector<HTMLFormElement>('form')!.dispatchEvent(new Event('submit'));
    await settle(fixture);
    const post = httpMock.expectOne((r) => r.url.endsWith('/api/store/v1/contact-messages'));
    expect([...String(post.request.body.message)].length).toBe(5000);
    post.flush({ accepted: true }, { status: 202, statusText: 'Accepted' });
    await settle(fixture);
    expect(el.querySelector('[data-testid=contact-confirmation]')).not.toBeNull();
  });

  it('submits plain text with the signed token and shows the confirmation only', async () => {
    const { fixture, el, httpMock } = await render();
    type(el, 'input[autocomplete=name]', 'Léa Martin');
    type(el, 'input[type=email]', 'lea@example.invalid');
    type(el, 'textarea[rows="6"]', 'Bonjour, une question.');
    el.querySelector<HTMLFormElement>('form')!.dispatchEvent(new Event('submit'));
    await settle(fixture);
    const post = httpMock.expectOne((r) => r.url.endsWith('/api/store/v1/contact-messages'));
    expect(post.request.method).toBe('POST');
    expect(post.request.body).toEqual({
      name: 'Léa Martin',
      email: 'lea@example.invalid',
      subject: 'order',
      order_reference: null,
      message: 'Bonjour, une question.',
      website: '',
      store: 'default_fr',
      form_token: 'signed-token',
    });
    post.flush({ accepted: true }, { status: 202, statusText: 'Accepted' });
    await settle(fixture);
    expect(el.querySelector('[data-testid=contact-confirmation]')?.textContent).toContain('bien été envoyé');
    expect(el.querySelector('form')).toBeNull();
  });

  it('rejects whitespace-only fields and highlights the invalid input', async () => {
    const { fixture, el, httpMock } = await render();
    type(el, 'input[autocomplete=name]', '   ');
    type(el, 'input[type=email]', 'lea@example.invalid');
    type(el, 'textarea[rows="6"]', '   ');
    el.querySelector<HTMLFormElement>('form')!.dispatchEvent(new Event('submit'));
    await settle(fixture);
    const name = el.querySelector<HTMLInputElement>('input[autocomplete=name]')!;
    const message = el.querySelector<HTMLTextAreaElement>('textarea[rows="6"]')!;
    expect(name.getAttribute('aria-invalid')).toBe('true');
    expect(name.getAttribute('aria-describedby')).toBe('contact-name-error');
    expect(message.getAttribute('aria-invalid')).toBe('true');
    expect(message.getAttribute('aria-describedby')).toBe('contact-message-error');
    expect(el.querySelector('#contact-name-error')).not.toBeNull();
    expect(el.querySelector('#contact-message-error')).not.toBeNull();
    httpMock.expectNone((r) => r.url.endsWith('/api/store/v1/contact-messages'));
  });

  it('aligns the email subset: apostrophe accepted, domain without a dot refused', async () => {
    const { fixture, el, httpMock } = await render();
    type(el, 'input[autocomplete=name]', 'Léa Martin');
    type(el, 'input[type=email]', 'lea@localhost');
    type(el, 'textarea[rows="6"]', 'Bonjour.');
    el.querySelector<HTMLFormElement>('form')!.dispatchEvent(new Event('submit'));
    await settle(fixture);
    expect(el.querySelector<HTMLInputElement>('input[type=email]')!.getAttribute('aria-invalid')).toBe('true');
    httpMock.expectNone((r) => r.url.endsWith('/api/store/v1/contact-messages'));

    type(el, 'input[type=email]', "o'neil@example.org");
    el.querySelector<HTMLFormElement>('form')!.dispatchEvent(new Event('submit'));
    await settle(fixture);
    const post = httpMock.expectOne((r) => r.url.endsWith('/api/store/v1/contact-messages'));
    expect(post.request.body.email).toBe("o'neil@example.org");
    post.flush({ accepted: true }, { status: 202, statusText: 'Accepted' });
    await settle(fixture);
  });

  it('renews an expired token without losing the draft', async () => {
    const { fixture, el, httpMock } = await render();
    type(el, 'input[autocomplete=name]', 'Léa Martin');
    type(el, 'input[type=email]', 'lea@example.invalid');
    type(el, 'textarea[rows="6"]', 'Texte conservé');
    el.querySelector<HTMLFormElement>('form')!.dispatchEvent(new Event('submit'));
    await settle(fixture);
    const first = httpMock.expectOne((r) => r.url.endsWith('/api/store/v1/contact-messages'));
    first.flush(
      { type: 'urn:gelyan:error:invalid_contact_form_token', status: 422 },
      { status: 422, statusText: 'Unprocessable Entity' },
    );
    await settle(fixture);
    const renewed = httpMock.expectOne((r) => r.url.includes('/api/store/v1/contact-form-token'));
    renewed.flush({ token: 'new-signed-token', min_fill_seconds: 0 });
    await settle(fixture);
    expect(el.querySelector<HTMLTextAreaElement>('textarea[rows="6"]')!.value).toBe('Texte conservé');
    expect(el.textContent).toContain('renouvelé');

    el.querySelector<HTMLFormElement>('form')!.dispatchEvent(new Event('submit'));
    await settle(fixture);
    const second = httpMock.expectOne((r) => r.url.endsWith('/api/store/v1/contact-messages'));
    expect(second.request.body.form_token).toBe('new-signed-token');
    expect(second.request.body.message).toBe('Texte conservé');
    second.flush({ accepted: true }, { status: 202, statusText: 'Accepted' });
    await settle(fixture);
  });
});

import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { MailQueuePageComponent } from './mail-queue-page.component';

const LIST = {
  items: [
    {
      id: 'mail-1',
      template_id: 'order_confirmation',
      template_version: 'v1',
      recipient_role: 'order_contact',
      recipient_email: 'lea@example.invalid',
      status: 'sent',
      attempts: 1,
      max_attempts: 6,
      failure_category: null,
      transport_code: 'capture',
      message_id: '<order-confirmation-abc@kopang.test>',
      context_label: 'order 0193…',
      handed_off_at: '2026-12-10T16:00:00Z',
      run_at: '2026-12-10T15:59:00Z',
      created_at: '2026-12-10T15:58:00Z',
    },
    {
      id: 'mail-2',
      template_id: 'invoice',
      template_version: 'v1',
      recipient_role: 'order_contact',
      recipient_email: 'lea@example.invalid',
      status: 'uncertain',
      attempts: 1,
      max_attempts: 6,
      failure_category: 'uncertain',
      transport_code: 'smtp',
      message_id: '<invoice-def@kopang.test>',
      context_label: 'invoice 0193…',
      handed_off_at: '2026-12-10T16:05:00Z',
      run_at: '2026-12-10T16:05:00Z',
      created_at: '2026-12-10T16:04:00Z',
    },
  ],
  total: 2,
};

describe('MailQueuePageComponent (P1.3a)', () => {
  let http: HttpTestingController;

  beforeEach(() => {
    TestBed.configureTestingModule({
      imports: [MailQueuePageComponent],
      providers: [provideHttpClient(), provideHttpClientTesting(), provideRouter([])],
    });
    http = TestBed.inject(HttpTestingController);
  });

  afterEach(() => http.verify());

  async function create() {
    const fixture = TestBed.createComponent(MailQueuePageComponent);
    fixture.detectChanges();
    http.expectOne((r) => r.url.startsWith('/api/admin/v1/mail/outbox')).flush(LIST);
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    return fixture;
  }

  it('lists the queue with French labels and never leaks raw status codes', async () => {
    const fixture = await create();
    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('Confirmation de commande');
    expect(text).toContain('Facture (PDF scellé)');
    expect(text).toContain('lea@example.invalid');
    // Capture transport is labelled simulated, never « Envoyé » externe.
    expect(text).toContain('Simulation (capture, aucun envoi externe)');
    expect(text).toContain('À vérifier');
    expect(text).not.toContain('uncertain');
    expect(text).not.toContain('order_confirmation');
  });

  it('offers a safe retry only on failed / à vérifier rows and calls the API', async () => {
    const fixture = await create();
    const buttons = Array.from(
      fixture.nativeElement.querySelectorAll('button[data-testid^="mail-retry-"]'),
    ) as HTMLButtonElement[];
    expect(buttons.length).toBe(1);
    expect(buttons[0].dataset['testid']).toBe('mail-retry-mail-2');
    buttons[0].click();
    const req = http.expectOne((r) => r.url === '/api/admin/v1/mail/outbox/mail-2/retry');
    expect(req.request.method).toBe('POST');
    req.flush(LIST.items[1]);
    await new Promise((resolve) => setTimeout(resolve, 0));
    // After the retry the list is reloaded.
    http.expectOne((r) => r.url.startsWith('/api/admin/v1/mail/outbox')).flush(LIST);
    await new Promise((resolve) => setTimeout(resolve, 0));
  });

  it('shows the detail (stable message id, transport) when a row is expanded', async () => {
    const fixture = await create();
    const toggle = fixture.nativeElement.querySelector(
      'button[aria-expanded]',
    ) as HTMLButtonElement;
    toggle.click();
    fixture.detectChanges();
    const text = fixture.nativeElement.textContent as string;
    expect(text).toContain('<order-confirmation-abc@kopang.test>');
    expect(text).toContain('capture');
  });
});

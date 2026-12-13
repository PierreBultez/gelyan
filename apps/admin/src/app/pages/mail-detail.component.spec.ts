import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { ConfirmActionService } from '../core/confirm-action.service';
import { MailDetailComponent } from './mail-detail.component';

const URL = '/api/admin/v1/mail/outbox/mail-1';
const ACTIONS = {
  can_retry: false,
  required_basis: null as string | null,
  can_close: false,
  can_check: false,
  check_at_provider: false,
};
const ITEM = {
  id: 'mail-1',
  status: 'sent',
  state: 'accepted',
  state_reason: null as string | null,
  state_at: '2026-12-10T16:00:00Z',
  needs_attention: false,
  unconfirmed: false,
  requires_relay_decision: false,
  transport_code: 'kulamail',
  template_version: 'v1',
  message_id: '<receipt@kopang.test>',
  context: { kind: 'withdrawal', reference: null, withdrawal_id: 'case-1' },
};
const DETAIL = {
  item: ITEM,
  provider_message_id: 'msg_1',
  provider_space: 'space_live',
  provider_test_mode: false,
  last_checked_at: null as string | null,
  last_check_code: null as string | null,
  timeline: [
    { source: 'gelyan', code: 'created', detail: null, actor_name: null, at: '2026-12-10T15:59:00Z' },
    { source: 'provider', code: 'accepted', detail: null, actor_name: null, at: '2026-12-10T16:00:00Z' },
  ],
  actions: ACTIONS,
};

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

describe('MailDetailComponent (P1.3e)', () => {
  let http: HttpTestingController;
  const confirm = vi.fn();

  beforeEach(() => {
    confirm.mockReset().mockResolvedValue(true);
    TestBed.configureTestingModule({
      imports: [MailDetailComponent],
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        provideRouter([]),
        { provide: ConfirmActionService, useValue: { confirm } },
      ],
    });
    http = TestBed.inject(HttpTestingController);
  });
  afterEach(() => http.verify());

  async function create(detail: object) {
    const fixture = TestBed.createComponent(MailDetailComponent);
    fixture.componentRef.setInput('id', 'mail-1');
    fixture.detectChanges();
    expect(fixture.nativeElement.textContent).toContain('Chargement du suivi');
    http.expectOne(URL).flush(detail);
    await tick();
    fixture.detectChanges();
    const host = fixture.nativeElement as HTMLElement;
    const button = (label: string) =>
      Array.from(host.querySelectorAll('button')).find((b) => b.textContent?.includes(label));
    return { fixture, host, button };
  }

  it('shows one timeline in plain French and no action when nothing is expected', async () => {
    const { host } = await create(DETAIL);
    const facts = Array.from(host.querySelectorAll('[data-testid="mail-timeline"] li'));
    expect(facts.map((li) => li.querySelector('p')?.textContent?.trim())).toEqual([
      'Message préparé',
      'Accepté par KulaMail',
    ]);
    expect(facts[1].textContent).toContain('10 décembre 2026');
    expect(facts[1].textContent).toContain('KulaMail');
    expect(host.querySelectorAll('button')).toHaveLength(0);
    expect(host.textContent).not.toMatch(/accepted|withdrawal|2026-12-10/);
  });

  it('never offers to resend a definitive rejection, only to close the alert', async () => {
    const { host, button, fixture } = await create({
      ...DETAIL,
      item: { ...ITEM, state: 'bounced', state_reason: 'permanent', needs_attention: true },
      actions: { ...ACTIONS, can_close: true },
    });
    expect(host.textContent).toContain('Gelyan ne renvoie pas ce message');
    expect(button('Relancer')).toBeUndefined();
    button('Traité autrement')!.click();
    await tick();
    const req = http.expectOne(`${URL}/close`);
    expect(req.request.body).toEqual({ basis: 'handled_otherwise' });
    req.flush({ ...DETAIL, item: { ...ITEM, state: 'bounced' } });
    await tick();
    fixture.detectChanges();
    expect(button('Traité autrement')).toBeUndefined();
  });

  it('explains that a blocked address cannot be unblocked', async () => {
    const { host } = await create({
      ...DETAIL,
      item: { ...ITEM, status: 'failed', state: 'blocked', needs_attention: true },
      actions: { ...ACTIONS, can_close: true },
    });
    expect(host.textContent).toContain('ne peut pas être levé');
    expect(host.querySelector('[data-testid="mail-detail-retry"]')).toBeNull();
  });

  it('announces a late receipt that will still be sent, without offering to close it', async () => {
    const { host } = await create({
      ...DETAIL,
      item: { ...ITEM, status: 'pending', state: 'waiting', needs_attention: true },
    });
    expect(host.textContent).toContain('depuis plus de 15 minutes');
    expect(host.textContent).not.toContain('ne renvoie pas ce message');
    expect(host.textContent).not.toContain('Traité autrement');
  });

  it('asks the confirmation required by the server before a new request', async () => {
    const { button } = await create({
      ...DETAIL,
      item: { ...ITEM, status: 'uncertain', state: 'to_check', needs_attention: true },
      actions: { ...ACTIONS, can_retry: true, required_basis: 'not_received_by_provider', check_at_provider: true },
    });
    confirm.mockResolvedValueOnce(false);
    button('Relancer')!.click();
    await tick();
    expect(confirm.mock.calls[0][0].message).toContain('n’a pas été accepté');
    http.expectNone(`${URL}/retry`);

    button('Relancer')!.click();
    await tick();
    const req = http.expectOne(`${URL}/retry`);
    expect(req.request.body).toEqual({
      accept_relay_change: false,
      basis: 'not_received_by_provider',
    });
    req.flush(DETAIL);
    await tick();
  });

  it('explains the manual check without a full-access key, and reports a refused action', async () => {
    const { host, button, fixture } = await create({
      ...DETAIL,
      provider_message_id: null,
      item: { ...ITEM, status: 'uncertain', state: 'to_check', needs_attention: true },
      actions: { ...ACTIONS, can_check: true, check_at_provider: true },
    });
    expect(host.textContent).toContain('Vérification à faire dans KulaMail');
    button('Vérifier auprès de KulaMail')!.click();
    http
      .expectOne(`${URL}/check`)
      .flush({ type: 'urn:gelyan:error:recipient_erased', detail: 'raw english' }, { status: 409, statusText: 'x' });
    await tick();
    fixture.detectChanges();
    http.expectOne(URL).flush(DETAIL);
    await tick();
    fixture.detectChanges();
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('L’adresse a été effacée');
    expect(host.textContent).not.toContain('raw english');
  });
});

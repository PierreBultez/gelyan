import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { PRIVACY_AUDIT_LABELS, privacyStatusLabel } from '../core/admin-status-labels';
import { PrivacyRequestDetailPageComponent } from './privacy-request-detail-page.component';
import { PrivacyRequestsPageComponent } from './privacy-requests-page.component';

const ACCESS = '/api/admin/v1/privacy/access';
const LIST = '/api/admin/v1/privacy/requests';

async function tick() {
  for (let i = 0; i < 3; i++) await new Promise((resolve) => setTimeout(resolve, 0));
}

const SUMMARY = {
  id: 'req-1', status: 'verified', identity_status: 'ambiguous', origin: 'storefront', rights: ['access', 'erasure'],
  masked_email: 'f•••@example.invalid', received_at: '2026-12-10T09:00:00Z', due_at: '2027-01-10T09:00:00Z',
  overdue: false, extended: false, erasure_executed: false, disposed: false,
};

describe('Privacy Admin pages (P1.3c)', () => {
  let http: HttpTestingController;

  beforeEach(() => {
    TestBed.configureTestingModule({
      providers: [provideHttpClient(), provideHttpClientTesting(), provideRouter([])],
    });
    http = TestBed.inject(HttpTestingController);
  });

  afterEach(() => http.verify());

  it('explains the dedicated grant and loads no queue without it', async () => {
    const fixture = TestBed.createComponent(PrivacyRequestsPageComponent);
    fixture.detectChanges();
    http.expectOne(r => r.url === ACCESS).flush({ handler: false, can_manage_grants: true });
    await tick();
    fixture.detectChanges();
    const el = fixture.nativeElement as HTMLElement;
    expect(el.querySelector('[data-testid=privacy-no-grant]')?.textContent).toContain('habilitées');
    http.expectNone(r => r.url === LIST);
  });

  it('lists requests with French labels, masked addresses and no raw codes', async () => {
    const fixture = TestBed.createComponent(PrivacyRequestsPageComponent);
    fixture.detectChanges();
    http.expectOne(r => r.url === ACCESS).flush({ handler: true, can_manage_grants: false });
    await tick();
    fixture.detectChanges();
    const list = http.expectOne(r => r.url === LIST);
    expect(list.request.params.get('open_only')).toBe('true');
    list.flush([SUMMARY]);
    await tick();
    fixture.detectChanges();
    const text = (fixture.nativeElement as HTMLElement).textContent ?? '';
    expect(text).toContain('Accès, Effacement');
    expect(text).toContain('Identité vérifiée');
    expect(text).toContain('Rapprochement à arbitrer');
    expect(text).toContain('f•••@example.invalid');
    expect(text).not.toMatch(/\b(verified|ambiguous|storefront|erasure)\b/);
    expect(text).not.toMatch(/\d{4}-\d{2}-\d{2}T/);
  });

  it('shows what is retained, why and until when, without raw codes', async () => {
    const fixture = TestBed.createComponent(PrivacyRequestDetailPageComponent);
    fixture.componentRef.setInput('id', 'req-1');
    fixture.detectChanges();
    http.expectOne(r => r.url === `${LIST}/req-1`).flush({
      summary: { ...SUMMARY, erasure_executed: true, identity_status: 'matched' }, revision: 4,
      given_name: 'Léa', family_name: 'Martin', reply_email: 'foyer@example.invalid',
      records: [{ record_type: 'order', record_id: 'o1', basis: 'email_and_name', decision: 'included', label: 'ORD-2026-000001', archived: true }],
      exports: [{ id: 'x1', scope: 'access', created_at: '2026-12-10T10:00:00Z', expires_at: '2026-12-11T10:00:00Z', download_count: 1, byte_size: 900, format_version: '2.0', available: true }],
      messages: [{ kind: 'export_ready', created_at: '2026-12-10T10:00:00Z', delivery_status: 'sent' }],
      notices: [], audit: [{ action: 'erasure_executed', recorded_at: '2026-12-10T11:00:00Z', actor_name: 'Camille' }],
      erasure_summary: { erased: { accounts: 1, addresses: 1, carts: 2, sessions_revoked: 1 }, restricted_orders: 1 },
      retention: { orders: [{ order_number: 'ORD-2026-000001', retained_until: '2037-01-01T00:00:00Z', ground: 'accounting_and_contract_evidence' }] },
    });
    await tick();
    fixture.detectChanges();
    const text = (fixture.nativeElement as HTMLElement).textContent ?? '';
    expect(text).toContain('Commande ORD-2026-000001 · Preuve comptable et contractuelle · jusqu’au');
    expect(text).toContain('Paniers supprimés : 2');
    expect(text).toContain('Commandes placées en archive restreinte : 1');
    expect(text).toContain('Adresse et nom identiques');
    expect(text).toContain('Effacement exécuté');
    expect(text).not.toContain('Exécuter l’effacement');
    expect(text).not.toMatch(/\b(accounting_and_contract_evidence|email_and_name|erasure_executed)\b/);
  });

  it('labels every privacy status and audit action', () => {
    for (const status of ['received', 'verified', 'fulfilled', 'partially_fulfilled', 'refused']) {
      expect(privacyStatusLabel(status).label).not.toBe('Statut inconnu');
    }
    expect(Object.keys(PRIVACY_AUDIT_LABELS)).toContain('verified_by_email_link');
  });

  it('announces a refused extension notice and records how the person was informed', async () => {
    const fixture = TestBed.createComponent(PrivacyRequestDetailPageComponent);
    fixture.componentRef.setInput('id', 'req-1');
    fixture.detectChanges();
    const detail = {
      summary: { ...SUMMARY, extended: true }, revision: 4, extension_notice_refused: true, reply_verified: true,
      records: [], exports: [], messages: [], notices: [], audit: [], retention: {},
    };
    http.expectOne(`${LIST}/req-1`).flush(detail);
    await tick();
    fixture.detectChanges();
    const el = fixture.nativeElement as HTMLElement;
    expect(el.querySelector('[data-testid="extension-refused"]')?.textContent).toContain('Le délai initial s’applique');
    const button = (label: string) => Array.from(el.querySelectorAll('button')).find((b) => b.textContent?.includes(label))!;
    button('Consigner la remise de l’avis').click();
    fixture.detectChanges();
    const date = el.querySelector<HTMLInputElement>('input[type="datetime-local"]')!;
    date.value = '2026-12-12T10:30';
    date.dispatchEvent(new Event('input'));
    button('Enregistrer').click();
    await tick();
    const sent = http.expectOne(`${LIST}/req-1/extension-handoff`);
    expect(sent.request.body).toEqual({ revision: 4, channel: 'post', handed_at: '2026-12-12T09:30:00.000Z' });
    sent.flush(null);
    await tick();
    fixture.detectChanges();
    http.expectOne(`${LIST}/req-1`).flush({ ...detail, extension_notice_refused: false });
    await tick();
    fixture.detectChanges();
    expect(el.querySelector('[data-testid="extension-refused"]')).toBeNull();
  });
});

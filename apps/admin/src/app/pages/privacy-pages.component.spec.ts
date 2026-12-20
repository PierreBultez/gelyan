import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { PRIVACY_AUDIT_LABELS, privacyStatusLabel } from '../core/admin-status-labels';
import { ConfirmActionService } from '../core/confirm-action.service';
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
    const detail = {
      summary: { ...SUMMARY, erasure_executed: true, identity_status: 'matched' }, revision: 4,
      given_name: 'Léa', family_name: 'Martin', reply_email: 'foyer@example.invalid',
      records: [{ record_type: 'order', record_id: 'o1', basis: 'email_and_name', decision: 'included', label: 'ORD-2026-000001', archived: true }],
      exports: [{ id: 'x1', scope: 'access', created_at: '2026-12-10T10:00:00Z', expires_at: '2026-12-11T10:00:00Z', download_count: 1, byte_size: 900, format_version: '2.0', available: true }],
      messages: [{ id: 'm1', kind: 'export_ready', created_at: '2026-12-10T10:00:00Z', delivery_status: 'delivered', simulated: true, can_retry: false }],
      provider_references: [
        { message: 'privacy_export_ready', space_name: 'Boutique', sent_at: '2026-12-10T10:00:00Z', provider_message_id: 'msg_1', tracking_tag: 't1' },
        { message: 'order_confirmation', space_name: 'Boutique', sent_at: '2026-12-09T10:00:00Z', provider_message_id: null, tracking_tag: 't2' },
      ],
      notices: [], audit: [{ action: 'erasure_executed', recorded_at: '2026-12-10T11:00:00Z', actor_name: 'Camille' }],
      erasure_summary: { erased: { accounts: 1, addresses: 1, carts: 2, sessions_revoked: 1 }, restricted_orders: 1 },
      retention: { orders: [{ order_number: 'ORD-2026-000001', retained_until: '2037-01-01T00:00:00Z', ground: 'accounting_and_contract_evidence' }] },
    };
    http.expectOne(r => r.url === `${LIST}/req-1`).flush(detail);
    await tick();
    fixture.detectChanges();
    const el = fixture.nativeElement as HTMLElement;
    const text = el.textContent ?? '';
    expect(text).toContain('Commande ORD-2026-000001 · Preuve comptable et contractuelle · jusqu’au');
    expect(text).toContain('Paniers supprimés : 2');
    expect(text).toContain('Commandes placées en archive restreinte : 1');
    expect(text).toContain('Adresse et nom identiques');
    expect(text).toContain('Effacement exécuté');
    expect(text).toContain('Accepté par la messagerie destinataire · simulation');
    expect(text).toContain('Export RGPD disponible');
    expect(text).toContain('msg_1');
    expect(text).toContain('étiquette de suivi t2');
    expect(text).not.toContain('Exécuter l’effacement');
    expect(text).not.toMatch(/\b(accounting_and_contract_evidence|email_and_name|erasure_executed)\b/);

    // A storage outage during erasure leaves the request executed; the Admin offers an idempotent
    // replay of the file cleanup instead of hiding every erasure action.
    const retry = el.querySelector('[data-testid=privacy-erasure-retry]') as HTMLButtonElement | null;
    expect(retry?.textContent).toContain('Relancer la suppression des fichiers');
    retry!.click();
    const replay = http.expectOne(r => r.url === `${LIST}/req-1/erasure`);
    expect(replay.request.method).toBe('POST');
    expect(replay.request.body).toEqual({ revision: 4 });
    replay.flush({});
    await tick();
    http.expectOne(r => r.url === `${LIST}/req-1`).flush(detail);
    await tick();
    fixture.detectChanges();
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
      records: [], exports: [], messages: [], provider_references: [], notices: [], audit: [], retention: {},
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

  it('keeps the original deadline while the notice travels, and sends a held message again', async () => {
    const confirm = vi.spyOn(TestBed.inject(ConfirmActionService), 'confirm').mockResolvedValue(true);
    const fixture = TestBed.createComponent(PrivacyRequestDetailPageComponent);
    fixture.componentRef.setInput('id', 'req-1');
    fixture.detectChanges();
    http.expectOne(`${LIST}/req-1`).flush({
      summary: { ...SUMMARY, extended: true }, revision: 4, extension_notice_pending: true, reply_verified: true,
      records: [], exports: [], provider_references: [], notices: [], audit: [], retention: {},
      messages: [{ id: 'm1', kind: 'extension', created_at: '2026-12-10T10:00:00Z', delivery_status: 'failed', simulated: false, can_retry: true }],
    });
    await tick();
    fixture.detectChanges();
    const el = fixture.nativeElement as HTMLElement;
    expect(el.querySelector('[data-testid="extension-pending"]')?.textContent).toContain('Le délai initial s’applique');
    expect(el.textContent).toContain('prolongation sans effet pour l’instant');
    const buttons = Array.from(el.querySelectorAll('button'));
    expect(buttons.some((b) => b.textContent?.includes('Consigner la remise de l’avis'))).toBe(true);
    buttons.find((b) => b.textContent?.includes('Renvoyer ce message'))!.click();
    await tick();
    expect(confirm).toHaveBeenCalledOnce();
    const sent = http.expectOne(`${LIST}/req-1/messages/retry`);
    expect(sent.request.body).toEqual({ revision: 4, message_id: 'm1', confirmed_not_received: true });
    sent.flush(null);
    await tick();
    fixture.detectChanges();
    http.expectOne(`${LIST}/req-1`);
  });
});

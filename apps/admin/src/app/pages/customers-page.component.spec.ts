import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { ConfirmActionService } from '../core/confirm-action.service';
import { CustomerDetailPageComponent, CustomersPageComponent } from './customers-page.component';

const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

const summary = (overrides: Record<string, unknown> = {}) => ({
  id: 'c-1',
  email: 'al***@example.test',
  email_masked: true,
  first_name: 'Alice',
  last_name: 'Martin',
  channel_name: 'Kopang',
  is_active: true,
  is_verified: true,
  order_count: 2,
  created_at: '2026-11-02T10:00:00Z',
  ...overrides,
});

describe('« Clients » (P1.4a)', () => {
  let http: HttpTestingController;
  const confirm = vi.fn<() => Promise<boolean>>();
  beforeEach(() => {
    confirm.mockReset();
    TestBed.configureTestingModule({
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

  async function settle(fixture: { detectChanges(): void }) {
    await tick();
    fixture.detectChanges();
  }

  it('lists customers with the masked email, French state and fr-FR date, and filters on the server', async () => {
    const fixture = TestBed.createComponent(CustomersPageComponent);
    fixture.detectChanges();
    await tick();
    http.expectOne((r) => r.url === '/api/admin/v1/customers').flush({
      customers: [summary(), summary({ id: 'c-2', is_verified: false, first_name: 'Bob' })],
      total: 2,
      page: 1,
      page_size: 50,
      can_manage: false,
    });
    await settle(fixture);
    const host = fixture.nativeElement as HTMLElement;
    expect(host.textContent).toContain('Les adresses e-mail sont masquées pour votre rôle.');
    expect(host.querySelector('[data-testid=customer-email]')?.textContent).toBe('al***@example.test');
    expect(host.textContent).toContain('Adresse non confirmée');
    expect(host.textContent).toContain('2 novembre 2026');
    expect(host.textContent).not.toMatch(/is_verified|2026-11-02/);

    const select = host.querySelector('select')!;
    select.value = 'inactive';
    select.dispatchEvent(new Event('change'));
    await settle(fixture);
    const req = http.expectOne((r) => r.url === '/api/admin/v1/customers');
    expect(req.request.params.get('active')).toBe('false');
    expect(req.request.params.has('verified')).toBe(false);
    req.flush({ customers: [], total: 0, page: 1, page_size: 50, can_manage: false });
    await settle(fixture);
    expect(host.textContent).toContain('Aucun client pour cette recherche.');
  });

  const detail = (canManage: boolean) => ({
    customer: summary({ email: 'alice@example.test', email_masked: !canManage }),
    active_session_count: 1,
    addresses: [],
    orders: [{ id: 'o-1', order_number: 'ORD-2026-000042', created_at: '2026-11-03T10:00:00Z', order_status: 'confirmed', grand_total_display: '95,80 €' }],
    can_manage: canManage,
    email_verified_at: '2026-11-02T10:05:00Z',
    last_login_at: null,
  });

  async function openDetail(canManage: boolean) {
    const fixture = TestBed.createComponent(CustomerDetailPageComponent);
    fixture.componentRef.setInput('id', 'c-1');
    fixture.detectChanges();
    await tick();
    http.expectOne('/api/admin/v1/customers/c-1').flush(detail(canManage));
    await settle(fixture);
    return { fixture, host: fixture.nativeElement as HTMLElement };
  }

  const button = (host: HTMLElement, label: string) =>
    Array.from(host.querySelectorAll('button')).find((b) => b.textContent?.includes(label));

  it('hides every account action from a role that cannot manage accounts', async () => {
    const { host } = await openDetail(false);
    expect(button(host, 'Désactiver le compte')).toBeUndefined();
    expect(host.textContent).toContain('pas d’agir sur son compte');
    expect(host.textContent).toContain('Confirmée');
  });

  it('asks for confirmation, then sends the action and reloads the file', async () => {
    const { fixture, host } = await openDetail(true);
    confirm.mockResolvedValueOnce(false);
    button(host, 'Désactiver le compte')!.click();
    await settle(fixture);
    expect(confirm).toHaveBeenCalledWith(expect.objectContaining({ title: 'Désactiver ce compte ?', destructive: true }));
    http.expectNone('/api/admin/v1/customers/c-1/actions');

    confirm.mockResolvedValueOnce(true);
    button(host, 'Déconnecter partout')!.click();
    await settle(fixture);
    const req = http.expectOne('/api/admin/v1/customers/c-1/actions');
    expect(req.request.body).toEqual({ action: 'revoke_sessions' });
    req.flush(null, { status: 204, statusText: 'No Content' });
    await settle(fixture);
    http.expectOne('/api/admin/v1/customers/c-1').flush({ ...detail(true), active_session_count: 0 });
    await settle(fixture);
    expect(button(host, 'Déconnecter partout')!.disabled).toBe(true);
  });
});

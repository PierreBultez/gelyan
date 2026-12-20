import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { MAT_DIALOG_DATA, MatDialogRef } from '@angular/material/dialog';
import { type AdminShipmentLabelDto } from '@gelyan/sdk-angular';
import { vi } from 'vitest';

import {
  LABEL_REASON_MAX_LENGTH,
  ShipmentLabelRetryDialogComponent,
  type ShipmentLabelRetryDialogData,
} from './shipment-label-retry-dialog.component';

const UNCERTAIN_LABEL: AdminShipmentLabelDto = {
  id: 'lbl-1',
  shipment_id: 'shp-1',
  carrier_code: 'mondial_relay',
  status: 'uncertain',
  weight_grams: 1200,
  carrier_reference: 'MR-UNCERTAIN-42',
  parcel_number: null,
  label_format: null,
  failure_category: 'interrupted',
  failure_message: 'La génération a été interrompue.',
  attempts: 1,
  attempt_started_at: '2026-06-01T10:00:00Z',
  attempt_finished_at: '2026-06-01T10:05:00Z',
  attempt_version: '1:1:1780308000000000000',
  requested_by_admin_id: 'admin-1',
  requested_by_admin_name: 'Ada Lovelace',
  operator_retry_at: null,
  operator_retry_by_admin_id: null,
  operator_retry_by_admin_name: null,
  operator_retry_reason: null,
  voided_at: null,
  voided_by_admin_id: null,
  voided_by_admin_name: null,
  void_mode: null,
  void_reason: null,
  created_at: '2026-06-01T10:00:00Z',
  updated_at: '2026-06-01T10:05:00Z',
  file_deleted_at: null,
  file_available: false,
  job_status: 'completed',
  job_attempts: 1,
  portal_url: 'https://portal.mondialrelay.example/suivi',
  retry_allowed: true,
  void_allowed: true,
  download_allowed: false,
};

describe('ShipmentLabelRetryDialogComponent (P1.4h)', () => {
  let http: HttpTestingController;

  afterEach(() => {
    http.verify();
    vi.restoreAllMocks();
  });

  function setup(overrides: Partial<AdminShipmentLabelDto> = {}) {
    const close = vi.fn();
    const refresh = vi.fn();
    const dialogRef = { close, disableClose: false };
    const label = { ...UNCERTAIN_LABEL, ...overrides };
    const data: ShipmentLabelRetryDialogData = {
      label,
      attemptVersion: label.attempt_version,
      shipmentNumber: 'SHP-2026-000001',
      carrierTitle: 'Mondial Relay',
      onRefresh: refresh,
    };
    TestBed.configureTestingModule({
      imports: [ShipmentLabelRetryDialogComponent],
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: MAT_DIALOG_DATA, useValue: data },
        { provide: MatDialogRef, useValue: dialogRef },
      ],
    });
    http = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(ShipmentLabelRetryDialogComponent);
    fixture.detectChanges();
    return { fixture, root: fixture.nativeElement as HTMLElement, close, refresh, dialogRef };
  }

  function toggleConfirm(root: HTMLElement, fixture: { detectChanges(): void }): void {
    root.querySelector<HTMLInputElement>('[data-testid="label-retry-confirm"] input')!.click();
    fixture.detectChanges();
  }

  function typeReason(root: HTMLElement, fixture: { detectChanges(): void }, value: string): void {
    const reason = root.querySelector<HTMLTextAreaElement>('[data-testid="label-retry-reason"]')!;
    reason.value = value;
    reason.dispatchEvent(new Event('input'));
    fixture.detectChanges();
  }

  it('explains that a second carrier call may create another parcel and never retries automatically', () => {
    const { root } = setup();
    const text = root.textContent ?? '';
    expect(text).toContain("Gelyan ne relance jamais une étiquette incertaine automatiquement");
    expect(text).toContain('peut créer un second colis');
    expect(text).toContain('SHP-2026-000001');
    expect(text).toContain('MR-UNCERTAIN-42');
    expect(text).toContain('Mondial Relay');
    expect(root.querySelector('h2')?.textContent).toBe("Relancer l'étiquette incertaine ?");
    const link = root.querySelector<HTMLAnchorElement>('[data-testid="label-retry-portal-link"]');
    expect(link?.getAttribute('href')).toBe('https://portal.mondialrelay.example/suivi');
    expect(link?.getAttribute('target')).toBe('_blank');
    expect(link?.getAttribute('rel')).toBe('noopener noreferrer');
  });

  it('requires an explicit confirmation before calling retryAdminShipmentLabel', async () => {
    const { root, fixture, close } = setup();
    const submit = root.querySelector<HTMLButtonElement>('[data-testid="label-retry-submit"]')!;
    expect(submit.disabled).toBe(true);
    submit.click();
    http.expectNone(() => true);

    toggleConfirm(root, fixture);
    expect(submit.disabled).toBe(false);
    submit.click();
    fixture.detectChanges();
    const post = http.expectOne(
      (r) => r.url === '/api/admin/v1/shipment-labels/lbl-1/retry' && r.method === 'POST',
    );
    expect(post.request.body).toEqual({
      attempt_version: '1:1:1780308000000000000',
      confirm: true,
      reason: null,
    });
    expect(submit.disabled).toBe(true);
    expect(submit.textContent).toContain('Relance en cours…');
    post.flush({ ...UNCERTAIN_LABEL, status: 'requested' });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(close).toHaveBeenCalledWith({ ...UNCERTAIN_LABEL, status: 'requested' });
    fixture.destroy();
  });

  it('sends the optional operator reason (trimmed) and enforces the 500-character limit', async () => {
    expect(LABEL_REASON_MAX_LENGTH).toBe(500);
    const { root, fixture } = setup();
    toggleConfirm(root, fixture);
    const reason = '  Vérifié sur le portail : aucun colis  ';
    typeReason(root, fixture, reason);
    expect(root.querySelector('mat-dialog-content')?.textContent).toContain(
      `${reason.length} / 500`,
    );
    root.querySelector<HTMLButtonElement>('[data-testid="label-retry-submit"]')!.click();
    fixture.detectChanges();
    const post = http.expectOne((r) => r.url === '/api/admin/v1/shipment-labels/lbl-1/retry');
    expect(post.request.body).toEqual({
      attempt_version: '1:1:1780308000000000000',
      confirm: true,
      reason: 'Vérifié sur le portail : aucun colis',
    });
    post.flush({ ...UNCERTAIN_LABEL, status: 'requested' });
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.destroy();
  });

  it('refuses a reason longer than 500 characters without calling the API', () => {
    const { root, fixture } = setup();
    toggleConfirm(root, fixture);
    typeReason(root, fixture, 'x'.repeat(501));
    expect(root.querySelector('[data-testid="label-retry-reason-error"]')?.textContent).toContain(
      '500 caractères',
    );
    expect(
      root.querySelector<HTMLButtonElement>('[data-testid="label-retry-submit"]')?.disabled,
    ).toBe(true);
    http.expectNone(() => true);
    fixture.destroy();
  });

  it('sends the displayed attempt version and maps a stale 409 to French without closing', async () => {
    const { root, fixture, close, refresh, dialogRef } = setup({
      attempt_version: '1:1:111',
    });
    toggleConfirm(root, fixture);
    root.querySelector<HTMLButtonElement>('[data-testid="label-retry-submit"]')!.click();
    fixture.detectChanges();
    const post = http.expectOne((r) => r.url === '/api/admin/v1/shipment-labels/lbl-1/retry');
    // The dialog echoes the attempt version displayed when it opened, even if it is now stale.
    expect(post.request.body).toEqual({
      attempt_version: '1:1:111',
      confirm: true,
      reason: null,
    });
    // Escape/backdrop stay locked while the retry request is in flight (P14H-020).
    expect(dialogRef.disableClose).toBe(true);
    (fixture.componentInstance as unknown as { cancel(): void }).cancel();
    expect(close).not.toHaveBeenCalled();
    post.flush(
        { type: 'urn:gelyan:error:label_retry_not_allowed', title: 'Conflict' },
        { status: 409, statusText: 'Conflict' },
      );
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    const error = root.querySelector('[data-testid="label-retry-error"]')?.textContent ?? '';
    expect(error).toContain('ne peut plus être relancée');
    expect(error).toContain('Rechargez la page et confirmez à nouveau la relance.');
    expect(error).not.toContain('label_retry_not_allowed');
    expect(refresh).toHaveBeenCalledOnce();
    expect(close).not.toHaveBeenCalled();
    expect(dialogRef.disableClose).toBe(false);
    fixture.destroy();
  });

  it('cancels without calling the API and keeps the dialog for a 403', async () => {
    const { root, fixture, close, refresh } = setup();
    const cancel = Array.from(root.querySelectorAll<HTMLButtonElement>('button')).find(
      (button) => button.textContent?.trim() === 'Annuler',
    )!;
    cancel.click();
    expect(close).toHaveBeenCalledWith(undefined);
    http.expectNone(() => true);

    toggleConfirm(root, fixture);
    root.querySelector<HTMLButtonElement>('[data-testid="label-retry-submit"]')!.click();
    fixture.detectChanges();
    http
      .expectOne((r) => r.url === '/api/admin/v1/shipment-labels/lbl-1/retry')
      .flush(
        { type: 'urn:gelyan:error:insufficient_role', title: 'Forbidden' },
        { status: 403, statusText: 'Forbidden' },
      );
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    expect(root.querySelector('[data-testid="label-retry-error"]')?.textContent).toContain(
      'Votre rôle ne permet pas cette action.',
    );
    expect(refresh).toHaveBeenCalledOnce();
    fixture.destroy();
  });
});

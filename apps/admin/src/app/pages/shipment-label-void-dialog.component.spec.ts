import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { MAT_DIALOG_DATA, MatDialogRef } from '@angular/material/dialog';
import { type AdminShipmentLabelDto, type VoidLabelModeDto } from '@gelyan/sdk-angular';
import { vi } from 'vitest';

import {
  ShipmentLabelVoidDialogComponent,
  type ShipmentLabelVoidDialogData,
} from './shipment-label-void-dialog.component';

function label(overrides: Partial<AdminShipmentLabelDto> = {}): AdminShipmentLabelDto {
  return {
    id: 'lbl-1',
    shipment_id: 'shp-1',
    carrier_code: 'chronopost',
    status: 'created',
    weight_grams: 1200,
    carrier_reference: 'CHRONO-REF-1',
    parcel_number: 'XY123456789FR',
    label_format: 'a4',
    failure_category: null,
    failure_message: null,
    attempts: 1,
    attempt_started_at: '2026-06-01T10:00:00Z',
    attempt_finished_at: '2026-06-01T10:01:00Z',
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
    updated_at: '2026-06-01T10:01:00Z',
    file_deleted_at: null,
    file_available: true,
    job_status: 'completed',
    job_attempts: 1,
    portal_url: null,
    retry_allowed: false,
    void_allowed: true,
    download_allowed: true,
    ...overrides,
  };
}

describe('ShipmentLabelVoidDialogComponent (P1.4h)', () => {
  let http: HttpTestingController;

  afterEach(() => {
    http.verify();
    vi.restoreAllMocks();
  });

  function setup(
    overrides: {
      label?: Partial<AdminShipmentLabelDto>;
      mode?: VoidLabelModeDto;
      carrierTitle?: string;
    } = {},
  ) {
    const close = vi.fn();
    const refresh = vi.fn();
    const dialogRef = { close, disableClose: false };
    const labelDto = label(overrides.label);
    const data: ShipmentLabelVoidDialogData = {
      label: labelDto,
      attemptVersion: labelDto.attempt_version,
      shipmentNumber: 'SHP-2026-000001',
      carrierTitle: overrides.carrierTitle ?? 'Chronopost',
      mode: overrides.mode ?? 'carrier',
      onRefresh: refresh,
    };
    TestBed.configureTestingModule({
      imports: [ShipmentLabelVoidDialogComponent],
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: MAT_DIALOG_DATA, useValue: data },
        { provide: MatDialogRef, useValue: dialogRef },
      ],
    });
    http = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(ShipmentLabelVoidDialogComponent);
    fixture.detectChanges();
    return { fixture, root: fixture.nativeElement as HTMLElement, close, refresh, dialogRef };
  }

  function typeReason(root: HTMLElement, fixture: { detectChanges(): void }, value: string): void {
    const reason = root.querySelector<HTMLTextAreaElement>('[data-testid="label-void-reason"]')!;
    reason.value = value;
    reason.dispatchEvent(new Event('input'));
    fixture.detectChanges();
  }

  it('calls the carrier cancellation service in carrier mode without a portal declaration', async () => {
    const { root, fixture, close } = setup({ mode: 'carrier' });
    const text = root.textContent ?? '';
    expect(root.querySelector('h2')?.textContent).toBe("Annuler l'étiquette ?");
    expect(text).toContain('Annulation demandée au transporteur');
    expect(text).toContain("service d'annulation de Chronopost");
    expect(text).toContain('XY123456789FR');
    expect(text).toContain('CHRONO-REF-1');
    expect(text).not.toContain('portail');
    expect(root.querySelector('[data-testid="label-void-confirm"]')).toBeNull();
    const submit = root.querySelector<HTMLButtonElement>('[data-testid="label-void-submit"]')!;
    expect(submit.textContent).toContain("Annuler l'étiquette");
    expect(submit.disabled).toBe(false);
    submit.click();
    fixture.detectChanges();
    const post = http.expectOne(
      (r) => r.url === '/api/admin/v1/shipment-labels/lbl-1/void' && r.method === 'POST',
    );
    expect(post.request.body).toEqual({
      attempt_version: '1:1:1780308000000000000',
      mode: 'carrier',
      confirm: true,
      reason: null,
    });
    expect(submit.disabled).toBe(true);
    expect(submit.textContent).toContain('Annulation en cours…');
    post.flush(label({ status: 'voided', void_mode: 'carrier' }));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(close).toHaveBeenCalledWith(label({ status: 'voided', void_mode: 'carrier' }));
    fixture.destroy();
  });

  it('requires the operator to declare the portal cancellation in portal mode', async () => {
    const { root, fixture, close } = setup({
      mode: 'portal',
      carrierTitle: 'Mondial Relay',
      label: {
        carrier_code: 'mondial_relay',
        status: 'uncertain',
        portal_url: 'https://portal.mondialrelay.example/suivi',
        parcel_number: null,
        label_format: null,
      },
    });
    const text = root.textContent ?? '';
    expect(root.querySelector('h2')?.textContent).toBe("Confirmer l'annulation sur le portail ?");
    expect(text).toContain("Aucun service d'annulation automatique");
    expect(text).toContain('portail de Mondial Relay');
    expect(text).toContain("Gelyan n'appelle aucun service d'annulation du transporteur");
    expect(text).toContain('Incertaine');
    const link = root.querySelector<HTMLAnchorElement>('[data-testid="label-void-portal-link"]');
    expect(link?.getAttribute('href')).toBe('https://portal.mondialrelay.example/suivi');
    expect(link?.getAttribute('target')).toBe('_blank');
    expect(link?.getAttribute('rel')).toBe('noopener noreferrer');

    const submit = root.querySelector<HTMLButtonElement>('[data-testid="label-void-submit"]')!;
    expect(submit.textContent).toContain("Confirmer l'annulation");
    expect(submit.disabled).toBe(true);
    submit.click();
    http.expectNone(() => true);

    root.querySelector<HTMLInputElement>('[data-testid="label-void-confirm"] input')!.click();
    fixture.detectChanges();
    expect(submit.disabled).toBe(false);
    typeReason(root, fixture, 'Colis annulé sur le portail');
    submit.click();
    fixture.detectChanges();
    const post = http.expectOne((r) => r.url === '/api/admin/v1/shipment-labels/lbl-1/void');
    expect(post.request.body).toEqual({
      attempt_version: '1:1:1780308000000000000',
      mode: 'portal',
      confirm: true,
      reason: 'Colis annulé sur le portail',
    });
    post.flush(label({ status: 'voided', void_mode: 'portal' }));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(close).toHaveBeenCalledWith(label({ status: 'voided', void_mode: 'portal' }));
    fixture.destroy();
  });

  it('refuses a reason longer than 500 characters', () => {
    const { root, fixture } = setup();
    typeReason(root, fixture, 'x'.repeat(501));
    expect(root.querySelector('[data-testid="label-void-reason-error"]')?.textContent).toContain(
      '500 caractères',
    );
    expect(
      root.querySelector<HTMLButtonElement>('[data-testid="label-void-submit"]')?.disabled,
    ).toBe(true);
    http.expectNone(() => true);
    fixture.destroy();
  });

  it.each([
    ['label_cancel_refused', 409, 'Le transporteur a refusé d’annuler la lettre de transport'],
    [
      'label_cancel_unsupported',
      409,
      'Ce transporteur ne propose pas d’annulation automatique',
    ],
    ['label_void_not_allowed', 409, 'Cette étiquette ne peut plus être annulée'],
    [
      'label_cancel_uncertain',
      503,
      'L’annulation n’a pas pu être confirmée auprès du transporteur',
    ],
    ['label_file_delete_failed', 503, 'Le fichier de l’étiquette n’a pas pu être supprimé'],
  ])('maps %s (%i) to clear French and refreshes the label state', async (code, status, message) => {
    const { root, fixture, close, refresh } = setup({ mode: 'carrier' });
    root.querySelector<HTMLButtonElement>('[data-testid="label-void-submit"]')!.click();
    fixture.detectChanges();
    http
      .expectOne((r) => r.url === '/api/admin/v1/shipment-labels/lbl-1/void')
      .flush(
        { type: `urn:gelyan:error:${code}`, title: 'Refused' },
        { status, statusText: 'Refused' },
      );
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    const error = root.querySelector('[data-testid="label-void-error"]')?.textContent ?? '';
    expect(error).toContain(message);
    expect(error).not.toContain(code);
    expect(refresh).toHaveBeenCalledOnce();
    expect(close).not.toHaveBeenCalled();
    fixture.destroy();
  });

  it('cancels without calling the API', () => {
    const { root, close, fixture } = setup();
    const cancel = Array.from(root.querySelectorAll<HTMLButtonElement>('button')).find(
      (button) => button.textContent?.trim() === 'Annuler',
    )!;
    cancel.click();
    expect(close).toHaveBeenCalledWith(undefined);
    http.expectNone(() => true);
    fixture.destroy();
  });

  it('offers explicit portal reconciliation after an ambiguous carrier cancellation, with no second carrier call', async () => {
    const { root, fixture, close, refresh } = setup({
      mode: 'carrier',
      carrierTitle: 'Chronopost',
      label: {
        carrier_code: 'chronopost',
        status: 'created',
        portal_url: 'https://portal.chronopost.example/suivi',
        parcel_number: 'CHR-123',
      },
    });
    const submit = root.querySelector<HTMLButtonElement>('[data-testid="label-void-submit"]')!;
    expect(submit.textContent).toContain("Annuler l'étiquette");
    submit.click();
    fixture.detectChanges();
    const first = http.expectOne((r) => r.url === '/api/admin/v1/shipment-labels/lbl-1/void');
    expect(first.request.body).toEqual({
      attempt_version: '1:1:1780308000000000000',
      mode: 'carrier',
      confirm: true,
      reason: null,
    });
    first.flush(
      { type: 'urn:gelyan:error:label_cancel_uncertain', title: 'Unavailable' },
      { status: 503, statusText: 'Service Unavailable' },
    );
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    // The dialog switches to an explicit « Réconcilier sur le portail » step; no automatic retry.
    expect(root.querySelector('[data-testid="label-void-error"]')?.textContent).toContain(
      'L’annulation n’a pas pu être confirmée auprès du transporteur',
    );
    const reconcile = root.querySelector('[data-testid="label-void-reconcile"]');
    expect(reconcile?.textContent).toContain("L'annulation n'a pas été confirmée par Gelyan");
    expect(reconcile?.textContent).toContain("aucun nouvel appel au transporteur");
    expect(root.querySelector('h2')?.textContent).toBe("Confirmer l'annulation sur le portail ?");
    expect(root.querySelector('[data-testid="label-void-portal-link"]')?.getAttribute('href')).toBe(
      'https://portal.chronopost.example/suivi',
    );
    expect(submit.textContent).toContain("Confirmer l'annulation sur le portail");
    expect(submit.disabled).toBe(true);
    expect(refresh).toHaveBeenCalledOnce();
    http.expectNone((r) => r.url.includes('/void'));

    root.querySelector<HTMLInputElement>('[data-testid="label-void-confirm"] input')!.click();
    fixture.detectChanges();
    expect(submit.disabled).toBe(false);
    submit.click();
    fixture.detectChanges();
    const second = http.expectOne((r) => r.url === '/api/admin/v1/shipment-labels/lbl-1/void');
    // Reconciliation is a local declaration on the same displayed attempt: portal mode, no
    // carrier cancellation call, same attempt version.
    expect(second.request.body).toEqual({
      attempt_version: '1:1:1780308000000000000',
      mode: 'portal',
      confirm: true,
      reason: null,
    });
    second.flush(label({ status: 'voided', void_mode: 'portal' }));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(close).toHaveBeenCalledWith(label({ status: 'voided', void_mode: 'portal' }));
    http.expectNone((r) => r.url.includes('/void'));
    fixture.destroy();
  });

  it('offers the same portal reconciliation after a carrier refusal', async () => {
    const { root, fixture, close } = setup({
      mode: 'carrier',
      carrierTitle: 'Chronopost',
      label: { carrier_code: 'chronopost', status: 'created', parcel_number: 'CHR-1' },
    });
    root.querySelector<HTMLButtonElement>('[data-testid="label-void-submit"]')!.click();
    fixture.detectChanges();
    http
      .expectOne((r) => r.url === '/api/admin/v1/shipment-labels/lbl-1/void')
      .flush(
        { type: 'urn:gelyan:error:label_cancel_refused', title: 'Conflict' },
        { status: 409, statusText: 'Conflict' },
      );
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    expect(root.querySelector('[data-testid="label-void-reconcile"]')).not.toBeNull();
    expect(root.querySelector('[data-testid="label-void-confirm"]')).not.toBeNull();
    // The operator still has to declare the portal cancellation explicitly.
    expect(
      root.querySelector<HTMLButtonElement>('[data-testid="label-void-submit"]')?.disabled,
    ).toBe(true);
    expect(close).not.toHaveBeenCalled();
    fixture.destroy();
  });

  it('does not switch to portal reconciliation for a non-ambiguous refusal', async () => {
    const { root, fixture, close, refresh } = setup({
      mode: 'carrier',
      label: { attempt_version: '1:1:111' },
    });
    root.querySelector<HTMLButtonElement>('[data-testid="label-void-submit"]')!.click();
    fixture.detectChanges();
    const post = http.expectOne((r) => r.url === '/api/admin/v1/shipment-labels/lbl-1/void');
    // The dialog echoes the attempt version displayed when it opened, even if it is now stale.
    expect(post.request.body).toEqual({
      attempt_version: '1:1:111',
      mode: 'carrier',
      confirm: true,
      reason: null,
    });
    post.flush(
      { type: 'urn:gelyan:error:label_void_not_allowed', title: 'Conflict' },
      { status: 409, statusText: 'Conflict' },
    );
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    const error = root.querySelector('[data-testid="label-void-error"]')?.textContent ?? '';
    expect(error).toContain('Cette étiquette ne peut plus être annulée');
    expect(error).toContain('Rechargez la page et confirmez à nouveau l’annulation.');
    expect(refresh).toHaveBeenCalledOnce();
    expect(root.querySelector('[data-testid="label-void-reconcile"]')).toBeNull();
    expect(root.querySelector('[data-testid="label-void-confirm"]')).toBeNull();
    expect(root.querySelector('h2')?.textContent).toBe("Annuler l'étiquette ?");
    expect(
      root.querySelector<HTMLButtonElement>('[data-testid="label-void-submit"]')?.textContent,
    ).toContain("Annuler l'étiquette");
    expect(close).not.toHaveBeenCalled();
    fixture.destroy();
  });

  it('locks Escape/backdrop while the void request is in flight and unlocks after a refusal', async () => {
    const { root, fixture, close, dialogRef } = setup({ mode: 'carrier' });
    const submit = root.querySelector<HTMLButtonElement>('[data-testid="label-void-submit"]')!;
    submit.click();
    fixture.detectChanges();
    const post = http.expectOne((r) => r.url === '/api/admin/v1/shipment-labels/lbl-1/void');
    expect(dialogRef.disableClose).toBe(true);
    // A late cancel while pending does not close the dialog.
    (fixture.componentInstance as unknown as { cancel(): void }).cancel();
    expect(close).not.toHaveBeenCalled();
    post.flush(
      { type: 'urn:gelyan:error:label_void_not_allowed', title: 'Conflict' },
      { status: 409, statusText: 'Conflict' },
    );
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    expect(dialogRef.disableClose).toBe(false);
    (fixture.componentInstance as unknown as { cancel(): void }).cancel();
    expect(close).toHaveBeenCalledWith(undefined);
    fixture.destroy();
  });

  it('keeps the reconciliation step after a portal-mode error and maps its message', async () => {
    const { root, fixture, close, refresh } = setup({
      mode: 'carrier',
      carrierTitle: 'Chronopost',
      label: { carrier_code: 'chronopost', status: 'created', parcel_number: 'CHR-1' },
    });
    root.querySelector<HTMLButtonElement>('[data-testid="label-void-submit"]')!.click();
    fixture.detectChanges();
    http
      .expectOne((r) => r.url === '/api/admin/v1/shipment-labels/lbl-1/void')
      .flush(
        { type: 'urn:gelyan:error:label_cancel_uncertain', title: 'Unavailable' },
        { status: 503, statusText: 'Service Unavailable' },
      );
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    root.querySelector<HTMLInputElement>('[data-testid="label-void-confirm"] input')!.click();
    fixture.detectChanges();
    root.querySelector<HTMLButtonElement>('[data-testid="label-void-submit"]')!.click();
    fixture.detectChanges();
    http
      .expectOne((r) => r.url === '/api/admin/v1/shipment-labels/lbl-1/void')
      .flush(
        { type: 'urn:gelyan:error:label_file_delete_failed', title: 'Unavailable' },
        { status: 503, statusText: 'Service Unavailable' },
      );
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    expect(root.querySelector('[data-testid="label-void-error"]')?.textContent).toContain(
      'Le fichier de l’étiquette n’a pas pu être supprimé',
    );
    // Still in reconciliation mode, so the operator can retry the local confirmation.
    expect(root.querySelector('[data-testid="label-void-reconcile"]')).not.toBeNull();
    expect(refresh).toHaveBeenCalledTimes(2);
    expect(close).not.toHaveBeenCalled();
    fixture.destroy();
  });

  it('opens a created Chronopost label in portal mode from the explicit reconciliation entry', async () => {
    const { root, fixture, close } = setup({
      mode: 'portal',
      carrierTitle: 'Chronopost',
      label: {
        carrier_code: 'chronopost',
        status: 'created',
        portal_url: 'https://portal.chronopost.example/suivi',
        parcel_number: 'CHR-9',
      },
    });
    expect(root.querySelector('h2')?.textContent).toBe("Confirmer l'annulation sur le portail ?");
    const text = root.textContent ?? '';
    expect(text).toContain('portail de Chronopost');
    expect(text).toContain("Gelyan n'appelle aucun service d'annulation du transporteur");
    const submit = root.querySelector<HTMLButtonElement>('[data-testid="label-void-submit"]')!;
    expect(submit.disabled).toBe(true);
    root.querySelector<HTMLInputElement>('[data-testid="label-void-confirm"] input')!.click();
    fixture.detectChanges();
    submit.click();
    fixture.detectChanges();
    const post = http.expectOne((r) => r.url === '/api/admin/v1/shipment-labels/lbl-1/void');
    expect(post.request.body).toEqual({
      attempt_version: '1:1:1780308000000000000',
      mode: 'portal',
      confirm: true,
      reason: null,
    });
    post.flush(label({ status: 'voided', void_mode: 'portal' }));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(close).toHaveBeenCalled();
    fixture.destroy();
  });
});

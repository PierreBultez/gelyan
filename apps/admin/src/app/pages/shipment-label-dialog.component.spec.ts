import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { MAT_DIALOG_DATA, MatDialogRef } from '@angular/material/dialog';
import { type AdminLabelRecipientDto } from '@gelyan/sdk-angular';
import { vi } from 'vitest';

import {
  LABEL_MAX_WEIGHT_GRAMS,
  LABEL_MIN_WEIGHT_GRAMS,
  ShipmentLabelDialogComponent,
  type ShipmentLabelDialogData,
  validateLabelWeight,
} from './shipment-label-dialog.component';

const RECIPIENT: AdminLabelRecipientDto = {
  masked: false,
  name: 'Alice Martin',
  street_lines: ['12 rue des Lilas'],
  postcode: '75011',
  city: 'Paris',
  country_code: 'FR',
  phone: '+33612345678',
  email: 'alice@example.invalid',
  pickup_point: null,
};

const PICKUP = {
  point_id: 'P-123',
  name: 'Tabac du Coin',
  street_lines: ['5 avenue de la République'],
  postcode: '75011',
  city: 'Paris',
  country_code: 'FR',
};

function makeData(overrides: Partial<ShipmentLabelDialogData> = {}): ShipmentLabelDialogData {
  return {
    shipmentId: 'shp-1',
    shipmentNumber: 'SHP-2026-000001',
    recipient: RECIPIENT,
    pickupPoint: PICKUP,
    format: 'a4',
    suggestedWeightGrams: 1200,
    ...overrides,
  };
}

describe('ShipmentLabelDialogComponent (P1.4h)', () => {
  let http!: HttpTestingController;

  afterEach(() => {
    http?.verify();
    vi.restoreAllMocks();
  });

  function setup(data: ShipmentLabelDialogData) {
    const close = vi.fn();
    const refresh = data.onRefresh ?? vi.fn();
    const dialogRef = { close, disableClose: false };
    TestBed.configureTestingModule({
      imports: [ShipmentLabelDialogComponent],
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: MAT_DIALOG_DATA, useValue: { ...data, onRefresh: refresh } },
        { provide: MatDialogRef, useValue: dialogRef },
      ],
    });
    http = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(ShipmentLabelDialogComponent);
    fixture.detectChanges();
    const root = fixture.nativeElement as HTMLElement;
    return { fixture, root, close, refresh, dialogRef };
  }

  function typeWeight(fixture: { detectChanges(): void }, root: HTMLElement, value: string): void {
    const input = root.querySelector<HTMLInputElement>('[data-testid="label-weight-input"]')!;
    input.value = value;
    input.dispatchEvent(new Event('input'));
    fixture.detectChanges();
  }

  it('validates the parcel weight as a positive integer between 1 and 30 000 g', () => {
    expect(LABEL_MIN_WEIGHT_GRAMS).toBe(1);
    expect(LABEL_MAX_WEIGHT_GRAMS).toBe(30_000);
    expect(validateLabelWeight('1')).toBeNull();
    expect(validateLabelWeight('1500')).toBeNull();
    expect(validateLabelWeight('30000')).toBeNull();
    for (const invalid of ['', '  ', '0', '-1', '12,5', '12.5', 'abc', '30001', '99999999999999999999']) {
      expect(validateLabelWeight(invalid), invalid).not.toBeNull();
    }
  });

  it('shows the recipient, the frozen pick-up point, the format and the prefilled weight', () => {
    const { root, fixture } = setup(makeData({ suggestedWeightGrams: 1500 }));
    const text = root.textContent ?? '';
    expect(text).toContain('SHP-2026-000001');
    expect(text).toContain('Alice Martin');
    expect(text).toContain('12 rue des Lilas');
    expect(text).toContain('75011 Paris');
    expect(text).toContain('+33612345678');
    expect(text).toContain('alice@example.invalid');
    expect(text).toContain('Tabac du Coin');
    expect(text).toContain('5 avenue de la République');
    expect(root.querySelector('[data-testid="label-format"]')?.textContent).toContain('A4');
    expect(
      root.querySelector<HTMLInputElement>('[data-testid="label-weight-input"]')?.value,
    ).toBe('1500');
    expect(
      root.querySelector<HTMLButtonElement>('[data-testid="label-generate-submit"]')?.disabled,
    ).toBe(false);
    fixture.destroy();
  });

  it('starts with an empty weight and a disabled submit when no weight can be suggested', async () => {
    const { root, fixture, close } = setup(makeData({ suggestedWeightGrams: 0 }));
    const input = root.querySelector<HTMLInputElement>('[data-testid="label-weight-input"]')!;
    expect(input.value).toBe('');
    const submit = root.querySelector<HTMLButtonElement>('[data-testid="label-generate-submit"]')!;
    expect(submit.disabled).toBe(true);
    // No premature error before the operator interacts.
    expect(root.querySelector('[data-testid="label-weight-error"]')).toBeNull();

    typeWeight(fixture, root, '750');
    expect(
      root.querySelector<HTMLButtonElement>('[data-testid="label-generate-submit"]')?.disabled,
    ).toBe(false);
    root.querySelector<HTMLButtonElement>('[data-testid="label-generate-submit"]')!.click();
    fixture.detectChanges();
    const post = http.expectOne(
      (r) => r.url === '/api/admin/v1/shipments/shp-1/labels' && r.method === 'POST',
    );
    expect(post.request.body).toEqual({ weight_grams: 750 });
    post.flush({ id: 'lbl-1', status: 'requested' });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(close).toHaveBeenCalledWith({ id: 'lbl-1', status: 'requested' });
    fixture.destroy();
  });

  it('rejects an invalid weight inline and keeps submit disabled', () => {
    const { root, fixture } = setup(makeData());
    typeWeight(fixture, root, '0');
    expect(root.querySelector('[data-testid="label-weight-error"]')?.textContent).toContain(
      'entre 1 et 30 000 g',
    );
    expect(
      root.querySelector<HTMLButtonElement>('[data-testid="label-generate-submit"]')?.disabled,
    ).toBe(true);
    typeWeight(fixture, root, '12,5');
    expect(root.querySelector('[data-testid="label-weight-error"]')?.textContent).toContain(
      'nombre entier de grammes',
    );
    typeWeight(fixture, root, '');
    expect(root.querySelector('[data-testid="label-weight-error"]')?.textContent).toContain(
      'Indiquez le poids du colis',
    );
    typeWeight(fixture, root, '30001');
    expect(root.querySelector('[data-testid="label-weight-error"]')?.textContent).toContain(
      'entre 1 et 30 000 g',
    );
    typeWeight(fixture, root, '2000');
    expect(root.querySelector('[data-testid="label-weight-error"]')).toBeNull();
    expect(
      root.querySelector<HTMLButtonElement>('[data-testid="label-generate-submit"]')?.disabled,
    ).toBe(false);
    fixture.destroy();
  });

  it('disables the controls while saving and maps a 409 refusal to French, refreshing the state', async () => {
    const { root, fixture, close, refresh, dialogRef } = setup(makeData());
    root.querySelector<HTMLButtonElement>('[data-testid="label-generate-submit"]')!.click();
    fixture.detectChanges();
    const post = http.expectOne(
      (r) => r.url === '/api/admin/v1/shipments/shp-1/labels' && r.method === 'POST',
    );
    fixture.detectChanges();
    const submit = root.querySelector<HTMLButtonElement>('[data-testid="label-generate-submit"]')!;
    expect(submit.disabled).toBe(true);
    expect(submit.textContent).toContain('Demande en cours…');
    expect(close).not.toHaveBeenCalled();
    // Escape/backdrop are locked for the duration of the request (P14H-020).
    expect(dialogRef.disableClose).toBe(true);
    // A late Escape-like cancel cannot close the dialog while the request is in flight.
    (fixture.componentInstance as unknown as { cancel(): void }).cancel();
    expect(close).not.toHaveBeenCalled();
    post.flush(
      { type: 'urn:gelyan:error:label_already_exists', title: 'Conflict' },
      { status: 409, statusText: 'Conflict' },
    );
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    const error = root.querySelector('[data-testid="label-generate-error"]')?.textContent ?? '';
    expect(error).toContain('Une étiquette est déjà demandée, créée ou incertaine');
    expect(error).not.toContain('label_already_exists');
    expect(refresh).toHaveBeenCalledOnce();
    expect(close).not.toHaveBeenCalled();
    expect(submit.disabled).toBe(false);
    // A refusal restores Escape/backdrop closing.
    expect(dialogRef.disableClose).toBe(false);
    (fixture.componentInstance as unknown as { cancel(): void }).cancel();
    expect(close).toHaveBeenCalledWith(undefined);
    fixture.destroy();
  });

  it('sends a single request even if submit is triggered twice while saving', async () => {
    const { root, fixture, close, dialogRef } = setup(makeData());
    const component = fixture.componentInstance as unknown as { submit(): Promise<void> };
    root.querySelector<HTMLButtonElement>('[data-testid="label-generate-submit"]')!.click();
    fixture.detectChanges();
    const pending = component.submit();
    const post = http.expectOne((r) => r.url === '/api/admin/v1/shipments/shp-1/labels');
    // No second POST is opened while the first one is in flight.
    http.expectNone((r) => r.url === '/api/admin/v1/shipments/shp-1/labels');
    expect(dialogRef.disableClose).toBe(true);
    post.flush({ id: 'lbl-1', status: 'requested' });
    await pending;
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(close).toHaveBeenCalledOnce();
    fixture.destroy();
  });

  it('maps insufficient_role to a clear French error', async () => {
    const { root, fixture } = setup(makeData());
    root.querySelector<HTMLButtonElement>('[data-testid="label-generate-submit"]')!.click();
    fixture.detectChanges();
    http
      .expectOne((r) => r.url === '/api/admin/v1/shipments/shp-1/labels')
      .flush(
        { type: 'urn:gelyan:error:insufficient_role', title: 'Forbidden' },
        { status: 403, statusText: 'Forbidden' },
      );
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    expect(root.querySelector('[data-testid="label-generate-error"]')?.textContent).toContain(
      'Votre rôle ne permet pas cette action.',
    );
    fixture.destroy();
  });

  it('maps incomplete configuration to a clear French error', async () => {
    const { root, fixture } = setup(makeData());
    root.querySelector<HTMLButtonElement>('[data-testid="label-generate-submit"]')!.click();
    fixture.detectChanges();
    http
      .expectOne((r) => r.url === '/api/admin/v1/shipments/shp-1/labels')
      .flush(
        { type: 'urn:gelyan:error:label_configuration_incomplete', title: 'Conflict' },
        { status: 409, statusText: 'Conflict' },
      );
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    expect(root.querySelector('[data-testid="label-generate-error"]')?.textContent).toContain(
      'La configuration d’étiquette du transporteur est incomplète.',
    );
    const message = root.querySelector('[data-testid="label-generate-error"]')?.textContent ?? '';
    expect(message).toContain('administrateur du serveur');
    expect(message).toContain('Livraison');
    fixture.destroy();
  });

  it('masks the recipient preview and never renders its address or phone when masked', () => {
    const masked: AdminLabelRecipientDto = {
      masked: true,
      name: 'Client protégé',
      // Defensive: a masked preview must not render these fields even if the server sent them.
      street_lines: ['12 rue des Lilas'],
      postcode: '75011',
      city: 'Paris',
      country_code: 'FR',
      phone: '+33612345678',
      email: 'alice@example.invalid',
      pickup_point: PICKUP,
    };
    const { root, fixture } = setup(
      makeData({ recipient: masked, pickupPoint: null, format: '10x15' }),
    );
    const text = root.textContent ?? '';
    expect(text).toContain('Client protégé');
    expect(text).toContain('masqués pour votre rôle');
    expect(text).not.toContain('12 rue des Lilas');
    expect(text).not.toContain('+33612345678');
    expect(text).not.toContain('alice@example.invalid');
    expect(root.querySelector('[data-testid="label-recipient-masked"]')).not.toBeNull();
    // The public pick-up point carried by the recipient preview stays visible.
    expect(text).toContain('Tabac du Coin');
    expect(text).toContain('10 × 15 cm');
    fixture.destroy();
  });

  it('cancels without calling the API', () => {
    const { root, close, fixture } = setup(makeData());
    const cancel = Array.from(root.querySelectorAll<HTMLButtonElement>('button')).find(
      (button) => button.textContent?.trim() === 'Annuler',
    )!;
    cancel.click();
    expect(close).toHaveBeenCalledWith(undefined);
    http.expectNone(() => true);
    fixture.destroy();
  });

  it('warns that demo mode produces a local synthetic label without calling the carrier', () => {
    const { root, fixture } = setup(makeData({ demo: true }));
    const note = root.querySelector('[data-testid="label-dialog-demo-note"]')?.textContent ?? '';
    expect(note).toContain('Mode démo');
    expect(note).toContain('sans appel au transporteur');
    fixture.destroy();
  });
});

import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import { MAT_DIALOG_DATA, MatDialogRef } from '@angular/material/dialog';
import { type BulkOrderLabelsResponseDto } from '@gelyan/sdk-angular';
import { vi } from 'vitest';

import {
  BulkLabelDialogComponent,
  type BulkLabelDialogData,
  type BulkLabelOrderRef,
} from './bulk-label-dialog.component';

const ORDERS: BulkLabelOrderRef[] = [
  { id: 'order-1', order_number: 'ORD-2026-000001' },
  { id: 'order-2', order_number: 'ORD-2026-000002' },
  { id: 'order-3', order_number: 'ORD-2026-000003' },
];

const RESPONSE: BulkOrderLabelsResponseDto = {
  outcomes: [
    {
      order_id: 'order-1',
      shipment_id: 'shp-1',
      shipment_number: 'SHP-2026-000001',
      carrier_code: 'mondial_relay',
      status: 'requested',
      label_id: 'lbl-1',
      message: null,
    },
    {
      order_id: 'order-3',
      shipment_id: null,
      shipment_number: null,
      carrier_code: null,
      status: 'rejected',
      label_id: null,
      message: 'aucune expédition à étiqueter pour cette commande',
    },
  ],
};

describe('BulkLabelDialogComponent (P1.4h)', () => {
  let http: HttpTestingController;

  afterEach(() => {
    http.verify();
    vi.restoreAllMocks();
  });

  function setup(orders: readonly BulkLabelOrderRef[] = ORDERS) {
    const close = vi.fn();
    const dialogRef = { close, disableClose: false };
    const data: BulkLabelDialogData = { orders };
    TestBed.configureTestingModule({
      imports: [BulkLabelDialogComponent],
      providers: [
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: MAT_DIALOG_DATA, useValue: data },
        { provide: MatDialogRef, useValue: dialogRef },
      ],
    });
    http = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(BulkLabelDialogComponent);
    fixture.detectChanges();
    return { fixture, root: fixture.nativeElement as HTMLElement, close, dialogRef };
  }

  it('summarises the selection and explains that each shipment gets its own label and job', () => {
    const { root, fixture } = setup();
    const text = root.textContent ?? '';
    expect(root.querySelector('h2')?.textContent).toBe('Générer les étiquettes');
    expect(text).toContain('Vous allez demander les étiquettes de 3 commandes sélectionnées.');
    expect(text).toContain(
      "Chaque expédition éligible reçoit sa propre étiquette et sa propre tâche de génération : aucun appel groupé n'est envoyé au transporteur.",
    );
    for (const order of ORDERS) expect(text).toContain(order.order_number);
    expect(text).toContain('déjà existante');
    expect(text).not.toContain('et 0 autre');
    fixture.destroy();
  });

  it('truncates a long selection summary after eight order numbers', () => {
    const many = Array.from({ length: 11 }, (_, index) => ({
      id: `order-${index + 1}`,
      order_number: `ORD-2026-${String(index + 1).padStart(6, '0')}`,
    }));
    const { root, fixture } = setup(many);
    const text = root.textContent ?? '';
    expect(text).toContain('11 commandes sélectionnées');
    expect(text).toContain('ORD-2026-000008');
    expect(text).not.toContain('ORD-2026-000009');
    expect(text).toContain('et 3 autres commandes');
    fixture.destroy();
  });

  it('creates one bulk request with the selected order ids and returns the per-shipment report', async () => {
    const { root, fixture, close, dialogRef } = setup();
    const submit = root.querySelector<HTMLButtonElement>('[data-testid="bulk-label-submit"]')!;
    expect(submit.textContent).toContain('Générer les étiquettes');
    submit.click();
    fixture.detectChanges();
    const post = http.expectOne(
      (r) => r.url === '/api/admin/v1/orders/labels' && r.method === 'POST',
    );
    expect(post.request.body).toEqual({
      order_ids: ['order-1', 'order-2', 'order-3'],
    });
    expect(submit.disabled).toBe(true);
    expect(submit.textContent).toContain('Génération en cours…');
    // Escape/backdrop are locked while the bulk request is in flight (P14H-020).
    expect(dialogRef.disableClose).toBe(true);
    (fixture.componentInstance as unknown as { cancel(): void }).cancel();
    expect(close).not.toHaveBeenCalled();
    post.flush(RESPONSE);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(close).toHaveBeenCalledWith(RESPONSE);
    fixture.destroy();
  });

  it('explains a 422 refusal in French and keeps the dialog open', async () => {
    const { root, fixture, close, dialogRef } = setup();
    root.querySelector<HTMLButtonElement>('[data-testid="bulk-label-submit"]')!.click();
    fixture.detectChanges();
    http
      .expectOne((r) => r.url === '/api/admin/v1/orders/labels')
      .flush(
        { type: 'urn:gelyan:error:validation_failed', title: 'Unprocessable' },
        { status: 422, statusText: 'Unprocessable' },
      );
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    const error = root.querySelector('[data-testid="bulk-label-error"]')?.textContent ?? '';
    expect(error).toContain('Certains champs sont incomplets ou invalides');
    expect(error).not.toContain('validation_failed');
    expect(close).not.toHaveBeenCalled();
    // The refusal unlocks Escape/backdrop again.
    expect(dialogRef.disableClose).toBe(false);
    expect(
      root.querySelector<HTMLButtonElement>('[data-testid="bulk-label-submit"]')?.disabled,
    ).toBe(false);
    (fixture.componentInstance as unknown as { cancel(): void }).cancel();
    expect(close).toHaveBeenCalledWith(undefined);
    fixture.destroy();
  });

  it('maps a 403 to a role message', async () => {
    const { root, fixture, close } = setup();
    root.querySelector<HTMLButtonElement>('[data-testid="bulk-label-submit"]')!.click();
    fixture.detectChanges();
    http
      .expectOne((r) => r.url === '/api/admin/v1/orders/labels')
      .flush(
        { type: 'urn:gelyan:error:insufficient_role', title: 'Forbidden' },
        { status: 403, statusText: 'Forbidden' },
      );
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    expect(root.querySelector('[data-testid="bulk-label-error"]')?.textContent).toContain(
      'Votre rôle ne permet pas cette action.',
    );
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
});

import { TestBed } from '@angular/core/testing';
import { type BulkLabelOutcomeDto } from '@gelyan/sdk-angular';
import { vi } from 'vitest';

import {
  BulkLabelReportComponent,
  bulkLabelOutcomesSummary,
} from './bulk-label-report.component';
import { bulkLabelOutcomeLabel } from '../core/admin-status-labels';

const ORDER_NUMBERS = new Map([
  ['order-1', 'ORD-2026-000001'],
  ['order-2', 'ORD-2026-000002'],
  ['order-3', 'ORD-2026-000003'],
  ['order-4', 'ORD-2026-000004'],
]);

const OUTCOMES: BulkLabelOutcomeDto[] = [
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
    order_id: 'order-2',
    shipment_id: 'shp-2',
    shipment_number: 'SHP-2026-000002',
    carrier_code: 'chronopost',
    status: 'already_exists',
    label_id: null,
    message: 'une étiquette existe déjà pour cette expédition',
  },
  {
    order_id: 'order-3',
    shipment_id: 'shp-3',
    shipment_number: 'SHP-2026-000003',
    carrier_code: 'colissimo',
    status: 'not_supported',
    label_id: null,
    message: 'ce transporteur ne prend pas en charge les étiquettes',
  },
  {
    order_id: 'order-4',
    shipment_id: null,
    shipment_number: null,
    carrier_code: null,
    status: 'rejected',
    label_id: null,
    message: 'aucune expédition à étiqueter pour cette commande',
  },
];

describe('BulkLabelReportComponent (P1.4h)', () => {
  function render(outcomes: readonly BulkLabelOutcomeDto[] = OUTCOMES) {
    const fixture = TestBed.createComponent(BulkLabelReportComponent);
    fixture.componentRef.setInput('outcomes', outcomes);
    fixture.componentRef.setInput('orderNumbers', ORDER_NUMBERS);
    fixture.detectChanges();
    return { fixture, root: fixture.nativeElement as HTMLElement };
  }

  it('renders one line per shipment with its French outcome badge and message', () => {
    const { fixture, root } = render();
    const lines = Array.from(root.querySelectorAll<HTMLElement>('[data-testid="bulk-label-outcome"]'));
    expect(lines).toHaveLength(4);
    expect(lines[0].textContent).toContain('SHP-2026-000001');
    expect(lines[0].textContent).toContain('ORD-2026-000001');
    expect(lines[0].textContent).toContain('Mondial Relay');
    expect(lines[0].querySelector('[data-testid="bulk-label-outcome-badge"]')?.textContent).toContain(
      'Étiquette demandée',
    );
    expect(
      lines[1].querySelector('[data-testid="bulk-label-outcome-badge"]')?.textContent,
    ).toContain('Étiquette déjà existante');
    expect(
      lines[1].querySelector('[data-testid="bulk-label-outcome-message"]')?.textContent,
    ).toContain('une étiquette existe déjà pour cette expédition');
    expect(
      lines[2].querySelector('[data-testid="bulk-label-outcome-badge"]')?.textContent,
    ).toContain('Non prise en charge');
    expect(
      lines[3].querySelector('[data-testid="bulk-label-outcome-badge"]')?.textContent,
    ).toContain('Refusée');
    expect(
      lines[3].querySelector('[data-testid="bulk-label-outcome-message"]')?.textContent,
    ).toContain('aucune expédition à étiqueter pour cette commande');
    // API codes never reach the screen.
    const text = root.textContent ?? '';
    for (const code of ['requested', 'already_exists', 'not_supported', 'rejected']) {
      expect(text).not.toContain(code);
    }
    fixture.destroy();
  });

  it('shows the order number when an outcome has no shipment number', () => {
    const { fixture, root } = render([OUTCOMES[3]]);
    const line = root.querySelector<HTMLElement>('[data-testid="bulk-label-outcome"]')!;
    expect(line.textContent).toContain('Commande');
    expect(line.textContent).toContain('ORD-2026-000004');
    expect(line.textContent).not.toContain('Expédition');
    assertNoRawOrderId(root);
    fixture.destroy();
  });

  it('falls back to a neutral label when the order is not resolved, never a raw id', () => {
    const fixture = TestBed.createComponent(BulkLabelReportComponent);
    fixture.componentRef.setInput('outcomes', [OUTCOMES[3]]);
    fixture.componentRef.setInput('orderNumbers', new Map<string, string>());
    fixture.detectChanges();
    const root = fixture.nativeElement as HTMLElement;
    expect(root.textContent).toContain('Commande sélectionnée');
    assertNoRawOrderId(root);
    fixture.destroy();
  });

  it('summarises the counts in French and emits closed from its button', () => {
    const { fixture, root } = render();
    const summary = root.querySelector('[data-testid="bulk-label-summary"]')?.textContent ?? '';
    expect(summary).toBe(
      'Génération terminée : 1 étiquette demandée · 1 étiquette déjà existante · 1 expédition non prise en charge · 1 demande refusée.',
    );
    const closed = vi.fn();
    fixture.componentInstance.closed.subscribe(closed);
    root.querySelector<HTMLButtonElement>('[data-testid="bulk-label-report-close"]')!.click();
    expect(closed).toHaveBeenCalledOnce();
    fixture.destroy();
  });

  it('summarises every outcome status with correct plurals, even an empty report', () => {
    expect(bulkLabelOutcomesSummary([])).toBe('Aucune étiquette traitée.');
    expect(
      bulkLabelOutcomesSummary([
        { order_id: 'a', status: 'requested' },
        { order_id: 'b', status: 'requested' },
        { order_id: 'c', status: 'already_exists' },
        { order_id: 'd', status: 'already_exists' },
        { order_id: 'e', status: 'not_supported' },
        { order_id: 'f', status: 'not_supported' },
        { order_id: 'g', status: 'rejected' },
        { order_id: 'h', status: 'rejected' },
      ]),
    ).toBe(
      'Génération terminée : 2 étiquettes demandées · 2 étiquettes déjà existantes · 2 expéditions non prises en charge · 2 demandes refusées.',
    );
  });

  it('maps every bulk outcome status to a French badge, never the raw code', () => {
    expect(bulkLabelOutcomeLabel('requested').label).toBe('Étiquette demandée');
    expect(bulkLabelOutcomeLabel('already_exists').label).toBe('Étiquette déjà existante');
    expect(bulkLabelOutcomeLabel('not_supported').label).toBe('Non prise en charge');
    expect(bulkLabelOutcomeLabel('rejected').label).toBe('Refusée');
    expect(bulkLabelOutcomeLabel('rejected').family).toBe('danger');
    expect(bulkLabelOutcomeLabel('whatever').label).toBe('Statut inconnu');
  });
});

function assertNoRawOrderId(root: HTMLElement): void {
  expect(root.textContent).not.toContain('order-4');
}

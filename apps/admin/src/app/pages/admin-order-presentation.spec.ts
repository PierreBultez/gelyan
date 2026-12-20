import type {
  AdminOrderDetailDto,
  AdminOrderStatusHistoryDto,
} from '@gelyan/sdk-angular';

import { orderTimeline } from './admin-order-presentation';

const WEIGHT = new Intl.NumberFormat('fr-FR').format(1200);

function historyEntry(
  id: string,
  comment: string | null,
  overrides: Partial<AdminOrderStatusHistoryDto> = {},
): AdminOrderStatusHistoryDto {
  return {
    id,
    actor_display: 'Ada Lovelace',
    comment,
    created_at: `2026-06-0${id.replace(/\D/g, '')}T10:00:00Z`,
    created_by_admin_id: 'admin-1',
    fulfillment_status: 'shipped',
    order_status: 'confirmed',
    payment_status: 'paid',
    ...overrides,
  };
}

function timelineOf(history: AdminOrderStatusHistoryDto[]) {
  const order = { history, payments: [] } as unknown as AdminOrderDetailDto;
  return orderTimeline(order);
}

describe('orderTimeline — automatic label notes (P14H-029)', () => {
  it('presents label request, retry and void events in French without raw codes', () => {
    const timeline = timelineOf([
      // Oldest entry: order placed.
      historyEntry('h1', 'Order placed', { actor_display: 'Boutique' }),
      historyEntry(
        'h2',
        `Shipment label MR-REQ-1 requested for shipment SHP-2026-000001 (mondial_relay, 1200 g)`,
      ),
      historyEntry(
        'h3',
        'Shipment label MR-REQ-1 retry confirmed by operator for shipment SHP-2026-000001 (previous attempts: 2); note: Vérifié sur le portail : aucun colis.',
      ),
      historyEntry(
        'h4',
        'Shipment label CHR-REF-2 voided for shipment SHP-2026-000002 (carrier)',
      ),
      historyEntry(
        'h5',
        'Shipment label CHR-REF-3 voided for shipment SHP-2026-000002 (portal); note: Colis annulé sur le portail.',
      ),
    ]);
    // Newest first.
    const byId = new Map(timeline.map((entry) => [entry.id, entry]));
    expect(byId.get('h2')?.label).toBe(
      `Étiquette demandée · Mondial Relay · référence MR-REQ-1 · expédition SHP-2026-000001 · poids ${WEIGHT} g`,
    );
    expect(byId.get('h2')?.note).toBe('');
    expect(byId.get('h3')?.label).toBe(
      'Étiquette relancée après vérification · référence MR-REQ-1 · expédition SHP-2026-000001 · 2 tentatives précédentes',
    );
    expect(byId.get('h3')?.note).toBe('Vérifié sur le portail : aucun colis.');
    expect(byId.get('h4')?.label).toBe(
      'Étiquette annulée auprès du transporteur · référence CHR-REF-2 · expédition SHP-2026-000002',
    );
    expect(byId.get('h4')?.note).toBe('');
    expect(byId.get('h5')?.label).toBe(
      'Étiquette annulée sur le portail du transporteur · référence CHR-REF-3 · expédition SHP-2026-000002',
    );
    expect(byId.get('h5')?.note).toBe('Colis annulé sur le portail.');
    expect(byId.get('h1')?.label).toBe('Commande passée');

    const rendered = timeline
      .map((entry) => `${entry.label} ${entry.note}`)
      .join('\n');
    for (const raw of ['Shipment label', 'mondial_relay', '(portal)', '(carrier)']) {
      expect(rendered).not.toContain(raw);
    }
    // Actor and timestamp are kept for the operator audit trail.
    expect(byId.get('h3')?.actor_display).toBe('Ada Lovelace');
    expect(byId.get('h3')?.created_at).toBe('2026-06-03T10:00:00Z');
  });

  it('keeps the solo attempt wording and the free reason for retry and void notes', () => {
    const timeline = timelineOf([
      historyEntry('h1', 'Order placed', { actor_display: 'Boutique' }),
      historyEntry(
        'h2',
        'Shipment label REF-1 retry confirmed by operator for shipment SHP-1 (previous attempts: 1); note: Relance demandée par le client.',
      ),
      historyEntry('h3', 'Shipment label REF-2 voided for shipment SHP-1 (portal)'),
    ]);
    const byId = new Map(timeline.map((entry) => [entry.id, entry]));
    expect(byId.get('h2')?.label).toContain('1 tentative précédente');
    expect(byId.get('h2')?.label).not.toContain('tentatives précédentes');
    expect(byId.get('h2')?.note).toBe('Relance demandée par le client.');
    expect(byId.get('h3')?.note).toBe('');
  });

  it('never leaks an unknown future label note in English, while keeping its free reason', () => {
    const timeline = timelineOf([
      historyEntry('h1', 'Order placed', { actor_display: 'Boutique' }),
      historyEntry(
        'h2',
        'Shipment label REF-9 changed for shipment SHP-9 (mondial_relay); note: À contrôler sur le portail.',
      ),
    ]);
    const entry = timeline.find((item) => item.id === 'h2')!;
    expect(entry.label).toBe('Étiquette mise à jour');
    expect(entry.note).toBe('À contrôler sur le portail.');
    expect(entry.label).not.toContain('Shipment label');
    expect(entry.label).not.toContain('mondial_relay');
  });

  it('keeps ordinary internal notes and status transitions unchanged', () => {
    const timeline = timelineOf([
      historyEntry('h1', 'Order placed', { actor_display: 'Boutique' }),
      historyEntry('h2', 'Adresse confirmée.'),
      historyEntry('h3', null, { order_status: 'on_hold' }),
    ]);
    const byId = new Map(timeline.map((entry) => [entry.id, entry]));
    expect(byId.get('h2')?.label).toBe('Note interne');
    expect(byId.get('h2')?.note).toBe('Adresse confirmée.');
    expect(byId.get('h3')?.label).toContain('Commande suspendue');
    expect(byId.get('h3')?.note).toBe('');
  });
});

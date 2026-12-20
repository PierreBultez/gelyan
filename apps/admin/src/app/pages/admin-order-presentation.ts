import type { AdminOrderDetailDto, AdminOrderStatusHistoryDto } from '@gelyan/sdk-angular';

import { formatAdminDateTime } from '../core/admin-dates';
import {
  fulfillmentStatusLabel,
  labelVoidModeLabel,
  orderStatusLabel,
  paymentStatusLabel,
  shippingCarrierLabel,
} from '../core/admin-status-labels';

const COUNTRIES = new Intl.DisplayNames('fr-FR', { type: 'region', fallback: 'none' });
const WEIGHT_FORMAT = new Intl.NumberFormat('fr-FR');

/** Automatic order-history notes written by the label services (`shipment_labels.rs`). */
const LABEL_REQUESTED_COMMENT =
  /^Shipment label (?<reference>\S+) requested for shipment (?<shipment>\S+) \((?<carrier>[^,]+), (?<weight>\d+) g\)$/;
const LABEL_RETRY_COMMENT =
  /^Shipment label (?<reference>\S+) retry confirmed by operator for shipment (?<shipment>\S+) \(previous attempts: (?<attempts>\d+)\)(?:; note: (?<reason>[\s\S]*))?$/;
const LABEL_VOID_COMMENT =
  /^Shipment label (?<reference>\S+) voided for shipment (?<shipment>\S+) \((?<mode>[^)]+)\)(?:; note: (?<reason>[\s\S]*))?$/;
const LABEL_COMMENT_PREFIX = 'Shipment label ';

interface LabelHistoryEvent {
  readonly label: string;
  readonly note: string;
}

/**
 * Translate an automatic label history note into a French timeline event (P14H-029). The raw
 * English sentence and its storage codes (`mondial_relay`, `portal`, …) never reach the screen;
 * the optional free-text operator reason is kept as the timeline note.
 */
function labelHistoryEvent(comment: string): LabelHistoryEvent | null {
  if (!comment.startsWith(LABEL_COMMENT_PREFIX)) return null;
  const requested = LABEL_REQUESTED_COMMENT.exec(comment);
  if (requested?.groups) {
    const { reference, shipment, carrier, weight } = requested.groups;
    return {
      label: `Étiquette demandée · ${shippingCarrierLabel(carrier ?? '')} · référence ${reference} · expédition ${shipment} · poids ${WEIGHT_FORMAT.format(Number(weight))} g`,
      note: '',
    };
  }
  const retry = LABEL_RETRY_COMMENT.exec(comment);
  if (retry?.groups) {
    const { reference, shipment, attempts, reason } = retry.groups;
    const count = Number(attempts);
    return {
      label: `Étiquette relancée après vérification · référence ${reference} · expédition ${shipment} · ${count} ${count === 1 ? 'tentative précédente' : 'tentatives précédentes'}`,
      note: reason?.trim() ?? '',
    };
  }
  const voided = LABEL_VOID_COMMENT.exec(comment);
  if (voided?.groups) {
    const { reference, shipment, mode, reason } = voided.groups;
    const modeLabel = labelVoidModeLabel(mode);
    const eventLabel = modeLabel
      ? `Étiquette ${modeLabel.charAt(0).toLowerCase()}${modeLabel.slice(1)}`
      : 'Étiquette annulée';
    return {
      label: `${eventLabel} · référence ${reference} · expédition ${shipment}`,
      note: reason?.trim() ?? '',
    };
  }
  // Unknown future label note: never show the raw English sentence or carrier codes, but keep a
  // free operator note if the note suffix is present.
  const noteIndex = comment.indexOf('; note: ');
  return {
    label: 'Étiquette mise à jour',
    note: noteIndex >= 0 ? comment.slice(noteIndex + '; note: '.length).trim() : '',
  };
}

function record(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

export function snapshotText(snapshot: unknown, key: string): string {
  const value = record(snapshot)[key];
  return typeof value === 'string' ? value : '';
}

export function addressLines(snapshot: unknown): string[] {
  const field = (key: string) => snapshotText(snapshot, key);
  const country = field('country_code');
  return [
    [field('first_name'), field('last_name')].filter(Boolean).join(' '),
    field('company'),
    field('street_line1'),
    field('street_line2'),
    [field('postcode'), field('city')].filter(Boolean).join(' '),
    field('region'),
    /^[A-Z]{2}$/.test(country) ? (COUNTRIES.of(country) ?? '') : '',
  ].filter(Boolean);
}

export function contractFields(order: AdminOrderDetailDto): { label: string; value: string }[] {
  const snapshot = order.contract_snapshot;
  const seller = record(snapshot['seller']);
  const buyer = record(snapshot['buyer']);
  const items = snapshot['items'];
  const fields: [string, string][] = [
    ['Commande', order.order_number],
    ['Version des CGV', snapshotText(snapshot, 'terms_version') || order.terms_version],
    ['CGV acceptées le', formatAdminDateTime(order.terms_accepted_at)],
    ['Vendeur', snapshotText(seller, 'legal_name')],
    ['SIREN du vendeur', snapshotText(seller, 'siren')],
    ['SIRET du vendeur', snapshotText(seller, 'siret')],
    ['N° TVA du vendeur', snapshotText(seller, 'vat_number')],
    ['Exonération de TVA', snapshotText(seller, 'vat_exemption_mention')],
    [
      'Acheteur',
      [snapshotText(buyer, 'first_name'), snapshotText(buyer, 'last_name')]
        .filter(Boolean)
        .join(' '),
    ],
    ['E-mail de l’acheteur', snapshotText(buyer, 'email')],
    ['Société de l’acheteur', snapshotText(buyer, 'company_name')],
    ['SIREN de l’acheteur', snapshotText(buyer, 'siren')],
    ['N° TVA de l’acheteur', snapshotText(buyer, 'vat_number')],
    ['Adresse de livraison', addressLines(snapshot['shipping_address']).join(', ')],
    ['Adresse de facturation', addressLines(snapshot['billing_address']).join(', ')],
    [
      'Téléphone',
      snapshotText(snapshot['shipping_address'], 'phone') ||
        snapshotText(snapshot['billing_address'], 'phone'),
    ],
    ['Total TTC', order.grand_total_display],
  ];
  for (const entry of order.tax_breakdown_snapshot) {
    const caption = entry.exemption_mention ? ` · ${entry.exemption_mention}` : '';
    fields.push([
      `TVA · ${entry.rate_display}`,
      `Base HT : ${entry.taxable_amount_display} · TVA : ${entry.vat_amount_display}${caption}`,
    ]);
  }
  if (Array.isArray(items)) {
    for (const item of items) {
      const name = snapshotText(item, 'product_name');
      const quantity = snapshotText(item, 'qty');
      const sku = snapshotText(item, 'sku');
      if (name) {
        fields.push(['Article', `${name}${sku ? ` (${sku})` : ''} · Quantité ${quantity}`]);
      }
      if (record(item)['is_withdrawal_excluded'] === true) {
        fields.push([
          'Rétractation exclue',
          snapshotText(item, 'withdrawal_exclusion_reason') || name,
        ]);
      }
    }
  }
  return fields.filter(([, value]) => value).map(([label, value]) => ({ label, value }));
}

function paymentTransition(
  entry: AdminOrderStatusHistoryDto,
  previous: AdminOrderStatusHistoryDto,
  bankTransfer: boolean,
): string | undefined {
  if (entry.payment_status === previous.payment_status) return undefined;
  if (entry.payment_status === 'paid')
    return bankTransfer ? 'Paiement confirmé par virement' : 'Paiement encaissé';
  return `Paiement · ${paymentStatusLabel(entry.payment_status).label}`;
}

function orderTransition(
  entry: AdminOrderStatusHistoryDto,
  previous: AdminOrderStatusHistoryDto,
): string | undefined {
  if (entry.order_status === previous.order_status) return undefined;
  switch (entry.order_status) {
    case 'canceled':
      return entry.comment?.startsWith('Order automatically expired')
        ? 'Commande expirée — stock libéré'
        : 'Commande annulée — stock libéré';
    case 'on_hold':
      return 'Commande suspendue';
    case 'completed':
      return 'Commande clôturée';
    default:
      return previous.order_status === 'on_hold'
        ? 'Suspension levée'
        : `Commande · ${orderStatusLabel(entry.order_status).label}`;
  }
}

export function orderTimeline(order: AdminOrderDetailDto) {
  const history = [...order.history].sort(
    (a, b) => Date.parse(a.created_at) - Date.parse(b.created_at),
  );
  const bankTransfer = order.payments.some(
    (payment) => payment.provider_code === 'bank_transfer' && payment.status === 'captured',
  );
  return history
    .map((entry, index) => {
      const previous = history[index - 1];
      const parts = previous
        ? [
            orderTransition(entry, previous),
            paymentTransition(entry, previous, bankTransfer),
            entry.fulfillment_status !== previous.fulfillment_status
              ? `Expédition · ${fulfillmentStatusLabel(entry.fulfillment_status).label}`
              : undefined,
          ].filter(Boolean)
        : ['Commande passée'];
      const comment = entry.comment?.trim() ?? '';
      const labelEvent = labelHistoryEvent(comment);
      if (labelEvent) {
        parts.push(labelEvent.label);
        return { ...entry, label: parts.join(' · '), note: labelEvent.note };
      }
      if (
        comment.startsWith('Late bank transfer recorded') ||
        comment === 'Virement reçu après annulation'
      ) {
        parts.push('Virement reçu après annulation');
      } else if (comment.startsWith('Payment refund ') || comment === 'Remboursement confirmé') {
        parts.push('Remboursement confirmé');
      } else if (comment.startsWith('ALERT: Stripe')) {
        parts.push('Anomalie de paiement signalée');
      }
      const generated =
        /^(Order placed$|Order placed on hold by Admin$|Order released from hold to |Order automatically expired|Bank transfer confirmed (\(ref:|by Admin$)|Late bank transfer recorded on canceled order|Payment refund \S+ marked succeeded|Virement reçu après annulation$|Remboursement confirmé$|Levée de suspension Admin$|Clôture commande$)/.test(
          comment,
        );
      const note =
        !generated && entry.actor_display !== 'Système' && entry.actor_display !== 'Boutique'
          ? comment
          : '';
      return {
        ...entry,
        label: parts.join(' · ') || (note ? 'Note interne' : 'Historique mis à jour'),
        note,
      };
    })
    .reverse();
}

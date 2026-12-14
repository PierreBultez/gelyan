import { type DestroyRef } from '@angular/core';
import { type Address } from '@gelyan/sdk-angular';

import { type Problem } from './problem';

/**
 * Shared copy and helpers of the customer area and guest tracking (P1.4a).
 * Statuses arrive as codes and go through this single label map; money is never formatted here
 * (`*_display` strings are rendered verbatim).
 */

const ORDER_STATUS: Readonly<Record<string, string>> = {
  draft: 'Brouillon',
  pending: 'En attente de paiement',
  confirmed: 'Confirmée',
  on_hold: 'En attente',
  completed: 'Terminée',
  canceled: 'Annulée',
};

const PAYMENT_STATUS: Readonly<Record<string, string>> = {
  unpaid: 'Non payé',
  pending: 'En attente',
  authorized: 'Autorisé',
  paid: 'Payé',
  failed: 'Échoué',
  refunded: 'Remboursé',
  partially_refunded: 'Partiellement remboursé',
};

const FULFILLMENT_STATUS: Readonly<Record<string, string>> = {
  unfulfilled: 'Non expédiée',
  partially_shipped: 'Partiellement expédiée',
  shipped: 'Expédiée',
  delivered: 'Livrée',
  returned: 'Retournée',
};

const SHIPMENT_STATUS: Readonly<Record<string, string>> = {
  created: 'En préparation',
  shipped: 'Expédié',
  in_transit: 'En cours d’acheminement',
  delivered: 'Livré',
  returned: 'Retourné',
  canceled: 'Annulé',
};

const DOCUMENT_KIND: Readonly<Record<string, string>> = {
  invoice: 'Facture',
  credit_memo: 'Avoir',
};

const label = (map: Readonly<Record<string, string>>, code: string | null | undefined, fallback: string) =>
  (code && map[code]) || fallback;

export const orderStatusLabel = (code: string | null | undefined) => label(ORDER_STATUS, code, 'En cours');
export const paymentStatusLabel = (code: string | null | undefined) => label(PAYMENT_STATUS, code, 'En cours');
export const fulfillmentStatusLabel = (code: string | null | undefined) =>
  label(FULFILLMENT_STATUS, code, 'En cours');
export const shipmentStatusLabel = (code: string | null | undefined) => label(SHIPMENT_STATUS, code, 'En cours');
export const documentKindLabel = (code: string | null | undefined) => label(DOCUMENT_KIND, code, 'Document');

/** « 2 » from `"2.0000"` (quantities only, never money). */
export function formatQtyLabel(raw: string | null | undefined): string {
  const value = Number.parseFloat(raw ?? '');
  return Number.isFinite(value) ? String(Math.round(value * 1000) / 1000).replace('.', ',') : '0';
}

/**
 * Read a single-use credential from the link fragment (`#t=<token>`), then drop it from the
 * address bar and history at once: it never reaches a server log, a referrer or SSR state.
 */
export function takeLinkToken(): string | null {
  if (typeof window === 'undefined') return null;
  const fragment = window.location.hash;
  if (!fragment) return null;
  history.replaceState(history.state, '', window.location.pathname + window.location.search);
  const params = new URLSearchParams(fragment.slice(1));
  const token = params.get('t')?.trim();
  return token && token.length <= 128 ? token : null;
}

/**
 * Read the link token once rendered, and again whenever a new `#t=` fragment is opened on the
 * same page (a fragment change is a same-document navigation: the component is not recreated).
 */
export function onLinkToken(destroyRef: DestroyRef, handle: (token: string | null) => void): void {
  if (typeof window === 'undefined') return;
  handle(takeLinkToken());
  const listener = () => {
    if (window.location.hash) handle(takeLinkToken());
  };
  window.addEventListener('hashchange', listener);
  destroyRef.onDestroy(() => window.removeEventListener('hashchange', listener));
}

/** French copy of the password rules (`password_policy_violation.rules`). */
const POLICY_RULES: Readonly<Record<string, string>> = {
  too_weak:
    'Choisissez au moins 8 caractères mêlant trois types parmi minuscules, majuscules, chiffres et caractères spéciaux, ou une phrase plus longue (par exemple 11 lettres minuscules).',
  too_long: 'Choisissez un mot de passe de 128 caractères au plus.',
  common_password: 'Ce mot de passe est trop courant. Choisissez-en un autre.',
  contains_email: 'Votre mot de passe ne doit pas contenir votre adresse e-mail.',
};

export function policyMessage(rules: unknown): string {
  const list = Array.isArray(rules) ? rules.filter((r): r is string => typeof r === 'string') : [];
  const messages = list.map((r) => POLICY_RULES[r]).filter((m): m is string => !!m);
  return messages.length > 0 ? messages.join(' ') : POLICY_RULES['too_weak']!;
}

/** French message for a failed invoice or credit-note download (problem already decoded). */
export function downloadErrorMessage(problem: Problem | null): string {
  if (problem?.code === 'pdf_not_ready') {
    return 'Le document est en cours de préparation. Réessayez dans quelques minutes.';
  }
  if (problem?.code === 'network_error') {
    return 'Connexion au serveur impossible. Vérifiez votre connexion, puis réessayez.';
  }
  return 'Le téléchargement n’a pas abouti. Réessayez dans un instant.';
}

/** Download a PDF blob under its document number. */
export function saveBlob(blob: Blob, filename: string): void {
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = filename;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 0);
}

/** One-line postal address. */
export function addressLine(a: Address): string {
  return [
    `${a.first_name} ${a.last_name}`.trim(),
    a.company,
    a.street_line1,
    a.street_line2,
    `${a.postcode} ${a.city}`.trim(),
    a.country_code,
  ].filter((p) => !!p && `${p}`.trim()).join(', ');
}

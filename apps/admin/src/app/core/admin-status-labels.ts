import type {
  AdminProductStockStateDto,
  FulfillmentStatus,
  OrderNextAction,
  OrderStatus,
  PaymentStatus,
} from '@gelyan/sdk-angular';

/**
 * Single French label map of the Admin (README §5.1). API codes never reach the screen: every
 * status goes through this file, which is unit-tested exhaustively against the generated SDK enums.
 */

/** Badge / alert colour families (README §3), always paired with a text label. */
export type AdminStatusFamily = 'todo' | 'info' | 'done' | 'warn' | 'danger' | 'neutral';

export interface AdminStatusLabel {
  readonly label: string;
  readonly family: AdminStatusFamily;
}

export type AdminProductStatus = 'draft' | 'active' | 'archived';
export type AdminProductVisibility = 'catalog_search' | 'catalog' | 'search' | 'not_visible';

export const ORDER_STATUS_LABELS: Readonly<Record<OrderStatus, AdminStatusLabel>> = {
  draft: { label: 'Brouillon', family: 'neutral' },
  pending: { label: 'En attente', family: 'todo' },
  confirmed: { label: 'Confirmée', family: 'info' },
  on_hold: { label: 'Suspendue', family: 'warn' },
  completed: { label: 'Terminée', family: 'done' },
  canceled: { label: 'Annulée', family: 'neutral' },
};

export const PAYMENT_STATUS_LABELS: Readonly<Record<PaymentStatus, AdminStatusLabel>> = {
  unpaid: { label: 'Non payée', family: 'neutral' },
  pending: { label: 'Paiement attendu', family: 'todo' },
  authorized: { label: 'Autorisée', family: 'info' },
  paid: { label: 'Payée', family: 'info' },
  failed: { label: 'Échec du paiement', family: 'danger' },
  partially_refunded: { label: 'Remboursée en partie', family: 'neutral' },
  refunded: { label: 'Remboursée', family: 'neutral' },
};

/** « Virement attendu » replaces « Paiement attendu » when the open attempt is a bank transfer. */
export const BANK_TRANSFER_PENDING_LABEL: AdminStatusLabel = {
  label: 'Virement attendu',
  family: 'todo',
};

export const FULFILLMENT_STATUS_LABELS: Readonly<Record<FulfillmentStatus, AdminStatusLabel>> = {
  unfulfilled: { label: 'Non expédiée', family: 'neutral' },
  partially_shipped: { label: 'Expédiée en partie', family: 'info' },
  shipped: { label: 'Expédiée', family: 'info' },
  delivered: { label: 'Livrée', family: 'info' },
  returned: { label: 'Retournée', family: 'warn' },
};

/** Next action labels for lists (README §5.2); `null` when nothing is shown. */
export const NEXT_ACTION_LABELS: Readonly<Record<OrderNextAction, AdminStatusLabel | null>> = {
  review_refund: { label: 'Vérifier le remboursement', family: 'danger' },
  confirm_bank_transfer: { label: 'Confirmer le virement', family: 'todo' },
  resume_on_hold: { label: 'Suspendue · reprendre', family: 'warn' },
  prepare_shipment: { label: "Préparer l'envoi", family: 'info' },
  complete: null,
  none: null,
};

export const PRODUCT_STATUS_LABELS: Readonly<Record<AdminProductStatus, AdminStatusLabel>> = {
  active: { label: 'En ligne', family: 'info' },
  draft: { label: 'Brouillon', family: 'neutral' },
  archived: { label: 'Archivé', family: 'neutral' },
};

export const PRODUCT_VISIBILITY_LABELS: Readonly<Record<AdminProductVisibility, string>> = {
  catalog_search: 'Catalogue et recherche',
  catalog: 'Catalogue uniquement',
  search: 'Recherche uniquement',
  not_visible: 'Nulle part (lien direct)',
};

export const STOCK_STATE_LABELS: Readonly<Record<AdminProductStockStateDto, AdminStatusLabel>> = {
  in: { label: 'En stock', family: 'info' },
  low: { label: 'Stock bas', family: 'warn' },
  out: { label: 'Rupture', family: 'danger' },
};

const UNKNOWN: AdminStatusLabel = { label: 'Statut inconnu', family: 'neutral' };

function lookup<K extends string>(
  map: Readonly<Record<K, AdminStatusLabel>>,
  code: string,
): AdminStatusLabel {
  return Object.prototype.hasOwnProperty.call(map, code) ? map[code as K] : UNKNOWN;
}

export function orderStatusLabel(code: string): AdminStatusLabel {
  return lookup(ORDER_STATUS_LABELS, code);
}

/** Payment label, specialised for a pending bank transfer (README §5.1). */
export function paymentStatusLabel(code: string, openProviderCode?: string | null): AdminStatusLabel {
  if (code === 'pending' && openProviderCode === 'bank_transfer') {
    return BANK_TRANSFER_PENDING_LABEL;
  }
  return lookup(PAYMENT_STATUS_LABELS, code);
}

export function fulfillmentStatusLabel(code: string): AdminStatusLabel {
  return lookup(FULFILLMENT_STATUS_LABELS, code);
}

export function productStatusLabel(code: string): AdminStatusLabel {
  return lookup(PRODUCT_STATUS_LABELS, code);
}

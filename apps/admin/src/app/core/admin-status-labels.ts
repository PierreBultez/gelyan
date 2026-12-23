import type {
  AdminSearchReindexStateDto,
  AdminProductStockStateDto,
  CatalogImportSeverityDto,
  CatalogImportStatusDto,
  FulfillmentStatus,
  OrderNextAction,
  OrderPaymentStatus,
  OrderStatus,
  OssAlertLevelDto,
  PaymentRefundStatus,
  PaymentStatus,
  ProductCompletenessIssueDto,
  ProductTypeDto,
  SearchServiceStatusDto,
  ShipmentLabelFormatDto,
  ShipmentLabelStatusDto,
  ShipmentStatusDto,
  StripeServiceModeDto,
  SwatchDisplayModeDto,
  WorkerServiceStatusDto,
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
  issue_invoice: { label: 'Émettre la facture', family: 'info' },
  prepare_shipment: { label: "Préparer l'envoi", family: 'info' },
  complete: null,
  none: null,
};

/**
 * Primary-action wording of the order detail « Prochaine étape » banner, driven by the
 * server-computed `next_action` (spec §1.4).
 */
export const NEXT_ACTION_BANNER_LABELS: Readonly<Record<OrderNextAction, string>> = {
  review_refund: 'Examiner le remboursement',
  confirm_bank_transfer: 'Confirmer la réception du virement',
  resume_on_hold: 'Lever la suspension',
  issue_invoice: 'Émettre la facture',
  prepare_shipment: "Préparer l'expédition",
  complete: 'Marquer la commande terminée',
  none: 'Aucune action en attente',
};

/** Shipment status badges (spec §2.1): text + colour, never the raw code. */
export const SHIPMENT_STATUS_LABELS: Readonly<Record<ShipmentStatusDto, AdminStatusLabel>> = {
  created: { label: 'Créée', family: 'neutral' },
  shipped: { label: 'Expédiée', family: 'info' },
  in_transit: { label: 'En transit', family: 'info' },
  delivered: { label: 'Livrée', family: 'done' },
  returned: { label: 'Retournée', family: 'warn' },
  canceled: { label: 'Annulée', family: 'neutral' },
};

/** Factur-X PDF availability badge (spec §9.1 `pdf_ready`). */
export const PDF_READINESS_LABELS: Readonly<Record<'ready' | 'pending', AdminStatusLabel>> = {
  ready: { label: 'PDF Factur-X prêt', family: 'done' },
  pending: { label: 'PDF en cours de génération', family: 'todo' },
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
  not_visible: 'Uniquement via le produit parent',
};

export const PRODUCT_TYPE_LABELS: Readonly<Record<ProductTypeDto, AdminStatusLabel>> = {
  simple: { label: 'Simple', family: 'neutral' },
  configurable: { label: 'Configurable', family: 'info' },
  virtual: { label: 'Virtuel', family: 'neutral' },
};

export const PRODUCT_TYPE_FULL_LABELS: Readonly<Record<ProductTypeDto, string>> = {
  simple: 'Produit simple',
  configurable: 'Produit configurable',
  virtual: 'Produit virtuel',
};

export const SWATCH_DISPLAY_MODE_LABELS: Readonly<Record<SwatchDisplayModeDto, string>> = {
  dropdown: 'Liste déroulante',
  text_swatch: 'Pastilles texte',
  visual_swatch: 'Pastilles visuelles',
};

export const STOCK_STATE_LABELS: Readonly<Record<AdminProductStockStateDto, AdminStatusLabel>> = {
  in: { label: 'En stock', family: 'info' },
  low: { label: 'Stock bas', family: 'warn' },
  out: { label: 'Rupture', family: 'danger' },
};

export const COMPLETENESS_LABELS: Readonly<Record<ProductCompletenessIssueDto, string>> = {
  missing_image: 'Image manquante',
  missing_gpsr_manufacturer: 'Fabricant à renseigner',
  missing_category: 'Catégorie manquante',
  missing_required_attribute: 'Caractéristique obligatoire manquante',
  missing_active_variants: 'Aucune variante en ligne',
};

export const OSS_ALERT_LABELS: Readonly<Record<OssAlertLevelDto, AdminStatusLabel>> = {
  none: { label: 'Sous le seuil', family: 'neutral' },
  warning80: { label: 'Seuil bientôt atteint', family: 'warn' },
  exceeded100: { label: 'Seuil dépassé', family: 'danger' },
};

/** Pick-up point carrier connection status badges in Admin settings (P1.4b). */
export const PICKUP_CARRIER_STATUS_LABELS: Readonly<Record<string, AdminStatusLabel>> = {
  disabled: { label: 'Désactivé', family: 'neutral' },
  missing_credentials: { label: 'Identifiants manquants', family: 'warn' },
  invalid_credentials: { label: 'Identifiants invalides', family: 'danger' },
  credentials_refused: { label: 'Identifiants refusés', family: 'danger' },
  missing_product_code: { label: 'Code produit manquant', family: 'warn' },
  product_code_refused: { label: 'Code produit refusé', family: 'danger' },
  request_refused: { label: 'Recherche refusée', family: 'danger' },
  network_disabled: { label: 'Appels désactivés', family: 'neutral' },
  ready: { label: 'Prêt', family: 'done' },
  unavailable: { label: 'Indisponible', family: 'warn' },
};

/** Pick-up point re-verification badges on order & shipment details (P1.4b). */
export const PICKUP_VERIFICATION_LABELS: Readonly<Record<'verified' | 'unverified', AdminStatusLabel>> = {
  verified: { label: 'Point vérifié', family: 'done' },
  unverified: { label: 'Point non revérifié', family: 'warn' },
};

export function pickupCarrierStatusLabel(code: string): AdminStatusLabel {
  return lookup(PICKUP_CARRIER_STATUS_LABELS, code);
}

export function customerTaxClassLabel(code: string, name: string): string {
  if (code === 'customer_retail') return 'Particuliers';
  if (code === 'customer_b2b') return 'Professionnels';
  return name;
}

export const SEARCH_SERVICE_LABELS: Readonly<Record<SearchServiceStatusDto, AdminStatusLabel>> = {
  ok: { label: 'Opérationnelle', family: 'done' },
  lagging: { label: 'En retard', family: 'warn' },
  down: { label: 'Indisponible', family: 'danger' },
};

export const WORKER_SERVICE_LABELS: Readonly<Record<WorkerServiceStatusDto, AdminStatusLabel>> = {
  ok: { label: 'Opérationnelles', family: 'done' },
  starting: { label: 'Démarrage', family: 'info' },
  stalled: { label: 'À l’arrêt', family: 'danger' },
  disabled: { label: 'Désactivées', family: 'neutral' },
};

export const STRIPE_MODE_LABELS: Readonly<Record<StripeServiceModeDto, AdminStatusLabel>> = {
  disabled: { label: 'Désactivé', family: 'neutral' },
  test: { label: 'Mode test', family: 'info' },
  live: { label: 'Actif', family: 'done' },
  mixed: { label: 'Test et production', family: 'warn' },
  unavailable: { label: 'Indisponible', family: 'danger' },
};

export const PAYMENT_ATTEMPT_LABELS: Readonly<Record<OrderPaymentStatus, AdminStatusLabel>> = {
  pending: { label: 'En attente', family: 'todo' },
  authorized: { label: 'Autorisé', family: 'info' },
  captured: { label: 'Encaissé', family: 'done' },
  partially_refunded: { label: 'Remboursé en partie', family: 'neutral' },
  refunded: { label: 'Remboursé', family: 'neutral' },
  failed: { label: 'Échec', family: 'danger' },
  voided: { label: 'Annulé', family: 'neutral' },
};

/** `payment_refunds` status badges (spec §9.1): « Remboursé », « En attente », « Échec ». */
export const REFUND_STATUS_LABELS: Readonly<Record<PaymentRefundStatus, AdminStatusLabel>> = {
  pending: { label: 'En attente', family: 'todo' },
  succeeded: { label: 'Remboursé', family: 'done' },
  failed: { label: 'Échec', family: 'danger' },
};

export function refundStatusLabel(code: PaymentRefundStatus): AdminStatusLabel {
  return lookup(REFUND_STATUS_LABELS, code);
}

const CARRIER_LABELS = new Map([
  ['standard', 'Livraison standard'],
  ['colissimo', 'Colissimo'],
  ['chronopost', 'Chronopost'],
  ['mondial_relay', 'Mondial Relay'],
  ['dhl', 'DHL'],
  ['ups', 'UPS'],
  ['fedex', 'FedEx'],
  ['autre', 'Autre transporteur'],
]);

export function shippingCarrierLabel(code: string): string {
  const words = code.replace(/[_-]+/g, ' ').trim();
  return CARRIER_LABELS.get(code) ?? (words ? words[0].toLocaleUpperCase('fr-FR') + words.slice(1) : 'Autre transporteur');
}

export function shippingCarrierOptions(...codes: (string | null | undefined)[]): string[] {
  return [...new Set([...codes.filter((code): code is string => !!code), ...CARRIER_LABELS.keys()])];
}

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

export function shipmentStatusLabel(code: string): AdminStatusLabel {
  return lookup(SHIPMENT_STATUS_LABELS, code);
}

/** PDF availability badge from the boolean `pdf_ready` flag. */
export function pdfReadinessLabel(ready: boolean): AdminStatusLabel {
  return ready ? PDF_READINESS_LABELS.ready : PDF_READINESS_LABELS.pending;
}

export function productStatusLabel(code: string): AdminStatusLabel {
  return lookup(PRODUCT_STATUS_LABELS, code);
}

export function productTypeLabel(code: string): AdminStatusLabel {
  return lookup(PRODUCT_TYPE_LABELS, code);
}

export function productTypeFullLabel(code: string): string {
  return Object.prototype.hasOwnProperty.call(PRODUCT_TYPE_FULL_LABELS, code)
    ? PRODUCT_TYPE_FULL_LABELS[code as ProductTypeDto]
    : 'Produit';
}

export function swatchDisplayModeLabel(code: string): string {
  return Object.prototype.hasOwnProperty.call(SWATCH_DISPLAY_MODE_LABELS, code)
    ? SWATCH_DISPLAY_MODE_LABELS[code as SwatchDisplayModeDto]
    : 'Liste déroulante';
}

export function frenchCatalogLabel(labels: unknown, fallback: string): string {
  if (labels && typeof labels === 'object') {
    const translations = labels as Record<string, unknown>;
    for (const locale of ['fr-FR', 'fr']) {
      const label = translations[locale];
      if (typeof label === 'string' && label.trim()) return label;
    }
  }
  return fallback;
}

export const ATTRIBUTE_TYPE_LABELS: Readonly<Record<string, string>> = {
  select: 'Liste',
  multiselect: 'Liste à choix multiples',
  text: 'Texte',
  textarea: 'Texte long',
  integer: 'Nombre entier',
  decimal: 'Nombre décimal',
  boolean: 'Oui / Non',
  date: 'Date',
};

const PRODUCT_TAX_CLASS_LABELS: Readonly<Record<string, string>> = {
  product_standard: 'Taux normal',
  product_reduced_10: 'Taux intermédiaire',
  product_reduced_5_5: 'Taux réduit',
  product_super_reduced_2_1: 'Taux particulier',
  product_exempt: 'Exonéré',
};

export function productTaxClassLabel(code: string, name: string): string {
  return PRODUCT_TAX_CLASS_LABELS[code] ?? name;
}

// ============================================================================
// P1.3a / P1.3e — E-mails transactionnels. L'état combine trois faits distincts : remise au
// transport, résultat distant et décision. Aucun état ne prouve une lecture.
// ============================================================================

/** Delivery states of a message (API codes never reach the screen raw). */
export type AdminMailState =
  | 'waiting'
  | 'sending'
  | 'relayed'
  | 'captured'
  | 'accepted'
  | 'sent'
  | 'delayed'
  | 'delivered'
  | 'bounced'
  | 'complained'
  | 'blocked'
  | 'cancelled'
  | 'failed'
  | 'to_check';

export const MAIL_STATE_LABELS: Readonly<Record<AdminMailState, AdminStatusLabel>> = {
  waiting: { label: 'En attente d’envoi', family: 'todo' },
  sending: { label: 'Remise en cours', family: 'info' },
  relayed: { label: 'Remis au serveur d’envoi', family: 'done' },
  captured: { label: 'Simulation (capture, aucun envoi externe)', family: 'neutral' },
  accepted: { label: 'Accepté par KulaMail', family: 'info' },
  sent: { label: 'Envoyé par KulaMail', family: 'info' },
  delayed: { label: 'Livraison retardée', family: 'warn' },
  delivered: { label: 'Accepté par la messagerie destinataire', family: 'done' },
  bounced: { label: 'Rejeté par la messagerie', family: 'danger' },
  complained: { label: 'Signalé comme indésirable', family: 'danger' },
  blocked: { label: 'Envoi bloqué', family: 'danger' },
  cancelled: { label: 'Envoi annulé chez KulaMail', family: 'warn' },
  failed: { label: 'Échec d’envoi', family: 'danger' },
  to_check: { label: 'À vérifier', family: 'warn' },
};

export const MAIL_STATE_OPTIONS: readonly { value: AdminMailState; label: string }[] = (
  Object.keys(MAIL_STATE_LABELS) as AdminMailState[]
).map((value) => ({ value, label: MAIL_STATE_LABELS[value].label }));

export function isMailState(value: string | null | undefined): value is AdminMailState {
  return !!value && Object.hasOwn(MAIL_STATE_LABELS, value);
}

/** `simulated`: a KulaMail test space reports the same states without delivering anything. */
export function mailStateLabel(state: string | null | undefined, simulated = false): AdminStatusLabel {
  const label = lookup(MAIL_STATE_LABELS, state ?? 'waiting');
  return simulated ? { ...label, label: `${label.label} · simulation` } : label;
}

/** Motif assaini d'un rejet : seule la nature du refus est conservée. */
const MAIL_STATE_REASON_LABELS: Readonly<Record<string, string>> = {
  transient: 'Refus temporaire (boîte pleine ou serveur indisponible)',
  permanent: 'Refus définitif (adresse ou domaine inexistant)',
  blocked: 'Refus par la politique du serveur destinataire',
};

export function mailStateReasonLabel(reason: string | null | undefined): string | null {
  if (!reason) return null;
  return MAIL_STATE_REASON_LABELS[reason] ?? 'Motif non précisé';
}

/** Transport handoff alone, where no remote result is available. */
export function mailOutboxStatusLabel(
  status: string,
  transportCode: string | null | undefined,
): AdminStatusLabel {
  switch (status) {
    case 'pending':
    case 'in_progress':
      return MAIL_STATE_LABELS.waiting;
    case 'sent':
      return transportCode === 'capture'
        ? MAIL_STATE_LABELS.captured
        : transportCode === 'kulamail'
          ? MAIL_STATE_LABELS.accepted
          : MAIL_STATE_LABELS.relayed;
    case 'uncertain':
      return MAIL_STATE_LABELS.to_check;
    default:
      return status === 'sending' || status === 'failed' ? MAIL_STATE_LABELS[status] : UNKNOWN;
  }
}

const MAIL_FACT_LABELS: Readonly<Record<string, Readonly<Record<string, string>>>> = {
  gelyan: {
    created: 'Message préparé',
    captured: 'Simulation locale, aucun envoi externe',
    relayed: 'Remis au serveur d’envoi',
    to_check: 'Issue de l’envoi inconnue',
    failed: 'Échec d’envoi',
    retry_planned: 'Échec temporaire, nouvelle tentative prévue',
  },
  provider: {
    suppressed: 'Envoi bloqué par KulaMail',
    failed: 'Échec signalé par KulaMail',
  },
  operator: {
    retry: 'Relance demandée',
    new_request: 'Nouvel envoi demandé après vérification',
    close: 'Alerte clôturée',
    handed_over: 'Remis au client par un autre moyen',
  },
};

const MAIL_DECISION_LABELS: Readonly<Record<string, string>> = {
  not_received_by_provider: 'Absence confirmée dans l’interface KulaMail',
  confirmed_at_provider: 'Envoi constaté dans l’interface KulaMail',
  handled_otherwise: 'Traité autrement',
};

export const RECEIPT_CHANNEL_LABELS: Readonly<Record<string, string>> = {
  email: 'E-mail envoyé hors Gelyan',
  post: 'Courrier postal',
  in_person: 'Remise en main propre',
  other: 'Autre support durable',
};

export interface MailFactLabel {
  readonly label: string;
  readonly detail: string | null;
}

/** One line of the delivery history: what happened, according to whom. */
export function mailFactLabel(fact: {
  source: string;
  code: string;
  detail?: string | null;
}): MailFactLabel {
  const label =
    MAIL_FACT_LABELS[fact.source]?.[fact.code] ??
    (fact.source === 'provider' && isMailState(fact.code)
      ? MAIL_STATE_LABELS[fact.code].label
      : 'Événement consigné');
  if (!fact.detail) return { label, detail: null };
  const detail =
    fact.source === 'gelyan'
      ? mailFailureCodeLabel(fact.detail)
      : fact.source === 'provider'
        ? mailStateReasonLabel(fact.detail)
        : (MAIL_DECISION_LABELS[fact.detail] ?? RECEIPT_CHANNEL_LABELS[fact.detail] ?? null);
  return { label, detail };
}

const MAIL_CHECK_LABELS: Readonly<Record<string, string>> = {
  found: 'Statut relevé chez KulaMail',
  no_match: 'Message introuvable chez KulaMail',
  several_matches: 'Plusieurs messages correspondent : vérification manuelle nécessaire',
};

export function mailCheckLabel(code: string | null | undefined): string | null {
  if (!code) return null;
  return MAIL_CHECK_LABELS[code] ?? mailFailureCodeLabel(code);
}

export const MAIL_TEMPLATE_LABELS: Readonly<Record<string, string>> = {
  order_confirmation: 'Confirmation de commande',
  invoice: 'Facture (PDF scellé)',
  shipment_tracking: 'Avis d’expédition',
  guest_tracking_link: 'Lien de suivi invité',
  password_reset: 'Réinitialisation du mot de passe',
  withdrawal_acknowledgment: 'Accusé de rétractation',
  email_verification: 'Confirmation de l’adresse du compte',
  account_exists: 'Avis « compte déjà existant »',
  email_change_verification: 'Confirmation de la nouvelle adresse e-mail',
  email_change_notice: 'Avis de changement d’adresse (ancienne adresse)',
  password_changed: 'Avis de mot de passe modifié',
  contact_message: 'Message de contact',
};

/** Every message the queue shows can be filtered (privacy messages stay in the RGPD file). */
export const MAIL_TEMPLATE_OPTIONS: readonly { value: string; label: string }[] = Object.entries(
  MAIL_TEMPLATE_LABELS,
).map(([value, label]) => ({ value, label }));

/** Absents de la file d’envoi : visibles seulement dans le dossier RGPD. */
const PRIVACY_TEMPLATE_LABELS: Readonly<Record<string, string>> = {
  privacy_verification: 'Lien de confirmation RGPD',
  privacy_export_ready: 'Export RGPD disponible',
  privacy_response: 'Réponse ou avis RGPD',
};

export function mailTemplateLabel(code: string): string {
  return MAIL_TEMPLATE_LABELS[code] ?? PRIVACY_TEMPLATE_LABELS[code] ?? 'Message transactionnel';
}

export const MAIL_RECIPIENT_ROLE_LABELS: Readonly<Record<string, string>> = {
  order_contact: 'Contact de la commande',
  declared_guest: 'Invité déclaré',
  account_holder: 'Titulaire du compte',
  merchant_contact: 'Contact du commerçant',
};

export function mailRecipientRoleLabel(code: string): string {
  return MAIL_RECIPIENT_ROLE_LABELS[code] ?? 'Destinataire';
}

export function mailTransportLabel(code: string | null | undefined): string {
  if (!code) return 'Pas encore choisi';
  if (code === 'capture') return 'Simulation (capture locale)';
  if (code === 'smtp') return 'Serveur SMTP';
  if (code === 'kulamail') return 'KulaMail (API HTTPS)';
  return 'Module d’envoi installé';
}

export const MAIL_CONTEXT_KIND_LABELS: Readonly<Record<string, string>> = {
  order: 'Commande',
  invoice: 'Facture',
  shipment: 'Expédition',
  withdrawal: 'Rétractation',
  contact: 'Message de contact',
};

export function mailContextLabel(context: {
  kind: string;
  reference?: string | null;
}): string {
  const kind = MAIL_CONTEXT_KIND_LABELS[context.kind] ?? 'Document';
  if (context.reference) return `${kind} ${context.reference}`;
  return context.kind === 'withdrawal' ? kind : `${kind} (référence effacée)`;
}

export const MAIL_FAILURE_CATEGORY_LABELS: Readonly<Record<string, string>> = {
  transient: 'Erreur temporaire',
  permanent: 'Erreur définitive',
  uncertain: 'Issue incertaine (peut-être reçu)',
};

export function mailFailureCategoryLabel(code: string | null | undefined): string | null {
  if (!code) return null;
  return MAIL_FAILURE_CATEGORY_LABELS[code] ?? 'Erreur d’envoi';
}

/** Réponses de KulaMail, partagées par la file d'envoi et les réglages. */
export const KULAMAIL_CODE_LABELS: Readonly<Record<string, string>> = {
  kulamail_account_key: 'Cette clé est rattachée au compte. Créez une clé dans un seul espace.',
  kulamail_account_suspended: 'Compte KulaMail suspendu',
  kulamail_attachment_refused: 'Pièce jointe refusée par KulaMail',
  kulamail_attachment_too_large: 'Pièces jointes trop volumineuses pour KulaMail',
  kulamail_connect_failed: 'Connexion à KulaMail impossible',
  kulamail_connection_lost: 'Connexion à KulaMail interrompue',
  kulamail_content_too_large: 'Message trop volumineux pour KulaMail',
  kulamail_domain_not_verified: 'Domaine d’expédition non vérifié chez KulaMail',
  kulamail_forbidden: 'Opération refusée par KulaMail',
  kulamail_full_key_required: 'Cette clé n’a pas les droits étendus.',
  kulamail_invalid_key: 'Clé KulaMail refusée',
  kulamail_invalid_recipient: 'Adresse du destinataire refusée par KulaMail',
  kulamail_invalid_sender: 'Adresse d’expédition refusée par KulaMail',
  kulamail_mode_mismatch: 'La clé appartient à un espace de l’autre mode (test ou production).',
  kulamail_not_connected: 'Aucune connexion KulaMail active pour cette boutique',
  kulamail_not_found: 'Message introuvable chez KulaMail',
  kulamail_quota_exceeded: 'Quota d’envoi KulaMail épuisé',
  kulamail_rate_limited: 'KulaMail demande de patienter avant un nouvel envoi',
  kulamail_rejected: 'Message refusé par KulaMail',
  kulamail_replay_expired: 'Trop tard pour répéter la même demande sans risque de doublon',
  kulamail_request_changed: 'Le message a changé depuis la première demande',
  kulamail_response_mismatch: 'Réponse de KulaMail incohérente avec la demande',
  kulamail_send_key_too_broad: 'Utilisez une clé limitée à l’envoi pour cet usage.',
  kulamail_server_error: 'Erreur temporaire de KulaMail',
  kulamail_space_mismatch: 'Cette clé appartient à un autre espace que la connexion.',
  kulamail_suppressed: 'Adresse bloquée chez KulaMail',
  kulamail_timeout: 'KulaMail n’a pas répondu à temps',
  kulamail_unexpected_status: 'Réponse inattendue de KulaMail',
  kulamail_unreachable: 'KulaMail n’a pas répondu. Rien n’a été modifié.',
  kulamail_unreadable_response: 'Réponse de KulaMail illisible',
};

/** Codes d'échec bornés renvoyés par l'API (jamais de texte libre du serveur SMTP). */
export const MAIL_FAILURE_CODE_LABELS: Readonly<Record<string, string>> = {
  config_invalid: 'Réglages d’envoi invalides',
  config_unavailable: 'Réglages d’envoi indisponibles',
  invalid_mail_config: 'Réglages d’envoi invalides',
  transport_unavailable: 'Module d’envoi indisponible',
  route_mismatch: 'Serveur d’envoi modifié pendant l’envoi',
  restored_from_backup: 'Boutique restaurée depuis une sauvegarde : vérifiez si ce message est déjà parti',
  database_copy: 'Envoi neutralisé dans cette copie de la base',
  relay_not_local: 'Envoi externe bloqué : ce serveur utilise le KulaMail simulé',
  relay_changed: 'Serveur d’envoi modifié depuis l’issue incertaine',
  scope_mismatch: 'Boutique incohérente',
  smtp_auth_failed: 'Identifiants SMTP refusés',
  smtp_client_error: 'Erreur du client SMTP',
  smtp_connect_failed: 'Connexion au serveur SMTP impossible',
  smtp_connection_lost: 'Connexion SMTP interrompue',
  smtp_outcome_unknown: 'Réponse du serveur SMTP inconnue',
  smtp_rejected: 'Message refusé par le serveur SMTP',
  smtp_starttls_unavailable: 'Chiffrement STARTTLS non proposé',
  smtp_timeout_after_data: 'Délai dépassé après la transmission',
  smtp_timeout_before_data: 'Délai dépassé avant la transmission',
  smtp_tls_failed: 'Échec de la connexion chiffrée',
  smtp_unexpected_reply: 'Réponse SMTP inattendue',
  send_deadline_exceeded: 'Délai d’envoi dépassé',
  invalid_message: 'Message invalide',
  invalid_recipient: 'Adresse du destinataire invalide',
  invalid_reply_to: 'Adresse de réponse invalide',
  invalid_sender: 'Adresse d’expédition invalide',
  invalid_attachment_type: 'Type de pièce jointe refusé',
  attachment_integrity: 'Pièce jointe altérée (empreinte différente)',
  attachment_invalid: 'Pièce jointe invalide',
  attachment_missing: 'Pièce jointe introuvable',
  attachment_unavailable: 'Pièce jointe momentanément indisponible',
  pdf_not_ready: 'PDF pas encore scellé',
  entitlement_revoked: 'Destinataire plus autorisé (données effacées)',
  recipient_mismatch: 'Destinataire différent de la commande',
  recipient_erased: 'Adresse du destinataire effacée',
  link_expired: 'Lien expiré, utilisé ou remplacé : plus rien à envoyer',
  source_missing: 'Compte ou commande introuvable (effacé ou archivé)',
  key_rotated: 'Lien émis avec une ancienne clé maître : le client doit en demander un nouveau',
  invalid_payload: 'Message incomplet',
  link_invalid: 'Adresse de la boutique invalide pour le lien',
  render_failed: 'Mise en forme du message impossible',
  retries_exhausted: 'Nombre maximal de tentatives atteint',
  lease_budget_exhausted: 'Tentatives interrompues trop souvent',
  worker_interrupted_after_handoff: 'Envoi interrompu après la remise au serveur',
  invalid_job_payload: 'Tâche d’envoi invalide',
  internal_error: 'Erreur interne',
  ...KULAMAIL_CODE_LABELS,
};

export function mailFailureCodeLabel(code: string | null | undefined): string | null {
  if (!code) return null;
  return MAIL_FAILURE_CODE_LABELS[code] ?? 'Erreur d’envoi';
}

export const MAIL_HEALTH_LABELS: Readonly<Record<string, AdminStatusLabel>> = {
  ok: { label: 'Envois normaux', family: 'done' },
  degraded: { label: 'Envois ralentis', family: 'warn' },
  outage: { label: 'Envois interrompus', family: 'danger' },
};

export function mailHealthLabel(code: string): AdminStatusLabel {
  return lookup(MAIL_HEALTH_LABELS, code);
}

export const WITHDRAWAL_STATUS_LABELS: Readonly<Record<string, AdminStatusLabel>> = {
  submitted: { label: 'Déposée', family: 'neutral' },
  matched: { label: 'Rapprochée', family: 'info' },
  approved: { label: 'Acceptée', family: 'done' },
  rejected: { label: 'Refusée', family: 'danger' },
  completed: { label: 'Terminée', family: 'done' },
};

export function withdrawalStatusLabel(status: string): AdminStatusLabel {
  return lookup(WITHDRAWAL_STATUS_LABELS, status);
}

export const WITHDRAWAL_REVIEW_LABELS: Readonly<Record<string, string>> = {
  mixed_basket: 'Panier mixte. Vérifier chaque article.',
  sale_exclusion: 'Exclusion déclarée à la vente. Vérifier qu’elle s’applique.',
  unknown_exclusions: 'Exclusions à la vente à vérifier.',
  missing_information: 'Information sur la rétractation à vérifier. Échéance prolongée à titre indicatif.',
  missing_delivery: 'Date de réception incomplète. Vérifier les livraisons.',
  non_working_day: 'Échéance reportée au jour ouvrable suivant.',
  after_deadline: 'Dépôt après l’échéance indicative.',
  shipping_refund_pending: 'Vérifier le remboursement des frais de livraison standard.',
  before_delivery: 'Dépôt avant la réception de tous les articles.',
};

export const WITHDRAWAL_ACTION_LABELS: Readonly<Record<string, string>> = {
  evidence: 'Tentative de rapprochement',
  match: 'Rapprochement',
  decision: 'Décision',
  complete: 'Clôture',
};

// ---------------------------------------------------------------------------
// P1.3c — privacy rights and restricted archive
// ---------------------------------------------------------------------------

export const PRIVACY_STATUS_LABELS: Readonly<Record<string, AdminStatusLabel>> = {
  received: { label: 'À vérifier', family: 'todo' },
  verified: { label: 'Identité vérifiée', family: 'info' },
  fulfilled: { label: 'Traitée', family: 'done' },
  partially_fulfilled: { label: 'Traitée en partie', family: 'done' },
  refused: { label: 'Refusée', family: 'danger' },
};

export function privacyStatusLabel(status: string): AdminStatusLabel {
  return lookup(PRIVACY_STATUS_LABELS, status);
}

export const PRIVACY_RIGHT_LABELS: Readonly<Record<string, string>> = {
  access: 'Accès',
  portability: 'Portabilité',
  erasure: 'Effacement',
};

export function privacyRightsLabel(rights: readonly string[]): string {
  return rights.map((right) => PRIVACY_RIGHT_LABELS[right] ?? 'Autre demande').join(', ');
}

export const PRIVACY_IDENTITY_LABELS: Readonly<Record<string, AdminStatusLabel>> = {
  pending: { label: 'Rapprochement en attente', family: 'neutral' },
  matched: { label: 'Données identifiées', family: 'done' },
  ambiguous: { label: 'Rapprochement à arbitrer', family: 'warn' },
  unlinked: { label: 'Aucune donnée trouvée', family: 'neutral' },
};

export function privacyIdentityLabel(status: string): AdminStatusLabel {
  return lookup(PRIVACY_IDENTITY_LABELS, status);
}

export const PRIVACY_ORIGIN_LABELS: Readonly<Record<string, string>> = {
  storefront: 'Formulaire de la boutique',
  assisted: 'Saisie assistée',
};

export const PRIVACY_RECORD_TYPE_LABELS: Readonly<Record<string, string>> = {
  customer: 'Compte client',
  cart: 'Panier invité',
  order: 'Commande',
  withdrawal: 'Dossier de rétractation',
  invoice: 'Facture',
  credit_memo: 'Avoir',
  privacy_request: 'Demande RGPD',
};

export const PRIVACY_BASIS_LABELS: Readonly<Record<string, string>> = {
  account_email: 'Adresse du compte',
  account_order: 'Commande du compte',
  email_and_name: 'Adresse et nom identiques',
  email_and_reference: 'Adresse et numéro de commande',
  email_only: 'Adresse seule (partagée possible)',
  handler: 'Ajout manuel',
};

export const PRIVACY_DECISION_LABELS: Readonly<Record<string, AdminStatusLabel>> = {
  included: { label: 'Inclus', family: 'done' },
  excluded: { label: 'Exclu', family: 'neutral' },
  pending: { label: 'À arbitrer', family: 'warn' },
};

export function privacyDecisionLabel(decision: string): AdminStatusLabel {
  return lookup(PRIVACY_DECISION_LABELS, decision);
}

export const PRIVACY_OUTCOME_LABELS: Readonly<Record<string, string>> = {
  fulfilled: 'Demande satisfaite',
  partially_fulfilled: 'Demande satisfaite en partie',
  refused: 'Refus motivé',
};

export const PRIVACY_MESSAGE_LABELS: Readonly<Record<string, string>> = {
  extension: 'Prolongation du délai',
  export_ready: 'Export disponible',
  response: 'Réponse finale',
};

export const PRIVACY_EXPORT_SCOPE_LABELS: Readonly<Record<string, string>> = {
  access: 'Accès',
  portability: 'Portabilité',
  access_and_portability: 'Accès et portabilité',
};

export const PRIVACY_NOTICE_LABELS: Readonly<Record<string, string>> = {
  notified: 'Destinataire informé',
  not_required: 'Information non nécessaire',
  impossible: 'Information impossible ou disproportionnée',
};

export const PRIVACY_AUDIT_LABELS: Readonly<Record<string, string>> = {
  request_received: 'Demande reçue',
  request_filed_assisted: 'Demande saisie pour le compte de la personne',
  request_viewed: 'Fiche consultée',
  verification_resent: 'Nouveau lien de confirmation envoyé',
  verified_by_email_link: 'Identité confirmée par lien',
  verified_assisted: 'Identité vérifiée par l’équipe',
  reply_address_verified: 'Adresse de remise vérifiée',
  record_included: 'Donnée incluse',
  record_excluded: 'Donnée exclue',
  record_linked: 'Donnée rattachée',
  subject_data_read: 'Données lues pour l’export',
  export_prepared: 'Export préparé',
  export_downloaded: 'Export téléchargé',
  erasure_executed: 'Effacement exécuté',
  deadline_extended: 'Délai prolongé',
  extension_notice_handed_over: 'Avis de prolongation remis par un autre moyen',
  message_retried: 'Message renvoyé',
  recipient_notice_recorded: 'Suivi des destinataires consigné',
  request_closed: 'Demande clôturée',
  archive_read: 'Lecture de l’archive restreinte',
  archive_document_read: 'Pièce comptable archivée consultée',
  archive_operation: 'Opération autorisée sur une commande archivée',
  archive_exception_opened: 'Accès temporaire ouvert',
  archive_exception_closed: 'Accès temporaire fermé',
  hold_placed: 'Gel de suppression posé',
  hold_released: 'Gel de suppression levé',
  retention_policy_updated: 'Durée de conservation modifiée',
  grant_created: 'Habilitation accordée',
  grant_revoked: 'Habilitation retirée',
};

export function privacyAuditLabel(action: string): string {
  return PRIVACY_AUDIT_LABELS[action] ?? 'Action consignée';
}

export const ARCHIVE_EXCEPTION_PURPOSE_LABELS: Readonly<Record<string, string>> = {
  open_payment: 'Paiement en cours',
  open_delivery: 'Livraison en cours',
  open_refund: 'Remboursement en cours',
  document_sealing: 'Scellement d’une pièce comptable',
  dispute: 'Litige',
};

export const RETENTION_CASE_LABELS: Readonly<Record<string, string>> = {
  withdrawal_decided: 'Dossiers de rétractation décidés',
  withdrawal_unidentified: 'Rétractations non rapprochées',
  privacy_request: 'Demandes RGPD clôturées',
};

export const RETENTION_GROUND_LABELS: Readonly<Record<string, string>> = {
  accounting_and_contract_evidence: 'Preuve comptable et contractuelle',
  accounting_evidence: 'Pièce comptable',
  withdrawal_evidence: 'Preuve de la rétractation',
};

export const DISPOSAL_HEALTH_LABELS: Readonly<Record<string, string>> = {
  due_orders: 'Commandes à anonymiser',
  due_documents: 'Pièces comptables à anonymiser',
  due_withdrawals: 'Dossiers de rétractation à supprimer',
  due_privacy_requests: 'Demandes RGPD à supprimer',
  expired_exports_pending: 'Exports expirés à supprimer',
  export_delete_failures: 'Suppressions d’export en échec',
  facturx_purge_pending: 'Fichiers Factur-X restant à supprimer',
  held: 'Éléments gelés',
  holds_to_review: 'Gels à réexaminer',
  restricted_orders: 'Commandes en archive restreinte',
  open_exceptions: 'Accès temporaires ouverts',
  overdue_requests: 'Demandes en retard',
  journal_entries: 'Entrées du journal d’effacement',
};

/** Customer account state (P1.4a « Clients »). */
export function customerAccountLabel(isActive: boolean, isVerified: boolean): AdminStatusLabel {
  if (!isActive) return { label: 'Désactivé', family: 'danger' };
  if (!isVerified) return { label: 'Adresse non confirmée', family: 'todo' };
  return { label: 'Actif', family: 'done' };
}

export type AdminCustomerAction =
  | 'send_password_reset'
  | 'resend_verification'
  | 'deactivate'
  | 'reactivate'
  | 'revoke_sessions';

/** Confirmation copy of each account action: what happens, and whether it can be undone. */
export const CUSTOMER_ACTION_COPY: Readonly<Record<AdminCustomerAction, {
  label: string;
  title: string;
  message: string;
  confirm: string;
  done: string;
  destructive: boolean;
}>> = {
  send_password_reset: {
    label: 'Envoyer un lien de réinitialisation',
    title: 'Envoyer un lien de réinitialisation ?',
    message: 'Le client reçoit un e-mail pour choisir un nouveau mot de passe. Son mot de passe actuel reste valable tant qu’il n’utilise pas le lien. L’action est tracée à votre nom.',
    confirm: 'Envoyer le lien',
    done: 'Lien de réinitialisation envoyé.',
    destructive: false,
  },
  resend_verification: {
    label: 'Renvoyer la confirmation d’adresse',
    title: 'Renvoyer l’e-mail de confirmation ?',
    message: 'Le client reçoit un nouveau lien pour confirmer son adresse e-mail. L’ancien lien cesse de fonctionner. L’action est tracée à votre nom.',
    confirm: 'Renvoyer',
    done: 'E-mail de confirmation renvoyé.',
    destructive: false,
  },
  revoke_sessions: {
    label: 'Déconnecter partout',
    title: 'Déconnecter toutes les sessions ?',
    message: 'Le client est déconnecté de tous ses appareils et devra se reconnecter. Son panier reste dans son compte. L’action est tracée à votre nom.',
    confirm: 'Déconnecter partout',
    done: 'Toutes les sessions sont fermées.',
    destructive: true,
  },
  deactivate: {
    label: 'Désactiver le compte',
    title: 'Désactiver ce compte ?',
    message: 'Le client ne peut plus se connecter et toutes ses sessions sont fermées. Ses commandes et factures ne changent pas. Vous pourrez réactiver le compte. L’action est tracée à votre nom.',
    confirm: 'Désactiver',
    done: 'Compte désactivé.',
    destructive: true,
  },
  reactivate: {
    label: 'Réactiver le compte',
    title: 'Réactiver ce compte ?',
    message: 'Le client peut de nouveau se connecter avec son mot de passe. L’action est tracée à votre nom.',
    confirm: 'Réactiver',
    done: 'Compte réactivé.',
    destructive: false,
  },
};

// ============================================================================
// P1.4e — Marketing : règles panier & codes promo
// ============================================================================

export type AdminSalesRuleStatus = 'active' | 'scheduled' | 'expired' | 'inactive';
export type AdminCouponMode = 'automatic' | 'single_code' | 'generated';
export type AdminRuleActionType = 'percent' | 'fixed_per_item' | 'fixed_cart' | 'free_shipping';
export type AdminRuleAnnouncement = 'public' | 'personal';
export type AdminCouponBatchStatus = 'queued' | 'running' | 'completed' | 'failed';
export type AdminCouponFormat = 'alphanumeric' | 'letters' | 'digits';

export const SALES_RULE_STATUS_LABELS: Readonly<Record<AdminSalesRuleStatus, AdminStatusLabel>> = {
  active: { label: 'Active', family: 'done' },
  scheduled: { label: 'Programmée', family: 'info' },
  expired: { label: 'Expirée', family: 'neutral' },
  inactive: { label: 'Inactive', family: 'neutral' },
};

export function salesRuleStatusLabel(code: string): AdminStatusLabel {
  return lookup(SALES_RULE_STATUS_LABELS, code);
}

export const COUPON_MODE_LABELS: Readonly<Record<AdminCouponMode, string>> = {
  automatic: 'Automatique',
  single_code: 'Code unique',
  generated: 'Codes générés',
};

export function couponModeLabel(code: string): string {
  return Object.prototype.hasOwnProperty.call(COUPON_MODE_LABELS, code)
    ? COUPON_MODE_LABELS[code as AdminCouponMode]
    : 'Mode inconnu';
}

export const RULE_ACTION_LABELS: Readonly<Record<AdminRuleActionType, string>> = {
  percent: 'Pourcentage',
  fixed_per_item: 'Montant fixe par article',
  fixed_cart: 'Montant fixe sur le panier',
  free_shipping: 'Livraison offerte',
};

export function ruleActionLabel(code: string): string {
  return Object.prototype.hasOwnProperty.call(RULE_ACTION_LABELS, code)
    ? RULE_ACTION_LABELS[code as AdminRuleActionType]
    : 'Action inconnue';
}

export const RULE_ANNOUNCEMENT_LABELS: Readonly<Record<AdminRuleAnnouncement, string>> = {
  public: 'Publique (offre générale)',
  personal: 'Personnelle (geste individuel)',
};

export function ruleAnnouncementLabel(code: string): string {
  return Object.prototype.hasOwnProperty.call(RULE_ANNOUNCEMENT_LABELS, code)
    ? RULE_ANNOUNCEMENT_LABELS[code as AdminRuleAnnouncement]
    : 'Portée inconnue';
}

// ============================================================================
// P1.4i — Réductions panier annoncées
// ============================================================================

export type AdminPersonalReason = 'birthday' | 'after_purchase' | 'individual_goodwill';

export const PERSONAL_REASON_LABELS: Readonly<Record<AdminPersonalReason, string>> = {
  birthday: 'Anniversaire du client',
  after_purchase: 'Remerciement après un achat',
  individual_goodwill: 'Geste commercial individuel',
};

export const RULE_CLASSIFICATION_LABELS: Readonly<Record<string, AdminStatusLabel>> = {
  announced: { label: 'Réduction annoncée', family: 'info' },
  conditional: { label: 'Offre conditionnelle', family: 'neutral' },
  personal: { label: 'Offre personnelle', family: 'neutral' },
  basket: { label: 'Remise sur le panier', family: 'neutral' },
  shipping: { label: 'Livraison', family: 'neutral' },
};

export function ruleClassificationLabel(code: string): AdminStatusLabel {
  return Object.prototype.hasOwnProperty.call(RULE_CLASSIFICATION_LABELS, code)
    ? RULE_CLASSIFICATION_LABELS[code]
    : { label: 'Type inconnu', family: 'neutral' };
}

export const PUBLICATION_STATUS_LABELS: Readonly<Record<string, AdminStatusLabel>> = {
  inactive: { label: 'Inactive', family: 'neutral' },
  scheduled: { label: 'Programmée', family: 'info' },
  warming: { label: 'Prix de référence en préparation', family: 'todo' },
  partially_ready: { label: 'Partiellement prête', family: 'warn' },
  ready: { label: 'Prix de référence figé', family: 'done' },
  blocked: { label: 'Bloquée', family: 'danger' },
  exhausted: { label: 'Épuisée', family: 'neutral' },
  ended: { label: 'Terminée', family: 'neutral' },
};

export function publicationStatusLabel(code: string): AdminStatusLabel {
  return Object.prototype.hasOwnProperty.call(PUBLICATION_STATUS_LABELS, code)
    ? PUBLICATION_STATUS_LABELS[code]
    : { label: 'État inconnu', family: 'neutral' };
}

/** Why a product does not receive the announced reduction yet (decision 24). */
export const OFFER_BLOCK_LABELS: Readonly<Record<string, string>> = {
  coverage: 'Historique incomplet',
  destination: 'En attente du pays de livraison',
  unsupported_market: 'Marché non pris en charge',
  not_payable: 'Panier impossible à commander',
  priority: 'Écartée par une règle prioritaire',
  quota: 'Codes ou stock épuisés',
  gap: 'Prix remonté pendant la campagne',
  perishable: 'Produit périssable (toujours au prix courant)',
};

export function offerBlockLabel(code: string): string {
  return Object.prototype.hasOwnProperty.call(OFFER_BLOCK_LABELS, code)
    ? OFFER_BLOCK_LABELS[code]
    : 'Raison inconnue';
}

export const REVIEW_REASON_LABELS: Readonly<Record<string, string>> = {
  personal_shared_code:
    'Suspendue pour vérification : une offre « personnelle » ne peut pas utiliser un code partagé ou une règle automatique.',
  personal_unconfirmed:
    'Suspendue pour vérification : indiquez le motif de l’offre personnelle et confirmez la remise individuelle des codes.',
  ambiguous_threshold:
    'Suspendue pour vérification : le montant minimum ne s’applique plus comme prévu, à cause d’un changement de prix, de taxe ou de produit, ou d’un seuil inférieur au centime. Vérifiez la règle avant de la réactiver.',
  universal_free:
    'Suspendue pour vérification : un code gratuit à 100 % livraison comprise ne peut pas être publié.',
};

export function reviewReasonLabel(code: string): string {
  return Object.prototype.hasOwnProperty.call(REVIEW_REASON_LABELS, code)
    ? REVIEW_REASON_LABELS[code]
    : 'Suspendue pour vérification.';
}

export const PRICE_SOURCE_LABELS: Readonly<Record<string, string>> = {
  catalogue: 'Prix catalogue',
  automatic: 'Remise automatique',
  code: 'Code promo',
};

export function priceSourceLabel(code: string | null | undefined): string {
  if (!code) return '—';
  return Object.prototype.hasOwnProperty.call(PRICE_SOURCE_LABELS, code)
    ? PRICE_SOURCE_LABELS[code]
    : 'Source inconnue';
}

export const COUPON_BATCH_STATUS_LABELS: Readonly<Record<AdminCouponBatchStatus, AdminStatusLabel>> = {
  queued: { label: 'En file d’attente', family: 'todo' },
  running: { label: 'Génération en cours', family: 'info' },
  completed: { label: 'Terminé', family: 'done' },
  failed: { label: 'Échec', family: 'danger' },
};

export function couponBatchStatusLabel(code: string): AdminStatusLabel {
  return lookup(COUPON_BATCH_STATUS_LABELS, code);
}

export const COUPON_FORMAT_LABELS: Readonly<Record<AdminCouponFormat, string>> = {
  alphanumeric: 'Lettres et chiffres',
  letters: 'Lettres uniquement',
  digits: 'Chiffres uniquement',
};

export function couponFormatLabel(code: string): string {
  return Object.prototype.hasOwnProperty.call(COUPON_FORMAT_LABELS, code)
    ? COUPON_FORMAT_LABELS[code as AdminCouponFormat]
    : 'Alphanumérique';
}

export const CUSTOMER_GROUP_LABELS: Readonly<Record<string, string>> = {
  guest: 'Invités (non connectés)',
  general: 'Clients particuliers',
  b2b: 'Clients professionnels',
};

export function customerGroupLabel(code: string, fallbackName: string): string {
  return CUSTOMER_GROUP_LABELS[code] ?? fallbackName;
}

/** P1.4d — product CSV import. */
export const CATALOG_IMPORT_STATUS_LABELS: Readonly<Record<CatalogImportStatusDto, AdminStatusLabel>> = {
  uploaded: { label: 'Fichiers reçus', family: 'info' },
  analysing: { label: 'Analyse en cours', family: 'info' },
  awaiting_mapping: { label: 'Correspondances à faire', family: 'todo' },
  checking: { label: 'Vérification en cours', family: 'info' },
  checked: { label: 'Vérifié', family: 'todo' },
  importing: { label: 'Import en cours', family: 'info' },
  completed: { label: 'Terminé', family: 'done' },
  completed_with_errors: { label: 'Terminé avec erreurs', family: 'warn' },
  failed: { label: 'Échec', family: 'danger' },
  canceled: { label: 'Annulé', family: 'neutral' },
};

export function catalogImportStatusLabel(code: string): AdminStatusLabel {
  return (
    CATALOG_IMPORT_STATUS_LABELS[code as CatalogImportStatusDto] ?? { label: 'Statut inconnu', family: 'neutral' }
  );
}

export const CATALOG_IMPORT_FAILURE_LABELS: Readonly<Record<string, string>> = {
  encoding_invalid: 'Le fichier n’est pas encodé en UTF-8. Exportez-le à nouveau depuis Magento.',
  header_missing_sku: 'La première ligne du fichier n’a pas de colonne « sku ».',
  header_invalid: 'La première ligne du fichier est illisible.',
  field_count_mismatch: 'Une ligne du fichier n’a pas le bon nombre de colonnes.',
  file_too_large: 'Le fichier dépasse la taille ou le nombre de lignes autorisés.',
  quote_unclosed: 'Un guillemet ouvert n’est jamais refermé : le fichier est tronqué ou mal exporté.',
  archive_invalid: 'Le ZIP d’images est illisible ou dépasse les limites.',
  import_interrupted: 'L’import a été interrompu. Les lots déjà enregistrés sont conservés : vous pouvez le reprendre.',
  analysis_failed: 'L’analyse du fichier a échoué. Relancez un nouvel import ; si le problème persiste, contactez votre support.',
  check_failed:
    'La vérification a échoué. Relancez un nouvel import avec le même fichier : vos correspondances sont proposées à nouveau.',
};

/**
 * Explanation of a failed import. Only offers what the merchant can still do: an interrupted
 * import without a committed batch (or whose files were deleted) cannot be resumed (P14D-052).
 */
export function catalogImportFailureLabel(code: string | null | undefined, canResume = true): string {
  if (!code) {
    return '';
  }
  if (code === 'import_interrupted' && !canResume) {
    return 'L’import a été interrompu et ne peut pas être repris (aucun lot terminé, ou fichiers déjà supprimés). Les lots déjà enregistrés sont conservés : relancez un nouvel import avec le même fichier, les produits déjà importés seront « inchangés ».';
  }
  return CATALOG_IMPORT_FAILURE_LABELS[code] ?? 'L’import a échoué. Consultez le rapport.';
}

export const CATALOG_IMPORT_SEVERITY_LABELS: Readonly<Record<CatalogImportSeverityDto, AdminStatusLabel>> = {
  error: { label: 'Erreur', family: 'danger' },
  warning: { label: 'Avertissement', family: 'warn' },
  info: { label: 'Information', family: 'info' },
};

/** P1.4f — storefront search reindex of one store. */
export const SEARCH_REINDEX_STATUS_LABELS: Readonly<Record<AdminSearchReindexStateDto, AdminStatusLabel>> = {
  idle: { label: 'Aucune réindexation', family: 'neutral' },
  pending: { label: 'En attente', family: 'todo' },
  running: { label: 'En cours', family: 'info' },
  completed: { label: 'Terminé', family: 'done' },
  failed: { label: 'Échec', family: 'danger' },
};

export function searchReindexStatusLabel(code: string): AdminStatusLabel {
  return (
    SEARCH_REINDEX_STATUS_LABELS[code as AdminSearchReindexStateDto] ?? { label: 'Statut inconnu', family: 'neutral' }
  );
}


/** P1.4g — CMS page publication status. */
export const CMS_PAGE_STATUS_LABELS: Readonly<Record<'draft' | 'published', AdminStatusLabel>> = {
  draft: { label: 'Brouillon', family: 'neutral' },
  published: { label: 'Publiée', family: 'done' },
};

export function cmsPageStatusLabel(code: string): AdminStatusLabel {
  return CMS_PAGE_STATUS_LABELS[code as 'draft' | 'published'] ?? { label: 'Statut inconnu', family: 'neutral' };
}

/** P1.4g — contact message handled flag. */
export const CONTACT_MESSAGE_HANDLED_LABELS: Readonly<Record<'pending' | 'handled', AdminStatusLabel>> = {
  pending: { label: 'À traiter', family: 'todo' },
  handled: { label: 'Traitée', family: 'done' },
};

// ============================================================================
// P1.4h — Carrier shipping labels (spec §6)
// ============================================================================

/** Label state machine badges: text + colour, never the raw API code. */
export const SHIPMENT_LABEL_STATUS_LABELS: Readonly<Record<ShipmentLabelStatusDto, AdminStatusLabel>> = {
  requested: { label: 'Demandée', family: 'todo' },
  created: { label: 'Créée', family: 'done' },
  failed: { label: 'Échec', family: 'danger' },
  uncertain: { label: 'Incertaine', family: 'warn' },
  voided: { label: 'Annulée', family: 'neutral' },
};

export function shipmentLabelStatusLabel(code: string): AdminStatusLabel {
  return lookup(SHIPMENT_LABEL_STATUS_LABELS, code);
}

/** Progress of the `shipping.create_label` job while its label is still `requested`. */
export const SHIPMENT_LABEL_JOB_STATUS_LABELS: Readonly<Record<string, string>> = {
  pending: "En file d'attente",
  processing: 'En cours de génération…',
  completed: 'Génération terminée, mise à jour en cours…',
  dead: 'Échec de la préparation',
};

export function shipmentLabelJobStatusLabel(code: string | null | undefined): string | null {
  if (!code) return null;
  return Object.prototype.hasOwnProperty.call(SHIPMENT_LABEL_JOB_STATUS_LABELS, code)
    ? SHIPMENT_LABEL_JOB_STATUS_LABELS[code]
    : null;
}

/** Printable label formats exposed by the API (`a4`, `a5`, `10x15`). */
export const SHIPMENT_LABEL_FORMAT_LABELS: Readonly<Record<ShipmentLabelFormatDto, string>> = {
  a4: 'A4',
  a5: 'A5',
  '10x15': '10 × 15 cm',
};

export function shipmentLabelFormatLabel(code: string | null | undefined): string {
  return code && Object.prototype.hasOwnProperty.call(SHIPMENT_LABEL_FORMAT_LABELS, code)
    ? SHIPMENT_LABEL_FORMAT_LABELS[code as ShipmentLabelFormatDto]
    : SHIPMENT_LABEL_FORMAT_LABELS.a4;
}

/**
 * Carrier label readiness (`ready`, `demo`, missing credentials, incomplete sender, missing
 * product code, unsupported, unavailable). Shared by the order labels panel and the shipping
 * settings.
 */
export const LABEL_CARRIER_STATUS_LABELS: Readonly<Record<string, AdminStatusLabel>> = {
  ready: { label: 'Prêt', family: 'done' },
  demo: { label: 'Démo', family: 'info' },
  not_supported: { label: 'Non prise en charge', family: 'neutral' },
  missing_credentials: { label: 'Identifiants manquants', family: 'warn' },
  invalid_credentials: { label: 'Identifiants invalides', family: 'danger' },
  missing_sender: { label: 'Expéditeur manquant', family: 'warn' },
  invalid_sender: { label: 'Expéditeur invalide', family: 'danger' },
  missing_product_code: { label: 'Code produit manquant', family: 'warn' },
  invalid_product_code: { label: 'Code produit invalide', family: 'danger' },
  unavailable: { label: 'Indisponible', family: 'warn' },
};

export function labelCarrierStatusLabel(code: string): AdminStatusLabel {
  return lookup(LABEL_CARRIER_STATUS_LABELS, code);
}

/** One line of the orders-list bulk generation report (`BulkLabelOutcomeDto.status`). */
export const BULK_LABEL_OUTCOME_LABELS: Readonly<Record<string, AdminStatusLabel>> = {
  requested: { label: 'Étiquette demandée', family: 'info' },
  already_exists: { label: 'Étiquette déjà existante', family: 'neutral' },
  not_supported: { label: 'Non prise en charge', family: 'neutral' },
  rejected: { label: 'Refusée', family: 'danger' },
};

export function bulkLabelOutcomeLabel(code: string): AdminStatusLabel {
  return lookup(BULK_LABEL_OUTCOME_LABELS, code);
}

/** How a voided label was cancelled (`void_mode`). */
export const LABEL_VOID_MODE_LABELS: Readonly<Record<'carrier' | 'portal', string>> = {
  carrier: 'Annulée auprès du transporteur',
  portal: 'Annulée sur le portail du transporteur',
};

export function labelVoidModeLabel(code: string | null | undefined): string | null {
  if (!code) return null;
  return Object.prototype.hasOwnProperty.call(LABEL_VOID_MODE_LABELS, code)
    ? LABEL_VOID_MODE_LABELS[code as 'carrier' | 'portal']
    : null;
}

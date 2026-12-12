import type {
  AdminProductStockStateDto,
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
// P1.3a — File d'envoi des e-mails transactionnels (états « en attente », « envoyé »,
// « échec », « à vérifier » ; un envoi capturé en démo est libellé « simulation »).
// ============================================================================

/** Delivery states of an e-mail intent (API codes never reach the screen raw). */
export type AdminMailOutboxStatus =
  | 'pending'
  | 'in_progress'
  | 'sending'
  | 'sent'
  | 'failed'
  | 'uncertain';

export const MAIL_OUTBOX_STATUS_LABELS: Readonly<Record<AdminMailOutboxStatus, AdminStatusLabel>> = {
  pending: { label: 'En attente d’envoi', family: 'todo' },
  in_progress: { label: 'Préparation en cours', family: 'info' },
  sending: { label: 'Remise au serveur d’envoi', family: 'info' },
  sent: { label: 'Envoyé', family: 'done' },
  failed: { label: 'Échec d’envoi', family: 'danger' },
  uncertain: { label: 'À vérifier', family: 'warn' },
};

export const MAIL_OUTBOX_STATUS_OPTIONS: readonly { value: AdminMailOutboxStatus; label: string }[] =
  (Object.keys(MAIL_OUTBOX_STATUS_LABELS) as AdminMailOutboxStatus[]).map((value) => ({
    value,
    label: MAIL_OUTBOX_STATUS_LABELS[value].label,
  }));

export function isMailOutboxStatus(value: string | null | undefined): value is AdminMailOutboxStatus {
  return !!value && Object.hasOwn(MAIL_OUTBOX_STATUS_LABELS, value);
}

/** Libellé quand le transport est la capture (démo / dev) : jamais « envoyé » en externe. */
export const MAIL_CAPTURE_LABEL: AdminStatusLabel = {
  label: 'Simulation (capture, aucun envoi externe)',
  family: 'neutral',
};

export function mailOutboxStatusLabel(
  status: string,
  transportCode: string | null | undefined,
): AdminStatusLabel {
  if (status === 'sent' && transportCode === 'capture') {
    return MAIL_CAPTURE_LABEL;
  }
  return lookup(MAIL_OUTBOX_STATUS_LABELS, status);
}

export const MAIL_TEMPLATE_LABELS: Readonly<Record<string, string>> = {
  order_confirmation: 'Confirmation de commande',
  invoice: 'Facture (PDF scellé)',
  shipment_tracking: 'Avis d’expédition',
  guest_tracking_link: 'Lien de suivi invité',
  password_reset: 'Réinitialisation du mot de passe',
  withdrawal_acknowledgment: 'Accusé de rétractation',
};

export const MAIL_TEMPLATE_OPTIONS: readonly { value: string; label: string }[] = Object.entries(
  MAIL_TEMPLATE_LABELS,
)
  .filter(([value]) => ['order_confirmation', 'invoice', 'shipment_tracking'].includes(value))
  .map(([value, label]) => ({ value, label }));

export function mailTemplateLabel(code: string): string {
  return MAIL_TEMPLATE_LABELS[code] ?? 'Message transactionnel';
}

export const MAIL_RECIPIENT_ROLE_LABELS: Readonly<Record<string, string>> = {
  order_contact: 'Contact de la commande',
  declared_guest: 'Invité déclaré',
  account_holder: 'Titulaire du compte',
};

export function mailRecipientRoleLabel(code: string): string {
  return MAIL_RECIPIENT_ROLE_LABELS[code] ?? 'Destinataire';
}

export function mailTransportLabel(code: string | null | undefined): string {
  if (!code) return 'Pas encore choisi';
  if (code === 'capture') return 'Simulation (capture locale)';
  if (code === 'smtp') return 'Serveur SMTP';
  return 'Module d’envoi installé';
}

export const MAIL_CONTEXT_KIND_LABELS: Readonly<Record<string, string>> = {
  order: 'Commande',
  invoice: 'Facture',
  shipment: 'Expédition',
};

export function mailContextLabel(context: {
  kind: string;
  reference?: string | null;
}): string {
  const kind = MAIL_CONTEXT_KIND_LABELS[context.kind] ?? 'Document';
  return context.reference ? `${kind} ${context.reference}` : `${kind} (référence effacée)`;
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

/** Codes d'échec bornés renvoyés par l'API (jamais de texte libre du serveur SMTP). */
export const MAIL_FAILURE_CODE_LABELS: Readonly<Record<string, string>> = {
  config_invalid: 'Réglages d’envoi invalides',
  config_unavailable: 'Réglages d’envoi indisponibles',
  invalid_mail_config: 'Réglages d’envoi invalides',
  transport_unavailable: 'Module d’envoi indisponible',
  route_mismatch: 'Serveur d’envoi modifié pendant l’envoi',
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
  render_failed: 'Mise en forme du message impossible',
  retries_exhausted: 'Nombre maximal de tentatives atteint',
  lease_budget_exhausted: 'Tentatives interrompues trop souvent',
  worker_interrupted_after_handoff: 'Envoi interrompu après la remise au serveur',
  invalid_job_payload: 'Tâche d’envoi invalide',
  internal_error: 'Erreur interne',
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

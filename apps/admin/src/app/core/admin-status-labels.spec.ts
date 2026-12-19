import {
  AdminProductStockStateDto,
  FulfillmentStatus,
  OrderNextAction,
  OrderPaymentStatus,
  OrderStatus,
  OssAlertLevelDto,
  PaymentAlertReasonDto,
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

import { PAYMENT_ALERT_REASON_LABELS } from './payment-alerts-panel.component';

import {
  BANK_TRANSFER_PENDING_LABEL,
  BULK_LABEL_OUTCOME_LABELS,
  LABEL_CARRIER_STATUS_LABELS,
  LABEL_VOID_MODE_LABELS,
  MAIL_FAILURE_CATEGORY_LABELS,
  MAIL_STATE_LABELS,
  MAIL_STATE_OPTIONS,
  MAIL_TEMPLATE_LABELS,
  MAIL_TEMPLATE_OPTIONS,
  COMPLETENESS_LABELS,
  FULFILLMENT_STATUS_LABELS,
  NEXT_ACTION_BANNER_LABELS,
  NEXT_ACTION_LABELS,
  ORDER_STATUS_LABELS,
  OSS_ALERT_LABELS,
  PAYMENT_ATTEMPT_LABELS,
  PAYMENT_STATUS_LABELS,
  PDF_READINESS_LABELS,
  PRODUCT_STATUS_LABELS,
  PRODUCT_TYPE_FULL_LABELS,
  PRODUCT_TYPE_LABELS,
  PRODUCT_VISIBILITY_LABELS,
  REFUND_STATUS_LABELS,
  SEARCH_SERVICE_LABELS,
  SHIPMENT_LABEL_FORMAT_LABELS,
  SHIPMENT_LABEL_JOB_STATUS_LABELS,
  SHIPMENT_LABEL_STATUS_LABELS,
  SHIPMENT_STATUS_LABELS,
  STOCK_STATE_LABELS,
  STRIPE_MODE_LABELS,
  SWATCH_DISPLAY_MODE_LABELS,
  WORKER_SERVICE_LABELS,
  fulfillmentStatusLabel,
  bulkLabelOutcomeLabel,
  labelCarrierStatusLabel,
  labelVoidModeLabel,
  mailFailureCategoryLabel,
  MAIL_FAILURE_CODE_LABELS,
  mailContextLabel,
  mailFailureCodeLabel,
  mailHealthLabel,
  mailRecipientRoleLabel,
  mailTransportLabel,
  mailCheckLabel,
  mailFactLabel,
  mailOutboxStatusLabel,
  mailStateLabel,
  mailTemplateLabel,
  orderStatusLabel,
  paymentStatusLabel,
  pdfReadinessLabel,
  productStatusLabel,
  refundStatusLabel,
  shipmentStatusLabel,
  shipmentLabelFormatLabel,
  shipmentLabelJobStatusLabel,
  shipmentLabelStatusLabel,
  shippingCarrierLabel,
} from './admin-status-labels';

/** Exhaustive against the generated SDK enums: a new API code fails this test until it is labelled. */
describe('admin-status-labels (README §5.1)', () => {
  const cases: [string, Record<string, string>, Record<string, unknown>][] = [
    ['OrderStatus', OrderStatus, ORDER_STATUS_LABELS],
    ['OssAlertLevelDto', OssAlertLevelDto, OSS_ALERT_LABELS],
    ['PaymentStatus', PaymentStatus, PAYMENT_STATUS_LABELS],
    ['FulfillmentStatus', FulfillmentStatus, FULFILLMENT_STATUS_LABELS],
    ['OrderNextAction', OrderNextAction, NEXT_ACTION_LABELS],
    ['AdminProductStockStateDto', AdminProductStockStateDto, STOCK_STATE_LABELS],
    ['OrderPaymentStatus', OrderPaymentStatus, PAYMENT_ATTEMPT_LABELS],
    ['SearchServiceStatusDto', SearchServiceStatusDto, SEARCH_SERVICE_LABELS],
    ['WorkerServiceStatusDto', WorkerServiceStatusDto, WORKER_SERVICE_LABELS],
    ['StripeServiceModeDto', StripeServiceModeDto, STRIPE_MODE_LABELS],
    ['ProductCompletenessIssueDto', ProductCompletenessIssueDto, COMPLETENESS_LABELS],
    ['ProductTypeDto', ProductTypeDto, PRODUCT_TYPE_LABELS],
    ['ProductTypeDto (full)', ProductTypeDto, PRODUCT_TYPE_FULL_LABELS],
    ['SwatchDisplayModeDto', SwatchDisplayModeDto, SWATCH_DISPLAY_MODE_LABELS],
    ['PaymentAlertReasonDto', PaymentAlertReasonDto, PAYMENT_ALERT_REASON_LABELS],
    ['ShipmentStatusDto', ShipmentStatusDto, SHIPMENT_STATUS_LABELS],
    ['PaymentRefundStatus', PaymentRefundStatus, REFUND_STATUS_LABELS],
    ['ShipmentLabelStatusDto', ShipmentLabelStatusDto, SHIPMENT_LABEL_STATUS_LABELS],
    ['ShipmentLabelFormatDto', ShipmentLabelFormatDto, SHIPMENT_LABEL_FORMAT_LABELS],
  ];

  for (const [name, sdkEnum, labels] of cases) {
    it(`labels every ${name} code and nothing else`, () => {
      expect(Object.keys(labels).sort()).toEqual(Object.values(sdkEnum).sort());
    });
  }

  it('labels every next_action banner wording (spec §1.4)', () => {
    expect(Object.keys(NEXT_ACTION_BANNER_LABELS).sort()).toEqual(Object.values(OrderNextAction).sort());
    expect(NEXT_ACTION_BANNER_LABELS.issue_invoice).toBe('Émettre la facture');
    expect(NEXT_ACTION_BANNER_LABELS.prepare_shipment).toBe("Préparer l'expédition");
    expect(NEXT_ACTION_BANNER_LABELS.complete).toBe('Marquer la commande terminée');
    expect(NEXT_ACTION_BANNER_LABELS.review_refund).toBe('Examiner le remboursement');
    for (const label of Object.values(NEXT_ACTION_BANNER_LABELS)) {
      expect(label).not.toMatch(/_/);
    }
  });

  it('labels every refund status and PDF readiness state in French', () => {
    expect(REFUND_STATUS_LABELS.succeeded.label).toBe('Remboursé');
    expect(REFUND_STATUS_LABELS.pending.label).toBe('En attente');
    expect(REFUND_STATUS_LABELS.failed.label).toBe('Échec');
    expect(refundStatusLabel('succeeded').label).toBe('Remboursé');
    expect(pdfReadinessLabel(true)).toEqual(PDF_READINESS_LABELS.ready);
    expect(pdfReadinessLabel(false)).toEqual(PDF_READINESS_LABELS.pending);
    expect(shipmentStatusLabel('in_transit').label).toBe('En transit');
    expect(shipmentStatusLabel('delivered').family).toBe('done');
    expect(shipmentStatusLabel('nope').label).toBe('Statut inconnu');
  });

  it('uses carrier names and formats unfamiliar carrier codes as readable labels', () => {
    expect(shippingCarrierLabel('mondial_relay')).toBe('Mondial Relay');
    expect(shippingCarrierLabel('regional_express')).toBe('Regional express');
    expect(shippingCarrierLabel('')).toBe('Autre transporteur');
  });

  it('uses the verbatim French labels and badge families of the handoff', () => {
    expect(ORDER_STATUS_LABELS.on_hold).toEqual({ label: 'Suspendue', family: 'warn' });
    expect(ORDER_STATUS_LABELS.completed).toEqual({ label: 'Terminée', family: 'done' });
    expect(PAYMENT_STATUS_LABELS.failed).toEqual({ label: 'Échec du paiement', family: 'danger' });
    expect(FULFILLMENT_STATUS_LABELS.returned).toEqual({ label: 'Retournée', family: 'warn' });
    expect(NEXT_ACTION_LABELS.confirm_bank_transfer?.label).toBe('Confirmer le virement');
    expect(NEXT_ACTION_LABELS.none).toBeNull();
    expect(PRODUCT_STATUS_LABELS.active.label).toBe('En ligne');
    expect(PRODUCT_VISIBILITY_LABELS.not_visible).toBe('Uniquement via le produit parent');
    expect(COMPLETENESS_LABELS.missing_active_variants).toBe('Aucune variante en ligne');
    expect(SWATCH_DISPLAY_MODE_LABELS.visual_swatch).toBe('Pastilles visuelles');
  });

  it('never leaks a raw code, even for an unknown value', () => {
    for (const label of [
      ...Object.values(ORDER_STATUS_LABELS),
      ...Object.values(PAYMENT_STATUS_LABELS),
      ...Object.values(FULFILLMENT_STATUS_LABELS),
    ]) {
      expect(label.label).not.toMatch(/_/);
    }
    expect(orderStatusLabel('brand_new_status').label).toBe('Statut inconnu');
    expect(fulfillmentStatusLabel('toString').label).toBe('Statut inconnu');
    expect(productStatusLabel('archived').label).toBe('Archivé');
  });

  it('says « Virement attendu » when the open attempt is a bank transfer', () => {
    expect(paymentStatusLabel('pending', 'bank_transfer')).toBe(BANK_TRANSFER_PENDING_LABEL);
    expect(paymentStatusLabel('pending', 'stripe').label).toBe('Paiement attendu');
    expect(paymentStatusLabel('paid', 'bank_transfer').label).toBe('Payée');
  });

  it('labels every shipping label state, format, job status and bulk outcome in French', () => {
    expect(SHIPMENT_LABEL_STATUS_LABELS.requested).toEqual({ label: 'Demandée', family: 'todo' });
    expect(SHIPMENT_LABEL_STATUS_LABELS.created).toEqual({ label: 'Créée', family: 'done' });
    expect(SHIPMENT_LABEL_STATUS_LABELS.failed).toEqual({ label: 'Échec', family: 'danger' });
    expect(SHIPMENT_LABEL_STATUS_LABELS.uncertain).toEqual({ label: 'Incertaine', family: 'warn' });
    expect(SHIPMENT_LABEL_STATUS_LABELS.voided).toEqual({ label: 'Annulée', family: 'neutral' });
    expect(shipmentLabelStatusLabel('uncertain')).toBe(SHIPMENT_LABEL_STATUS_LABELS.uncertain);
    expect(shipmentLabelStatusLabel('nope').label).toBe('Statut inconnu');

    expect(SHIPMENT_LABEL_FORMAT_LABELS).toEqual({ a4: 'A4', a5: 'A5', '10x15': '10 × 15 cm' });
    expect(shipmentLabelFormatLabel('a4')).toBe('A4');
    expect(shipmentLabelFormatLabel('a5')).toBe('A5');
    expect(shipmentLabelFormatLabel('10x15')).toBe('10 × 15 cm');
    expect(shipmentLabelFormatLabel(null)).toBe('A4');
    expect(shipmentLabelFormatLabel('x')).toBe('A4');

    expect(SHIPMENT_LABEL_JOB_STATUS_LABELS['pending']).toBe("En file d'attente");
    expect(SHIPMENT_LABEL_JOB_STATUS_LABELS['processing']).toBe('En cours de génération…');
    expect(SHIPMENT_LABEL_JOB_STATUS_LABELS['dead']).toBe('Échec de la préparation');
    expect(shipmentLabelJobStatusLabel('dead')).toBe('Échec de la préparation');
    expect(shipmentLabelJobStatusLabel('pending')).toBe("En file d'attente");
    expect(shipmentLabelJobStatusLabel(null)).toBeNull();
    expect(shipmentLabelJobStatusLabel('nope')).toBeNull();
    for (const label of Object.values(SHIPMENT_LABEL_JOB_STATUS_LABELS)) {
      expect(label).not.toMatch(/_/);
    }

    expect(BULK_LABEL_OUTCOME_LABELS['requested']).toEqual({
      label: 'Étiquette demandée',
      family: 'info',
    });
    expect(BULK_LABEL_OUTCOME_LABELS['already_exists'].label).toBe('Étiquette déjà existante');
    expect(BULK_LABEL_OUTCOME_LABELS['not_supported'].label).toBe('Non prise en charge');
    expect(BULK_LABEL_OUTCOME_LABELS['rejected']).toEqual({ label: 'Refusée', family: 'danger' });
    expect(bulkLabelOutcomeLabel('requested').label).toBe('Étiquette demandée');
    expect(bulkLabelOutcomeLabel('nope').label).toBe('Statut inconnu');
    for (const label of Object.values(BULK_LABEL_OUTCOME_LABELS)) {
      expect(label.label).not.toMatch(/_/);
    }

    expect(LABEL_CARRIER_STATUS_LABELS['ready'].label).toBe('Prêt');
    expect(LABEL_CARRIER_STATUS_LABELS['demo'].label).toBe('Démo');
    expect(LABEL_CARRIER_STATUS_LABELS['missing_credentials'].label).toBe(
      'Identifiants manquants',
    );
    expect(LABEL_CARRIER_STATUS_LABELS['invalid_credentials'].label).toBe(
      'Identifiants invalides',
    );
    expect(LABEL_CARRIER_STATUS_LABELS['missing_sender'].label).toBe('Expéditeur manquant');
    expect(LABEL_CARRIER_STATUS_LABELS['missing_product_code'].label).toBe(
      'Code produit manquant',
    );
    expect(LABEL_CARRIER_STATUS_LABELS['unavailable'].label).toBe('Indisponible');
    expect(labelCarrierStatusLabel('nope').label).toBe('Statut inconnu');

    expect(LABEL_VOID_MODE_LABELS.carrier).toBe('Annulée auprès du transporteur');
    expect(LABEL_VOID_MODE_LABELS.portal).toBe('Annulée sur le portail du transporteur');
    expect(labelVoidModeLabel('carrier')).toBe('Annulée auprès du transporteur');
    expect(labelVoidModeLabel('portal')).toBe('Annulée sur le portail du transporteur');
    expect(labelVoidModeLabel('nope')).toBeNull();
    expect(labelVoidModeLabel(null)).toBeNull();
  });
});

describe('mail outbox labels (P1.3a)', () => {
  it('labels every delivery state in French and never leaks raw codes', () => {
    expect(MAIL_STATE_OPTIONS.map((option) => option.value)).toEqual(Object.keys(MAIL_STATE_LABELS));
    expect(Object.keys(MAIL_STATE_LABELS)).toHaveLength(14);
    for (const [state, value] of Object.entries(MAIL_STATE_LABELS)) {
      expect(mailStateLabel(state)).toBe(value);
      expect(value.label).toMatch(/^[A-ZÀ-Ü]/);
      // A delivery state never claims that the message was read.
      expect(value.label).not.toMatch(/\blu\b|ouvert/i);
    }
    // Same wording as the specification (§3).
    expect(mailStateLabel('accepted').label).toBe('Accepté par KulaMail');
    expect(mailStateLabel('sent').label).toBe('Envoyé par KulaMail');
    expect(mailStateLabel('delivered').label).toBe('Accepté par la messagerie destinataire');
    expect(mailStateLabel('delayed').label).toBe('Livraison retardée');
    expect(mailStateLabel('complained').label).toBe('Signalé comme indésirable');
    expect(mailStateLabel('blocked').label).toBe('Envoi bloqué');
    expect(mailStateLabel(null).label).toBe('En attente d’envoi');
    expect(mailStateLabel('whatever').label).toBe('Statut inconnu');
  });

  it('keeps the transport handoff apart from a remote result', () => {
    expect(mailOutboxStatusLabel('uncertain', 'smtp').label).toBe('À vérifier');
    expect(mailOutboxStatusLabel('failed', 'smtp').label).toBe('Échec d’envoi');
    expect(mailOutboxStatusLabel('pending', null).label).toBe('En attente d’envoi');
    expect(mailOutboxStatusLabel('sent', 'smtp').label).toBe('Remis au serveur d’envoi');
    expect(mailOutboxStatusLabel('sent', 'kulamail').label).toBe('Accepté par KulaMail');
    expect(mailOutboxStatusLabel('sent', 'capture').label).toContain('Simulation');
    expect(mailOutboxStatusLabel('whatever', null).label).toBe('Statut inconnu');
  });

  it('words each line of the delivery history without raw codes', () => {
    expect(mailFactLabel({ source: 'provider', code: 'bounced', detail: 'permanent' })).toEqual({
      label: 'Rejeté par la messagerie',
      detail: 'Refus définitif (adresse ou domaine inexistant)',
    });
    expect(mailFactLabel({ source: 'provider', code: 'failed' }).label).toBe('Échec signalé par KulaMail');
    expect(mailFactLabel({ source: 'gelyan', code: 'to_check', detail: 'kulamail_timeout' }).detail).toBe(
      'KulaMail n’a pas répondu à temps',
    );
    expect(mailFactLabel({ source: 'operator', code: 'new_request', detail: 'not_received_by_provider' })).toEqual({
      label: 'Nouvel envoi demandé après vérification',
      detail: 'Absence confirmée dans l’interface KulaMail',
    });
    expect(mailFactLabel({ source: 'operator', code: 'handed_over', detail: 'post' }).detail).toBe('Courrier postal');
    expect(mailFactLabel({ source: 'provider', code: 'new_code', detail: 'x' })).toEqual({
      label: 'Événement consigné',
      detail: 'Motif non précisé',
    });
    expect(mailCheckLabel('no_match')).toBe('Message introuvable chez KulaMail');
    expect(mailCheckLabel('kulamail_rate_limited')).toContain('patienter');
  });

  it('labels the twelve queue message templates, offers each as a filter, and the failure categories', () => {
    const queued = [
      'guest_tracking_link',
      'invoice',
      'order_confirmation',
      'password_reset',
      'shipment_tracking',
      'withdrawal_acknowledgment',
      'email_verification',
      'account_exists',
      'email_change_verification',
      'email_change_notice',
      'password_changed',
      'contact_message',
    ].sort();
    expect(Object.keys(MAIL_TEMPLATE_LABELS).sort()).toEqual(queued);
    expect(MAIL_TEMPLATE_OPTIONS.map((o) => o.value).sort()).toEqual(queued);
    expect(new Set(Object.values(MAIL_TEMPLATE_LABELS)).size).toBe(queued.length);
    expect(mailTemplateLabel('email_change_notice')).toBe('Avis de changement d’adresse (ancienne adresse)');
    expect(mailTemplateLabel('privacy_verification')).toBe('Lien de confirmation RGPD');
    expect(mailFailureCodeLabel('key_rotated')).toContain('ancienne clé');
    expect(mailFailureCodeLabel('link_expired')).toContain('Lien expiré');
    expect(mailTemplateLabel('invoice')).toBe('Facture (PDF scellé)');
    expect(mailTemplateLabel('unknown_template')).toBe('Message transactionnel');
    expect(mailFailureCategoryLabel('uncertain')).toBe('Issue incertaine (peut-être reçu)');
    expect(mailFailureCategoryLabel('whatever')).toBe('Erreur d’envoi');
    expect(mailFailureCategoryLabel(null)).toBeNull();
  });

  it('labels recipient roles, transports, contexts, failure codes and health without raw codes', () => {
    expect(mailRecipientRoleLabel('order_contact')).toBe('Contact de la commande');
    expect(mailRecipientRoleLabel('declared_guest')).toBe('Invité déclaré');
    expect(mailRecipientRoleLabel('merchant_contact')).toBe('Contact du commerçant');
    expect(mailRecipientRoleLabel('x_y')).toBe('Destinataire');
    expect(mailTransportLabel('capture')).toBe('Simulation (capture locale)');
    expect(mailTransportLabel('smtp')).toBe('Serveur SMTP');
    expect(mailTransportLabel('acme_mail')).toBe('Module d’envoi installé');
    expect(mailTransportLabel(null)).toBe('Pas encore choisi');
    expect(mailContextLabel({ kind: 'invoice', reference: 'FA-2026-000001' })).toBe(
      'Facture FA-2026-000001',
    );
    expect(mailContextLabel({ kind: 'shipment', reference: null })).toBe(
      'Expédition (référence effacée)',
    );
    for (const [code, label] of Object.entries(MAIL_FAILURE_CODE_LABELS)) {
      expect(mailFailureCodeLabel(code)).toBe(label);
      expect(label).not.toContain('_');
    }
    expect(mailFailureCodeLabel('smtp_new_code')).toBe('Erreur d’envoi');
    expect(mailHealthLabel('outage').label).toBe('Envois interrompus');
    expect(mailHealthLabel('degraded').family).toBe('warn');
  });
});

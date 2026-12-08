import {
  AdminProductStockStateDto,
  FulfillmentStatus,
  OrderNextAction,
  OrderPaymentStatus,
  OrderStatus,
  OssAlertLevelDto,
  PaymentAlertReasonDto,
  PaymentStatus,
  ProductCompletenessIssueDto,
  ProductTypeDto,
  SearchServiceStatusDto,
  StripeServiceModeDto,
  SwatchDisplayModeDto,
  WorkerServiceStatusDto,
} from '@gelyan/sdk-angular';

import { PAYMENT_ALERT_REASON_LABELS } from './payment-alerts-panel.component';

import {
  BANK_TRANSFER_PENDING_LABEL,
  COMPLETENESS_LABELS,
  FULFILLMENT_STATUS_LABELS,
  NEXT_ACTION_LABELS,
  ORDER_STATUS_LABELS,
  OSS_ALERT_LABELS,
  PAYMENT_ATTEMPT_LABELS,
  PAYMENT_STATUS_LABELS,
  PRODUCT_STATUS_LABELS,
  PRODUCT_TYPE_FULL_LABELS,
  PRODUCT_TYPE_LABELS,
  PRODUCT_VISIBILITY_LABELS,
  SEARCH_SERVICE_LABELS,
  STOCK_STATE_LABELS,
  STRIPE_MODE_LABELS,
  SWATCH_DISPLAY_MODE_LABELS,
  WORKER_SERVICE_LABELS,
  fulfillmentStatusLabel,
  orderStatusLabel,
  paymentStatusLabel,
  productStatusLabel,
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
  ];

  for (const [name, sdkEnum, labels] of cases) {
    it(`labels every ${name} code and nothing else`, () => {
      expect(Object.keys(labels).sort()).toEqual(Object.values(sdkEnum).sort());
    });
  }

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
});

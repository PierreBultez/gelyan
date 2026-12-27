import { expect as baseExpect, type Page } from '@playwright/test';

import {
  adminApi,
  adminTest as test,
} from '../support/env';
import {
  CHRONOPOST_LABEL_FORMAT,
  CHRONOPOST_PORTAL_URL,
  FROZEN_POINTS,
  LABEL_SECRETS,
  LABEL_SENDER,
  MR_LABEL_FORMAT,
  MR_PORTAL_URL,
  OPERATOR,
  RECIPIENT_NAME,
  UNIT_WEIGHT_GRAMS,
  activeTestId,
  addAdminCookies,
  adminApiAs,
  adminOrderUrl,
  adminOrdersUrl,
  adminShippingSettingsUrl,
  auditAtViewports,
  auditDialogAtViewports,
  chronopostTrackingUrl,
  chrControl,
  chrState,
  configValue,
  configureLabelCarriers,
  confirmBankTransfer,
  createFullShipment,
  downloadLabelViaUi,
  focusInsideDialog,
  getConfigValues,
  labelFileApi,
  labelRow,
  labelCarriersStatus,
  mrControl,
  mrState,
  mrTrackingUrl,
  orderHistorySection,
  orderShipments,
  placeGuestPickupOrder,
  placeGuestStandardOrder,
  requestLabelApi,
  resetCarrierMocks,
  sha256Hex,
  shipmentRow,
  until,
  waitForShipmentLabel,
  type LabelRecipientView,
} from '../support/carrier-labels';
import { RECIPIENT_PHONE_E164, mailedMessage } from '../support/pickup';

/**
 * Sprint P1.4h — carrier shipping labels from the Admin (R5a, R5b, R5c), on the real stack:
 * real Admin UI, real storefront checkout, real carrier crates and the two local mock carriers
 * (`e2e/support/mondial-relay-mock.mjs`, `chronopost-mock.mjs`). Results prove nothing about the
 * real Mondial Relay API2 sandbox or the real Chronopost service (R5e).
 *
 * Covered:
 * - R5a Mondial Relay: settings → guest pick-up order → bank transfer → Admin label dialog →
 *   created label → PDF download (`%PDF-`, SHA-256 = `label_sha256` = ETag) → parcel number as
 *   tracking number → « Expédier » dispatch e-mail with parcel number and trusted link → guest
 *   tracking page; then the portal-confirmed void and the released active-label slot.
 * - R5a + R5b Chronopost: invalid PDF → `uncertain` (carrier reference, portal link, confirmed
 *   retry and void actions) → successful confirmed retry (attempts, operator audit, order history,
 *   PDF) → carrier-service cancellation (`mode=carrier`) with tracking row removed.
 * - R5c: second label request while `requested` then `created` → `409 label_already_exists`; the UI
 *   hides the generate button while an active label exists.
 * - Bulk generation from the orders list: per-shipment report (requested / already_exists /
 *   not_supported / rejected), live region, and no carrier call in the bulk request. The mock's
 *   explicit `labelHold` barrier parks the single worker on one identified carrier call until the
 *   HTTP response has been checked; no delay or timing threshold is involved (P14H-039).
 * - Settings readiness: label panels for both carriers, write-only credentials, product code and
 *   format, schema-driven sender/format fields visible and saved.
 * - Operator role: label states readable, write buttons and bulk action absent, recipient preview
 *   masked server-side.
 * - P14H-020/P14H-021: the carrier-cancellation dialog refuses Escape and backdrop while its
 *   request is in flight; an ambiguous Chronopost cancellation is reconciled on the carrier portal
 *   with no second carrier call; order-history label events are displayed in French without raw
 *   storage codes (P14H-029) and a label-created tracking row cannot be deleted by hand (P14H-014).
 * - axe WCAG 2.1 AA + no horizontal overflow at 375 px and 1280 px on the order detail label panel
 *   (created, uncertain, voided), the generate / retry / void / bulk dialogs, the bulk report and
 *   the settings readiness panels; keyboard focus (Enter/Escape/Tab) and focus restoration.
 */
test.describe.configure({ mode: 'serial', timeout: 300_000 });
test.use({ actionTimeout: 25_000 });
const expect = baseExpect.configure({ timeout: 30_000 });

/** State shared by the serial steps (order A of the Mondial Relay journey and the bulk orders). */
let mrOrderId = '';
let mrShipmentId = '';
let mrShipmentNumber = '';
let mrFirstLabelId = '';
let mrParcel = '';
let bulkEligibleOrderId = '';
let bulkEligibleOrderNumber = '';
let bulkEligibleShipmentId = '';
let bulkEligibleShipmentNumber = '';
let bulkEligibleLabelId = '';
let bulkEligibleParcel = '';

test.beforeEach(async () => {
  await resetCarrierMocks();
});

test.afterAll(async () => {
  await resetCarrierMocks();
});

function recipientAddressLines(recipient: LabelRecipientView): string[] {
  const locality = [recipient.postcode, recipient.city].filter(Boolean).join(' ');
  return [...recipient.street_lines, locality, recipient.country_code ?? ''].filter((line) => line.length > 0);
}

function pickupAddressLine(point: NonNullable<LabelRecipientView['pickup_point']>): string {
  return [...point.street_lines, [point.postcode, point.city].filter(Boolean).join(' '), point.country_code]
    .filter(Boolean)
    .join(', ');
}

/** A label row of the shipment panel, waiting until the worker has reached `status`. */
async function expectLabelStatus(
  row: ReturnType<typeof shipmentRow>,
  labelId: string,
  status: 'requested' | 'created' | 'uncertain' | 'voided',
): Promise<ReturnType<typeof labelRow>> {
  const item = labelRow(row, labelId);
  await expect(item).toHaveCount(1);
  await expect(item).toHaveAttribute('data-label-status', status);
  return item;
}

// ============================================================================
// 1. Readiness and write-only credentials
// ============================================================================

test('Settings readiness via API: both carriers label-ready, credentials write-only, format and sender resolved', async () => {
  const api = await adminApi();
  try {
    const channelId = await configureLabelCarriers(api);
    const carriers = await labelCarriersStatus(api, channelId);
    const mr = carriers.find((carrier) => carrier.carrier_code === 'mondial_relay');
    const chr = carriers.find((carrier) => carrier.carrier_code === 'chronopost');
    expect(mr, 'Mondial Relay readiness').toMatchObject({
      supported: true,
      ready: true,
      status: 'ready',
      credentials_present: true,
      sender_configured: true,
      product_code_configured: false,
      format: MR_LABEL_FORMAT,
      supports_cancellation: false,
    });
    expect(chr, 'Chronopost readiness').toMatchObject({
      supported: true,
      ready: true,
      status: 'ready',
      credentials_present: true,
      sender_configured: true,
      product_code_configured: true,
      format: CHRONOPOST_LABEL_FORMAT,
      supports_cancellation: true,
    });

    // Presence only: neither the readiness endpoint nor the config values may echo a credential.
    for (const [label, text] of [
      ['label readiness', JSON.stringify(carriers)],
      ['resolved config', JSON.stringify(await getConfigValues(api, channelId))],
    ] as const) {
      for (const secret of LABEL_SECRETS) {
        expect(text.includes(secret), `${label} leaks credential « ${secret} »`).toBe(false);
      }
    }

    // Sender and format values (not secrets) are resolved for both carriers.
    const config = await getConfigValues(api, channelId);
    for (const moduleId of ['shipping_mondial_relay', 'shipping_chronopost']) {
      expect(configValue(config, moduleId, 'label.sender.company')).toBe(LABEL_SENDER.company);
      expect(configValue(config, moduleId, 'label.sender.city')).toBe(LABEL_SENDER.city);
    }
    expect(configValue(config, 'shipping_mondial_relay', 'label.format')).toBe(MR_LABEL_FORMAT);
    expect(configValue(config, 'shipping_chronopost', 'label.format')).toBe(CHRONOPOST_LABEL_FORMAT);
  } finally {
    await api.dispose();
  }
});

// ============================================================================
// 2. R5a — Mondial Relay label from the Admin UI (R5a, R5c duplicate on created)
// ============================================================================

test('R5a Mondial Relay: Admin dialog → created label → PDF digest → parcel as tracking → dispatch e-mail → guest tracking', async ({
  page,
  context,
}) => {
  const api = await adminApi();
  await configureLabelCarriers(api);
  await addAdminCookies(context, api);

  const email = `mr.label.${Date.now()}@example.test`;
  const { orderNumber, trackingPath } = await placeGuestPickupOrder(page, 'mondial_relay', email, {
    captureTracking: true,
  });
  expect(trackingPath, 'guest tracking link e-mail').toMatch(/\/suivi-commande#t=/);
  const { orderId } = await confirmBankTransfer(api, orderNumber);
  const shipment = await createFullShipment(api, orderId);
  mrOrderId = orderId;
  mrShipmentId = shipment.id;
  mrShipmentNumber = shipment.shipment_number;
  expect(shipment.carrier_code).toBe('mondial_relay');
  expect(shipment.method_code).toBe('relay');

  // Server truth before generating: ready capability, A5 format, weight prefilled from the item.
  const initialShipments = await orderShipments(api, orderId);
  const initial = initialShipments.find((item) => item.id === shipment.id)!;
  expect(initial.suggested_label_weight_grams, '1 × plaid 1200 g').toBe(UNIT_WEIGHT_GRAMS);
  expect(initial.label_capability).toMatchObject({
    supported: true,
    ready: true,
    status: 'ready',
    format: MR_LABEL_FORMAT,
    can_generate: true,
    supports_cancellation: false,
  });
  const recipient = initial.label_recipient!;
  expect(recipient.masked, 'owner sees the full recipient preview').toBe(false);
  expect(recipient.name).toBe(RECIPIENT_NAME);
  expect(recipient.phone).toBe(RECIPIENT_PHONE_E164);
  expect(recipient.email).toBe(email);
  const frozenPoint = recipient.pickup_point!;
  expect(frozenPoint).toMatchObject({
    name: FROZEN_POINTS.mondial_relay.name,
    point_id: FROZEN_POINTS.mondial_relay.id,
    postcode: FROZEN_POINTS.mondial_relay.postcode,
    city: FROZEN_POINTS.mondial_relay.city,
  });

  await page.goto(adminOrderUrl(orderId));
  const row = shipmentRow(page, shipment.shipment_number);
  await expect(row).toBeVisible();
  const panel = row.getByTestId('shipment-label-panel');
  await expect(panel).toBeVisible();
  const generate = panel.getByTestId('generate-label-button');
  await expect(generate).toHaveText("Générer l'étiquette");
  await expect(generate).toBeVisible();
  // No label yet: honest empty state.
  await expect(panel.getByTestId('no-shipment-label')).toContainText('Aucune étiquette pour cette expédition.');

  // Keyboard reachability: Enter opens the dialog, focus lands on the weight field, Escape closes
  // it and focus returns to the trigger.
  await generate.focus();
  await page.keyboard.press('Enter');
  const dialog = page.getByRole('dialog', { name: "Générer l'étiquette" });
  await expect(dialog).toBeVisible();
  await expect.poll(() => activeTestId(page)).toBe('label-weight-input');
  await expect(dialog.getByTestId('label-weight-input')).toHaveValue(String(UNIT_WEIGHT_GRAMS));
  // Dialog content: recipient (name / address / phone / e-mail), frozen point, format, weight.
  await expect(dialog.getByTestId('label-recipient-name')).toHaveText(recipient.name);
  for (const line of recipientAddressLines(recipient)) {
    await expect(dialog.getByTestId('label-recipient')).toContainText(line);
  }
  await expect(dialog.getByTestId('label-recipient')).toContainText(`Téléphone : ${recipient.phone}`);
  await expect(dialog.getByTestId('label-recipient')).toContainText(`E-mail : ${recipient.email}`);
  const dialogPoint = dialog.getByTestId('label-pickup-point');
  await expect(dialogPoint).toContainText(frozenPoint.name);
  await expect(dialogPoint).toContainText(`ID ${frozenPoint.point_id}`);
  await expect(dialogPoint).toContainText(pickupAddressLine(frozenPoint));
  await expect(dialog.getByTestId('label-format')).toContainText(`Format de l'étiquette : ${MR_LABEL_FORMAT.toUpperCase()}`);
  // Tab stays inside the modal dialog.
  await page.keyboard.press('Tab');
  await expect.poll(() => focusInsideDialog(page), { message: 'Tab stays inside the dialog' }).toBe(true);
  await auditDialogAtViewports(page, dialog, 'generate label dialog');
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect.poll(() => activeTestId(page), { message: 'focus restored to the generate button' }).toBe(
    'generate-label-button',
  );

  // Real generation through the UI.
  await generate.click();
  await expect(dialog).toBeVisible();
  const generateResponse = page.waitForResponse(
    (response) =>
      response.request().method() === 'POST' &&
      response.url().endsWith(`/api/admin/v1/shipments/${shipment.id}/labels`),
  );
  await dialog.getByTestId('label-generate-submit').click();
  expect((await generateResponse).status(), 'label request answered 201').toBe(201);
  await expect(dialog).toHaveCount(0);

  const created = await waitForShipmentLabel(
    api,
    orderId,
    shipment.id,
    (label) => label.status === 'created',
    'Mondial Relay label created',
  );
  const label = created.label;
  mrFirstLabelId = label.id;
  expect(label.carrier_reference, 'carrier reference LBL-…').toMatch(/^LBL-[0-9A-F]{11}$/);
  expect(label.label_format).toBe(MR_LABEL_FORMAT);
  expect(label.weight_grams).toBe(UNIT_WEIGHT_GRAMS);
  expect(label.attempts).toBe(1);
  expect(label.requested_by_admin_name).toBe('Admin Gelyan');
  expect(label.parcel_number, 'parcel number recorded').toBeTruthy();
  const parcel = label.parcel_number!;
  mrParcel = parcel;
  const trackingUrl = mrTrackingUrl(parcel);
  expect(label.label_sha256, 'digest recorded').toMatch(/^[0-9a-f]{64}$/);

  // Server truth after creation: parcel number is the shipment tracking number, trusted URL, and
  // generating a label never marks the shipment shipped.
  const afterCreate = (await orderShipments(api, orderId)).find((item) => item.id === shipment.id)!;
  expect(afterCreate.status, 'label generation never marks the shipment shipped').toBe('created');
  expect(afterCreate.tracks).toHaveLength(1);
  expect(afterCreate.tracks[0]).toMatchObject({
    carrier_code: 'mondial_relay',
    tracking_number: parcel,
    tracking_url: trackingUrl,
  });
  expect(afterCreate.tracks[0].source_label_id, 'tracking row is linked to its label (P14H-014/022)').toBe(
    label.id,
  );
  // P14H-014: a label-created tracking row cannot be deleted like a manual one; only voiding the
  // label removes it.
  const manualTrackDelete = await api.delete(
    `/api/admin/v1/shipments/${shipment.id}/tracks/${afterCreate.tracks[0].id}`,
  );
  expect(manualTrackDelete.status(), 'manual delete of a label-created tracking row').toBe(409);
  expect((await manualTrackDelete.json()).type).toBe('urn:gelyan:error:label_tracking_locked');
  expect(afterCreate.label_capability.can_generate, 'active label blocks generation').toBe(false);
  expect(afterCreate.label_capability.generate_blocked_reason).toContain('déjà demandée, créée ou incertaine');

  // UI: created label row, parcel number, carrier reference, format, tracking links, no generate button.
  const item = await expectLabelStatus(row, label.id, 'created');
  await expect(item.getByTestId('label-status-badge')).toContainText('Créée');
  await expect(item.getByTestId('label-carrier-reference')).toHaveText(label.carrier_reference);
  await expect(item.getByTestId('label-parcel-number')).toHaveText(parcel);
  await expect(item).toContainText('Format');
  await expect(item).toContainText('A5');
  await expect(item).toContainText('Tentatives');
  const labelTracking = item.getByTestId('label-tracking-link');
  await expect(labelTracking).toHaveAttribute('href', trackingUrl);
  await expect(labelTracking).toHaveAttribute('target', '_blank');
  await expect(labelTracking).toContainText(`Suivre le colis ${parcel}`);
  const trackRowLink = row.getByRole('link', { name: 'Suivi transporteur' });
  await expect(trackRowLink).toHaveAttribute('href', trackingUrl);
  await expect(row.getByText(parcel, { exact: true }).first()).toBeVisible();
  // P14H-014: the label-created tracking row is flagged as label-origin and cannot be deleted by
  // hand from the Admin panel.
  const labelTrackRow = row.locator(
    `[data-testid="shipment-track"][data-track-id="${afterCreate.tracks[0].id}"]`,
  );
  await expect(labelTrackRow.getByTestId('track-label-origin')).toContainText("Ajouté par l'étiquette");
  await expect(
    labelTrackRow.getByRole('button', { name: `Supprimer le numéro de suivi ${parcel}` }),
  ).toHaveCount(0);
  await expect(panel.getByTestId('generate-label-button')).toHaveCount(0);
  await expect(panel.getByTestId('label-blocked-reason')).toContainText('déjà demandée, créée ou incertaine');

  // Order-history audit trail (P14H-029): the automatic label note is displayed in French with the
  // carrier title, the label reference, the shipment and the weight — never the raw English
  // sentence or storage codes.
  const history = orderHistorySection(page);
  await expect(history).toContainText(
    `Étiquette demandée · Mondial Relay · référence ${label.carrier_reference} · expédition ${shipment.shipment_number} · poids ${UNIT_WEIGHT_GRAMS.toLocaleString('fr-FR')} g`,
  );
  const requestHistoryText = await history.innerText();
  expect(requestHistoryText, 'P14H-029: raw English label note never reaches the screen').not.toContain(
    'Shipment label ',
  );
  expect(requestHistoryText, 'P14H-029: raw carrier code never reaches the screen').not.toContain(
    'mondial_relay',
  );

  // R5c: a second request while a created label exists answers 409 label_already_exists.
  const duplicate = await requestLabelApi(api, shipment.id);
  expect(duplicate.status(), 'second request with an active created label').toBe(409);
  expect((await duplicate.json()).type).toBe('urn:gelyan:error:label_already_exists');
  await expect(panel.getByTestId('generate-label-button')).toHaveCount(0);

  // Download: API contract (no-store, digest verified, ETag) and the UI download event.
  const apiFile = await labelFileApi(api, label.id);
  expect(apiFile.response.status(), 'label file download').toBe(200);
  expect(apiFile.response.headers()['content-type']).toContain('application/pdf');
  expect(apiFile.response.headers()['cache-control']).toContain('no-store');
  expect(apiFile.response.headers()['content-disposition']).toContain(`etiquette-${parcel}.pdf`);
  expect(apiFile.etag, 'ETag quotes the recorded SHA-256').toBe(`"${label.label_sha256}"`);
  expect(apiFile.sha256, 'digest verified by the API').toBe(label.label_sha256);
  expect(apiFile.bytes.subarray(0, 5).toString('latin1')).toBe('%PDF-');
  const downloaded = await downloadLabelViaUi(page, item.getByTestId('label-download-button'));
  expect(downloaded.filename).toBe(`etiquette-${parcel}.pdf`);
  expect(downloaded.bytes.subarray(0, 5).toString('latin1'), 'downloaded file is a PDF').toBe('%PDF-');
  expect(sha256Hex(downloaded.bytes), 'downloaded file SHA-256').toBe(label.label_sha256);
  expect(sha256Hex(apiFile.bytes), 'API and UI bytes match').toBe(sha256Hex(downloaded.bytes));

  // axe WCAG 2.1 AA + reflow on the order detail with the created label panel at 375 and 1280 px.
  await auditAtViewports(page, 'order detail with created Mondial Relay label');

  // Mark the shipment shipped through the UI: the dispatch e-mail carries the parcel number and the
  // trusted tracking link built by the carrier crate.
  const shippedAt = Date.now();
  await row.getByRole('button', { name: 'Expédier' }).click();
  await expect(row).toContainText('Expédiée');
  await until(async () => {
    const items = await orderShipments(api, orderId);
    return items.find((entry) => entry.id === shipment.id)?.status === 'shipped';
  }, 'Mondial Relay shipment marked shipped');
  const dispatchMail = await mailedMessage(
    email,
    new RegExp(`Votre expédition ${shipment.shipment_number} a été envoyée`),
    shippedAt,
  );
  expect(dispatchMail).toContain(`numéro de suivi ${parcel}`);
  expect(dispatchMail, 'dispatch e-mail carries the trusted tracking link').toContain(trackingUrl);
  expect(dispatchMail).toMatch(
    new RegExp(`— https://www\\.mondialrelay\\.fr/suivi-de-colis\\?numeroExpedition=${parcel}`),
  );

  // Guest tracking page shows the parcel number and the same trusted link.
  await page.goto(trackingPath!);
  await expect(page.getByTestId('order-pickup-point')).toContainText(FROZEN_POINTS.mondial_relay.name);
  const trackingLink = page.getByRole('link', { name: new RegExp(`Suivre le colis ${parcel}`) });
  await expect(trackingLink).toBeVisible();
  await expect(trackingLink).toHaveAttribute('href', trackingUrl);
  await expect(trackingLink).toHaveAttribute('target', '_blank');
  await api.dispose();
});

// ============================================================================
// 3. R5a portal void — Mondial Relay has no published cancellation service
// ============================================================================

test('R5a portal void: created Mondial Relay label cancelled after portal confirmation, file deleted, tracking removed, slot released', async ({
  page,
  context,
}) => {
  const api = await adminApi();
  await configureLabelCarriers(api);
  await addAdminCookies(context, api);
  expect(mrOrderId, 'Mondial Relay order prepared by the previous test').toBeTruthy();
  expect(mrFirstLabelId, 'Mondial Relay label created by the previous test').toBeTruthy();
  const callsBefore = (await mrState()).labelCalls;
  const beforeVoid = (await orderShipments(api, mrOrderId))
    .find((entry) => entry.id === mrShipmentId)!
    .labels.find((label) => label.id === mrFirstLabelId)!;
  expect(beforeVoid.status).toBe('created');

  await page.goto(adminOrderUrl(mrOrderId));
  const row = shipmentRow(page, mrShipmentNumber);
  await expect(row).toBeVisible();
  const panel = row.getByTestId('shipment-label-panel');
  const item = await expectLabelStatus(row, mrFirstLabelId, 'created');
  // The label was created and the shipment shipped in the previous test.
  await expect(row).toContainText('Expédiée');
  await expect(panel.getByTestId('generate-label-button')).toHaveCount(0);

  // Keyboard: Enter opens the void dialog; portal mode needs the explicit portal confirmation.
  const voidButton = item.getByTestId('label-void-button');
  await expect(voidButton).toHaveText("Annuler l'étiquette");
  await voidButton.focus();
  await page.keyboard.press('Enter');
  // Portal mode (Mondial Relay has no cancellation service): the dialog title names the portal
  // confirmation (P14H-021 wording shared with the reconciliation path).
  let dialog = page.getByRole('dialog', { name: "Confirmer l'annulation sur le portail ?" });
  await expect(dialog).toBeVisible();
  await expect(dialog).toContainText('Annulation à confirmer sur le portail du transporteur');
  await expect(dialog).toContainText('Mondial Relay');
  await expect(dialog).toContainText('sur le portail de Mondial Relay');
  // A created label carries its carrier portal URL too, so the portal-mode dialog links to the
  // Mondial Relay merchant portal (where the letter of transport must be cancelled first).
  const portalLink = dialog.getByTestId('label-void-portal-link');
  await expect(portalLink).toHaveAttribute('href', MR_PORTAL_URL);
  await expect(portalLink).toHaveAttribute('target', '_blank');
  await expect(portalLink).toHaveAttribute('rel', /noopener/);
  await expect(portalLink).toHaveAttribute('rel', /noreferrer/);
  const confirmBox = dialog.getByRole('checkbox', {
    name: /Je confirme avoir annulé la lettre de transport sur le portail de Mondial Relay/,
  });
  await expect(confirmBox).toBeVisible();
  await expect(dialog.getByTestId('label-void-submit')).toBeDisabled();
  await auditDialogAtViewports(page, dialog, 'Mondial Relay portal void dialog');
  // The dialog starts with the confirmation checkbox focused (cdkFocusInitial); Escape closes it
  // and restores focus to the void button.
  await expect.poll(() => focusInsideDialog(page), { message: 'focus inside the void dialog' }).toBe(true);
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect.poll(() => activeTestId(page), { message: 'focus restored to the void button' }).toBe(
    'label-void-button',
  );

  const reason = 'Colis annulé sur le portail Mondial Relay';
  await voidButton.click();
  dialog = page.getByRole('dialog', { name: "Confirmer l'annulation sur le portail ?" });
  await expect(dialog).toBeVisible();
  const confirmAgain = dialog.getByRole('checkbox', {
    name: /Je confirme avoir annulé la lettre de transport sur le portail de Mondial Relay/,
  });
  await expect(dialog.getByTestId('label-void-submit')).toBeDisabled();
  await confirmAgain.check();
  await expect(confirmAgain).toBeChecked();
  await expect(dialog.getByTestId('label-void-submit')).toBeEnabled();
  await dialog.getByTestId('label-void-reason').fill(reason);
  const voidResponse = page.waitForResponse(
    (response) =>
      response.request().method() === 'POST' &&
      response.url().endsWith(`/api/admin/v1/shipment-labels/${mrFirstLabelId}/void`),
  );
  await dialog.getByTestId('label-void-submit').click();
  expect((await voidResponse).status(), 'portal void answered 200').toBe(200);
  await expect(dialog).toHaveCount(0);

  const voided = await waitForShipmentLabel(
    api,
    mrOrderId,
    mrShipmentId,
    (label) => label.id === mrFirstLabelId && label.status === 'voided',
    'Mondial Relay label voided through the portal path',
  );
  // The portal path never calls a carrier cancellation service (Mondial Relay has none).
  expect((await mrState()).labelCalls, 'no carrier call for a portal void').toBe(callsBefore);

  // Server truth: file deleted, tracking row removed, parcel number and digest kept, shipment status untouched.
  expect(voided.label).toMatchObject({
    status: 'voided',
    void_mode: 'portal',
    void_reason: reason,
    voided_by_admin_name: 'Admin Gelyan',
    file_available: false,
    download_allowed: false,
    void_allowed: false,
    retry_allowed: false,
    carrier_reference: beforeVoid.carrier_reference,
  });
  expect(voided.label.file_deleted_at, 'file deletion stamped').toBeTruthy();
  expect(voided.label.parcel_number, 'parcel number kept for audit').toBe(mrParcel);
  expect(voided.label.label_sha256, 'digest kept for audit').toMatch(/^[0-9a-f]{64}$/);
  expect(voided.shipment.tracks, 'tracking row created by the label is removed').toEqual([]);
  expect(voided.shipment.status, 'voiding never rewrites the merchant shipment status').toBe('shipped');
  const deletedFile = await labelFileApi(api, mrFirstLabelId);
  expect(deletedFile.response.status(), 'download after void').toBe(409);
  expect((await deletedFile.response.json()).type).toBe('urn:gelyan:error:label_file_deleted');

  // UI: Annulée badge, void audit (mode, date, operator, reason), no download, no tracking number.
  const voidedItem = await expectLabelStatus(row, mrFirstLabelId, 'voided');
  await expect(voidedItem.getByTestId('label-status-badge')).toContainText('Annulée');
  const audit = voidedItem.getByTestId('label-void-audit');
  await expect(audit).toContainText('Annulée sur le portail du transporteur');
  await expect(audit).toContainText('Admin Gelyan');
  await expect(audit).toContainText(reason);
  await expect(voidedItem.getByTestId('label-download-button')).toHaveCount(0);
  await expect(voidedItem.getByTestId('label-tracking-link')).toHaveCount(0);
  await expect(voidedItem.getByTestId('label-void-button')).toHaveCount(0);
  await expect(voidedItem.getByTestId('label-void-portal-button')).toHaveCount(0);
  await expect(voidedItem.getByTestId('label-retry-button')).toHaveCount(0);
  await expect(row.getByRole('link', { name: 'Suivi transporteur' })).toHaveCount(0);
  await expect(row.getByTestId('track-label-origin')).toHaveCount(0);
  await expect(row).toContainText('Aucun numéro de suivi.');
  // The voided label row keeps the parcel number for audit, while the shipment tracking row is gone.
  await expect(voidedItem.getByTestId('label-parcel-number')).toHaveText(mrParcel);
  await expect(voidedItem.getByTestId('label-tracking-note')).toHaveCount(0);
  // The active-label slot is released: the generate button is back and the order history records the void.
  await expect(panel.getByTestId('generate-label-button')).toBeVisible();
  await expect(panel.getByTestId('label-blocked-reason')).toHaveCount(0);
  // Order history (P14H-029): French timeline event carrying the reference and shipment, with the
  // free operator reason kept as the note and no raw English sentence or `(portal)` code.
  const history = orderHistorySection(page);
  await expect(history).toContainText(
    `Étiquette annulée sur le portail du transporteur · référence ${voided.label.carrier_reference} · expédition ${mrShipmentNumber}`,
  );
  await expect(history).toContainText(reason);
  const voidHistoryText = await history.innerText();
  expect(voidHistoryText).not.toContain('Shipment label ');
  expect(voidHistoryText).not.toMatch(/\((portal|carrier)\)/);
  const apiAfterVoid = await orderShipments(api, mrOrderId);
  expect(apiAfterVoid[0].label_capability.can_generate, 'active-label slot released').toBe(true);

  await auditAtViewports(page, 'order detail with voided Mondial Relay label');

  // The released slot accepts a new label (new label id, newest first); this also proves the
  // partial unique index no longer blocks the shipment.
  await panel.getByTestId('generate-label-button').click();
  const generateDialog = page.getByRole('dialog', { name: "Générer l'étiquette" });
  await expect(generateDialog).toBeVisible();
  await expect(generateDialog.getByTestId('label-weight-input')).toHaveValue(String(UNIT_WEIGHT_GRAMS));
  await generateDialog.getByTestId('label-generate-submit').click();
  await expect(generateDialog).toHaveCount(0);
  const second = await waitForShipmentLabel(
    api,
    mrOrderId,
    mrShipmentId,
    (label) => label.status === 'created' && label.id !== mrFirstLabelId,
    'second Mondial Relay label created after the void released the slot',
  );
  expect(second.label.id).not.toBe(mrFirstLabelId);
  expect(second.label.parcel_number).toBeTruthy();
  const secondItem = await expectLabelStatus(row, second.label.id, 'created');
  await expect(secondItem.getByTestId('label-status-badge')).toContainText('Créée');
  await expect(row.locator('[data-testid="shipment-label"]')).toHaveCount(2);
  await expect(panel.getByTestId('generate-label-button')).toHaveCount(0);
  await expect(panel.getByTestId('label-blocked-reason')).toContainText('déjà demandée, créée ou incertaine');
  await api.dispose();
});

// ============================================================================
// 4. R5a + R5b — Chronopost: invalid PDF → uncertain → confirmed retry → PDF → carrier cancel
// ============================================================================

test('R5a + R5b Chronopost: invalid PDF → uncertain label, confirmed retry, PDF digest, carrier-service cancellation', async ({
  page,
  context,
}) => {
  const api = await adminApi();
  await configureLabelCarriers(api);
  await addAdminCookies(context, api);
  const email = `chr.label.${Date.now()}@example.test`;
  const callsBefore = (await chrState()).labelCalls;

  // The local Chronopost mock answers `shippingMultiParcelV7` with a non-PDF payload: the crate
  // classifies that malformed answer as uncertain and never retries it by itself.
  await chrControl({ labelMode: 'invalid_pdf', cancelMode: 'success' });
  const { orderNumber } = await placeGuestPickupOrder(page, 'chronopost', email);
  const { orderId } = await confirmBankTransfer(api, orderNumber);
  const shipment = await createFullShipment(api, orderId);
  expect(shipment.carrier_code).toBe('chronopost');
  expect(shipment.method_code).toBe('pickup');
  const initial = (await orderShipments(api, orderId)).find((item) => item.id === shipment.id)!;
  expect(initial.suggested_label_weight_grams).toBe(UNIT_WEIGHT_GRAMS);
  expect(initial.label_capability).toMatchObject({
    supported: true,
    ready: true,
    status: 'ready',
    format: CHRONOPOST_LABEL_FORMAT,
    supports_cancellation: true,
    can_generate: true,
  });
  const recipient = initial.label_recipient!;
  expect(recipient.name).toBe(RECIPIENT_NAME);
  expect(recipient.phone).toBe(RECIPIENT_PHONE_E164);
  const frozenPoint = recipient.pickup_point!;
  expect(frozenPoint).toMatchObject({
    name: FROZEN_POINTS.chronopost.name,
    point_id: FROZEN_POINTS.chronopost.id,
  });

  await page.goto(adminOrderUrl(orderId));
  const row = shipmentRow(page, shipment.shipment_number);
  await expect(row).toBeVisible();
  const panel = row.getByTestId('shipment-label-panel');
  await expect(panel.getByTestId('generate-label-button')).toBeVisible();
  await panel.getByTestId('generate-label-button').click();
  const generateDialog = page.getByRole('dialog', { name: "Générer l'étiquette" });
  await expect(generateDialog).toBeVisible();
  await expect(generateDialog.getByTestId('label-recipient-name')).toHaveText(recipient.name);
  for (const line of recipientAddressLines(recipient)) {
    await expect(generateDialog.getByTestId('label-recipient')).toContainText(line);
  }
  await expect(generateDialog.getByTestId('label-recipient')).toContainText(`Téléphone : ${recipient.phone}`);
  await expect(generateDialog.getByTestId('label-pickup-point')).toContainText(frozenPoint.name);
  await expect(generateDialog.getByTestId('label-pickup-point')).toContainText(`ID ${frozenPoint.point_id}`);
  await expect(generateDialog.getByTestId('label-pickup-point')).toContainText(pickupAddressLine(frozenPoint));
  await expect(generateDialog.getByTestId('label-format')).toContainText('10 × 15 cm');
  await expect(generateDialog.getByTestId('label-weight-input')).toHaveValue(String(UNIT_WEIGHT_GRAMS));
  await generateDialog.getByTestId('label-generate-submit').click();
  await expect(generateDialog).toHaveCount(0);

  // Uncertain state: carrier reference, portal verification link, « Relancer quand même » and
  // « Annuler l'étiquette », no PDF, no automatic retry.
  const uncertain = (
    await waitForShipmentLabel(
      api,
      orderId,
      shipment.id,
      (label) => label.status === 'uncertain',
      'Chronopost label uncertain after invalid PDF',
    )
  ).label;
  expect(uncertain.failure_category).toBe('invalid_pdf');
  expect(uncertain.attempts).toBe(1);
  expect(uncertain.parcel_number).toBeNull();
  expect(uncertain.label_sha256).toBeNull();
  expect(uncertain.portal_url).toBe(CHRONOPOST_PORTAL_URL);
  expect(uncertain.carrier_reference).toMatch(/^LBL-[0-9A-F]{11}$/);
  expect(uncertain).toMatchObject({
    retry_allowed: true,
    void_allowed: true,
    download_allowed: false,
    file_available: false,
  });
  expect((await chrState()).labelCalls, 'one carrier call, no automatic retry').toBe(callsBefore + 1);

  const uncertainItem = await expectLabelStatus(row, uncertain.id, 'uncertain');
  await expect(uncertainItem.getByTestId('label-status-badge')).toContainText('Incertaine');
  await expect(uncertainItem.getByTestId('label-carrier-reference')).toHaveText(uncertain.carrier_reference);
  await expect(uncertainItem.getByTestId('label-uncertain-note')).toContainText('Issue incertaine');
  await expect(uncertainItem.getByTestId('label-attempt-audit')).toBeVisible();
  await expect(uncertainItem).toContainText('Tentatives');
  const uncertainPortal = uncertainItem.getByTestId('label-portal-link');
  await expect(uncertainPortal).toHaveText('Vérifier sur le portail du transporteur');
  await expect(uncertainPortal).toHaveAttribute('href', CHRONOPOST_PORTAL_URL);
  await expect(uncertainPortal).toHaveAttribute('target', '_blank');
  await expect(uncertainPortal).toHaveAttribute('rel', /noopener/);
  await expect(uncertainPortal).toHaveAttribute('rel', /noreferrer/);
  const retryButton = uncertainItem.getByTestId('label-retry-button');
  await expect(retryButton).toHaveText('Relancer quand même');
  await expect(uncertainItem.getByTestId('label-void-button')).toHaveText("Annuler l'étiquette");
  // The explicit portal-confirmation entry point is offered for a `created` label only (P14H-021).
  await expect(uncertainItem.getByTestId('label-void-portal-button')).toHaveCount(0);
  await expect(uncertainItem.getByTestId('label-download-button')).toHaveCount(0);
  await expect(uncertainItem.getByTestId('label-parcel-number')).toHaveCount(0);
  await expect(panel.getByTestId('generate-label-button')).toHaveCount(0);
  await expect(panel.getByTestId('label-blocked-reason')).toContainText('déjà demandée, créée ou incertaine');

  await auditAtViewports(page, 'order detail with uncertain Chronopost label');

  // Retry requires explicit confirmation; Gelyan never retries an uncertain label on its own.
  await retryButton.focus();
  await page.keyboard.press('Enter');
  let retryDialog = page.getByRole('dialog', { name: "Relancer l'étiquette incertaine ?" });
  await expect(retryDialog).toBeVisible();
  await expect(retryDialog).toContainText('Gelyan ne relance jamais une étiquette incertaine automatiquement');
  await expect(retryDialog).toContainText(shipment.shipment_number);
  await expect(retryDialog).toContainText(uncertain.carrier_reference);
  const retryPortal = retryDialog.getByTestId('label-retry-portal-link');
  await expect(retryPortal).toHaveAttribute('href', CHRONOPOST_PORTAL_URL);
  await expect(retryPortal).toHaveAttribute('target', '_blank');
  const retryConfirm = retryDialog.getByRole('checkbox', { name: /Je confirme vouloir relancer/ });
  await expect(retryConfirm).toBeVisible();
  await expect(retryDialog.getByTestId('label-retry-submit')).toBeDisabled();
  await expect(retryDialog.getByTestId('label-retry-submit')).toHaveText('Relancer quand même');
  await auditDialogAtViewports(page, retryDialog, 'retry uncertain label dialog');
  await expect.poll(() => focusInsideDialog(page), { message: 'focus inside the retry dialog' }).toBe(true);
  // Escape closes the dialog and restores focus to the retry button; the label stays uncertain.
  await page.keyboard.press('Escape');
  await expect(retryDialog).toHaveCount(0);
  await expect.poll(() => activeTestId(page), { message: 'focus restored to the retry button' }).toBe(
    'label-retry-button',
  );
  await expectLabelStatus(row, uncertain.id, 'uncertain');

  const retryReason = 'Vérifié sur le portail Chronopost : aucun colis créé';
  await retryButton.click();
  retryDialog = page.getByRole('dialog', { name: "Relancer l'étiquette incertaine ?" });
  await expect(retryDialog).toBeVisible();
  await expect(retryDialog.getByTestId('label-retry-submit')).toBeDisabled();
  await retryDialog.getByRole('checkbox', { name: /Je confirme vouloir relancer/ }).check();
  await expect(retryDialog.getByRole('checkbox', { name: /Je confirme vouloir relancer/ })).toBeChecked();
  await expect(retryDialog.getByTestId('label-retry-submit')).toBeEnabled();
  await retryDialog.getByTestId('label-retry-reason').fill(retryReason);
  // The carrier is healthy again: the confirmed retry creates the label (same carrier reference).
  await chrControl({ labelMode: 'success' });
  const callsBeforeRetry = (await chrState()).labelCalls;
  const retryResponse = page.waitForResponse(
    (response) =>
      response.request().method() === 'POST' &&
      response.url().endsWith(`/api/admin/v1/shipment-labels/${uncertain.id}/retry`),
  );
  await retryDialog.getByTestId('label-retry-submit').click();
  expect((await retryResponse).status(), 'confirmed retry answered 200').toBe(200);
  await expect(retryDialog).toHaveCount(0);

  const created = (
    await waitForShipmentLabel(
      api,
      orderId,
      shipment.id,
      (label) => label.id === uncertain.id && label.status === 'created',
      'Chronopost label created after the confirmed retry',
    )
  ).label;
  expect((await chrState()).labelCalls, 'the confirmed retry made a second carrier call').toBe(callsBeforeRetry + 1);
  expect((await chrState()).labelCalls).toBe(callsBefore + 2);
  const parcel = created.parcel_number!;
  const trackingUrl = chronopostTrackingUrl(parcel);
  expect(parcel).toMatch(/^CR\d+FR$/);
  expect(created.label_format, 'Chronopost records the configured format').toBe(CHRONOPOST_LABEL_FORMAT);
  expect(created.carrier_reference, 'retry keeps the same carrier reference').toBe(uncertain.carrier_reference);
  expect(created.attempts, 'two attempts recorded').toBe(2);
  expect(created.operator_retry_at).toBeTruthy();
  expect(created.operator_retry_by_admin_name).toBe('Admin Gelyan');
  expect(created.operator_retry_reason).toBe(retryReason);
  expect(created.attempt_started_at).toBeTruthy();
  expect(created.attempt_finished_at).toBeTruthy();
  // Created labels carry their carrier portal URL too (used by the portal-mode void dialog for a
  // carrier without a cancellation service); the panel's portal link stays uncertain-only.
  expect(created.portal_url).toBe(CHRONOPOST_PORTAL_URL);
  expect(created).toMatchObject({
    retry_allowed: false,
    void_allowed: true,
    download_allowed: true,
    file_available: true,
  });
  // The tracking row added by the label carries the trusted carrier URL and its source label id.
  const afterRetry = (await orderShipments(api, orderId)).find((item) => item.id === shipment.id)!;
  expect(afterRetry.tracks).toHaveLength(1);
  expect(afterRetry.tracks[0]).toMatchObject({
    carrier_code: 'chronopost',
    tracking_number: parcel,
    tracking_url: trackingUrl,
    source_label_id: created.id,
  });

  // UI after retry: Créée, parcel number, retry & attempt audit, download, void.
  const createdItem = await expectLabelStatus(row, created.id, 'created');
  await expect(createdItem.getByTestId('label-status-badge')).toContainText('Créée');
  await expect(createdItem.getByTestId('label-parcel-number')).toHaveText(parcel);
  await expect(createdItem.getByTestId('label-carrier-reference')).toHaveText(created.carrier_reference);
  await expect(createdItem).toContainText('10 × 15 cm');
  const retryAudit = createdItem.getByTestId('label-retry-audit');
  await expect(retryAudit).toContainText('Admin Gelyan');
  await expect(retryAudit).toContainText(`motif : ${retryReason}`);
  await expect(createdItem.getByTestId('label-attempt-audit')).toBeVisible();
  await expect(createdItem.getByTestId('label-download-button')).toBeVisible();
  await expect(createdItem.getByTestId('label-void-button')).toBeVisible();
  // P14H-021: a created Chronopost label also offers the explicit portal-reconciliation entry point.
  await expect(createdItem.getByTestId('label-void-portal-button')).toHaveText(
    'Confirmer une annulation sur le portail',
  );
  await expect(createdItem.getByTestId('label-retry-button')).toHaveCount(0);
  await expect(createdItem.getByTestId('label-portal-link')).toHaveCount(0);
  await expect(createdItem.getByTestId('label-uncertain-note')).toHaveCount(0);
  await expect(createdItem.getByTestId('label-tracking-link')).toHaveAttribute('href', trackingUrl);
  await expect(row.getByRole('link', { name: 'Suivi transporteur' })).toHaveAttribute('href', trackingUrl);
  await expect(row.getByTestId('track-label-origin')).toContainText("Ajouté par l'étiquette");
  // Order history (P14H-029): French retry event, free operator reason kept as the note, no raw code.
  const retryHistory = orderHistorySection(page);
  await expect(retryHistory).toContainText(
    `Étiquette relancée après vérification · référence ${created.carrier_reference} · expédition ${shipment.shipment_number} · 1 tentative précédente`,
  );
  await expect(retryHistory).toContainText(retryReason);
  const retryHistoryText = await retryHistory.innerText();
  expect(retryHistoryText).not.toContain('Shipment label ');
  expect(retryHistoryText).not.toContain('retry confirmed');

  // Download the PDF created by the retry: UI download, SHA-256 = label_sha256 = ETag.
  const apiFile = await labelFileApi(api, created.id);
  expect(apiFile.response.status()).toBe(200);
  expect(apiFile.response.headers()['cache-control']).toContain('no-store');
  expect(apiFile.etag).toBe(`"${created.label_sha256}"`);
  expect(apiFile.sha256).toBe(created.label_sha256);
  const downloaded = await downloadLabelViaUi(page, createdItem.getByTestId('label-download-button'));
  expect(downloaded.filename).toBe(`etiquette-${parcel}.pdf`);
  expect(downloaded.bytes.subarray(0, 5).toString('latin1')).toBe('%PDF-');
  expect(sha256Hex(downloaded.bytes)).toBe(created.label_sha256);

  await auditAtViewports(page, 'order detail with created Chronopost label after retry');

  // Cancellation: Chronopost supports `TrackingServiceWS.cancelSkybill` → carrier mode, no checkbox.
  const cancelBefore = (await chrState()).cancelCalls ?? 0;
  const labelCallsBeforeVoid = (await chrState()).labelCalls;
  const voidButton = createdItem.getByTestId('label-void-button');
  await voidButton.focus();
  await page.keyboard.press('Enter');
  let voidDialog = page.getByRole('dialog', { name: "Annuler l'étiquette ?" });
  await expect(voidDialog).toBeVisible();
  await expect(voidDialog).toContainText('Annulation demandée au transporteur');
  await expect(voidDialog).toContainText("service d'annulation de Chronopost");
  await expect(voidDialog).toContainText(parcel);
  await expect(voidDialog.getByTestId('label-void-confirm')).toHaveCount(0);
  await expect(voidDialog.getByTestId('label-void-portal-link')).toHaveCount(0);
  await expect(voidDialog.getByTestId('label-void-submit')).toBeEnabled();
  await auditDialogAtViewports(page, voidDialog, 'carrier cancellation dialog');
  // Escape closes the dialog without cancelling anything and restores focus to the void button.
  await expect
    .poll(() => focusInsideDialog(page), { message: 'focus inside the carrier void dialog' })
    .toBe(true);
  await page.keyboard.press('Escape');
  await expect(voidDialog).toHaveCount(0);
  await expect.poll(() => activeTestId(page), { message: 'focus restored to the void button' }).toBe(
    'label-void-button',
  );
  expect((await chrState()).cancelCalls, 'Escape never calls the carrier cancellation service').toBe(
    cancelBefore,
  );

  const voidReason = 'Annulation avant prise en charge Chronopost';
  await voidButton.click();
  voidDialog = page.getByRole('dialog', { name: "Annuler l'étiquette ?" });
  await expect(voidDialog).toBeVisible();
  await voidDialog.getByTestId('label-void-reason').fill(voidReason);
  const cancelResponse = page.waitForResponse(
    (response) =>
      response.request().method() === 'POST' &&
      response.url().endsWith(`/api/admin/v1/shipment-labels/${created.id}/void`),
  );
  await voidDialog.getByTestId('label-void-submit').click();
  expect((await cancelResponse).status(), 'carrier cancellation answered 200').toBe(200);
  await expect(voidDialog).toHaveCount(0);

  const voided = await waitForShipmentLabel(
    api,
    orderId,
    shipment.id,
    (label) => label.id === created.id && label.status === 'voided',
    'Chronopost label voided through the carrier service',
  );
  expect((await chrState()).cancelCalls, 'cancelSkybill called once').toBe(cancelBefore + 1);
  expect((await chrState()).labelCalls, 'voiding never creates a label').toBe(labelCallsBeforeVoid);
  expect(voided.label).toMatchObject({
    status: 'voided',
    void_mode: 'carrier',
    void_reason: voidReason,
    voided_by_admin_name: 'Admin Gelyan',
    file_available: false,
    download_allowed: false,
    void_allowed: false,
    retry_allowed: false,
    parcel_number: parcel,
  });
  expect(voided.label.file_deleted_at).toBeTruthy();
  expect(voided.label.label_sha256).toBe(created.label_sha256);
  expect(voided.shipment.tracks, 'tracking number removed with the voided label').toEqual([]);
  expect(voided.shipment.status).toBe('created');
  const deletedFile = await labelFileApi(api, created.id);
  expect(deletedFile.response.status()).toBe(409);
  expect((await deletedFile.response.json()).type).toBe('urn:gelyan:error:label_file_deleted');

  const voidedItem = await expectLabelStatus(row, created.id, 'voided');
  await expect(voidedItem.getByTestId('label-status-badge')).toContainText('Annulée');
  const audit = voidedItem.getByTestId('label-void-audit');
  await expect(audit).toContainText('Annulée auprès du transporteur');
  await expect(audit).toContainText('Admin Gelyan');
  await expect(audit).toContainText(voidReason);
  await expect(voidedItem.getByTestId('label-download-button')).toHaveCount(0);
  await expect(voidedItem.getByTestId('label-tracking-link')).toHaveCount(0);
  await expect(voidedItem.getByTestId('label-void-button')).toHaveCount(0);
  await expect(voidedItem.getByTestId('label-void-portal-button')).toHaveCount(0);
  await expect(row.getByRole('link', { name: 'Suivi transporteur' })).toHaveCount(0);
  await expect(row.getByTestId('track-label-origin')).toHaveCount(0);
  await expect(row).toContainText('Aucun numéro de suivi.');
  // The voided label row keeps the parcel number for audit, while the shipment tracking row is gone.
  await expect(voidedItem.getByTestId('label-parcel-number')).toHaveText(parcel);
  await expect(voidedItem.getByTestId('label-tracking-note')).toHaveCount(0);
  await expect(panel.getByTestId('generate-label-button')).toBeVisible();
  await expect(panel.getByTestId('label-blocked-reason')).toHaveCount(0);
  // Order history (P14H-029): French carrier-cancellation event with the free reason; no raw code.
  const voidHistory = orderHistorySection(page);
  await expect(voidHistory).toContainText(
    `Étiquette annulée auprès du transporteur · référence ${created.carrier_reference} · expédition ${shipment.shipment_number}`,
  );
  await expect(voidHistory).toContainText(voidReason);
  const voidHistoryText = await voidHistory.innerText();
  expect(voidHistoryText).not.toContain('Shipment label ');
  expect(voidHistoryText).not.toMatch(/\((portal|carrier)\)/);
  await auditAtViewports(page, 'order detail with voided Chronopost label');
  await api.dispose();
});

// ============================================================================
// 5. R5c — duplicate label request while requested, then while created
// ============================================================================

test('R5c: second label request while requested and while created answers 409 label_already_exists; the UI hides the generate button', async ({
  page,
  context,
}) => {
  const api = await adminApi();
  await configureLabelCarriers(api);
  await addAdminCookies(context, api);
  const email = `mr.duplicate.${Date.now()}@example.test`;
  const { orderNumber } = await placeGuestPickupOrder(page, 'mondial_relay', email);
  const { orderId } = await confirmBankTransfer(api, orderNumber);
  const shipment = await createFullShipment(api, orderId);
  await page.goto(adminOrderUrl(orderId));
  const row = shipmentRow(page, shipment.shipment_number);
  const panel = row.getByTestId('shipment-label-panel');
  await expect(panel.getByTestId('generate-label-button')).toBeVisible();

  // Pin the worker on the mock's explicit label barrier: the label stays `requested` for exactly
  // as long as this test keeps the barrier armed, without any time-based delay. Nothing below
  // depends on how fast the browser executes: the worker cannot finish until the barrier is
  // released after the duplicate request and the `requested` UI assertions.
  await mrControl({ labelHold: true });
  await panel.getByTestId('generate-label-button').click();
  const dialog = page.getByRole('dialog', { name: "Générer l'étiquette" });
  await expect(dialog.getByTestId('label-weight-input')).toHaveValue(String(UNIT_WEIGHT_GRAMS));
  await dialog.getByTestId('label-generate-submit').click();
  await expect(dialog).toHaveCount(0);

  // The worker's carrier call is parked at the barrier: one API2 creation call, for this label.
  await until(async () => (await mrState()).labelHeld === 1, 'worker label call parked at the mock barrier');
  const requested = await waitForShipmentLabel(
    api,
    orderId,
    shipment.id,
    (label) => label.status === 'requested',
    'label requested while the worker is parked at the barrier',
  );
  expect(requested.label.status).toBe('requested');
  const parked = await mrState();
  expect(parked.labelCalls, 'only the worker call reached the mock').toBe(1);
  expect(parked.labelCallLog?.map((call) => call.orderNo), 'the parked call is this label’s reference').toEqual([
    requested.label.carrier_reference,
  ]);
  expect(parked.labelCallLog?.[0]?.held, 'the worker call is parked at the barrier').toBe(true);

  const duplicatePending = await requestLabelApi(api, shipment.id);
  expect(duplicatePending.status(), 'second request while requested').toBe(409);
  expect((await duplicatePending.json()).type).toBe('urn:gelyan:error:label_already_exists');

  // UI: the pending label is shown, the generate button is hidden and the reason is explained.
  await expectLabelStatus(row, requested.label.id, 'requested');
  await expect(panel.getByTestId('generate-label-button')).toHaveCount(0);
  await expect(panel.getByTestId('label-blocked-reason')).toContainText('déjà demandée, créée ou incertaine');
  await expect(row.locator('[data-testid="shipment-label"]')).toHaveCount(1);

  // Release the barrier: the same parked worker call now completes and the label becomes created.
  await mrControl({ labelHold: false });
  const created = await waitForShipmentLabel(
    api,
    orderId,
    shipment.id,
    (label) => label.status === 'created',
    'parked label created after the barrier was released',
  );
  expect(created.label.parcel_number).toBeTruthy();
  const afterRelease = await mrState();
  expect(afterRelease.labelHeld, 'no worker call remains parked at the barrier').toBe(0);
  expect(afterRelease.labelCalls, 'the released worker call is the only carrier call').toBe(1);
  expect(afterRelease.labelPdfCalls, 'one label PDF fetch for the created label').toBe(1);
  expect(afterRelease.labelCallLog?.map((call) => call.orderNo)).toEqual([
    requested.label.carrier_reference,
  ]);

  const duplicateCreated = await requestLabelApi(api, shipment.id);
  expect(duplicateCreated.status(), 'second request while created').toBe(409);
  const problem = await duplicateCreated.json();
  expect(problem.type).toBe('urn:gelyan:error:label_already_exists');
  await expectLabelStatus(row, created.label.id, 'created');
  await expect(panel.getByTestId('generate-label-button')).toHaveCount(0);
  await expect(panel.getByTestId('label-blocked-reason')).toContainText('déjà demandée, créée ou incertaine');
  await expect(row.locator('[data-testid="shipment-label"]')).toHaveCount(1);
  await expect(row.getByTestId('label-download-button')).toBeVisible();
  await api.dispose();
});

// ============================================================================
// 6. Bulk generation from the orders list
// ============================================================================

test('Bulk generation from the orders list: per-shipment report, no carrier call in the request, live region, axe', async ({
  page,
  context,
}) => {
  const api = await adminApi();
  await configureLabelCarriers(api);
  await addAdminCookies(context, api);
  const stamp = Date.now();

  // 1. Eligible Mondial Relay order: shipment, no label.
  const eligible = await placeGuestPickupOrder(page, 'mondial_relay', `bulk.eligible.${stamp}@example.test`);
  const { orderId: eligibleOrderId } = await confirmBankTransfer(api, eligible.orderNumber);
  const eligibleShipment = await createFullShipment(api, eligibleOrderId);
  // 2. Mondial Relay order whose label is already active: its label call is the pinned worker call.
  const existing = await placeGuestPickupOrder(page, 'mondial_relay', `bulk.existing.${stamp}@example.test`);
  const { orderId: existingOrderId } = await confirmBankTransfer(api, existing.orderNumber);
  const existingShipment = await createFullShipment(api, existingOrderId);
  // 3. Paid order without any shipment → rejected.
  const empty = await placeGuestPickupOrder(page, 'mondial_relay', `bulk.empty.${stamp}@example.test`);
  const { orderId: emptyOrderId } = await confirmBankTransfer(api, empty.orderNumber);
  // 4. Standard home-delivery shipment → carrier without label support.
  const standardNumber = await placeGuestStandardOrder(page, `bulk.standard.${stamp}@example.test`);
  const { orderId: standardOrderId } = await confirmBankTransfer(api, standardNumber);
  const standardShipment = await createFullShipment(api, standardOrderId);
  expect(standardShipment.carrier_code).toBe('standard');
  expect(standardShipment.label_capability.supported).toBe(false);

  // Select the four orders in the real orders list.
  await page.goto(adminOrdersUrl);
  const main = page.getByRole('main');
  const selectOrder = async (orderNumber: string) => {
    const row = main.getByRole('row', { name: new RegExp(orderNumber) });
    await expect(row).toBeVisible();
    await row.getByRole('checkbox').check();
  };
  const selectedNumbers = [eligible.orderNumber, existing.orderNumber, empty.orderNumber, standardNumber];
  for (const orderNumber of selectedNumbers) await selectOrder(orderNumber);
  const bulkBar = main.locator('[aria-label="Actions groupées"]');
  await expect(bulkBar).toContainText('4 commandes sélectionnées');
  const bulkButton = page.getByTestId('bulk-generate-labels-button');
  await expect(bulkButton).toBeVisible();
  await expect(bulkButton).toContainText('Générer les étiquettes');

  // Keyboard: Enter opens the bulk dialog, Escape closes it and restores focus to the bulk button.
  // Done before the barrier is armed.
  await bulkButton.focus();
  await page.keyboard.press('Enter');
  let dialog = page.getByRole('dialog', { name: 'Générer les étiquettes' });
  await expect(dialog).toBeVisible();
  await expect(dialog).toContainText('4 commandes sélectionnées');
  await expect.poll(() => focusInsideDialog(page), { message: 'focus inside the bulk dialog' }).toBe(true);
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect.poll(() => activeTestId(page), { message: 'focus restored to the bulk button' }).toBe(
    'bulk-generate-labels-button',
  );

  // Reopen the bulk dialog and leave it ready.
  await bulkButton.click();
  dialog = page.getByRole('dialog', { name: 'Générer les étiquettes' });
  await expect(dialog).toBeVisible();
  for (const orderNumber of selectedNumbers) await expect(dialog).toContainText(orderNumber);

  // --- Explicit mock/worker barrier (P14H-039) ----------------------------------------------
  // Arm the API2 label-creation barrier and request the existing-label order's label: the worker's
  // carrier call parks inside the mock handler (`labelHeld === 1`) and cannot return until this
  // test releases it. The single async worker is therefore provably busy on one identified call,
  // and no bulk job can be claimed while the dialog is submitted. No delay and no timing threshold
  // is involved.
  await mrControl({ labelHold: true });
  const blockerResponse = await requestLabelApi(api, existingShipment.id);
  expect(blockerResponse.status(), 'blocker label requested').toBe(201);
  const blockerLabel = (await blockerResponse.json()) as { carrier_reference: string };
  const blockerRef = blockerLabel.carrier_reference;
  await until(async () => (await mrState()).labelHeld === 1, 'blocker worker call parked at the mock barrier');
  const atBarrier = await mrState();
  expect(atBarrier.labelCalls, 'one carrier call reached the mock before the bulk request').toBe(1);
  expect(atBarrier.labelCallLog, 'the only carrier call is the pinned worker call of the existing-label order').toEqual([
    expect.objectContaining({ orderNo: blockerRef, held: true }),
  ]);

  // Submit the bulk request through the UI while the worker is parked.
  const bulkResponsePromise = page.waitForResponse(
    (response) =>
      response.request().method() === 'POST' && response.url().endsWith('/api/admin/v1/orders/labels'),
  );
  await dialog.getByTestId('bulk-label-submit').click();
  const bulkResponse = await bulkResponsePromise;
  const responseStatus = bulkResponse.status();
  // Snapshot the mock the instant the HTTP response is received, while the barrier is STILL held,
  // then release it immediately — before reading the body or running any assertion. The snapshot
  // is the control of the response: the report is fixed and the mock holds exactly the pinned
  // worker call. Any carrier call made synchronously by the bulk request handler would have
  // appeared in `labelCalls` / `labelHeld` / `labelCallLog`; none did. The pinned call is
  // identified by its label reference, so worker calls and handler calls are distinct.
  const mockAtResponse = await mrState();
  await mrControl({ labelHold: false });
  expect(responseStatus, 'bulk request answered 200').toBe(200);
  const body = (await bulkResponse.json()) as {
    outcomes: { order_id: string; status: string; shipment_number?: string | null }[];
  };
  const statusFor = (orderId: string) => body.outcomes.find((outcome) => outcome.order_id === orderId)?.status;
  expect(statusFor(eligibleOrderId), 'eligible shipment').toBe('requested');
  expect(statusFor(existingOrderId), 'shipment with an active label').toBe('already_exists');
  expect(statusFor(emptyOrderId), 'order without a shipment').toBe('rejected');
  expect(statusFor(standardOrderId), 'carrier without label support').toBe('not_supported');
  expect(body.outcomes).toHaveLength(4);
  expect(mockAtResponse.labelCalls, 'the bulk handler made no carrier call').toBe(1);
  expect(mockAtResponse.labelHeld, 'the pinned worker call was still parked at the response').toBe(1);
  expect(mockAtResponse.labelCallLog?.map((call) => call.orderNo)).toEqual([blockerRef]);
  expect(mockAtResponse.labelCallLog?.[0]?.held, 'the pinned call is the barrier-held worker call').toBe(true);

  // The barrier is released and the worker may now legitimately advance. We let it finish both
  // jobs before asserting the report, so the report assertions cannot depend on worker timing:
  // delaying them cannot change the report, which is the HTTP response snapshot captured above.
  const blockerCreated = await waitForShipmentLabel(
    api,
    existingOrderId,
    existingShipment.id,
    (label) => label.status === 'created',
    'pinned blocker label created after the barrier was released',
  );
  expect(blockerCreated.label.parcel_number).toBeTruthy();
  expect(blockerCreated.label.carrier_reference, 'the pinned call created the existing-label order').toBe(blockerRef);
  const bulkCreated = await waitForShipmentLabel(
    api,
    eligibleOrderId,
    eligibleShipment.id,
    (label) => label.status === 'created',
    'bulk-requested label created by its own worker job',
  );
  expect(bulkCreated.label.parcel_number).toBeTruthy();
  expect(bulkCreated.label.weight_grams, 'bulk weight prefilled from the shipment items').toBe(UNIT_WEIGHT_GRAMS);
  const afterWorker = await mrState();
  expect(afterWorker.labelHeld, 'no worker call remains parked at the barrier').toBe(0);
  expect(afterWorker.labelCalls, 'one carrier call per label: blocker + bulk-requested').toBe(2);
  expect(afterWorker.labelPdfCalls, 'one label PDF fetch per created label').toBe(2);
  expect(
    afterWorker.labelCallLog?.map((call) => ({ orderNo: call.orderNo, held: call.held })),
    'worker calls map one-to-one to the blocker then the bulk-requested label',
  ).toEqual([
    { orderNo: blockerRef, held: true },
    { orderNo: bulkCreated.label.carrier_reference, held: false },
  ]);

  await expect(dialog).toHaveCount(0);

  // Per-shipment report inline in the orders list. Both labels are already `created` by now, yet
  // the report is the HTTP snapshot taken at request time: it still shows `requested` for the
  // bulk-eligible shipment. No carrier-call counter or worker-timing assertion is made here.
  const report = page.getByTestId('bulk-label-report');
  await expect(report).toBeVisible();
  const outcomes = report.getByTestId('bulk-label-outcome');
  await expect(outcomes).toHaveCount(4);
  for (const [orderNumber, status, badge] of [
    [eligible.orderNumber, 'requested', 'Étiquette demandée'],
    [existing.orderNumber, 'already_exists', 'Étiquette déjà existante'],
    [standardNumber, 'not_supported', 'Non prise en charge'],
    [empty.orderNumber, 'rejected', 'Refusée'],
  ] as const) {
    const outcome = outcomes.filter({ hasText: orderNumber });
    await expect(outcome, `one report line for ${orderNumber}`).toHaveCount(1);
    await expect(outcome).toHaveAttribute('data-outcome-status', status);
    await expect(outcome.getByTestId('bulk-label-outcome-badge')).toHaveText(badge);
  }
  await expect(outcomes.filter({ hasText: eligible.orderNumber }).getByTestId('bulk-label-outcome-message')).toHaveCount(0);
  await expect(outcomes.filter({ hasText: existing.orderNumber }).getByTestId('bulk-label-outcome-message')).toContainText(
    'Une étiquette existe déjà pour cette expédition.',
  );
  await expect(outcomes.filter({ hasText: standardNumber }).getByTestId('bulk-label-outcome-message')).toContainText(
    'Ce transporteur ne prend pas en charge les étiquettes.',
  );
  await expect(outcomes.filter({ hasText: empty.orderNumber }).getByTestId('bulk-label-outcome-message')).toContainText(
    'Aucune expédition à étiqueter pour cette commande.',
  );
  const expectedSummary =
    'Génération terminée : 1 étiquette demandée · 1 étiquette déjà existante · 1 expédition non prise en charge · 1 demande refusée.';
  await expect(report.getByTestId('bulk-label-summary')).toHaveText(expectedSummary);
  // Polite completion live region for screen readers.
  const live = page.getByTestId('bulk-label-live');
  await expect(live).toHaveAttribute('role', 'status');
  await expect(live).toHaveAttribute('aria-live', 'polite');
  await expect(live).toHaveAttribute('aria-atomic', 'true');
  await expect(live).toHaveText(expectedSummary);

  bulkEligibleOrderId = eligibleOrderId;
  bulkEligibleOrderNumber = eligible.orderNumber;
  bulkEligibleShipmentId = eligibleShipment.id;
  bulkEligibleShipmentNumber = eligibleShipment.shipment_number;
  bulkEligibleLabelId = bulkCreated.label.id;
  bulkEligibleParcel = bulkCreated.label.parcel_number!;

  // axe WCAG 2.1 AA + reflow at 375 and 1280 px on the bulk report in the orders list.
  await auditAtViewports(page, 'bulk label generation report');
  await api.dispose();
});

// ============================================================================
// 7. Settings readiness (UI) and schema-driven label format/sender fields
// ============================================================================

test('Settings readiness panels: credentials present (never values), sender, product code, format, and schema-driven fields saved', async ({
  page,
  context,
}) => {
  const api = await adminApi();
  const channelId = await configureLabelCarriers(api);
  await addAdminCookies(context, api);
  await page.goto(adminShippingSettingsUrl);
  await expect(page.getByRole('heading', { level: 1, name: 'Livraison' })).toBeVisible();
  await page.getByLabel('Réglages pour').selectOption(`channel:${channelId}`);

  const mrPanel = page.locator('[data-testid="label-carrier-status-panel"][data-carrier="mondial_relay"]');
  const chrPanel = page.locator('[data-testid="label-carrier-status-panel"][data-carrier="chronopost"]');
  await expect(mrPanel).toBeVisible();
  await expect(chrPanel).toBeVisible();

  // Mondial Relay readiness: ready, credentials present, sender configured, format A5, no
  // published cancellation service, no contract product code.
  await expect(mrPanel.getByTestId('label-carrier-status-badge')).toContainText('Prêt');
  await expect(mrPanel.getByTestId('label-credentials-presence')).toHaveText('Présents');
  await expect(mrPanel.getByTestId('label-sender-configured')).toHaveText('Configurée');
  await expect(mrPanel.getByTestId('label-format-configured')).toHaveText('A5');
  await expect(mrPanel.getByTestId('label-cancellation-available')).toContainText('Non disponible');
  await expect(mrPanel.getByTestId('label-product-code-configured')).toHaveCount(0);

  // Chronopost readiness: ready, credentials present, sender configured, product code configured,
  // format 10 × 15 cm, published cancellation service.
  await expect(chrPanel.getByTestId('label-carrier-status-badge')).toContainText('Prêt');
  await expect(chrPanel.getByTestId('label-credentials-presence')).toHaveText('Présents');
  await expect(chrPanel.getByTestId('label-sender-configured')).toHaveText('Configurée');
  await expect(chrPanel.getByTestId('label-product-code-configured')).toHaveText('Configuré');
  await expect(chrPanel.getByTestId('label-format-configured')).toHaveText('10 × 15 cm');
  await expect(chrPanel.getByTestId('label-cancellation-available')).toContainText('Disponible');

  // Never a credential value on the page, only presence.
  const pageText = await page.locator('body').innerText();
  for (const secret of LABEL_SECRETS) {
    expect(pageText.includes(secret), `settings page leaks credential « ${secret} »`).toBe(false);
  }

  // The new label format and sender fields are schema-driven: present for both carriers.
  const field = (moduleId: string, path: string) => page.locator(`[id="cfg-${moduleId}-${path}"]`);
  const senderPaths = [
    'label.sender.first_name',
    'label.sender.last_name',
    'label.sender.company',
    'label.sender.street_line1',
    'label.sender.postcode',
    'label.sender.city',
    'label.sender.country_code',
    'label.sender.phone',
    'label.sender.email',
  ] as const;
  for (const moduleId of ['shipping_mondial_relay', 'shipping_chronopost']) {
    await expect(field(moduleId, 'label.format')).toBeVisible();
    for (const path of senderPaths) await expect(field(moduleId, path), `${moduleId} ${path}`).toBeVisible();
  }
  await expect(field('shipping_mondial_relay', 'label.format')).toHaveValue(MR_LABEL_FORMAT);
  await expect(field('shipping_mondial_relay', 'label.sender.company')).toHaveValue(LABEL_SENDER.company);
  await expect(field('shipping_mondial_relay', 'label.sender.city')).toHaveValue(LABEL_SENDER.city);
  await expect(field('shipping_chronopost', 'label.format')).toHaveValue(CHRONOPOST_LABEL_FORMAT);
  await expect(field('shipping_chronopost', 'label.sender.company')).toHaveValue(LABEL_SENDER.company);

  // Save: change the Mondial Relay format and both sender companies through the schema-driven form.
  const saveBar = page.getByRole('region', { name: 'Modifications non enregistrées' });
  const changedCompany = 'Gelyan Atelier E2E';
  await field('shipping_mondial_relay', 'label.sender.company').fill(changedCompany);
  await field('shipping_mondial_relay', 'label.format').selectOption('a4');
  await field('shipping_chronopost', 'label.sender.company').fill(changedCompany);
  await expect(saveBar).toContainText('3 modifications non enregistrées');
  await saveBar.getByRole('button', { name: 'Enregistrer' }).click();
  await expect(page.getByText(/Réglages enregistrés/)).toBeVisible();
  await expect(saveBar).toHaveCount(0);
  const saved = await getConfigValues(api, channelId);
  expect(configValue(saved, 'shipping_mondial_relay', 'label.sender.company')).toBe(changedCompany);
  expect(configValue(saved, 'shipping_mondial_relay', 'label.format')).toBe('a4');
  expect(configValue(saved, 'shipping_chronopost', 'label.sender.company')).toBe(changedCompany);
  // The readiness panels refresh after save: same status, new format.
  await expect(mrPanel.getByTestId('label-format-configured')).toHaveText('A4');
  await expect(mrPanel.getByTestId('label-carrier-status-badge')).toContainText('Prêt');
  await expect(chrPanel.getByTestId('label-carrier-status-badge')).toContainText('Prêt');
  const savedStatus = await labelCarriersStatus(api, channelId);
  expect(savedStatus.find((carrier) => carrier.carrier_code === 'mondial_relay')).toMatchObject({
    status: 'ready',
    format: 'a4',
    sender_configured: true,
  });
  expect(savedStatus.find((carrier) => carrier.carrier_code === 'chronopost')).toMatchObject({
    status: 'ready',
    format: CHRONOPOST_LABEL_FORMAT,
    product_code_configured: true,
    sender_configured: true,
  });

  // Restore the configured values so the spec leaves the stack as it found it.
  await field('shipping_mondial_relay', 'label.sender.company').fill(LABEL_SENDER.company);
  await field('shipping_mondial_relay', 'label.format').selectOption(MR_LABEL_FORMAT);
  await field('shipping_chronopost', 'label.sender.company').fill(LABEL_SENDER.company);
  await expect(saveBar).toContainText('3 modifications non enregistrées');
  await saveBar.getByRole('button', { name: 'Enregistrer' }).click();
  await expect(page.getByText(/Réglages enregistrés/)).toBeVisible();
  await expect(saveBar).toHaveCount(0);
  await expect(mrPanel.getByTestId('label-format-configured')).toHaveText('A5');
  const restored = await getConfigValues(api, channelId);
  expect(configValue(restored, 'shipping_mondial_relay', 'label.sender.company')).toBe(LABEL_SENDER.company);
  expect(configValue(restored, 'shipping_mondial_relay', 'label.format')).toBe(MR_LABEL_FORMAT);
  expect(configValue(restored, 'shipping_chronopost', 'label.sender.company')).toBe(LABEL_SENDER.company);

  await auditAtViewports(page, 'shipping settings with label readiness panels');
  await api.dispose();
});

// ============================================================================
// 8. Permissions and masking — operator role
// ============================================================================

test('Permissions: operator reads label states without any write action and with a masked label recipient', async ({
  page,
  context,
}) => {
  const owner = await adminApi();
  const channelId = await configureLabelCarriers(owner);
  const ops = await adminApiAs(OPERATOR.email, OPERATOR.password);
  try {
    expect(bulkEligibleOrderId, 'bulk order prepared by the previous bulk test').toBeTruthy();
    expect(bulkEligibleLabelId, 'bulk label created by the bulk test').toBeTruthy();

    // API: label states are readable, the recipient preview is masked server-side, and no action
    // flag is set for the operator role.
    const shipments = await orderShipments(ops, bulkEligibleOrderId);
    const shipment = shipments.find((item) => item.id === bulkEligibleShipmentId)!;
    expect(shipment.labels.some((label) => label.id === bulkEligibleLabelId && label.status === 'created')).toBe(true);
    const recipient = shipment.label_recipient!;
    expect(recipient).toMatchObject({
      masked: true,
      name: 'Client protégé',
      street_lines: [],
      postcode: null,
      city: null,
      country_code: null,
      phone: null,
      email: null,
    });
    const recipientJson = JSON.stringify(recipient);
    expect(recipientJson, 'masked preview has no recipient phone').not.toContain(RECIPIENT_PHONE_E164);
    expect(recipientJson, 'masked preview has no recipient name').not.toContain('Camille');
    expect(shipment.label_capability.can_generate).toBe(false);
    expect(shipment.label_capability.generate_blocked_reason).toContain('rôle');
    const label = shipment.labels.find((item) => item.id === bulkEligibleLabelId)!;
    expect(label).toMatchObject({ retry_allowed: false, void_allowed: false, download_allowed: false });

    // Every label write/download route answers 403 insufficient_role.
    for (const [method, path, data] of [
      ['POST', `/api/admin/v1/shipments/${bulkEligibleShipmentId}/labels`, { weight_grams: UNIT_WEIGHT_GRAMS }],
      ['POST', `/api/admin/v1/shipment-labels/${bulkEligibleLabelId}/retry`, { confirm: true }],
      ['POST', `/api/admin/v1/shipment-labels/${bulkEligibleLabelId}/void`, { mode: 'portal', confirm: true }],
      ['GET', `/api/admin/v1/shipment-labels/${bulkEligibleLabelId}/file`, undefined],
      ['POST', '/api/admin/v1/orders/labels', { order_ids: [bulkEligibleOrderId] }],
    ] as const) {
      const response = method === 'GET' ? await ops.get(path) : await ops.post(path, { data });
      expect(response.status(), `${method} ${path} as operator`).toBe(403);
      expect((await response.json()).type, `${method} ${path} error code`).toBe('urn:gelyan:error:insufficient_role');
    }

    // UI as operator: the label state is readable, every write button is absent and the dialog
    // (the only place a label recipient preview is rendered) cannot be opened.
    await addAdminCookies(context, ops);
    await page.goto(adminOrderUrl(bulkEligibleOrderId));
    await expect(page.locator('#order-shipments-panel')).toBeVisible();
    const row = shipmentRow(page, bulkEligibleShipmentNumber);
    await expect(row).toBeVisible();
    const panel = row.getByTestId('shipment-label-panel');
    await expect(panel).toBeVisible();
    await expect(panel.getByTestId('label-status-badge').first()).toContainText('Créée');
    await expect(panel.getByTestId('label-parcel-number').first()).toHaveText(bulkEligibleParcel);
    await expect(panel.getByTestId('generate-label-button')).toHaveCount(0);
    await expect(panel.getByTestId('label-download-button')).toHaveCount(0);
    await expect(panel.getByTestId('label-retry-button')).toHaveCount(0);
    await expect(panel.getByTestId('label-void-button')).toHaveCount(0);
    await expect(panel.getByTestId('label-portal-link')).toHaveCount(0);
    await expect(panel.getByTestId('label-blocked-reason')).toContainText(
      'Votre rôle ne permet pas de générer une étiquette',
    );
    await expect(page.getByTestId('label-recipient')).toHaveCount(0);
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await expect(page.getByRole('main')).not.toContainText('Client protégé');

    // Orders list: the bulk label action is absent from the bulk bar (which stays for export).
    await page.goto(adminOrdersUrl);
    const main = page.getByRole('main');
    const listRow = main.getByRole('row', { name: new RegExp(bulkEligibleOrderNumber) });
    await expect(listRow).toBeVisible();
    await listRow.getByRole('checkbox').check();
    const bulkBar = main.locator('[aria-label="Actions groupées"]');
    await expect(bulkBar).toContainText('1 commande sélectionnée');
    await expect(page.getByTestId('bulk-generate-labels-button')).toHaveCount(0);
    await expect(bulkBar.getByRole('button', { name: 'Exporter' })).toBeVisible();

    // Settings: the operator keeps read-only access and still sees the label readiness panels.
    await page.goto(adminShippingSettingsUrl);
    await page.getByLabel('Réglages pour').selectOption(`channel:${channelId}`);
    await expect(page.getByTestId('settings-read-only')).toBeVisible();
    await expect(page.locator('[data-testid="label-carrier-status-panel"][data-carrier="chronopost"]')).toBeVisible();
    await expect(page.locator('[data-testid="label-carrier-status-panel"][data-carrier="mondial_relay"]')).toBeVisible();
  } finally {
    await owner.dispose();
    await ops.dispose();
  }
});

// ============================================================================
// 9. P14H-020 + P14H-021 — locked carrier-cancel dialog and portal reconciliation
// ============================================================================

test('P14H-020 + P14H-021: a carrier cancellation holds the dialog while in flight and an ambiguous outcome is reconciled on the portal with one carrier call', async ({
  page,
  context,
}) => {
  const api = await adminApi();
  await configureLabelCarriers(api);
  await addAdminCookies(context, api);
  const email = `chr.reconcile.${Date.now()}@example.test`;
  // The carrier cancellation will answer a SOAP Server fault: an ambiguous outcome that keeps the
  // label `created` and must be reconciled by the operator on the carrier portal (P14H-021).
  await chrControl({ labelMode: 'success', cancelMode: 'fault_server' });
  const { orderNumber } = await placeGuestPickupOrder(page, 'chronopost', email);
  const { orderId } = await confirmBankTransfer(api, orderNumber);
  const shipment = await createFullShipment(api, orderId);

  const requested = await requestLabelApi(api, shipment.id);
  expect(requested.status(), 'label requested').toBe(201);
  const created = (
    await waitForShipmentLabel(
      api,
      orderId,
      shipment.id,
      (label) => label.status === 'created',
      'Chronopost label created before the cancellation scenario',
    )
  ).label;
  const parcel = created.parcel_number!;
  const labelCallsBefore = (await chrState()).labelCalls;
  expect(labelCallsBefore, 'one carrier call for the created label').toBe(1);

  await page.goto(adminOrderUrl(orderId));
  const row = shipmentRow(page, shipment.shipment_number);
  await expect(row).toBeVisible();
  const panel = row.getByTestId('shipment-label-panel');
  const item = await expectLabelStatus(row, created.id, 'created');
  const voidButton = item.getByTestId('label-void-button');
  const portalButton = item.getByTestId('label-void-portal-button');
  await expect(voidButton).toBeVisible();
  await expect(portalButton).toBeVisible();

  // Before any request, the dialog closes normally on Escape and on a backdrop click, and focus
  // returns to the trigger (P14H-020: only an in-flight request locks the dialog).
  await voidButton.click();
  let dialog = page.getByRole('dialog', { name: "Annuler l'étiquette ?" });
  await expect(dialog).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect.poll(() => activeTestId(page), { message: 'focus restored after Escape before the request' }).toBe(
    'label-void-button',
  );
  await voidButton.click();
  dialog = page.getByRole('dialog', { name: "Annuler l'étiquette ?" });
  await expect(dialog).toBeVisible();
  await page.mouse.click(4, 4); // top-left corner: the modal backdrop
  await expect(dialog).toHaveCount(0);
  await expect.poll(() => activeTestId(page), { message: 'focus restored after a backdrop click' }).toBe(
    'label-void-button',
  );
  expect((await chrState()).cancelCalls ?? 0, 'no carrier call before submitting').toBe(0);

  // Hold the next POST /void inside the browser so the dialog is observed with its request in
  // flight. The gate is released explicitly; no timing threshold is involved.
  const voidPattern = '**/api/admin/v1/shipment-labels/*/void';
  let releaseVoid!: () => void;
  const voidGate = new Promise<void>((resolve) => {
    releaseVoid = resolve;
  });
  await page.route(voidPattern, async (route) => {
    await voidGate;
    await route.fallback();
  });
  let voidRequests = 0;
  page.on('request', (request) => {
    if (
      request.method() === 'POST' &&
      request.url().endsWith(`/api/admin/v1/shipment-labels/${created.id}/void`)
    ) {
      voidRequests += 1;
    }
  });

  await voidButton.click();
  dialog = page.getByRole('dialog', { name: "Annuler l'étiquette ?" });
  await expect(dialog).toBeVisible();
  await dialog.getByTestId('label-void-submit').click();
  await expect(dialog.getByTestId('label-void-submit')).toContainText('Annulation en cours…');
  await expect.poll(() => voidRequests, { message: 'one void request issued' }).toBe(1);

  // While the request is in flight, Escape and a backdrop click must neither close the dialog nor
  // trigger a second send (P14H-020).
  await page.keyboard.press('Escape');
  await expect(dialog).toBeVisible();
  await page.mouse.click(4, 4);
  await expect(dialog).toBeVisible();
  expect(voidRequests, 'Escape and backdrop must not send a second request').toBe(1);
  expect((await chrState()).cancelCalls ?? 0, 'the held request has not reached the carrier yet').toBe(0);

  // Release the request: the carrier SOAP Server fault is classified as an ambiguous cancellation
  // (503 label_cancel_uncertain). The dialog unlocks and switches to portal reconciliation.
  releaseVoid();
  const reconcileDialog = page.getByRole('dialog', { name: "Confirmer l'annulation sur le portail ?" });
  await expect(reconcileDialog).toBeVisible();
  await page.unroute(voidPattern);
  await expect(reconcileDialog.getByTestId('label-void-error')).toContainText(
    'a pas pu être confirmée auprès du transporteur',
  );
  await expect(reconcileDialog.getByTestId('label-void-reconcile')).toContainText(
    "Réconcilier l'annulation sur le portail du transporteur",
  );
  const reconcileLink = reconcileDialog.getByTestId('label-void-portal-link');
  await expect(reconcileLink).toHaveAttribute('href', CHRONOPOST_PORTAL_URL);
  await expect(reconcileLink).toHaveAttribute('target', '_blank');
  await expect(reconcileLink).toHaveAttribute('rel', /noopener/);
  const reconcileConfirm = reconcileDialog.getByRole('checkbox', {
    name: /Je confirme avoir annulé la lettre de transport sur le portail de Chronopost/,
  });
  await expect(reconcileConfirm).toBeVisible();
  await expect(reconcileDialog.getByTestId('label-void-submit')).toBeDisabled();
  await expect(reconcileDialog.getByTestId('label-void-submit')).toHaveText(
    "Confirmer l'annulation sur le portail",
  );
  expect((await chrState()).cancelCalls ?? 0, 'exactly one carrier cancellation call').toBe(1);
  expect((await chrState()).labelCalls, 'no new label call').toBe(labelCallsBefore);
  await auditDialogAtViewports(page, reconcileDialog, 'reconciliation after ambiguous Chronopost cancellation');

  // The failure unlocked the dialog: Escape closes it and focus returns to the void button.
  await page.keyboard.press('Escape');
  await expect(reconcileDialog).toHaveCount(0);
  await expect.poll(() => activeTestId(page), { message: 'focus restored after the failed carrier call' }).toBe(
    'label-void-button',
  );
  // The label is still `created`: its tracking row and PDF are intact after the ambiguous outcome.
  const afterFailure = (await orderShipments(api, orderId)).find((entry) => entry.id === shipment.id)!;
  const failedLabel = afterFailure.labels.find((label) => label.id === created.id)!;
  expect(failedLabel.status).toBe('created');
  expect(failedLabel.file_available).toBe(true);
  expect(afterFailure.tracks.map((track) => track.tracking_number)).toEqual([parcel]);
  await expect(item.getByTestId('label-download-button')).toBeVisible();

  // Explicit portal reconciliation through the dedicated entry point (P14H-021): the operator
  // declares the cancellation seen on the carrier portal; no second carrier call is sent.
  const voidReason = 'Annulation constatée sur le portail Chronopost';
  await portalButton.click();
  dialog = page.getByRole('dialog', { name: "Confirmer l'annulation sur le portail ?" });
  await expect(dialog).toBeVisible();
  await expect(dialog).toContainText('Annulation à confirmer sur le portail du transporteur');
  const portalConfirm = dialog.getByRole('checkbox', {
    name: /Je confirme avoir annulé la lettre de transport sur le portail de Chronopost/,
  });
  await expect(dialog.getByTestId('label-void-submit')).toBeDisabled();
  await portalConfirm.check();
  await expect(portalConfirm).toBeChecked();
  await dialog.getByTestId('label-void-reason').fill(voidReason);
  await expect(dialog.getByTestId('label-void-submit')).toBeEnabled();
  const voidResponse = page.waitForResponse(
    (response) =>
      response.request().method() === 'POST' &&
      response.url().endsWith(`/api/admin/v1/shipment-labels/${created.id}/void`),
  );
  await dialog.getByTestId('label-void-submit').click();
  expect((await voidResponse).status(), 'portal reconciliation answered 200').toBe(200);
  await expect(dialog).toHaveCount(0);

  const voided = await waitForShipmentLabel(
    api,
    orderId,
    shipment.id,
    (label) => label.id === created.id && label.status === 'voided',
    'Chronopost label voided by portal reconciliation',
  );
  expect((await chrState()).cancelCalls, 'the portal reconciliation made no second carrier call').toBe(1);
  expect((await chrState()).labelCalls, 'no label call during the reconciliation').toBe(labelCallsBefore);
  expect(voidRequests, 'one carrier attempt + one portal confirmation request').toBe(2);
  expect(voided.label).toMatchObject({
    status: 'voided',
    void_mode: 'portal',
    void_reason: voidReason,
    parcel_number: parcel,
    file_available: false,
    download_allowed: false,
  });
  expect(voided.label.file_deleted_at).toBeTruthy();
  expect(voided.shipment.tracks, 'tracking row removed by the portal reconciliation').toEqual([]);
  const deletedFile = await labelFileApi(api, created.id);
  expect(deletedFile.response.status()).toBe(409);
  expect((await deletedFile.response.json()).type).toBe('urn:gelyan:error:label_file_deleted');

  const voidedItem = await expectLabelStatus(row, created.id, 'voided');
  await expect(voidedItem.getByTestId('label-status-badge')).toContainText('Annulée');
  const audit = voidedItem.getByTestId('label-void-audit');
  await expect(audit).toContainText('Annulée sur le portail du transporteur');
  await expect(audit).toContainText(voidReason);
  await expect(voidedItem.getByTestId('label-download-button')).toHaveCount(0);
  await expect(voidedItem.getByTestId('label-void-button')).toHaveCount(0);
  await expect(voidedItem.getByTestId('label-void-portal-button')).toHaveCount(0);
  await expect(row.getByTestId('track-label-origin')).toHaveCount(0);
  await expect(row.getByRole('link', { name: 'Suivi transporteur' })).toHaveCount(0);
  await expect(row).toContainText('Aucun numéro de suivi.');
  await expect(panel.getByTestId('generate-label-button')).toBeVisible();
  const history = orderHistorySection(page);
  await expect(history).toContainText(
    `Étiquette annulée sur le portail du transporteur · référence ${created.carrier_reference} · expédition ${shipment.shipment_number}`,
  );
  await expect(history).toContainText(voidReason);
  const historyText = await history.innerText();
  expect(historyText).not.toContain('Shipment label ');
  expect(historyText).not.toMatch(/\((portal|carrier)\)/);
  await api.dispose();
});

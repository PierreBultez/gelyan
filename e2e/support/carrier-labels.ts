import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import {
  type APIRequestContext,
  type APIResponse,
  type BrowserContext,
  type Locator,
  type Page,
  expect as baseExpect,
  request,
} from '@playwright/test';

import { PLAID } from './catalog';
import {
  E2E,
  VIEWPORTS,
  addToCart,
  choose,
  dismissCookieNotice,
  expectNoAxeViolations,
  fillCheckoutForm,
} from './env';
import {
  fillBillingAndRecipient,
  mailedMessage,
  searchPickupPoints,
  tickPickupPoint,
} from './pickup';

/**
 * Shared helpers of the P1.4h carrier-label spec: fake-carrier `/__control` + `/__state`, Admin API
 * label DTOs, guest pick-up orders on the real checkout and the Admin UI hooks (`data-testid`).
 * Nothing here talks to a real carrier; every origin is `127.0.0.1`.
 */
const expect = baseExpect.configure({ timeout: 30_000 });

export const PICKUP_PRODUCT = PLAID.slug;
/** `products.weight_grams` of the demo plaid: the label weight prefilled from a 1-unit shipment. */
export const UNIT_WEIGHT_GRAMS = PLAID.weightGrams;
export const MR_LABEL_FORMAT = 'a5';
export const CHRONOPOST_LABEL_FORMAT = '10x15';
export const OWNER_ACTOR_NAME = 'Admin Gelyan';
export const OPERATOR = { email: 'ops@gelyan.local', password: 'OperatorPassword!2026' } as const;
export const RECIPIENT_NAME = 'Camille Laurent';
/** Sender address configured for both carriers through the schema-driven Admin settings. */
export const LABEL_SENDER = {
  first_name: 'Camille',
  last_name: 'Gelyan',
  company: 'Gelyan Atelier',
  street_line1: '12 rue des Fjords',
  postcode: '35000',
  city: 'Rennes',
  country_code: 'FR',
  phone: '+33299123456',
  email: 'expeditions@gelyan.example',
} as const;
/** Fake credentials injected by `scripts/dev.sh` for the mocks; never returned by the Admin API. */
export const LABEL_SECRETS = [
  'test-api2@gelyan.local',
  'test-api2-password',
  'BDTEST13',
  'TestAPI1key',
  '10203040',
  '505152',
] as const;
export const MR_PORTAL_URL = 'https://connect.mondialrelay.com';
export const CHRONOPOST_PORTAL_URL = 'https://www.chronopost.fr/';
export const mrTrackingUrl = (parcel: string) =>
  `https://www.mondialrelay.fr/suivi-de-colis?numeroExpedition=${parcel}`;
export const chronopostTrackingUrl = (parcel: string) =>
  `https://www.chronopost.fr/tracking-no-cms/suivi-page?listeNumerosLT=${parcel}`;
export const FROZEN_POINTS = {
  mondial_relay: { name: 'LIBRAIRIE VOLTAIRE RELAIS', id: '000101', postcode: '75011', city: 'PARIS' },
  chronopost: { name: 'EPICERIE OBERKAMPF PICKUP', id: '000101', postcode: '75011', city: 'PARIS' },
} as const;

export type LabelCarrier = 'mondial_relay' | 'chronopost';

// ============================================================================
// Fake carriers: `/health`, `/__state`, `/__control`, `/__reset`
// ============================================================================

/** One API2 label creation call received by the Mondial Relay mock, in arrival order. */
export interface LabelCallLogEntry {
  /** The `OrderNo` sent by the carrier crate: the label's `carrier_reference` (`LBL-…`). */
  orderNo: string;
  at: string;
  /** `true` when the call was parked at the explicit `labelHold` barrier. */
  held: boolean;
}

export interface CarrierMockState {
  callCount?: number;
  searchCalls: number;
  lookupCalls: number;
  labelCalls: number;
  labelPdfCalls?: number;
  /** Explicit barrier state: while `true`, every API2 label creation parks in the mock handler. */
  labelHold?: boolean;
  /** Number of API2 label creation calls currently parked at the barrier. */
  labelHeld?: number;
  labelCallLog?: LabelCallLogEntry[];
  cancelCalls?: number;
  labelMode: string;
  labelDelayMs?: number;
  cancelMode?: string;
}

async function mockRequest<T>(baseURL: string, path: string, data?: unknown): Promise<T> {
  const ctx = await request.newContext({ baseURL });
  try {
    const res = path === '/__state' ? await ctx.get(path) : await ctx.post(path, data === undefined ? {} : { data });
    expect(res.status(), `${path} on ${baseURL}`).toBe(200);
    return (await res.json()) as T;
  } finally {
    await ctx.dispose();
  }
}

export const mrControl = (data: Record<string, unknown>) =>
  mockRequest(E2E.mondialRelayUrl, '/__control', data);
export const mrState = () => mockRequest<CarrierMockState>(E2E.mondialRelayUrl, '/__state');
export const mrReset = () => mockRequest(E2E.mondialRelayUrl, '/__reset');
export const chrControl = (data: Record<string, unknown>) =>
  mockRequest(E2E.chronopostUrl, '/__control', data);
export const chrState = () => mockRequest<CarrierMockState>(E2E.chronopostUrl, '/__state');
export const chrReset = () => mockRequest(E2E.chronopostUrl, '/__reset');

/** Default fixtures and zero call counters on both local carrier mocks. */
export async function resetCarrierMocks(): Promise<void> {
  await Promise.all([mrReset(), chrReset()]);
}

// ============================================================================
// Admin API: authentication, configuration and label DTOs
// ============================================================================

/** Authenticated Admin API client for any seeded account (owner or operator). */
export async function adminApiAs(email: string, password: string): Promise<APIRequestContext> {
  const ctx = await request.newContext({
    baseURL: E2E.apiUrl,
    extraHTTPHeaders: { 'X-Gelyan-Client': 'e2e' },
  });
  const login = await ctx.post('/api/admin/v1/auth/login', { data: { email, password } });
  expect(login.status(), `Admin login ${email}`).toBe(200);
  return ctx;
}

export async function addAdminCookies(context: BrowserContext, api: APIRequestContext): Promise<void> {
  await context.addCookies((await api.storageState()).cookies);
}

/** Enable both pick-up carriers and configure their label format and sender at channel scope. */
export async function configureLabelCarriers(api: APIRequestContext): Promise<string> {
  const scopes = await (await api.get('/api/admin/v1/scopes')).json();
  const channelId = scopes.channels[0].id as string;
  const mr = (path: string, value: unknown) => ({ module_id: 'shipping_mondial_relay', path, value });
  const chr = (path: string, value: unknown) => ({ module_id: 'shipping_chronopost', path, value });
  const sender = (field: (path: string, value: unknown) => { module_id: string; path: string; value: unknown }) => [
    field('label.sender.first_name', LABEL_SENDER.first_name),
    field('label.sender.last_name', LABEL_SENDER.last_name),
    field('label.sender.company', LABEL_SENDER.company),
    field('label.sender.street_line1', LABEL_SENDER.street_line1),
    field('label.sender.postcode', LABEL_SENDER.postcode),
    field('label.sender.city', LABEL_SENDER.city),
    field('label.sender.country_code', LABEL_SENDER.country_code),
    field('label.sender.phone', LABEL_SENDER.phone),
    field('label.sender.email', LABEL_SENDER.email),
  ];
  const saved = await api.put('/api/admin/v1/config/values', {
    data: {
      scope_type: 'channel',
      scope_id: channelId,
      updates: [
        mr('enabled', true),
        mr('credentials.enseigne', 'BDTEST13'),
        mr('credentials.private_key', 'TestAPI1key'),
        mr('label.format', MR_LABEL_FORMAT),
        ...sender(mr),
        chr('enabled', true),
        chr('credentials.account_number', '10203040'),
        chr('credentials.password', '505152'),
        chr('product_code', 'T1'),
        chr('label.format', CHRONOPOST_LABEL_FORMAT),
        ...sender(chr),
      ],
    },
  });
  expect(saved.status(), 'label carrier configuration saved').toBe(200);
  return channelId;
}

export interface ResolvedConfigEntry {
  module_id: string;
  path: string;
  value?: unknown;
  is_secret: boolean;
  secret_configured: boolean;
}

export interface ConfigValuesResponse {
  values: ResolvedConfigEntry[];
}

export async function getConfigValues(
  api: APIRequestContext,
  channelId: string,
): Promise<ConfigValuesResponse> {
  const res = await api.get(`/api/admin/v1/config/values?scope_type=channel&scope_id=${channelId}`);
  expect(res.status(), 'config values read').toBe(200);
  return (await res.json()) as ConfigValuesResponse;
}

export function configValue(
  config: ConfigValuesResponse,
  moduleId: string,
  path: string,
): unknown {
  return config.values.find((entry) => entry.module_id === moduleId && entry.path === path)?.value;
}

export interface LabelCarrierStatus {
  carrier_code: string;
  carrier_title: string;
  config_module_id: string | null;
  supported: boolean;
  ready: boolean;
  demo: boolean;
  status: string;
  message: string;
  format: string | null;
  credentials_present: boolean;
  sender_configured: boolean;
  product_code_configured: boolean;
  supports_cancellation: boolean;
}

export async function labelCarriersStatus(
  api: APIRequestContext,
  channelId: string,
): Promise<LabelCarrierStatus[]> {
  const res = await api.get(`/api/admin/v1/shipping/label-carriers/status?channel_id=${channelId}`);
  expect(res.status(), 'label carriers readiness').toBe(200);
  return ((await res.json()).carriers ?? []) as LabelCarrierStatus[];
}

export interface ShipmentTrackView {
  id: string;
  shipment_id: string;
  carrier_code: string;
  tracking_number: string;
  tracking_url: string | null;
  /** Label that added this tracking row (`null`/absent for a manually entered number, P14H-014/022). */
  source_label_id?: string | null;
  created_at: string;
}

export interface ShipmentLabelView {
  id: string;
  shipment_id: string;
  carrier_code: string;
  status: 'requested' | 'created' | 'failed' | 'uncertain' | 'voided';
  weight_grams: number;
  carrier_reference: string;
  parcel_number: string | null;
  label_sha256: string | null;
  label_format: string | null;
  failure_category: string | null;
  failure_message: string | null;
  attempts: number;
  attempt_started_at: string | null;
  attempt_finished_at: string | null;
  requested_by_admin_name: string | null;
  operator_retry_at: string | null;
  operator_retry_by_admin_name: string | null;
  operator_retry_reason: string | null;
  voided_at: string | null;
  voided_by_admin_name: string | null;
  void_mode: string | null;
  void_reason: string | null;
  created_at: string;
  updated_at: string;
  file_deleted_at: string | null;
  file_available: boolean;
  job_status: string | null;
  portal_url: string | null;
  retry_allowed: boolean;
  void_allowed: boolean;
  download_allowed: boolean;
}

export interface LabelCapabilityView {
  supported: boolean;
  ready: boolean;
  status: string;
  message: string;
  format: string | null;
  credentials_present: boolean;
  sender_configured: boolean;
  product_code_configured: boolean;
  demo: boolean;
  supports_cancellation: boolean;
  can_generate: boolean;
  generate_blocked_reason: string | null;
}

export interface LabelRecipientView {
  masked: boolean;
  name: string;
  street_lines: string[];
  postcode: string | null;
  city: string | null;
  country_code: string | null;
  phone: string | null;
  email: string | null;
  pickup_point: {
    point_id: string;
    name: string;
    street_lines: string[];
    postcode: string;
    city: string;
    country_code: string;
  } | null;
}

export interface ShipmentView {
  id: string;
  shipment_number: string;
  order_id: string;
  carrier_code: string;
  method_code: string;
  status: string;
  tracks: ShipmentTrackView[];
  labels: ShipmentLabelView[];
  label_capability: LabelCapabilityView;
  label_recipient: LabelRecipientView | null;
  suggested_label_weight_grams: number;
}

export interface OrderSummary {
  id: string;
  order_number: string;
}

export interface OrderDetailView {
  id: string;
  order_number: string;
  grand_total: string;
  shipping_carrier_code?: string;
  shipping_method_code?: string;
  history: { comment: string | null; actor_display: string; created_at: string }[];
}

/** Poll an async condition until it holds (worker renders labels, sends mails, etc.). */
export async function until(predicate: () => Promise<boolean>, label: string, timeout = 45_000): Promise<void> {
  await expect(async () => {
    expect(await predicate(), label).toBe(true);
  }).toPass({ timeout, intervals: [250, 500, 1000, 2000] });
}

export async function findOrderByNumber(
  api: APIRequestContext,
  orderNumber: string,
): Promise<OrderSummary> {
  let found: OrderSummary | undefined;
  await until(async () => {
    const res = await api.get(`/api/admin/v1/orders?q=${encodeURIComponent(orderNumber)}&limit=50`);
    if (res.status() !== 200) return false;
    const list = await res.json();
    found = (list.items as OrderSummary[]).find((order) => order.order_number === orderNumber);
    return !!found;
  }, `order ${orderNumber} listed`);
  return found!;
}

export async function orderDetail(api: APIRequestContext, orderId: string): Promise<OrderDetailView> {
  const res = await api.get(`/api/admin/v1/orders/${orderId}`);
  expect(res.status(), `order ${orderId} detail`).toBe(200);
  return (await res.json()) as OrderDetailView;
}

export async function orderShipments(api: APIRequestContext, orderId: string): Promise<ShipmentView[]> {
  const res = await api.get(`/api/admin/v1/orders/${orderId}/shipments`);
  expect(res.status(), `order ${orderId} shipments`).toBe(200);
  return ((await res.json()).items ?? []) as ShipmentView[];
}

export async function confirmBankTransfer(
  api: APIRequestContext,
  orderNumber: string,
): Promise<{ orderId: string; detail: OrderDetailView }> {
  const summary = await findOrderByNumber(api, orderNumber);
  const detail = await orderDetail(api, summary.id);
  const payment = await api.post(`/api/admin/v1/orders/${summary.id}/confirm-bank-transfer`, {
    data: { received_amount: detail.grand_total, bank_reference: `VIR-E2E-${orderNumber}` },
  });
  expect(payment.status(), `bank transfer confirmed for ${orderNumber}`).toBe(200);
  return { orderId: summary.id, detail };
}

/** Create a full shipment for every remaining physical unit, keeping the order's shipping method. */
export async function createFullShipment(
  api: APIRequestContext,
  orderId: string,
): Promise<ShipmentView> {
  const detail = await orderDetail(api, orderId);
  const res = await api.post(`/api/admin/v1/orders/${orderId}/shipments`, {
    data: {
      carrier_code: detail.shipping_carrier_code ?? 'standard',
      method_code: detail.shipping_method_code ?? 'fr_colis_suivi',
      mark_as_shipped: false,
      tracks: [],
    },
  });
  expect(res.status(), `shipment created for order ${orderId}`).toBe(201);
  return (await res.json()) as ShipmentView;
}

export function requestLabelApi(
  api: APIRequestContext,
  shipmentId: string,
  weightGrams = UNIT_WEIGHT_GRAMS,
): Promise<APIResponse> {
  return api.post(`/api/admin/v1/shipments/${shipmentId}/labels`, {
    data: { weight_grams: weightGrams },
  });
}

/** Poll the shipments API until the shipment carries a label matching `predicate`. */
export async function waitForShipmentLabel(
  api: APIRequestContext,
  orderId: string,
  shipmentId: string,
  predicate: (label: ShipmentLabelView) => boolean,
  label: string,
): Promise<{ shipment: ShipmentView; label: ShipmentLabelView }> {
  let shipment: ShipmentView | undefined;
  let found: ShipmentLabelView | undefined;
  await until(async () => {
    const items = await orderShipments(api, orderId);
    shipment = items.find((item) => item.id === shipmentId);
    found = shipment?.labels.find(predicate);
    return !!found;
  }, label);
  return { shipment: shipment!, label: found! };
}

export interface LabelFileReply {
  response: APIResponse;
  bytes: Buffer;
  sha256: string;
  etag: string;
}

/** Download a label file through the Admin API (`GET /shipment-labels/{id}/file`). */
export async function labelFileApi(api: APIRequestContext, labelId: string): Promise<LabelFileReply> {
  const response = await api.get(`/api/admin/v1/shipment-labels/${labelId}/file`);
  const bytes = response.ok() ? await response.body() : Buffer.alloc(0);
  return {
    response,
    bytes,
    sha256: sha256Hex(bytes),
    etag: response.headers()['etag'] ?? '',
  };
}

export function sha256Hex(bytes: Buffer): string {
  return createHash('sha256').update(bytes).digest('hex');
}

// ============================================================================
// Storefront: guest pick-up and home-delivery orders
// ============================================================================

export interface PlacedOrder {
  orderNumber: string;
  /** `/suivi-commande#t=…` link read from the guest tracking e-mail, when captured. */
  trackingPath: string | null;
}

export async function placeGuestPickupOrder(
  page: Page,
  carrier: LabelCarrier,
  email: string,
  options: { captureTracking?: boolean } = {},
): Promise<PlacedOrder> {
  const startedAt = Date.now();
  const radioName = carrier === 'mondial_relay' ? /Point Relais Mondial Relay/ : /Chronopost Pickup/;
  const point = FROZEN_POINTS[carrier];
  await dismissCookieNotice(page);
  await addToCart(page, PICKUP_PRODUCT);
  await page.goto('/checkout');
  await expect(page.getByRole('heading', { level: 1, name: 'Commande' })).toBeVisible();

  const radio = page.getByRole('radio', { name: radioName });
  await expect(radio).toBeEnabled();
  await radio.check({ force: true });
  await expect(radio).toBeChecked();
  await expect(page.getByTestId('pickup-picker')).toBeVisible();
  await searchPickupPoints(page, point.postcode);
  await expect(page.getByTestId('pickup-point-card').first()).toBeVisible();
  await tickPickupPoint(page, 0);
  await page.getByTestId('pickup-confirm-btn').click();
  await expect(page.getByTestId('selected-pickup-name')).toContainText(point.name);

  await fillBillingAndRecipient(page, email);
  await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();
  await expect(page).toHaveURL(/\/order-confirmation/);
  await expect(page.getByTestId('confirmation-pickup-point')).toContainText(point.name);
  const orderNumber = (await page.getByTestId('order-number').textContent())!.trim();

  let trackingPath: string | null = null;
  if (options.captureTracking) {
    const trackingMail = await mailedMessage(email, /\/suivi-commande#t=[A-Za-z0-9_-]+/, startedAt);
    trackingPath = /\/suivi-commande#t=[A-Za-z0-9_-]+/.exec(trackingMail)![0];
  }
  return { orderNumber, trackingPath };
}

export async function placeGuestStandardOrder(page: Page, email: string): Promise<string> {
  await dismissCookieNotice(page);
  await addToCart(page, PICKUP_PRODUCT);
  await page.goto('/checkout');
  await expect(page.getByRole('heading', { level: 1, name: 'Commande' })).toBeVisible();
  const home = page.getByRole('radio', { name: /Colis suivi France/ });
  await expect(home).toBeEnabled();
  await home.check({ force: true });
  await expect(home).toBeChecked();
  await fillCheckoutForm(page, email);
  await choose(page, 'radio', /Virement bancaire/);
  await choose(page, 'checkbox', /Conditions Générales|conditions générales/i);
  await page.getByRole('button', { name: 'Commande avec obligation de paiement' }).click();
  await expect(page).toHaveURL(/\/order-confirmation/);
  return (await page.getByTestId('order-number').textContent())!.trim();
}

// ============================================================================
// Admin UI helpers, downloads, axe and focus
// ============================================================================

export const adminOrderUrl = (orderId: string) => `${E2E.apiUrl}/admin/orders/${orderId}`;
export const adminOrdersUrl = `${E2E.apiUrl}/admin/orders?view=all&limit=100`;
export const adminShippingSettingsUrl = `${E2E.apiUrl}/admin/settings/shipping`;

export function shipmentRow(page: Page, shipmentNumber: string): Locator {
  return page.locator(`#order-shipments-panel li[data-shipment="${shipmentNumber}"]`);
}

export function labelRow(row: Locator, labelId: string): Locator {
  return row.locator(`[data-testid="shipment-label"][data-label-id="${labelId}"]`);
}

export function orderHistorySection(page: Page): Locator {
  return page.locator('section[aria-labelledby="order-history-heading"]');
}

/** Click a download trigger and return the suggested filename and bytes of the downloaded PDF. */
export async function downloadLabelViaUi(
  page: Page,
  trigger: Locator,
): Promise<{ filename: string; bytes: Buffer }> {
  const [download] = await Promise.all([page.waitForEvent('download'), trigger.click()]);
  const filename = download.suggestedFilename();
  const bytes = await readFile(await download.path());
  return { filename, bytes };
}

export const activeTestId = (page: Page) =>
  page.evaluate(() => document.activeElement?.getAttribute('data-testid') ?? '');

export const focusInsideDialog = (page: Page) =>
  page.evaluate(() => !!document.activeElement?.closest('[role="dialog"]'));

export async function expectReflow(page: Page, width: number, label: string): Promise<void> {
  await expect
    .poll(() => page.evaluate(() => document.documentElement.scrollWidth), {
      message: `horizontal overflow on ${label}`,
    })
    .toBeLessThanOrEqual(width);
}

/** axe WCAG 2.1 AA + no horizontal overflow at 375 px and 1280 px, on the current page. */
export async function auditAtViewports(page: Page, label: string): Promise<void> {
  for (const viewport of VIEWPORTS) {
    await page.setViewportSize({ width: viewport.width, height: viewport.height });
    await expectReflow(page, viewport.width, `${label} at ${viewport.width}px`);
    await expectNoAxeViolations(page, `${label} at ${viewport.width}px`);
  }
  await page.setViewportSize({ width: 1280, height: 800 });
}

/** axe WCAG 2.1 AA + no horizontal overflow of the page or the dialog at 375 px and 1280 px. */
export async function auditDialogAtViewports(
  page: Page,
  dialog: Locator,
  label: string,
): Promise<void> {
  for (const viewport of VIEWPORTS) {
    await page.setViewportSize({ width: viewport.width, height: viewport.height });
    await expect(dialog).toBeVisible();
    await expectReflow(page, viewport.width, `${label} at ${viewport.width}px`);
    await expectNoAxeViolations(page, `${label} at ${viewport.width}px`);
    for (const container of [dialog, dialog.locator('mat-dialog-content')]) {
      const overflows = await container.evaluate((element) => element.scrollWidth > element.clientWidth);
      expect(overflows, `horizontal overflow in ${label} at ${viewport.width}px`).toBe(false);
    }
  }
  await page.setViewportSize({ width: 1280, height: 800 });
}

import { isPlatformBrowser } from '@angular/common';
import { PLATFORM_ID, Service, computed, inject, signal } from '@angular/core';
import {
  type BankTransferInstructionsDto,
  type CartCouponStatusDto,
  type CartDto,
  type CartReductionDto,
  type CartResponseDto,
  GelyanAPIService,
  type PaymentAttemptResponseDto,
  type PickupPointSearchResponseDto,
  type PlaceOrderRequestDto,
  type SearchPickupPointsParams,
  type ShippingRateOptionDto,
} from '@gelyan/sdk-angular';
import { type Observable, firstValueFrom, timeout } from 'rxjs';

import { clearStoredCartToken, writeStoredCartToken } from './api-origin';
import { formatPercentLabel, parseQty } from './format';
import { problemOf, problemString } from './problem';

const LAST_ORDER_STORAGE_KEY = 'gelyan_last_order_confirmation';

/** French explanation for a valid cart coupon whose conditions are not currently met. */
export function couponNotApplicableMessage(
  status: CartCouponStatusDto | null | undefined,
): string | null {
  if (!status || status.status !== 'not_applicable' || !status.reason) {
    return null;
  }
  const reason = status.reason;
  switch (reason.code) {
    case 'minimum_subtotal':
      return `Code ${status.code} non applicable : il manque ${reason.missing_amount_display} d’articles éligibles.`;
    case 'minimum_quantity': {
      const unit = reason.min_qty === 1 ? 'article éligible' : 'articles éligibles';
      return `Code ${status.code} non applicable : minimum ${reason.min_qty} ${unit} requis (${reason.current_qty} actuellement).`;
    }
    case 'no_eligible_items':
      return `Code ${status.code} non applicable : aucun article de votre panier n’est éligible.`;
    case 'destination':
      return `Code ${status.code} non applicable pour le pays de livraison sélectionné.`;
    case 'pending_destination':
      return `Code ${status.code} en attente : renseignez votre pays de livraison à l’étape suivante pour vérifier son application.`;
    case 'reference_pending':
      return `Code ${status.code} en attente : le prix de référence sur 30 jours de ces articles est en cours de vérification. Réessayez dans un instant.`;
    case 'not_combinable':
      return `Code ${status.code} non applicable : il ne se cumule pas avec une offre déjà appliquée à votre panier.`;
    default:
      return `Code ${status.code} non applicable à ce panier.`;
  }
}

/** Payment module code (`bank_transfer`, `stripe`, …) as listed by `/bootstrap` `payment_methods`. */
export type PaymentMethodCode = string;

/** Longest wait for the address, the delivery method and the delivery rates of a checkout. */
export const CHECKOUT_ANSWER_TIMEOUT_MS = 12_000;

/**
 * What the shopper needs to see after placing an order (confirmation page, Stripe return, Stripe
 * retry). Kept in `sessionStorage` only (tab-scoped, cleared when the tab closes): the API exposes
 * no order read endpoint to guests before P1 tracking. Every amount is a server `*_display` string.
 */
export interface OrderSnapshot {
  orderId: string;
  orderNumber: string;
  /** Plaintext guest tracking token (returned once by `place-order`): needed for payment retries. */
  trackingToken: string;
  paymentMethod: PaymentMethodCode;
  /** `payment_status` at placement (`pending`, …) — the Stripe webhook settles it later. */
  paymentStatus: string;
  expiresAt: string | null;
  placedAt: string;
  redirectUrl: string | null;
  bankTransfer: BankTransferInstructionsDto | null;
  customerFirstName: string;
  customerEmail: string;
  shippingAddressLine: string;
  companyName: string | null;
  requiresShipping?: boolean;
  lines: {
    name: string;
    /** Photo of the variant, absent from the snapshots of an earlier version. */
    imageUrl?: string | null;
    selectedOptionsLabel?: string | null;
    qty: number;
    totalDisplay: string;
    withdrawalExcluded: boolean;
    requiresShipping?: boolean;
    /** Announced reductions of the line, as quoted by the cart the order was placed from. */
    cartReductions?: readonly CartReductionDto[];
  }[];
  shippingLabel: string | null;
  shippingDisplay: string | null;
  couponCode?: string | null;
  appliedRules?: {
    label: string;
    couponCode: string | null;
    totalDisplay: string;
  }[];
  grandTotalDisplay: string;
  /** `null` under Art. 293 B (no « dont TVA » line). */
  taxDisplay: string | null;
  taxRatesLabel: string | null;
  vatExemptionMention: string | null;
  /** Title of the payment module (`/bootstrap` `payment_methods[].title`). */
  paymentTitle?: string | null;
  /** Billing line when it differs from the delivery address (`null` = same address). */
  billingAddressLine?: string | null;
  /** Set on the Stripe success return: the webhook settles the payment, no retry is offered. */
  paymentReturned?: boolean;
  /**
   * Proof for the confirmation page's account offer only (the server checks it against this
   * order, its address and its channel). Kept when the Stripe return drops `trackingToken`.
   */
  accountOfferToken?: string;
  /** Frozen pick-up point snapshot when delivered to a carrier relay point. */
  pickupPoint?: {
    methodLabel: string;
    name: string;
    addressLines: string[];
    pointId: string;
  } | null;
}

/** Public fields of a frozen pick-up point (place-order response or retry problem extension). */
interface FrozenPickupPointFields {
  point_id: string;
  name: string;
  street_lines: readonly string[];
  postcode: string;
  city: string;
  country_code: string;
}

/** Recap block of the frozen point, identical for a placed order and a payment retry. */
export function frozenPickupPoint(
  snap: FrozenPickupPointFields | null,
  methodLabel: string | null,
): OrderSnapshot['pickupPoint'] {
  if (!snap) {
    return null;
  }
  return {
    methodLabel: methodLabel ?? 'Point relais',
    name: snap.name,
    addressLines: [...snap.street_lines, `${snap.postcode} ${snap.city}`, snap.country_code],
    pointId: snap.point_id,
  };
}

/** Reads the `pickup_point` extension of a `payment_initiation_failed` problem (P14B-019). */
export function publicPickupPointOf(value: unknown): FrozenPickupPointFields | null {
  if (!value || typeof value !== 'object') {
    return null;
  }
  const r = value as Record<string, unknown>;
  const str = (k: string) => (typeof r[k] === 'string' ? (r[k] as string) : null);
  const lines = Array.isArray(r['street_lines'])
    ? r['street_lines'].filter((l): l is string => typeof l === 'string')
    : null;
  const [pointId, name, postcode, city, country] = [
    str('point_id'),
    str('name'),
    str('postcode'),
    str('city'),
    str('country_code'),
  ];
  if (!pointId || !name || !postcode || !city || !country || !lines) {
    return null;
  }
  return { point_id: pointId, name, street_lines: lines, postcode, city, country_code: country };
}

/** Order snapshots are dropped 14 days after placement (bank transfer deadline + margin). */
export const SNAPSHOT_TTL_MS = 14 * 24 * 60 * 60 * 1000;

/** Shopper-entered details that the snapshot keeps for the confirmation summary. */
export interface OrderSnapshotContext {
  paymentMethod: PaymentMethodCode;
  customerFirstName: string;
  customerEmail: string;
  shippingAddressLine: string;
  companyName: string | null;
  shippingLabel: string | null;
  paymentTitle?: string | null;
  billingAddressLine?: string | null;
}

function browserSessionStorage(): Storage | null {
  try {
    if (typeof window !== 'undefined' && window.sessionStorage) {
      return window.sessionStorage;
    }
  } catch {
    return null;
  }
  return null;
}

function readStoredSnapshot(): OrderSnapshot | null {
  const storage = browserSessionStorage();
  try {
    const raw = storage?.getItem(LAST_ORDER_STORAGE_KEY);
    if (!raw) {
      return null;
    }
    const parsed: unknown = JSON.parse(raw);
    if (
      parsed &&
      typeof parsed === 'object' &&
      typeof (parsed as OrderSnapshot).orderId === 'string' &&
      typeof (parsed as OrderSnapshot).orderNumber === 'string' &&
      Array.isArray((parsed as OrderSnapshot).lines)
    ) {
      const snapshot = parsed as OrderSnapshot;
      if (!isSnapshotFresh(snapshot, Date.now())) {
        storage?.removeItem(LAST_ORDER_STORAGE_KEY);
        return null;
      }
      return snapshot;
    }
  } catch {
    return null;
  }
  return null;
}

/** `false` once the snapshot is older than {@link SNAPSHOT_TTL_MS} (or has no valid date). */
export function isSnapshotFresh(snapshot: Pick<OrderSnapshot, 'placedAt'>, now: number): boolean {
  const placed = Date.parse(snapshot.placedAt);
  return Number.isFinite(placed) && now - placed < SNAPSHOT_TTL_MS;
}

/**
 * `true` for a Stripe order that can still be paid from this tab: not returned from Stripe as
 * successful, still `pending`, not past its reservation deadline.
 */
export function isResumableStripeOrder(snapshot: OrderSnapshot | null, now: number): snapshot is OrderSnapshot {
  if (!snapshot || snapshot.paymentMethod !== 'stripe' || snapshot.paymentReturned) {
    return false;
  }
  if (snapshot.paymentStatus !== 'pending' || !snapshot.trackingToken) {
    return false;
  }
  const expires = snapshot.expiresAt ? Date.parse(snapshot.expiresAt) : Number.NaN;
  return !Number.isFinite(expires) || expires > now;
}

function writeStoredSnapshot(snapshot: OrderSnapshot): void {
  try {
    browserSessionStorage()?.setItem(LAST_ORDER_STORAGE_KEY, JSON.stringify(snapshot));
  } catch {
    // Quota / privacy mode: the in-memory signal stays authoritative for this navigation.
  }
}

/** « dont TVA 20 % » / « dont TVA (20 %, 5,5 %) » from the cart breakdown (rates only, no money). */
export function taxRatesLabel(cart: CartDto): string | null {
  if (cart.is_vat_exempt) {
    return null;
  }
  const rates = [
    ...new Set(
      cart.tax_breakdown
        .filter((entry) => Number.parseFloat(entry.rate) > 0)
        .map((entry) => formatPercentLabel(entry.rate)),
    ),
  ];
  if (rates.length === 0) {
    return 'dont TVA';
  }
  return rates.length === 1 ? `dont TVA ${rates[0]}` : `dont TVA (${rates.join(', ')})`;
}

/**
 * Statutory VAT mention(s): Art. 293 B for an exempt seller, else every distinct per-rate mention of
 * the breakdown (export / DOM, intra-EU reverse charge, exempt product class) — shown next to the
 * « dont TVA » line, never instead of it.
 */
export function exemptionMention(cart: CartDto): string | null {
  if (cart.vat_exemption_mention) {
    return cart.vat_exemption_mention;
  }
  const mentions = [
    ...new Set(
      cart.tax_breakdown
        .map((entry) => entry.exemption_mention?.trim())
        .filter((mention): mention is string => !!mention),
    ),
  ];
  return mentions.length > 0 ? mentions.join(' · ') : null;
}

@Service()
export class CartStateService {
  private readonly api = inject(GelyanAPIService);
  private readonly platformId = inject(PLATFORM_ID);
  private readonly isBrowser = isPlatformBrowser(this.platformId);

  private readonly cartSignal = signal<CartDto | null>(null);
  /** Pending cart requests (mutations, destination): `loading` stays true until all settle. */
  private readonly pendingSignal = signal(0);
  private readonly ratesSignal = signal<readonly ShippingRateOptionDto[]>([]);
  private readonly ratesLoadingSignal = signal(false);
  private readonly lastOrderSignal = signal<OrderSnapshot | null>(
    this.isBrowser ? readStoredSnapshot() : null,
  );
  /** Every cart-returning request gets a number; only the latest one may replace the cart. */
  private cartSeq = 0;
  private ratesSeq = 0;
  private destinationSeq = 0;
  /** Last destination or delivery method request, until it settles. */
  private checkoutTurn: Promise<unknown> | null = null;

  readonly cart = this.cartSignal.asReadonly();
  readonly loading = computed(() => this.pendingSignal() > 0);
  readonly shippingRates = this.ratesSignal.asReadonly();
  readonly shippingRatesLoading = this.ratesLoadingSignal.asReadonly();
  readonly lastOrder = this.lastOrderSignal.asReadonly();

  /** Units of available lines (header badge, « Panier, N articles »). */
  readonly itemCount = computed(() => {
    const current = this.cartSignal();
    if (!current) {
      return 0;
    }
    return current.items
      .filter((item) => item.is_available)
      .reduce((acc, item) => acc + parseQty(item.qty), 0);
  });

  async loadCart(): Promise<CartDto> {
    try {
      return await this.mutate(() => this.api.getCart());
    } catch (err) {
      // An account's cart answers 404 once its session is gone (P1.4a): start a fresh cart.
      if (this.isBrowser && problemOf(err)?.status === 404) {
        clearStoredCartToken();
        return this.mutate(() => this.api.getCart());
      }
      throw err;
    }
  }

  async addItem(productId: string, qty: number): Promise<CartDto> {
    return this.mutate(() => this.api.addCartItem({ product_id: productId, qty: String(qty) }));
  }

  async updateItemQty(itemId: string, qty: number): Promise<CartDto> {
    return this.mutate(() => this.api.updateCartItem(itemId, { qty: String(qty) }));
  }

  async removeItem(itemId: string): Promise<CartDto> {
    return this.mutate(() => this.api.removeCartItem(itemId));
  }

  /** `POST /cart/coupon`: apply or replace the cart's coupon code. */
  async applyCoupon(code: string): Promise<CartDto> {
    return this.mutate(() => this.api.applyCartCoupon({ code: code.trim() }));
  }

  /** `DELETE /cart/coupon`: remove the active coupon code from the cart. */
  async removeCoupon(): Promise<CartDto> {
    return this.mutate(() => this.api.removeCartCoupon());
  }

  /**
   * `PATCH /cart/destination`. Returns `null` when a newer cart request was issued meanwhile
   * (its response, not this stale one, sets the cart).
   */
  async updateDestination(countryCode: string, postcode?: string): Promise<CartDto | null> {
    const trimmedPostcode = postcode?.trim();
    const seq = ++this.destinationSeq;
    return this.inTurn(async () =>
      // An address replaced while it waited is never sent: the newest one is next in the queue.
      seq === this.destinationSeq
        ? this.request(() =>
            this.api
              .updateCartDestination({
                country_code: countryCode.trim().toUpperCase(),
                postcode: trimmedPostcode ? trimmedPostcode : undefined,
              })
              .pipe(timeout(CHECKOUT_ANSWER_TIMEOUT_MS)),
          )
        : null,
    );
  }

  /**
   * The destination and the delivery method change the same fields of the cart: sent together, the
   * server may handle them in any order and drop the method that was just chosen. Each one waits for
   * the previous answer, whatever it is, and no longer than `CHECKOUT_ANSWER_TIMEOUT_MS`: a silent
   * connection must not hold the next choice.
   */
  private inTurn<T>(call: () => Promise<T>): Promise<T> {
    const turn = this.checkoutTurn ? this.checkoutTurn.then(call, call) : call();
    this.checkoutTurn = turn;
    const settled = () => {
      if (this.checkoutTurn === turn) this.checkoutTurn = null;
    };
    turn.then(settled, settled);
    return turn;
  }

  /** `GET /cart/shipping-rates` for the current destination and contents. */
  async loadShippingRates(): Promise<readonly ShippingRateOptionDto[]> {
    const seq = ++this.ratesSeq;
    this.ratesLoadingSignal.set(true);
    try {
      const response = await firstValueFrom(
        this.api.getCartShippingRates().pipe(timeout(CHECKOUT_ANSWER_TIMEOUT_MS)),
      );
      if (seq === this.ratesSeq) {
        this.ratesSignal.set(response.rates);
      }
      return response.rates;
    } finally {
      if (seq === this.ratesSeq) {
        this.ratesLoadingSignal.set(false);
      }
    }
  }

  /** `GET /pickup-points`: search carrier pick-up points near a postcode (server uses cart weight). */
  async searchPickupPoints(params: SearchPickupPointsParams): Promise<PickupPointSearchResponseDto> {
    return firstValueFrom(this.api.searchPickupPoints(params));
  }

  /** `PUT /cart/shipping`: select a shipping method and optional pick-up point. */
  async selectShipping(
    carrierCode: string,
    methodCode: string,
    pickupPointId?: string,
    pickupCountryCode?: string,
  ): Promise<CartDto> {
    return this.inTurn(() =>
      this.mutate(() =>
        this.api
          .selectCartShipping({
            carrier_code: carrierCode,
            method_code: methodCode,
            ...(pickupPointId ? { pickup_point_id: pickupPointId } : {}),
            ...(pickupCountryCode ? { pickup_country_code: pickupCountryCode } : {}),
          })
          .pipe(timeout(CHECKOUT_ANSWER_TIMEOUT_MS)),
      ),
    );
  }

  /**
   * `POST /checkout/place-order`. On success (201) or on a committed order whose payment could not
   * be started (`503 payment_initiation_failed`, retryable), the cart token is spent: it is cleared
   * and a snapshot is kept so the confirmation / retry screens can render.
   */
  async placeOrder(payload: PlaceOrderRequestDto, context: OrderSnapshotContext): Promise<OrderSnapshot> {
    const cart = this.cartSignal();
    this.pendingSignal.update((n) => n + 1);
    try {
      const response = await firstValueFrom(this.api.placeOrder(payload));
      const pickupPoint = frozenPickupPoint(
        response.pickup_point_snapshot ?? null,
        response.shipping_description ?? context.shippingLabel ?? null,
      );
      const snapshot = this.buildSnapshot(cart, context, {
        orderId: response.order_id,
        orderNumber: response.order_number,
        trackingToken: response.tracking_token,
        paymentStatus: response.payment_status,
        expiresAt: response.expires_at ?? null,
        redirectUrl: response.redirect_url ?? null,
        bankTransfer: response.bank_transfer_instructions ?? null,
        grandTotalDisplay: response.grand_total_display,
        couponCode: response.coupon_code ?? null,
        appliedRules: (response.applied_rules ?? []).map((rule) => ({
          label: rule.label,
          couponCode: rule.coupon_code ?? null,
          totalDisplay: rule.total_discount_amount_display,
        })),
        pickupPoint,
      });
      this.rememberOrder(snapshot);
      return snapshot;
    } catch (err) {
      const problem = problemOf(err);
      const orderId = problemString(problem, 'order_id');
      const orderNumber = problemString(problem, 'order_number');
      const trackingToken = problemString(problem, 'tracking_token');
      if (problem?.code === 'payment_initiation_failed' && orderId && orderNumber && trackingToken) {
        this.rememberOrder(
          this.buildSnapshot(cart, context, {
            orderId,
            orderNumber,
            trackingToken,
            paymentStatus: 'pending',
            expiresAt: null,
            redirectUrl: null,
            bankTransfer: null,
            grandTotalDisplay: cart?.grand_total_display ?? '',
            // The point frozen on the order (re-verified at checkout), never the cart's copy.
            pickupPoint: frozenPickupPoint(
              publicPickupPointOf(problem?.extensions['pickup_point']),
              context.shippingLabel ?? null,
            ),
          }),
        );
      }
      throw err;
    } finally {
      this.pendingSignal.update((n) => n - 1);
    }
  }

  /**
   * `POST /orders/{id}/payment-attempts` (Stripe retry after a cancel or a failed initiation).
   * Return URLs are left to the API defaults (store `base_url`), which it validates anyway.
   */
  async retryPayment(snapshot: OrderSnapshot): Promise<PaymentAttemptResponseDto> {
    const response = await firstValueFrom(
      this.api.createOrderPaymentAttempt(snapshot.orderId, {
        tracking_token: snapshot.trackingToken,
        payment_provider_code: snapshot.paymentMethod,
      }),
    );
    const updated: OrderSnapshot = {
      ...snapshot,
      expiresAt: response.order_expires_at ?? snapshot.expiresAt,
      redirectUrl: response.redirect_url ?? null,
    };
    this.storeSnapshot(updated);
    return response;
  }

  /**
   * Stripe success return for this order: the webhook settles the payment, so the snapshot keeps
   * the summary but drops the payment-retry token (no retry can be needed any more). The account
   * offer keeps its own copy, so the order can still be attached to a new account.
   */
  markPaymentReturned(orderNumber: string): void {
    const current = this.lastOrderSignal();
    if (!current || current.orderNumber !== orderNumber || current.paymentReturned) {
      return;
    }
    this.storeSnapshot({
      ...current,
      paymentReturned: true,
      accountOfferToken: current.accountOfferToken || current.trackingToken,
      trackingToken: '',
    });
  }

  private storeSnapshot(snapshot: OrderSnapshot): void {
    this.lastOrderSignal.set(snapshot);
    if (this.isBrowser) {
      writeStoredSnapshot(snapshot);
    }
  }

  private rememberOrder(snapshot: OrderSnapshot): void {
    this.storeSnapshot(snapshot);
    this.cartSeq++; // any in-flight cart response is now stale
    this.cartSignal.set(null);
    this.ratesSignal.set([]);
    if (this.isBrowser) {
      clearStoredCartToken();
    }
  }

  private buildSnapshot(
    cart: CartDto | null,
    context: OrderSnapshotContext,
    order: Pick<
      OrderSnapshot,
      | 'orderId'
      | 'orderNumber'
      | 'trackingToken'
      | 'paymentStatus'
      | 'expiresAt'
      | 'redirectUrl'
      | 'bankTransfer'
      | 'grandTotalDisplay'
      | 'couponCode'
      | 'appliedRules'
      | 'pickupPoint'
    >,
  ): OrderSnapshot {
    return {
      ...order,
      // An explicit `null` from the order stays; the cart's code is only a fallback when it was
      // actually applied (review P14E-027).
      couponCode:
        order.couponCode !== undefined
          ? order.couponCode
          : (cart?.applied_rules ?? []).some((rule) => !!rule.coupon_code && rule.coupon_code === cart?.coupon_code)
            ? (cart?.coupon_code ?? null)
            : null,
      appliedRules:
        order.appliedRules ??
        (cart?.applied_rules ?? []).map((rule) => ({
          label: rule.label,
          couponCode: rule.coupon_code ?? null,
          totalDisplay: rule.total_discount_amount_display,
        })),
      paymentMethod: context.paymentMethod,
      placedAt: new Date().toISOString(),
      customerFirstName: context.customerFirstName,
      customerEmail: context.customerEmail,
      shippingAddressLine: context.shippingAddressLine,
      companyName: context.companyName,
      paymentTitle: context.paymentTitle ?? null,
      billingAddressLine: context.billingAddressLine ?? null,
      requiresShipping: cart?.requires_shipping ?? true,
      lines: (cart?.items ?? [])
        .filter((item) => item.is_available)
        .map((item) => {
          const opts = item.selected_options ?? [];
          const selectedOptionsLabel =
            opts.length > 0
              ? opts.map((o) => `${o.attribute_label} : ${o.option_label}`).join(' · ')
              : null;
          return {
            name: item.parent_name || item.product_name,
            imageUrl: item.image_url ?? null,
            selectedOptionsLabel,
            qty: parseQty(item.qty),
            totalDisplay: item.row_total_incl_tax_display,
            withdrawalExcluded: item.is_withdrawal_excluded,
            requiresShipping: item.requires_shipping,
            cartReductions: item.cart_reductions ?? [],
          };
        }),
      shippingLabel: cart?.shipping_method_code ? context.shippingLabel : null,
      shippingDisplay: cart?.shipping_method_code ? cart.shipping_incl_tax_display : null,
      taxDisplay: cart && !cart.is_vat_exempt ? cart.tax_amount_display : null,
      taxRatesLabel: cart ? taxRatesLabel(cart) : null,
      vatExemptionMention: cart ? exemptionMention(cart) : null,
    };
  }

  /** Cart mutation: resolves with the cart it returned (the latest response sets the state). */
  private async mutate(call: () => Observable<CartResponseDto>): Promise<CartDto> {
    let returned: CartDto | null = null;
    await this.request(call, (cart) => (returned = cart));
    return returned!;
  }

  /**
   * Run a cart-returning request. Responses can arrive out of order (a slow `PATCH /cart/shipping`
   * after a newer destination change): only the most recently issued request may replace the cart,
   * so the summary never shows totals the server has already superseded.
   */
  private async request(
    call: () => Observable<CartResponseDto>,
    onResponse?: (cart: CartDto) => void,
  ): Promise<CartDto | null> {
    const seq = ++this.cartSeq;
    this.pendingSignal.update((n) => n + 1);
    try {
      const response = await firstValueFrom(call());
      onResponse?.(response.cart);
      if (seq !== this.cartSeq) {
        return null;
      }
      if (this.isBrowser && typeof response.cart_token === 'string' && response.cart_token.length > 0) {
        writeStoredCartToken(response.cart_token);
      }
      this.cartSignal.set(response.cart);
      return response.cart;
    } finally {
      this.pendingSignal.update((n) => n - 1);
    }
  }
}

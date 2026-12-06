import { isPlatformBrowser } from '@angular/common';
import { PLATFORM_ID, Service, computed, inject, signal } from '@angular/core';
import {
  type BankTransferInstructionsDto,
  type CartDto,
  type CartResponseDto,
  GelyanAPIService,
  type PaymentAttemptResponseDto,
  type PlaceOrderRequestDto,
  type ShippingRateOptionDto,
} from '@gelyan/sdk-angular';
import { type Observable, firstValueFrom } from 'rxjs';

import { clearStoredCartToken, writeStoredCartToken } from './api-origin';
import { formatPercentLabel, parseQty } from './format';
import { problemOf, problemString } from './problem';

const LAST_ORDER_STORAGE_KEY = 'gelyan_last_order_confirmation';

export type PaymentMethodCode = 'bank_transfer' | 'stripe';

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
  lines: { name: string; qty: number; totalDisplay: string; withdrawalExcluded: boolean }[];
  shippingLabel: string | null;
  shippingDisplay: string | null;
  grandTotalDisplay: string;
  /** `null` under Art. 293 B (no « dont TVA » line). */
  taxDisplay: string | null;
  taxRatesLabel: string | null;
  vatExemptionMention: string | null;
}

/** Shopper-entered details that the snapshot keeps for the confirmation summary. */
export interface OrderSnapshotContext {
  paymentMethod: PaymentMethodCode;
  customerFirstName: string;
  customerEmail: string;
  shippingAddressLine: string;
  companyName: string | null;
  shippingLabel: string | null;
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
      return parsed as OrderSnapshot;
    }
  } catch {
    return null;
  }
  return null;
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

/** Statutory VAT exemption mention (Art. 293 B on the cart, or a per-rate `E` mention). */
export function exemptionMention(cart: CartDto): string | null {
  if (cart.vat_exemption_mention) {
    return cart.vat_exemption_mention;
  }
  return cart.tax_breakdown.find((entry) => entry.exemption_mention)?.exemption_mention ?? null;
}

@Service()
export class CartStateService {
  private readonly api = inject(GelyanAPIService);
  private readonly platformId = inject(PLATFORM_ID);
  private readonly isBrowser = isPlatformBrowser(this.platformId);

  private readonly cartSignal = signal<CartDto | null>(null);
  private readonly loadingSignal = signal(false);
  private readonly ratesSignal = signal<readonly ShippingRateOptionDto[]>([]);
  private readonly ratesLoadingSignal = signal(false);
  private readonly lastOrderSignal = signal<OrderSnapshot | null>(
    this.isBrowser ? readStoredSnapshot() : null,
  );
  private destinationSeq = 0;
  private ratesSeq = 0;

  readonly cart = this.cartSignal.asReadonly();
  readonly loading = this.loadingSignal.asReadonly();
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
    return this.mutate(() => this.api.getCart());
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

  /** `PATCH /cart/destination`; stale responses (older keystrokes) are discarded. */
  async updateDestination(countryCode: string, postcode?: string): Promise<CartDto | null> {
    const seq = ++this.destinationSeq;
    this.loadingSignal.set(true);
    try {
      const trimmedPostcode = postcode?.trim();
      const response = await firstValueFrom(
        this.api.updateCartDestination({
          country_code: countryCode.trim().toUpperCase(),
          postcode: trimmedPostcode ? trimmedPostcode : undefined,
        }),
      );
      if (seq !== this.destinationSeq) {
        return null;
      }
      return this.applyCartResponse(response);
    } finally {
      if (seq === this.destinationSeq) {
        this.loadingSignal.set(false);
      }
    }
  }

  /** `GET /cart/shipping-rates` for the current destination and contents. */
  async loadShippingRates(): Promise<readonly ShippingRateOptionDto[]> {
    const seq = ++this.ratesSeq;
    this.ratesLoadingSignal.set(true);
    try {
      const response = await firstValueFrom(this.api.getCartShippingRates());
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

  /** `PATCH /cart/shipping`: the returned cart carries the recalculated shipping and totals. */
  async selectShipping(carrierCode: string, methodCode: string): Promise<CartDto> {
    return this.mutate(() =>
      this.api.selectCartShipping({ carrier_code: carrierCode, method_code: methodCode }),
    );
  }

  /**
   * `POST /checkout/place-order`. On success (201) or on a committed order whose payment could not
   * be started (`503 payment_initiation_failed`, retryable), the cart token is spent: it is cleared
   * and a snapshot is kept so the confirmation / retry screens can render.
   */
  async placeOrder(payload: PlaceOrderRequestDto, context: OrderSnapshotContext): Promise<OrderSnapshot> {
    const cart = this.cartSignal();
    this.loadingSignal.set(true);
    try {
      const response = await firstValueFrom(this.api.placeOrder(payload));
      const snapshot = this.buildSnapshot(cart, context, {
        orderId: response.order_id,
        orderNumber: response.order_number,
        trackingToken: response.tracking_token,
        paymentStatus: response.payment_status,
        expiresAt: response.expires_at ?? null,
        redirectUrl: response.redirect_url ?? null,
        bankTransfer: response.bank_transfer_instructions ?? null,
        grandTotalDisplay: response.grand_total_display,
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
          }),
        );
      }
      throw err;
    } finally {
      this.loadingSignal.set(false);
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
    this.lastOrderSignal.set(updated);
    if (this.isBrowser) {
      writeStoredSnapshot(updated);
    }
    return response;
  }

  private rememberOrder(snapshot: OrderSnapshot): void {
    this.lastOrderSignal.set(snapshot);
    this.cartSignal.set(null);
    this.ratesSignal.set([]);
    if (this.isBrowser) {
      writeStoredSnapshot(snapshot);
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
    >,
  ): OrderSnapshot {
    return {
      ...order,
      paymentMethod: context.paymentMethod,
      placedAt: new Date().toISOString(),
      customerFirstName: context.customerFirstName,
      customerEmail: context.customerEmail,
      shippingAddressLine: context.shippingAddressLine,
      companyName: context.companyName,
      lines: (cart?.items ?? [])
        .filter((item) => item.is_available)
        .map((item) => ({
          name: item.product_name,
          qty: parseQty(item.qty),
          totalDisplay: item.row_total_incl_tax_display,
          withdrawalExcluded: item.is_withdrawal_excluded,
        })),
      shippingLabel: cart?.shipping_method_code ? context.shippingLabel : null,
      shippingDisplay: cart?.shipping_method_code ? cart.shipping_incl_tax_display : null,
      taxDisplay: cart && !cart.is_vat_exempt ? cart.tax_amount_display : null,
      taxRatesLabel: cart ? taxRatesLabel(cart) : null,
      vatExemptionMention: cart ? exemptionMention(cart) : null,
    };
  }

  private async mutate(call: () => Observable<CartResponseDto>): Promise<CartDto> {
    this.loadingSignal.set(true);
    try {
      const response = await firstValueFrom(call());
      return this.applyCartResponse(response);
    } finally {
      this.loadingSignal.set(false);
    }
  }

  private applyCartResponse(response: CartResponseDto): CartDto {
    if (this.isBrowser && typeof response.cart_token === 'string' && response.cart_token.length > 0) {
      writeStoredCartToken(response.cart_token);
    }
    this.cartSignal.set(response.cart);
    return response.cart;
  }
}

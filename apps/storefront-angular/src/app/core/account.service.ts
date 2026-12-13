import { isPlatformBrowser } from '@angular/common';
import { PLATFORM_ID, Service, computed, inject, signal } from '@angular/core';
import {
  type CartAdjustmentDto,
  type CustomerProfileDto,
  GelyanAPIService,
  type SignedInDto,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { clearStoredCartToken, writeStoredCartToken } from './api-origin';
import { CartStateService } from './cart-state.service';
import { formatQtyLabel } from './account-text';

/** `undefined` = not checked yet, `null` = signed out. */
export type AccountState = CustomerProfileDto | null | undefined;

/**
 * The signed-in customer (P1.4a). The session lives in the `__Host-gelyan_customer` HttpOnly
 * cookie: this service never sees it, it only asks `/customer/me`. Browser-only by design (account
 * pages are client-rendered, nothing about the customer is ever server-rendered or cached).
 */
@Service()
export class AccountService {
  private readonly api = inject(GelyanAPIService);
  private readonly cart = inject(CartStateService);
  private readonly isBrowser = isPlatformBrowser(inject(PLATFORM_ID));
  private readonly stateSignal = signal<AccountState>(undefined);
  private readonly noticeSignal = signal('');
  private pending: Promise<AccountState> | null = null;

  readonly customer = this.stateSignal.asReadonly();
  readonly signedIn = computed(() => !!this.stateSignal());
  /** Cart changes made at sign-in, announced once in a polite live region. */
  readonly cartNotice = this.noticeSignal.asReadonly();

  /** Ask the server once per page load (or again after a sign-in / sign-out). */
  async refresh(force = false): Promise<AccountState> {
    if (!this.isBrowser) return undefined;
    if (!force && this.stateSignal() !== undefined) return this.stateSignal();
    if (!force && this.pending) return this.pending;
    this.pending = firstValueFrom(this.api.getCustomerProfile({ transferCache: false }))
      .then((me) => me as CustomerProfileDto | null)
      .catch(() => null)
      .then((me) => {
        this.stateSignal.set(me);
        this.pending = null;
        return me;
      });
    return this.pending;
  }

  setCustomer(customer: CustomerProfileDto): void {
    this.stateSignal.set(customer);
  }

  /** After a login, a verification, a reset or an email change: adopt the merged cart. */
  async applySignIn(result: SignedInDto): Promise<void> {
    this.stateSignal.set(result.customer);
    // Without a new token (no cart, or a merge that did not run) the browser keeps its own:
    // a stale token is dropped by `loadCart` on its 404.
    if (result.cart_token) {
      writeStoredCartToken(result.cart_token);
    }
    this.noticeSignal.set(adjustmentNotice(result.cart_adjustments));
    try {
      await this.cart.loadCart();
    } catch {
      // The header badge refreshes on the next cart visit.
    }
  }

  clearNotice(): void {
    this.noticeSignal.set('');
  }

  /** The cart stays with the account; this browser starts without one. */
  async logout(): Promise<void> {
    try {
      await firstValueFrom(this.api.logoutCustomer());
    } finally {
      clearStoredCartToken();
      this.stateSignal.set(null);
      try {
        await this.cart.loadCart();
      } catch {
        // Nothing to show: the cart is empty for this browser.
      }
    }
  }
}

/** One French sentence per cart change, joined (« Votre panier a été mis à jour : … »). */
export function adjustmentNotice(adjustments: readonly CartAdjustmentDto[]): string {
  const parts = adjustments.map((a) => {
    const name = a.product_name ?? 'un article';
    switch (a.kind) {
      case 'quantity_reduced':
        return `la quantité de ${name} passe à ${formatQtyLabel(a.new_qty)} selon le stock disponible`;
      case 'item_removed_unavailable':
        return `${name} n’est plus disponible et a été retiré`;
      case 'price_changed':
        return `le prix de ${name} a changé`;
      case 'coupon_removed':
        return 'le code promo ne s’applique plus';
      case 'shipping_method_reset':
        return 'choisissez à nouveau votre mode de livraison';
      default:
        return null;
    }
  }).filter((p): p is string => !!p);
  const unique = [...new Set(parts)];
  return unique.length === 0 ? '' : `Votre panier a été mis à jour : ${unique.join(' ; ')}.`;
}

import { Component, OnInit, inject, signal } from '@angular/core';
import { RouterLink } from '@angular/router';

import { CartStateService } from '../core/cart-state.service';

@Component({
  selector: 'gelyan-cart-page',
  imports: [RouterLink],
  template: `
    <section aria-labelledby="cart-title">
      <h1 id="cart-title" class="text-3xl font-bold tracking-tight text-stone-950">Votre panier</h1>

      @if (errorMsg()) {
        <div
          role="alert"
          class="mt-4 rounded-lg border border-red-200 bg-red-50 p-4 text-sm text-red-900"
        >
          {{ errorMsg() }}
        </div>
      }

      @if (cartState.loading() && !cartState.cart()) {
        <p role="status" class="mt-6 text-sm text-stone-500">Chargement du panier…</p>
      } @else if (cartState.cart(); as cart) {
        @if (cart.items.length === 0) {
          <div class="mt-6 rounded-xl border border-stone-200 bg-white p-8 text-center">
            <p class="text-stone-600">Votre panier est vide.</p>
            <a
              routerLink="/"
              class="mt-4 inline-block rounded-lg bg-stone-900 px-4 py-2 text-sm font-medium text-white hover:bg-stone-800"
            >
              Retourner au catalogue
            </a>
          </div>
        } @else {
          @if (cart.has_unavailable_items) {
            <div
              role="alert"
              class="mt-6 rounded-lg border border-amber-300 bg-amber-50 p-4 text-sm text-amber-950"
            >
              Un ou plusieurs articles de votre panier ne sont plus disponibles. Veuillez les retirer
              pour pouvoir passer commande.
            </div>
          }

          <div class="mt-6 grid gap-8 lg:grid-cols-3">
            <div class="space-y-4 lg:col-span-2">
              @for (item of cart.items; track item.id) {
                <article
                  class="flex flex-col justify-between gap-4 rounded-xl border bg-white p-5 sm:flex-row sm:items-center"
                  [class.border-stone-200]="item.is_available"
                  [class.border-amber-300]="!item.is_available"
                  [class.bg-amber-50/40]="!item.is_available"
                >
                  <div>
                    <p class="text-xs uppercase tracking-wider text-stone-500">{{ item.sku }}</p>
                    <h2 class="text-base font-semibold text-stone-950">{{ item.product_name }}</h2>
                    @if (item.is_available) {
                      <p class="mt-1 text-xs text-stone-600">
                        PU TTC : {{ item.unit_price_incl_tax_display }}
                        (TVA {{ item.tax_rate_percent }} %)
                      </p>
                    } @else {
                      <p class="mt-1 text-xs font-semibold text-amber-900">
                        Produit indisponible — exclu du total
                      </p>
                    }
                  </div>

                  <div class="flex items-center gap-3">
                    <button
                      type="button"
                      aria-label="Diminuer la quantité"
                      [disabled]="!item.is_available || cartState.loading() || parseQty(item.qty) <= 1"
                      (click)="changeQty(item.id, parseQty(item.qty) - 1)"
                      class="rounded border border-stone-300 px-2.5 py-1 text-sm font-semibold hover:bg-stone-100 disabled:opacity-40"
                    >
                      −
                    </button>
                    <span class="min-w-6 text-center text-sm font-medium">{{ item.qty }}</span>
                    <button
                      type="button"
                      aria-label="Augmenter la quantité"
                      [disabled]="!item.is_available || cartState.loading()"
                      (click)="changeQty(item.id, parseQty(item.qty) + 1)"
                      class="rounded border border-stone-300 px-2.5 py-1 text-sm font-semibold hover:bg-stone-100 disabled:opacity-40"
                    >
                      +
                    </button>
                    <p class="ml-3 min-w-24 text-right font-semibold text-stone-950">
                      {{ item.row_total_incl_tax_display }}
                    </p>
                    <button
                      type="button"
                      (click)="remove(item.id)"
                      [disabled]="cartState.loading()"
                      class="ml-2 text-xs font-medium text-red-700 hover:underline"
                    >
                      Retirer
                    </button>
                  </div>
                </article>
              }
            </div>

            <aside class="rounded-xl border border-stone-200 bg-white p-6">
              <h2 class="text-lg font-semibold text-stone-950">Récapitulatif</h2>
              <dl class="mt-4 space-y-2 text-sm">
                <div class="flex justify-between text-stone-700">
                  <dt>Sous-total HT</dt>
                  <dd>{{ cart.subtotal_excl_tax_display }}</dd>
                </div>
                @if (!cart.is_vat_exempt) {
                  <div class="flex justify-between text-stone-700">
                    <dt>TVA</dt>
                    <dd>{{ cart.tax_amount_display }}</dd>
                  </div>
                }
                <div class="flex justify-between border-t border-stone-200 pt-3 text-base font-bold text-stone-950">
                  <dt>Total TTC</dt>
                  <dd>{{ cart.grand_total_display }}</dd>
                </div>
              </dl>

              @if (cart.is_vat_exempt && cart.vat_exemption_mention) {
                <p class="mt-3 text-xs text-stone-600">{{ cart.vat_exemption_mention }}</p>
              }

              @if (cart.has_unavailable_items) {
                <button
                  type="button"
                  disabled
                  class="mt-6 block w-full cursor-not-allowed rounded-lg bg-stone-400 px-4 py-3 text-center text-sm font-semibold text-white"
                >
                  Retirez les articles indisponibles pour commander
                </button>
              } @else {
                <a
                  routerLink="/checkout"
                  class="mt-6 block w-full rounded-lg bg-stone-900 px-4 py-3 text-center text-sm font-semibold text-white hover:bg-stone-800"
                >
                  Passer à la commande
                </a>
              }
            </aside>
          </div>
        }
      }
    </section>
  `,
})
export class CartPageComponent implements OnInit {
  protected readonly cartState = inject(CartStateService);
  protected readonly errorMsg = signal<string | null>(null);

  ngOnInit(): void {
    void this.cartState.loadCart().catch(() => {
      this.errorMsg.set('Impossible de charger votre panier.');
    });
  }

  protected parseQty(raw: string): number {
    const parsed = Number.parseInt(raw, 10);
    return Number.isFinite(parsed) && parsed >= 1 ? parsed : 1;
  }

  protected async changeQty(itemId: string, nextQty: number): Promise<void> {
    this.errorMsg.set(null);
    try {
      await this.cartState.updateItemQty(itemId, nextQty);
    } catch {
      this.errorMsg.set('Impossible de mettre à jour la quantité.');
    }
  }

  protected async remove(itemId: string): Promise<void> {
    this.errorMsg.set(null);
    try {
      await this.cartState.removeItem(itemId);
    } catch {
      this.errorMsg.set('Impossible de retirer cet article.');
    }
  }
}

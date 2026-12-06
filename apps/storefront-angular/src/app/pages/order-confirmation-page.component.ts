import { Component, inject } from '@angular/core';
import { RouterLink } from '@angular/router';

import { CartStateService } from '../core/cart-state.service';

@Component({
  selector: 'gelyan-order-confirmation-page',
  imports: [RouterLink],
  template: `
    <section aria-labelledby="confirmation-title" class="mx-auto max-w-2xl">
      @if (cartState.lastOrder(); as order) {
        <div class="rounded-2xl border border-stone-200 bg-white p-8 shadow-xs">
          <p class="text-xs font-semibold uppercase tracking-wider text-emerald-700">
            Commande enregistrée — En attente de virement
          </p>
          <h1 id="confirmation-title" class="mt-2 text-3xl font-bold text-stone-950">
            Merci pour votre commande {{ order.order_number }}
          </h1>

          <dl class="mt-6 grid grid-cols-3 gap-3 rounded-xl bg-stone-50 p-4 text-center text-xs">
            <div>
              <dt class="text-stone-500">Commande</dt>
              <dd class="mt-1 font-semibold uppercase text-stone-900">{{ order.order_status }}</dd>
            </div>
            <div>
              <dt class="text-stone-500">Paiement</dt>
              <dd class="mt-1 font-semibold uppercase text-stone-900">{{ order.payment_status }}</dd>
            </div>
            <div>
              <dt class="text-stone-500">Expédition</dt>
              <dd class="mt-1 font-semibold uppercase text-stone-900">
                {{ order.fulfillment_status }}
              </dd>
            </div>
          </dl>

          @if (order.bank_transfer_instructions; as wire) {
            <div class="mt-6 rounded-xl border border-stone-300 bg-stone-50 p-6">
              <h2 class="text-lg font-semibold text-stone-950">Instructions de virement bancaire</h2>
              <p class="mt-2 text-sm text-stone-700">{{ wire.instructions }}</p>

              <dl class="mt-4 space-y-2 text-sm">
                <div class="flex justify-between gap-4">
                  <dt class="text-stone-600">Bénéficiaire</dt>
                  <dd class="font-medium text-stone-950">{{ wire.account_holder }}</dd>
                </div>
                <div class="flex justify-between gap-4">
                  <dt class="text-stone-600">Banque</dt>
                  <dd class="font-medium text-stone-950">{{ wire.bank_name }}</dd>
                </div>
                <div class="flex justify-between gap-4">
                  <dt class="text-stone-600">IBAN</dt>
                  <dd class="font-mono font-semibold text-stone-950">{{ wire.iban }}</dd>
                </div>
                <div class="flex justify-between gap-4">
                  <dt class="text-stone-600">BIC / SWIFT</dt>
                  <dd class="font-mono font-semibold text-stone-950">{{ wire.bic }}</dd>
                </div>
                <div class="flex justify-between gap-4">
                  <dt class="text-stone-600">Référence obligatoire</dt>
                  <dd class="font-mono font-bold text-stone-950">{{ wire.reference }}</dd>
                </div>
                <div class="flex justify-between gap-4 border-t border-stone-200 pt-2">
                  <dt class="text-stone-600">Montant exact</dt>
                  <dd class="text-base font-bold text-stone-950">
                    {{ wire.amount_display }}
                  </dd>
                </div>
              </dl>
            </div>
          }

          <div class="mt-6">
            <a
              routerLink="/"
              class="inline-block rounded-lg bg-stone-900 px-4 py-2.5 text-sm font-medium text-white hover:bg-stone-800"
            >
              Retour à la boutique
            </a>
          </div>
        </div>
      } @else {
        <div class="rounded-xl border border-stone-200 bg-white p-8 text-center">
          <p class="text-stone-600">Aucune commande récente à afficher.</p>
          <a
            routerLink="/"
            class="mt-4 inline-block rounded-lg bg-stone-900 px-4 py-2 text-sm font-medium text-white"
          >
            Retour à l'accueil
          </a>
        </div>
      }
    </section>
  `,
})
export class OrderConfirmationPageComponent {
  protected readonly cartState = inject(CartStateService);
}

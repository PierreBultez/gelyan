import { HttpErrorResponse } from '@angular/common/http';
import { Component, OnInit, computed, effect, inject, signal } from '@angular/core';
import { FormField, FormRoot, email, form, maxLength, pattern, required } from '@angular/forms/signals';
import { Router, RouterLink } from '@angular/router';
import { type StorefrontCountryDto, getStorefrontBootstrapResource } from '@gelyan/sdk-angular';

import { CartStateService } from '../core/cart-state.service';

const FALLBACK_COUNTRIES: readonly StorefrontCountryDto[] = [
  { code: 'FR', name_fr: 'France', name_en: 'France', is_eu_vat_territory: true },
  { code: 'BE', name_fr: 'Belgique', name_en: 'Belgium', is_eu_vat_territory: true },
  { code: 'DE', name_fr: 'Allemagne', name_en: 'Germany', is_eu_vat_territory: true },
  { code: 'ES', name_fr: 'Espagne', name_en: 'Spain', is_eu_vat_territory: true },
  { code: 'IT', name_fr: 'Italie', name_en: 'Italy', is_eu_vat_territory: true },
  { code: 'GP', name_fr: 'Guadeloupe', name_en: 'Guadeloupe', is_eu_vat_territory: false },
  { code: 'MQ', name_fr: 'Martinique', name_en: 'Martinique', is_eu_vat_territory: false },
  { code: 'GF', name_fr: 'Guyane', name_en: 'French Guiana', is_eu_vat_territory: false },
  { code: 'RE', name_fr: 'La Réunion', name_en: 'Réunion', is_eu_vat_territory: false },
  { code: 'YT', name_fr: 'Mayotte', name_en: 'Mayotte', is_eu_vat_territory: false },
  { code: 'MC', name_fr: 'Monaco', name_en: 'Monaco', is_eu_vat_territory: true },
  { code: 'CH', name_fr: 'Suisse', name_en: 'Switzerland', is_eu_vat_territory: false },
  { code: 'GB', name_fr: 'Royaume-Uni', name_en: 'United Kingdom', is_eu_vat_territory: false },
  { code: 'US', name_fr: 'États-Unis', name_en: 'United States', is_eu_vat_territory: false },
];

interface CheckoutFormModel {
  customerEmail: string;
  customerFirstName: string;
  customerLastName: string;
  streetLine1: string;
  city: string;
  postcode: string;
  countryCode: string;
  buyerCompanyName: string;
  buyerSiren: string;
  buyerVatNumber: string;
  termsAccepted: boolean;
}

@Component({
  selector: 'gelyan-checkout-page',
  imports: [FormRoot, FormField, RouterLink],
  template: `
    <section aria-labelledby="checkout-title">
      <h1 id="checkout-title" class="text-3xl font-bold tracking-tight text-stone-950">
        Validation de la commande
      </h1>

      @if (committedOrderNumber(); as orderNumber) {
        <div
          role="status"
          aria-live="polite"
          class="mt-6 rounded-xl border border-amber-300 bg-amber-50 p-6 text-sm text-amber-950"
        >
          <p class="font-semibold">Commande {{ orderNumber }} enregistrée</p>
          <p class="mt-2">
            Votre commande a bien été créée mais l'initialisation du paiement n'a pas pu être
            finalisée automatiquement. Conservez la référence
            <span class="font-mono font-bold">{{ orderNumber }}</span> et contactez le support si
            vous ne recevez pas vos instructions de paiement.
          </p>
          <a
            routerLink="/"
            class="mt-4 inline-block rounded-lg bg-stone-900 px-4 py-2 text-xs font-semibold text-white hover:bg-stone-800"
          >
            Retour à la boutique
          </a>
        </div>
      } @else if (errorMsg()) {
        <div
          role="alert"
          aria-live="assertive"
          class="mt-4 rounded-lg border border-red-200 bg-red-50 p-4 text-sm text-red-900"
        >
          {{ errorMsg() }}
        </div>
      }

      @if (!committedOrderNumber() && cartState.cart(); as cart) {
        @if (cart.items.length === 0) {
          <div class="mt-6 rounded-xl border border-stone-200 bg-white p-6">
            <p class="text-sm text-stone-600">Votre panier est vide.</p>
            <a routerLink="/" class="mt-3 inline-block text-sm font-semibold text-stone-900 underline">
              Retourner au catalogue
            </a>
          </div>
        } @else if (cart.has_unavailable_items) {
          <div
            role="alert"
            class="mt-6 rounded-xl border border-amber-300 bg-amber-50 p-6 text-sm text-amber-950"
          >
            <p class="font-semibold">Votre panier contient un ou plusieurs articles indisponibles.</p>
            <p class="mt-1">
              Retournez au panier pour les retirer avant de finaliser votre commande.
            </p>
            <a
              routerLink="/cart"
              class="mt-4 inline-block rounded-lg bg-stone-900 px-4 py-2 text-xs font-semibold text-white hover:bg-stone-800"
            >
              Retourner au panier
            </a>
          </div>
        } @else {
          <form
            [formRoot]="checkoutForm"
            class="mt-6 grid gap-8 lg:grid-cols-3"
          >
            <div class="space-y-6 rounded-xl border border-stone-200 bg-white p-6 lg:col-span-2">
              <fieldset class="space-y-4">
                <legend class="text-lg font-semibold text-stone-950">Coordonnées & livraison</legend>

                <div class="grid gap-4 sm:grid-cols-2">
                  <div>
                    <label for="firstName" class="block text-sm font-medium text-stone-700">
                      Prénom *
                    </label>
                    <input
                      id="firstName"
                      type="text"
                      [formField]="checkoutForm.customerFirstName"
                      class="mt-1 w-full rounded-lg border border-stone-300 px-3 py-2 text-sm"
                    />
                  </div>
                  <div>
                    <label for="lastName" class="block text-sm font-medium text-stone-700">
                      Nom *
                    </label>
                    <input
                      id="lastName"
                      type="text"
                      [formField]="checkoutForm.customerLastName"
                      class="mt-1 w-full rounded-lg border border-stone-300 px-3 py-2 text-sm"
                    />
                  </div>
                </div>

                <div>
                  <label for="email" class="block text-sm font-medium text-stone-700">
                    Adresse e-mail *
                  </label>
                  <input
                    id="email"
                    type="email"
                    [formField]="checkoutForm.customerEmail"
                    class="mt-1 w-full rounded-lg border border-stone-300 px-3 py-2 text-sm"
                  />
                </div>

                <div>
                  <label for="street" class="block text-sm font-medium text-stone-700">
                    Adresse postale *
                  </label>
                  <input
                    id="street"
                    type="text"
                    [formField]="checkoutForm.streetLine1"
                    class="mt-1 w-full rounded-lg border border-stone-300 px-3 py-2 text-sm"
                  />
                </div>

                <div class="grid gap-4 sm:grid-cols-3">
                  <div>
                    <label for="postcode" class="block text-sm font-medium text-stone-700">
                      Code postal *
                    </label>
                    <input
                      id="postcode"
                      type="text"
                      [formField]="checkoutForm.postcode"
                      class="mt-1 w-full rounded-lg border border-stone-300 px-3 py-2 text-sm"
                    />
                  </div>
                  <div>
                    <label for="city" class="block text-sm font-medium text-stone-700">
                      Ville *
                    </label>
                    <input
                      id="city"
                      type="text"
                      [formField]="checkoutForm.city"
                      class="mt-1 w-full rounded-lg border border-stone-300 px-3 py-2 text-sm"
                    />
                  </div>
                  <div>
                    <label for="country" class="block text-sm font-medium text-stone-700">
                      Pays de livraison *
                    </label>
                    <select
                      id="country"
                      [formField]="checkoutForm.countryCode"
                      class="mt-1 w-full rounded-lg border border-stone-300 bg-white px-3 py-2 text-sm text-stone-900"
                    >
                      @for (country of availableCountries(); track country.code) {
                        <option [value]="country.code">
                          {{ country.name_fr }} ({{ country.code }})
                        </option>
                      }
                    </select>
                  </div>
                </div>
              </fieldset>

              <fieldset class="space-y-4 border-t border-stone-200 pt-6">
                <legend class="text-base font-semibold text-stone-950">
                  Informations B2B (facultatif)
                </legend>
                <div class="grid gap-4 sm:grid-cols-3">
                  <div>
                    <label for="company" class="block text-sm font-medium text-stone-700">
                      Raison sociale
                    </label>
                    <input
                      id="company"
                      type="text"
                      [formField]="checkoutForm.buyerCompanyName"
                      class="mt-1 w-full rounded-lg border border-stone-300 px-3 py-2 text-sm"
                    />
                  </div>
                  <div>
                    <label for="siren" class="block text-sm font-medium text-stone-700">
                      SIREN (9 chiffres)
                    </label>
                    <input
                      id="siren"
                      type="text"
                      [formField]="checkoutForm.buyerSiren"
                      class="mt-1 w-full rounded-lg border border-stone-300 px-3 py-2 text-sm"
                    />
                  </div>
                  <div>
                    <label for="vatNumber" class="block text-sm font-medium text-stone-700">
                      N° TVA intracommunautaire
                    </label>
                    <input
                      id="vatNumber"
                      type="text"
                      [formField]="checkoutForm.buyerVatNumber"
                      class="mt-1 w-full rounded-lg border border-stone-300 px-3 py-2 text-sm uppercase"
                    />
                  </div>
                </div>
              </fieldset>

              <fieldset class="space-y-3 border-t border-stone-200 pt-6">
                <legend class="text-base font-semibold text-stone-950">Paiement</legend>
                <div class="rounded-lg border border-stone-300 bg-stone-50 p-4 text-sm">
                  <p class="font-semibold text-stone-900">Virement bancaire SEPA</p>
                  <p class="mt-1 text-stone-600">
                    Les coordonnées IBAN / BIC et la référence de virement s'afficheront dès la
                    validation. La commande reste en attente jusqu'à confirmation manuelle des fonds.
                  </p>
                </div>

                <label class="flex items-start gap-3 pt-2 text-sm text-stone-800">
                  <input
                    id="termsAccepted"
                    type="checkbox"
                    [formField]="checkoutForm.termsAccepted"
                    class="mt-1 h-4 w-4 rounded border-stone-400"
                  />
                  <span>
                    J'accepte expressément les Conditions Générales de Vente (version v1.0-fr) et
                    je reconnais que la passation de cette commande implique une obligation de paiement.
                  </span>
                </label>
              </fieldset>
            </div>

            <aside class="h-fit rounded-xl border border-stone-200 bg-white p-6">
              <h2 class="text-lg font-semibold text-stone-950">Total à régler</h2>
              <ul class="mt-4 space-y-2 text-sm text-stone-700">
                @for (item of cart.items; track item.id) {
                  <li class="flex justify-between gap-2">
                    <span>{{ item.qty }} × {{ item.product_name }}</span>
                    <span class="font-medium">
                      {{ item.row_total_incl_tax_display }}
                    </span>
                  </li>
                }
              </ul>

              <dl class="mt-4 space-y-1.5 border-t border-stone-200 pt-4 text-sm">
                <div class="flex justify-between text-stone-600">
                  <dt>Total HT</dt>
                  <dd>{{ cart.subtotal_excl_tax_display }}</dd>
                </div>
                @if (!cart.is_vat_exempt) {
                  <div class="flex justify-between text-stone-600">
                    <dt>TVA</dt>
                    <dd>{{ cart.tax_amount_display }}</dd>
                  </div>
                }
                <div class="flex justify-between pt-2 text-base font-bold text-stone-950">
                  <dt>Total à payer</dt>
                  <dd>{{ cart.grand_total_display }}</dd>
                </div>
              </dl>

              @if (exemptionNotice(); as notice) {
                <p class="mt-3 rounded-lg bg-stone-50 p-2.5 text-xs text-stone-700">
                  {{ notice }}
                </p>
              }

              <button
                type="submit"
                [disabled]="
                  submitting() ||
                  updatingDestination() ||
                  checkoutForm().invalid() ||
                  !model().termsAccepted
                "
                class="mt-6 w-full rounded-lg bg-stone-950 px-4 py-3 text-sm font-semibold text-white hover:bg-stone-800 disabled:cursor-not-allowed disabled:bg-stone-400"
              >
                Commande avec obligation de paiement
              </button>
            </aside>
          </form>
        }
      }
    </section>
  `,
})
export class CheckoutPageComponent implements OnInit {
  protected readonly cartState = inject(CartStateService);
  private readonly router = inject(Router);
  private readonly bootstrap = getStorefrontBootstrapResource();

  protected readonly submitting = signal(false);
  protected readonly updatingDestination = signal(false);
  protected readonly errorMsg = signal<string | null>(null);
  protected readonly committedOrderNumber = signal<string | null>(null);
  private lastSyncedCountry = '';
  private lastSyncedPostcode = '';
  private destinationSyncSeq = 0;

  protected readonly availableCountries = computed<readonly StorefrontCountryDto[]>(() => {
    const loaded = this.bootstrap.hasValue() ? this.bootstrap.value()?.countries : undefined;
    return loaded && loaded.length > 0 ? loaded : FALLBACK_COUNTRIES;
  });

  protected readonly exemptionNotice = computed<string | null>(() => {
    const cart = this.cartState.cart();
    if (!cart) {
      return null;
    }
    if (cart.vat_exemption_mention) {
      return cart.vat_exemption_mention;
    }
    const lineMention = cart.tax_breakdown.find((entry) => entry.exemption_mention)?.exemption_mention;
    return lineMention ?? null;
  });

  protected readonly model = signal<CheckoutFormModel>({
    customerEmail: '',
    customerFirstName: '',
    customerLastName: '',
    streetLine1: '',
    city: '',
    postcode: '',
    countryCode: 'FR',
    buyerCompanyName: '',
    buyerSiren: '',
    buyerVatNumber: '',
    termsAccepted: false,
  });

  protected readonly checkoutForm = form(
    this.model,
    (schemaPath) => {
      required(schemaPath.customerFirstName);
      required(schemaPath.customerLastName);
      required(schemaPath.customerEmail);
      email(schemaPath.customerEmail);
      required(schemaPath.streetLine1);
      required(schemaPath.postcode);
      required(schemaPath.city);
      required(schemaPath.countryCode);
      maxLength(schemaPath.countryCode, 2);
      pattern(schemaPath.countryCode, /^[A-Za-z]{2}$/);
      maxLength(schemaPath.buyerSiren, 9);
    },
    {
      submission: {
        action: async () => {
          await this.submitOrder();
        },
      },
    },
  );

  constructor() {
    // Recalculate cart VAT / DOM / export totals whenever destination changes:
    // - Country dropdown changes trigger immediately.
    // - Postcode keystrokes are debounced by 300 ms and stale responses are ignored.
    effect((onCleanup) => {
      const cart = this.cartState.cart();
      const { countryCode, postcode } = this.model();
      if (!cart || cart.items.length === 0) {
        return;
      }
      const normalizedCountry = countryCode.trim().toUpperCase();
      if (!/^[A-Z]{2}$/.test(normalizedCountry)) {
        return;
      }
      const normalizedPostcode = postcode.trim();
      const cartCountry = cart.destination_country.toUpperCase();
      const cartPostcode = (cart.destination_postcode ?? '').trim();

      if (normalizedCountry === cartCountry && normalizedPostcode === cartPostcode) {
        this.lastSyncedCountry = normalizedCountry;
        this.lastSyncedPostcode = normalizedPostcode;
        return;
      }
      if (
        normalizedCountry === this.lastSyncedCountry &&
        normalizedPostcode === this.lastSyncedPostcode
      ) {
        return;
      }

      const countryChanged = normalizedCountry !== this.lastSyncedCountry;
      if (countryChanged) {
        this.lastSyncedCountry = normalizedCountry;
        this.lastSyncedPostcode = normalizedPostcode;
        void this.syncDestination(normalizedCountry, normalizedPostcode);
        return;
      }

      const timer = setTimeout(() => {
        this.lastSyncedCountry = normalizedCountry;
        this.lastSyncedPostcode = normalizedPostcode;
        void this.syncDestination(normalizedCountry, normalizedPostcode);
      }, 300);

      onCleanup(() => {
        clearTimeout(timer);
      });
    });
  }

  ngOnInit(): void {
    const existing = this.cartState.cart();
    if (existing) {
      this.hydrateDestinationFromCart(existing.destination_country, existing.destination_postcode);
      return;
    }
    void this.cartState
      .loadCart()
      .then((cart) => {
        this.hydrateDestinationFromCart(cart.destination_country, cart.destination_postcode);
      })
      .catch(() => {
        this.errorMsg.set('Impossible de charger votre panier.');
      });
  }

  private hydrateDestinationFromCart(country: string, postcode?: string | null): void {
    const normalizedCountry = country.trim().toUpperCase();
    const normalizedPostcode = (postcode ?? '').trim();
    this.lastSyncedCountry = normalizedCountry;
    this.lastSyncedPostcode = normalizedPostcode;
    this.model.update((prev) => ({
      ...prev,
      countryCode: normalizedCountry || prev.countryCode,
      postcode: normalizedPostcode || prev.postcode,
    }));
  }

  private async syncDestination(countryCode: string, postcode: string): Promise<void> {
    const seq = ++this.destinationSyncSeq;
    this.updatingDestination.set(true);
    try {
      const updated = await this.cartState.updateDestination(countryCode, postcode || undefined);
      if (seq === this.destinationSyncSeq && updated) {
        this.errorMsg.set(null);
      }
    } catch (err) {
      if (seq !== this.destinationSyncSeq) {
        return;
      }
      if (err instanceof HttpErrorResponse && err.error?.detail) {
        this.errorMsg.set(String(err.error.detail));
      } else {
        this.errorMsg.set('Impossible de recalculer les taxes pour cette destination.');
      }
    } finally {
      if (seq === this.destinationSyncSeq) {
        this.updatingDestination.set(false);
      }
    }
  }

  private async submitOrder(): Promise<void> {
    const cart = this.cartState.cart();
    const values = this.model();
    if (!cart || !values.termsAccepted) {
      return;
    }

    this.submitting.set(true);
    this.errorMsg.set(null);

    const address = {
      first_name: values.customerFirstName.trim(),
      last_name: values.customerLastName.trim(),
      company: values.buyerCompanyName.trim() || undefined,
      street_line1: values.streetLine1.trim(),
      city: values.city.trim(),
      postcode: values.postcode.trim(),
      country_code: values.countryCode.trim().toUpperCase(),
    };

    try {
      await this.cartState.placeOrder({
        customer_email: values.customerEmail.trim(),
        customer_first_name: values.customerFirstName.trim(),
        customer_last_name: values.customerLastName.trim(),
        billing_address: address,
        shipping_address: address,
        buyer_company_name: values.buyerCompanyName.trim() || undefined,
        buyer_siren: values.buyerSiren.trim() || undefined,
        buyer_vat_number: values.buyerVatNumber.trim() || undefined,
        payment_provider_code: 'bank_transfer',
        terms_accepted: true,
        terms_version: 'v1.0-fr',
        expected_grand_total: {
          amount: cart.grand_total.amount,
          currency: cart.currency_code,
        },
      });
      await this.router.navigate(['/order-confirmation']);
    } catch (err) {
      if (err instanceof HttpErrorResponse && err.status === 409) {
        const problemType: string | undefined = err.error?.type;
        if (problemType === 'urn:gelyan:error:price_changed') {
          await this.cartState.updateDestination(address.country_code, address.postcode);
          this.errorMsg.set(
            'Le montant du panier a évolué. Le récapitulatif a été actualisé ; veuillez vérifier puis confirmer à nouveau.',
          );
        } else if (problemType === 'urn:gelyan:error:out_of_stock') {
          this.errorMsg.set('Stock insuffisant pour un ou plusieurs articles de votre panier.');
        } else {
          this.errorMsg.set(err.error?.detail ?? 'Conflit lors de la validation de la commande.');
        }
      } else if (err instanceof HttpErrorResponse && err.status === 503 && err.error?.order_number) {
        this.committedOrderNumber.set(String(err.error.order_number));
        this.errorMsg.set(null);
      } else {
        this.errorMsg.set('Erreur lors de la validation de la commande. Veuillez réessayer.');
      }
    } finally {
      this.submitting.set(false);
    }
  }
}

import { DOCUMENT } from '@angular/common';
import { Component, ElementRef, OnInit, computed, effect, inject, signal, viewChild } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import {
  FormField,
  FormRoot,
  type FieldTree,
  email,
  form,
  pattern,
  required,
  validate,
} from '@angular/forms/signals';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatSelectModule } from '@angular/material/select';
import { ActivatedRoute, Router, RouterLink } from '@angular/router';
import type { ShippingRateOptionDto, StorefrontCountryDto } from '@gelyan/sdk-angular';

import {
  CartStateService,
  type OrderSnapshot,
  type PaymentMethodCode,
  exemptionMention,
  taxRatesLabel,
} from '../core/cart-state.service';
import { EXTERNAL_REDIRECT } from '../core/external-redirect';
import { problemMessage, problemOf } from '../core/problem';
import { SeoService } from '../core/seo.service';
import { StoreContextService } from '../core/store-context.service';
import { AlertComponent } from '../ui/alert.component';
import { ButtonComponent } from '../ui/button.component';
import { FieldComponent, describedBy } from '../ui/field.component';
import { IconComponent } from '../ui/icon.component';
import { StripeRetryComponent, isSafeRedirect } from './stripe-retry.component';

const FALLBACK_COUNTRIES: readonly StorefrontCountryDto[] = [
  { code: 'FR', name_fr: 'France', name_en: 'France', is_eu_vat_territory: true },
  { code: 'BE', name_fr: 'Belgique', name_en: 'Belgium', is_eu_vat_territory: true },
  { code: 'DE', name_fr: 'Allemagne', name_en: 'Germany', is_eu_vat_territory: true },
];

/** French postcodes (metropolitan, Monaco, DOM): exactly 5 digits. */
const FIVE_DIGIT_POSTCODE_COUNTRIES = new Set(['FR', 'MC', 'GP', 'MQ', 'GF', 'RE', 'YT']);

/** CGV version accepted by the shopper (stored in the order `contract_snapshot`). */
export const TERMS_VERSION = 'v1.0-fr';

export interface CheckoutFormModel {
  email: string;
  firstName: string;
  lastName: string;
  street1: string;
  street2: string;
  postcode: string;
  city: string;
  countryCode: string;
  phone: string;
  isCompany: boolean;
  companyName: string;
  siren: string;
  vatNumber: string;
  termsAccepted: boolean;
}

const compact = (value: string) => value.replace(/\s+/g, '');

/** « 3 à 5 jours ouvrés » / « 2 jours ouvrés » from a shipping rate (not money). */
export function deliveryDelay(rate: ShippingRateOptionDto): string | null {
  const min = rate.estimated_days_min ?? null;
  const max = rate.estimated_days_max ?? null;
  if (min === null && max === null) {
    return null;
  }
  if (min !== null && max !== null && min !== max) {
    return `${min} à ${max} jours ouvrés`;
  }
  const days = (max ?? min)!;
  return `${days} jour${days > 1 ? 's' : ''} ouvré${days > 1 ? 's' : ''}`;
}

export function rateKey(carrier: string | null | undefined, method: string | null | undefined): string | null {
  return carrier && method ? `${carrier}:${method}` : null;
}

/**
 * Checkout (maquette « Checkout »): one page, 4 numbered fieldsets (Coordonnées, Adresse + B2B,
 * Livraison, Paiement), CGV checkbox right above the Art. L221-14 button « Commande avec obligation
 * de paiement ». Shipping is mandatory for physical goods (`422 shipping_method_required`), the
 * destination drives VAT and rates, `409 price_changed` refreshes the summary before a new attempt.
 */
@Component({
  selector: 'gelyan-checkout-page',
  imports: [
    FormRoot,
    FormField,
    RouterLink,
    MatFormFieldModule,
    MatSelectModule,
    AlertComponent,
    ButtonComponent,
    FieldComponent,
    IconComponent,
    StripeRetryComponent,
  ],
  template: `
    @if (retryOrder() !== null) {
      <kp-stripe-retry [order]="retryOrder()" [reason]="retryReason()" />
    } @else {
      <div class="kp-stack gap-1.5 border-b-2 border-border-strong pb-4">
        <a class="kp-link kp-sm self-start" routerLink="/cart">← Retour au panier</a>
        <h1 class="kp-h1">Commande</h1>
        <p class="kp-sm kp-muted">Tous les champs sont obligatoires, sauf mention « facultatif ».</p>
      </div>

      @if (pageError()) {
        <kp-alert class="mt-4" tone="error" data-testid="checkout-error">
          {{ pageError() }}
          @if (showCartLink()) {
            <a class="kp-link" routerLink="/cart">Modifier le panier</a>
          }
        </kp-alert>
      }

      @if (cartState.loading() && !cartState.cart()) {
        <p role="status" class="kp-muted py-6">Chargement…</p>
      } @else if (cartState.cart(); as cart) {
        @if (cart.items.length === 0) {
          <div class="kp-stack items-start gap-4 py-8">
            <p class="kp-lead">Votre panier est vide.</p>
            <a class="kp-btn kp-btn--primary" routerLink="/">Découvrir la boutique</a>
          </div>
        } @else if (cart.has_unavailable_items) {
          <kp-alert class="mt-6" tone="warning" heading="Article indisponible">
            Un article n’est plus en vente. <a class="kp-link" routerLink="/cart">Retirez-le du panier</a> pour commander.
          </kp-alert>
        } @else {
          <form
            [formRoot]="checkoutForm"
            novalidate
            aria-label="Commande"
            class="kp-cols kp-cols--84 kp-cols--g64 items-start pt-6"
          >
            <div class="kp-stack gap-6">
              @if (showErrorSummary() && invalidFields().length > 0) {
                <div #errorSummary tabindex="-1">
                  <kp-alert tone="error" heading="Corrigez les champs signalés">
                    <ul class="list-disc pl-5">
                      @for (item of invalidFields(); track item.id) {
                        <li><a class="kp-link" [href]="'#' + item.id" (click)="focusField($event, item.id)">{{ item.message }}</a></li>
                      }
                    </ul>
                  </kp-alert>
                </div>
              }

              <fieldset class="kp-panel kp-pad kp-stack m-0 gap-4">
                <legend class="kp-row float-left mb-4 w-full gap-3">
                  <span class="kp-section-n" aria-hidden="true">1</span><span class="kp-h4">Coordonnées</span>
                </legend>
                <kp-field label="Adresse e-mail" for="email" hint="Pour la confirmation et le suivi de la commande." [error]="err(checkoutForm.email)">
                  <input class="kp-input" id="email" type="email" autocomplete="email" [formField]="checkoutForm.email"
                    [attr.aria-describedby]="desc('email', true, checkoutForm.email)" />
                </kp-field>
              </fieldset>

              <fieldset class="kp-panel kp-pad kp-stack m-0 gap-4">
                <legend class="kp-row float-left mb-4 w-full gap-3">
                  <span class="kp-section-n" aria-hidden="true">2</span><span class="kp-h4">Adresse de livraison</span>
                </legend>
                <div class="kp-form2">
                  <kp-field label="Prénom" for="firstName" [error]="err(checkoutForm.firstName)">
                    <input class="kp-input" id="firstName" autocomplete="given-name" [formField]="checkoutForm.firstName"
                      [attr.aria-describedby]="desc('firstName', false, checkoutForm.firstName)" />
                  </kp-field>
                  <kp-field label="Nom" for="lastName" [error]="err(checkoutForm.lastName)">
                    <input class="kp-input" id="lastName" autocomplete="family-name" [formField]="checkoutForm.lastName"
                      [attr.aria-describedby]="desc('lastName', false, checkoutForm.lastName)" />
                  </kp-field>
                  <kp-field class="kp-span2" label="Adresse" for="street1" [error]="err(checkoutForm.street1)">
                    <input class="kp-input" id="street1" autocomplete="address-line1" [formField]="checkoutForm.street1"
                      [attr.aria-describedby]="desc('street1', false, checkoutForm.street1)" />
                  </kp-field>
                  <kp-field class="kp-span2" label="Complément d’adresse" for="street2" [optional]="true">
                    <input class="kp-input" id="street2" autocomplete="address-line2" placeholder="Bâtiment, étage, digicode" [formField]="checkoutForm.street2" />
                  </kp-field>
                  <div class="kp-form-cp kp-span2">
                    <kp-field label="Code postal" for="postcode" [error]="err(checkoutForm.postcode)">
                      <input class="kp-input" id="postcode" autocomplete="postal-code" inputmode="numeric" [formField]="checkoutForm.postcode"
                        [attr.aria-describedby]="desc('postcode', false, checkoutForm.postcode)" />
                    </kp-field>
                    <kp-field label="Ville" for="city" [error]="err(checkoutForm.city)">
                      <input class="kp-input" id="city" autocomplete="address-level2" [formField]="checkoutForm.city"
                        [attr.aria-describedby]="desc('city', false, checkoutForm.city)" />
                    </kp-field>
                  </div>
                  <div class="kp-field">
                    <span class="kp-label" id="country-label">Pays</span>
                    <mat-form-field appearance="outline" subscriptSizing="dynamic" class="kp-mat-field">
                      <mat-select
                        id="country"
                        aria-labelledby="country-label"
                        panelWidth="auto"
                        [formField]="checkoutForm.countryCode"
                      >
                        @for (country of countries(); track country.code) {
                          <mat-option [value]="country.code">{{ country.name_fr }}</mat-option>
                        }
                      </mat-select>
                    </mat-form-field>
                  </div>
                  <kp-field label="Téléphone" for="phone" [optional]="true" hint="Transmis au transporteur uniquement.">
                    <input class="kp-input" id="phone" type="tel" autocomplete="tel" [formField]="checkoutForm.phone" aria-describedby="phone-hint" />
                  </kp-field>
                </div>
                @if (updatingDestination()) {
                  <p role="status" class="kp-sm kp-muted">Mise à jour des frais de livraison et des taxes…</p>
                }

                <label class="kp-check">
                  <input class="kp-sr" type="checkbox" [attr.aria-controls]="model().isCompany ? 'b2b' : null" [formField]="checkoutForm.isCompany" />
                  <span class="kp-check__box"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M20 6 9 17l-5-5"></path></svg></span>
                  <span>J’achète pour une entreprise</span>
                </label>
                @if (model().isCompany) {
                  <div id="b2b" class="kp-form2 border border-border bg-surface p-4">
                    <kp-field class="kp-span2" label="Raison sociale" for="companyName" [error]="err(checkoutForm.companyName)">
                      <input class="kp-input" id="companyName" autocomplete="organization" [formField]="checkoutForm.companyName"
                        [attr.aria-describedby]="desc('companyName', false, checkoutForm.companyName)" />
                    </kp-field>
                    <kp-field label="SIREN" for="siren" [optional]="true" hint="9 chiffres. Figure sur la facture." [error]="err(checkoutForm.siren)">
                      <input class="kp-input" id="siren" inputmode="numeric" placeholder="123 456 789" [formField]="checkoutForm.siren"
                        [attr.aria-describedby]="desc('siren', true, checkoutForm.siren)" />
                    </kp-field>
                    <kp-field label="N° de TVA intracommunautaire" for="vatNumber" [optional]="true" hint="Les prix restent affichés TTC." [error]="err(checkoutForm.vatNumber)">
                      <input class="kp-input" id="vatNumber" placeholder="FR 12 345678901" [formField]="checkoutForm.vatNumber"
                        [attr.aria-describedby]="desc('vatNumber', true, checkoutForm.vatNumber)" />
                    </kp-field>
                  </div>
                }
              </fieldset>

              @if (cart.requires_shipping) {
                <fieldset id="shipping" tabindex="-1" class="kp-panel kp-pad kp-stack m-0 gap-3" data-testid="shipping-fieldset"
                  [attr.aria-describedby]="shippingError() ? 'shipping-error' : null">
                  <legend class="kp-row float-left mb-4 w-full gap-3">
                    <span class="kp-section-n" aria-hidden="true">3</span><span class="kp-h4">Livraison</span>
                  </legend>
                  @if (shippingError()) {
                    <p class="kp-error" id="shipping-error"><kp-icon name="error" /><span>{{ shippingError() }}</span></p>
                  }
                  @if (cartState.shippingRatesLoading() && cartState.shippingRates().length === 0) {
                    <p role="status" class="kp-muted">Recherche des modes de livraison…</p>
                  } @else if (cartState.shippingRates().length === 0) {
                    <kp-alert tone="warning" heading="Aucune livraison possible">
                      Aucun mode de livraison n’est proposé pour ce pays. Choisissez une autre adresse de livraison.
                    </kp-alert>
                  } @else {
                    @for (rate of cartState.shippingRates(); track rateKeyOf(rate)) {
                      <label class="kp-choice kp-check is-radio" data-testid="shipping-option">
                        <input class="kp-sr" type="radio" name="shipping"
                          [value]="rateKeyOf(rate)"
                          [checked]="selectedShippingKey() === rateKeyOf(rate)"
                          [disabled]="selectingShipping()"
                          (change)="chooseShipping(rate)" />
                        <span class="kp-check__box"></span>
                        <span class="kp-strong">{{ rate.method_title }}</span>
                        <span class="kp-strong num">{{ rate.amount_display }}</span>
                        @if (delay(rate) || rate.description) {
                          <span class="kp-sm kp-muted" style="grid-column: 2 / 4">
                            {{ delay(rate) }}@if (delay(rate) && rate.description) { · }{{ rate.description }}
                          </span>
                        }
                      </label>
                    }
                  }
                </fieldset>
              }

              <fieldset class="kp-panel kp-pad kp-stack m-0 gap-3">
                <legend class="kp-row float-left mb-4 w-full gap-3">
                  <span class="kp-section-n" aria-hidden="true">{{ cart.requires_shipping ? 4 : 3 }}</span><span class="kp-h4">Paiement</span>
                </legend>
                <label class="kp-choice kp-check is-radio" data-testid="pay-stripe">
                  <input class="kp-sr" type="radio" name="payment" value="stripe" [checked]="paymentMethod() === 'stripe'" (change)="paymentMethod.set('stripe')" />
                  <span class="kp-check__box"></span>
                  <span class="kp-strong">Carte bancaire</span>
                  <kp-icon name="card" />
                  <span class="kp-sm kp-muted" style="grid-column: 2 / 4">Paiement sécurisé opéré par Stripe. Vous serez redirigé vers sa page de paiement.</span>
                </label>
                <label class="kp-choice kp-check is-radio" data-testid="pay-bank-transfer">
                  <input class="kp-sr" type="radio" name="payment" value="bank_transfer" [checked]="paymentMethod() === 'bank_transfer'" (change)="paymentMethod.set('bank_transfer')" />
                  <span class="kp-check__box"></span>
                  <span class="kp-strong">Virement bancaire</span>
                  <kp-icon name="bank" />
                  <span class="kp-sm kp-muted" style="grid-column: 2 / 4">Nos coordonnées bancaires s’affichent après la commande. Expédition à réception du virement.</span>
                </label>
              </fieldset>
            </div>

            <aside class="kp-stack gap-4" aria-labelledby="recap-c">
              <div class="kp-panel kp-pad kp-stack gap-3">
                <h2 id="recap-c" class="kp-h4">Récapitulatif</h2>
                <ul class="kp-stack kp-sm gap-2">
                  @for (item of cart.items; track item.id) {
                    <li class="kp-sum kp-sm"><span>{{ item.product_name }} × {{ item.qty }}</span><span>{{ item.row_total_incl_tax_display }}</span></li>
                  }
                </ul>
                <hr class="kp-hair" />
                <div class="kp-sum"><span>Sous-total</span><span>{{ cart.subtotal_incl_tax_display }}</span></div>
                @if (cart.requires_shipping) {
                  <div class="kp-sum" data-testid="summary-shipping">
                    @if (selectedRate(); as rate) {
                      <span>{{ rate.method_title }}</span><span>{{ cart.shipping_incl_tax_display }}</span>
                    } @else {
                      <span>Livraison</span><span class="kp-muted">À choisir</span>
                    }
                  </div>
                }
                <hr class="kp-rule" />
                <div class="kp-sum kp-sum--total">
                  <span>{{ cart.is_vat_exempt ? 'Total' : 'Total TTC' }}</span><span data-testid="grand-total">{{ cart.grand_total_display }}</span>
                </div>
                @if (cart.is_vat_exempt) {
                  @if (mention(); as text) {
                    <p class="kp-sm kp-muted -mt-2" data-testid="vat-mention">{{ text }}</p>
                  }
                } @else {
                  <p class="kp-sum kp-sm kp-muted -mt-2" data-testid="vat-line"><span>{{ ratesLabel() }}</span><span>{{ cart.tax_amount_display }}</span></p>
                }
              </div>
              @if (excludedNames().length > 0) {
                <kp-alert tone="neutral">
                  <strong class="kp-strong">{{ excludedNames().join(', ') }}</strong>
                  {{ excludedNames().length > 1 ? 'sont personnalisés' : 'est personnalisé' }} : pas de droit de
                  rétractation (art. L221-28 du Code de la consommation). La garantie légale de conformité s’applique.
                  @if (excludedNames().length < cart.items.length) {
                    Les autres articles : 14 jours.
                  }
                </kp-alert>
              }
              <div>
                <label class="kp-check">
                  <input class="kp-sr" id="terms" type="checkbox" [formField]="checkoutForm.termsAccepted"
                    [attr.aria-describedby]="err(checkoutForm.termsAccepted) ? 'terms-error' : null" />
                  <span class="kp-check__box"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M20 6 9 17l-5-5"></path></svg></span>
                  <span class="kp-sm leading-[22px]">J’ai lu et j’accepte les <a class="kp-link" routerLink="/legal/cgv" target="_blank">conditions générales de vente</a>.</span>
                </label>
                @if (err(checkoutForm.termsAccepted); as termsError) {
                  <p class="kp-error" id="terms-error"><kp-icon name="error" /><span>{{ termsError }}</span></p>
                }
              </div>
              <button kpButton="primary" size="lg" [block]="true" type="submit" class="whitespace-normal text-center" [loading]="submitting()">
                Commande avec obligation de paiement
              </button>
              <p class="kp-xs kp-muted">
                Vos données servent uniquement à traiter la commande.
                <a class="kp-link" routerLink="/legal/donnees-personnelles">Données personnelles</a>
              </p>
            </aside>
          </form>
        }
      }
    }
  `,
  styles: `
    .kp-mat-field { width: 100%; }
  `,
})
export class CheckoutPageComponent implements OnInit {
  protected readonly cartState = inject(CartStateService);
  private readonly store = inject(StoreContextService);
  private readonly router = inject(Router);
  private readonly route = inject(ActivatedRoute);
  private readonly document = inject(DOCUMENT);
  private readonly redirect = inject(EXTERNAL_REDIRECT);
  private readonly errorSummary = viewChild<ElementRef<HTMLElement>>('errorSummary');

  protected readonly submitting = signal(false);
  protected readonly selectingShipping = signal(false);
  protected readonly updatingDestination = signal(false);
  protected readonly pageError = signal<string | null>(null);
  protected readonly showCartLink = signal(false);
  protected readonly shippingError = signal<string | null>(null);
  protected readonly showErrorSummary = signal(false);
  protected readonly paymentMethod = signal<PaymentMethodCode>('bank_transfer');
  /** Set after `503 payment_initiation_failed` on a Stripe order (retry without leaving the page). */
  private readonly initiationFailedOrder = signal<OrderSnapshot | null>(null);

  private readonly queryParams = toSignal(this.route.queryParamMap, {
    initialValue: this.route.snapshot.queryParamMap,
  });

  /** Stripe cancel return `?retry_order={id}&payment=stripe_canceled` (spec §6.3). */
  protected readonly retryOrder = computed<OrderSnapshot | null | undefined>(() => {
    const failed = this.initiationFailedOrder();
    if (failed) {
      return failed;
    }
    const orderId = this.queryParams().get('retry_order');
    if (!orderId) {
      return null; // normal checkout
    }
    const snapshot = this.cartState.lastOrder();
    return snapshot && snapshot.orderId === orderId ? snapshot : undefined;
  });
  protected readonly retryReason = computed(() =>
    this.initiationFailedOrder() ? ('initiation_failed' as const) : ('canceled' as const),
  );

  protected readonly model = signal<CheckoutFormModel>({
    email: '',
    firstName: '',
    lastName: '',
    street1: '',
    street2: '',
    postcode: '',
    city: '',
    countryCode: 'FR',
    phone: '',
    isCompany: false,
    companyName: '',
    siren: '',
    vatNumber: '',
    termsAccepted: false,
  });

  protected readonly checkoutForm = form(
    this.model,
    (p) => {
      required(p.email, { message: 'Indiquez votre adresse e-mail.' });
      email(p.email, { message: 'Adresse e-mail invalide, par exemple nom@exemple.fr.' });
      required(p.firstName, { message: 'Indiquez votre prénom.' });
      required(p.lastName, { message: 'Indiquez votre nom.' });
      required(p.street1, { message: 'Indiquez votre adresse.' });
      required(p.city, { message: 'Indiquez votre ville.' });
      required(p.postcode, {
        message: ({ valueOf }) =>
          FIVE_DIGIT_POSTCODE_COUNTRIES.has(valueOf(p.countryCode))
            ? 'Code postal requis : 5 chiffres.'
            : 'Indiquez votre code postal.',
      });
      pattern(p.postcode, /^\s*\d{5}\s*$/, {
        message: 'Code postal requis : 5 chiffres.',
        when: ({ valueOf }) => FIVE_DIGIT_POSTCODE_COUNTRIES.has(valueOf(p.countryCode)),
      });
      required(p.countryCode, { message: 'Choisissez un pays.' });
      required(p.companyName, {
        message: 'Indiquez la raison sociale.',
        when: ({ valueOf }) => valueOf(p.isCompany),
      });
      validate(p.siren, ({ value, valueOf }) =>
        valueOf(p.isCompany) && value() && !/^\d{9}$/.test(compact(value()))
          ? { kind: 'siren', message: 'Le SIREN compte 9 chiffres.' }
          : undefined,
      );
      validate(p.vatNumber, ({ value, valueOf }) =>
        valueOf(p.isCompany) && value() && !/^[A-Z]{2}[A-Z0-9]{2,13}$/.test(compact(value()).toUpperCase())
          ? {
              kind: 'vat_number',
              message: 'Numéro de TVA invalide : 2 lettres de pays puis 2 à 13 caractères.',
            }
          : undefined,
      );
      validate(p.termsAccepted, ({ value }) =>
        value()
          ? undefined
          : { kind: 'terms', message: 'Acceptez les conditions générales de vente pour commander.' },
      );
    },
    {
      submission: {
        action: async () => {
          this.showErrorSummary.set(false);
          await this.submitOrder();
          return undefined;
        },
        onInvalid: () => {
          this.showErrorSummary.set(true);
          setTimeout(() => this.errorSummary()?.nativeElement.focus());
        },
      },
    },
  );

  /** Field ids in DOM order, for the error summary links. */
  private readonly fieldOrder: [keyof CheckoutFormModel, string][] = [
    ['email', 'email'],
    ['firstName', 'firstName'],
    ['lastName', 'lastName'],
    ['street1', 'street1'],
    ['postcode', 'postcode'],
    ['city', 'city'],
    ['companyName', 'companyName'],
    ['siren', 'siren'],
    ['vatNumber', 'vatNumber'],
    ['termsAccepted', 'terms'],
  ];

  protected readonly invalidFields = computed(() =>
    this.fieldOrder
      .map(([key, id]) => {
        const field = this.checkoutForm[key] as FieldTree<unknown>;
        const message = field().errors()[0]?.message;
        return message ? { id, message } : null;
      })
      .filter((entry): entry is { id: string; message: string } => entry !== null),
  );

  protected readonly countries = computed(() => {
    const loaded = this.store.value()?.countries;
    return loaded && loaded.length > 0 ? loaded : FALLBACK_COUNTRIES;
  });

  protected readonly selectedShippingKey = computed(() => {
    const cart = this.cartState.cart();
    return rateKey(cart?.shipping_carrier_code, cart?.shipping_method_code);
  });
  protected readonly selectedRate = computed(
    () => this.cartState.shippingRates().find((r) => this.rateKeyOf(r) === this.selectedShippingKey()) ?? null,
  );
  protected readonly ratesLabel = computed(() => {
    const cart = this.cartState.cart();
    return cart ? (taxRatesLabel(cart) ?? 'dont TVA') : 'dont TVA';
  });
  protected readonly mention = computed(() => {
    const cart = this.cartState.cart();
    return cart ? exemptionMention(cart) : null;
  });
  protected readonly excludedNames = computed(() =>
    (this.cartState.cart()?.items ?? [])
      .filter((item) => item.is_withdrawal_excluded)
      .map((item) => item.product_name),
  );

  private lastSyncedCountry = '';
  private lastSyncedPostcode = '';
  private destinationSyncSeq = 0;

  constructor() {
    inject(SeoService).setPage({ title: 'Commande', noindex: true });

    // Destination drives VAT (EU / DOM / export) and shipping rates: country changes sync at once,
    // postcode keystrokes are debounced by 300 ms; stale responses are ignored.
    effect((onCleanup) => {
      const cart = this.cartState.cart();
      const { countryCode, postcode } = this.model();
      if (!cart || cart.items.length === 0 || this.retryOrder() !== null) {
        return;
      }
      const country = countryCode.trim().toUpperCase();
      if (!/^[A-Z]{2}$/.test(country)) {
        return;
      }
      const code = postcode.trim();
      if (country === this.lastSyncedCountry && code === this.lastSyncedPostcode) {
        return;
      }
      const countryChanged = country !== this.lastSyncedCountry;
      const run = () => {
        this.lastSyncedCountry = country;
        this.lastSyncedPostcode = code;
        void this.syncDestination(country, code);
      };
      if (countryChanged) {
        run();
        return;
      }
      const timer = setTimeout(run, 300);
      onCleanup(() => clearTimeout(timer));
    });
  }

  ngOnInit(): void {
    if (this.retryOrder() !== null) {
      return;
    }
    const existing = this.cartState.cart();
    const ready = existing ? Promise.resolve(existing) : this.cartState.loadCart();
    void ready
      .then((cart) => {
        const country = cart.destination_country.trim().toUpperCase();
        const postcode = (cart.destination_postcode ?? '').trim();
        this.lastSyncedCountry = country;
        this.lastSyncedPostcode = postcode;
        this.model.update((prev) => ({
          ...prev,
          countryCode: country || prev.countryCode,
          postcode: postcode || prev.postcode,
        }));
        if (cart.requires_shipping && cart.items.length > 0) {
          return this.refreshRates();
        }
        return undefined;
      })
      .catch((err: unknown) => {
        this.pageError.set(problemMessage(err, 'Impossible de charger votre panier. Réessayez.'));
      });
  }

  protected rateKeyOf(rate: ShippingRateOptionDto): string {
    return `${rate.carrier_code}:${rate.method_code}`;
  }

  protected delay(rate: ShippingRateOptionDto): string | null {
    return deliveryDelay(rate);
  }

  /** First validation message once the field was touched (or after a submit attempt). */
  protected err(field: FieldTree<unknown>): string | null {
    const state = field();
    if (!state.touched() && !this.showErrorSummary()) {
      return null;
    }
    return state.errors()[0]?.message ?? null;
  }

  protected desc(id: string, hasHint: boolean, field: FieldTree<unknown>): string | null {
    return describedBy(id, hasHint, this.err(field));
  }

  protected focusField(event: Event, id: string): void {
    event.preventDefault();
    this.document.getElementById(id)?.focus();
  }

  protected async chooseShipping(rate: ShippingRateOptionDto): Promise<void> {
    this.selectingShipping.set(true);
    this.shippingError.set(null);
    this.pageError.set(null);
    try {
      await this.cartState.selectShipping(rate.carrier_code, rate.method_code);
    } catch (err) {
      this.shippingError.set(problemMessage(err, 'Ce mode de livraison n’a pas pu être appliqué. Réessayez.'));
      await this.refreshRates();
    } finally {
      this.selectingShipping.set(false);
    }
  }

  private async refreshRates(): Promise<void> {
    try {
      await this.cartState.loadShippingRates();
    } catch (err) {
      this.shippingError.set(problemMessage(err, 'Les modes de livraison ne peuvent pas être chargés. Réessayez.'));
    }
  }

  private async syncDestination(countryCode: string, postcode: string): Promise<void> {
    const seq = ++this.destinationSyncSeq;
    const previousKey = this.selectedShippingKey();
    this.updatingDestination.set(true);
    try {
      const updated = await this.cartState.updateDestination(countryCode, postcode || undefined);
      if (seq !== this.destinationSyncSeq || !updated) {
        return;
      }
      this.pageError.set(null);
      if (updated.requires_shipping) {
        await this.refreshRates();
        // A country or free-shipping threshold change can invalidate the chosen method.
        if (previousKey && !rateKey(updated.shipping_carrier_code, updated.shipping_method_code)) {
          this.shippingError.set('Le mode de livraison choisi n’est plus proposé pour cette adresse. Choisissez-en un autre.');
        }
      }
    } catch (err) {
      if (seq === this.destinationSyncSeq) {
        this.pageError.set(problemMessage(err, 'Impossible de recalculer la commande pour cette adresse.'));
      }
    } finally {
      if (seq === this.destinationSyncSeq) {
        this.updatingDestination.set(false);
      }
    }
  }

  private focusShipping(): void {
    setTimeout(() => this.document.getElementById('shipping')?.focus());
  }

  private async submitOrder(): Promise<void> {
    const cart = this.cartState.cart();
    if (!cart || this.submitting()) {
      return;
    }
    this.pageError.set(null);
    this.showCartLink.set(false);

    if (cart.requires_shipping && !this.selectedShippingKey()) {
      this.shippingError.set('Choisissez un mode de livraison pour commander.');
      this.focusShipping();
      return;
    }

    const v = this.model();
    const company = v.isCompany ? v.companyName.trim() : '';
    const address = {
      first_name: v.firstName.trim(),
      last_name: v.lastName.trim(),
      company: company || undefined,
      street_line1: v.street1.trim(),
      street_line2: v.street2.trim() || undefined,
      city: v.city.trim(),
      postcode: v.postcode.trim(),
      country_code: v.countryCode.trim().toUpperCase(),
      phone: v.phone.trim() || undefined,
    };
    const countryName =
      this.countries().find((c) => c.code === address.country_code)?.name_fr ?? address.country_code;

    this.submitting.set(true);
    try {
      const snapshot = await this.cartState.placeOrder(
        {
          customer_email: v.email.trim(),
          customer_first_name: address.first_name,
          customer_last_name: address.last_name,
          billing_address: address,
          shipping_address: cart.requires_shipping ? address : null,
          shipping_carrier_code: cart.shipping_carrier_code ?? undefined,
          shipping_method_code: cart.shipping_method_code ?? undefined,
          buyer_company_name: company || undefined,
          buyer_siren: v.isCompany && v.siren.trim() ? compact(v.siren) : undefined,
          buyer_vat_number: v.isCompany && v.vatNumber.trim() ? compact(v.vatNumber).toUpperCase() : undefined,
          payment_provider_code: this.paymentMethod(),
          terms_accepted: true,
          terms_version: TERMS_VERSION,
          expected_grand_total: { amount: cart.grand_total.amount, currency: cart.currency_code },
        },
        {
          paymentMethod: this.paymentMethod(),
          customerFirstName: address.first_name,
          customerEmail: v.email.trim(),
          shippingAddressLine: `${address.first_name} ${address.last_name}, ${address.street_line1}${address.street_line2 ? `, ${address.street_line2}` : ''}, ${address.postcode} ${address.city}, ${countryName}`,
          companyName: company || null,
          shippingLabel: this.selectedRate()?.method_title ?? null,
        },
      );
      if (snapshot.paymentMethod === 'stripe' && isSafeRedirect(snapshot.redirectUrl)) {
        this.redirect(snapshot.redirectUrl);
        return;
      }
      await this.router.navigate(['/order-confirmation'], {
        queryParams: { order: snapshot.orderNumber },
      });
    } catch (err) {
      await this.handlePlaceOrderError(err);
    } finally {
      this.submitting.set(false);
    }
  }

  private async handlePlaceOrderError(err: unknown): Promise<void> {
    const problem = problemOf(err);
    switch (problem?.code) {
      case 'price_changed':
        // Refresh the summary (and rates: a threshold may have moved) before a new attempt.
        await this.cartState.loadCart().catch(() => undefined);
        await this.refreshRates();
        this.pageError.set(problemMessage(err, ''));
        break;
      case 'shipping_method_required':
      case 'invalid_shipping_method':
        await this.cartState.loadCart().catch(() => undefined);
        await this.refreshRates();
        this.shippingError.set(problemMessage(err, ''));
        this.focusShipping();
        return;
      case 'payment_initiation_failed': {
        const order = this.cartState.lastOrder();
        if (order) {
          this.initiationFailedOrder.set(order);
          return;
        }
        this.pageError.set(problemMessage(err, ''));
        break;
      }
      case 'out_of_stock':
      case 'product_unavailable':
        this.showCartLink.set(true);
        this.pageError.set(problemMessage(err, ''));
        break;
      default:
        this.pageError.set(problemMessage(err, 'La commande n’a pas pu être enregistrée. Réessayez.'));
    }
    this.document.defaultView?.scrollTo({ top: 0 });
  }
}

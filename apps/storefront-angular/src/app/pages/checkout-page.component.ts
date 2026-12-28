import { DOCUMENT } from '@angular/common';
import { Component, DestroyRef, ElementRef, OnInit, computed, effect, inject, signal, untracked, viewChild } from '@angular/core';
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
import { type CartDto, GelyanAPIService, type SavedAddressDto, type ShippingRateOptionDto, type StorefrontCountryDto } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { AccountService } from '../core/account.service';
import { addressLine as savedAddressLine } from '../core/account-text';

import {
  CartStateService,
  type OrderSnapshot,
  type PaymentMethodCode,
  couponNotApplicableMessage,
  exemptionMention,
  isResumableStripeOrder,
  taxRatesLabel,
} from '../core/cart-state.service';
import { EXTERNAL_REDIRECT, isSafeRedirect } from '../core/external-redirect';
import { problemMessage, problemOf } from '../core/problem';
import { SeoService } from '../core/seo.service';
import { MediatorComponent } from '../ui/mediator.component';
import { StoreContextService } from '../core/store-context.service';
import { AlertComponent } from '../ui/alert.component';
import { CartReductionsComponent } from '../ui/cart-reductions.component';
import { ButtonComponent } from '../ui/button.component';
import { FieldComponent, describedBy } from '../ui/field.component';
import { IconComponent, type IconName } from '../ui/icon.component';
import { PickupPointPickerComponent } from './pickup-point-picker.component';
import { type RetryReason, StripeRetryComponent } from './stripe-retry.component';

const FALLBACK_COUNTRIES: readonly StorefrontCountryDto[] = [
  { code: 'FR', name_fr: 'France', name_en: 'France', is_eu_vat_territory: true },
  { code: 'BE', name_fr: 'Belgique', name_en: 'Belgium', is_eu_vat_territory: true },
  { code: 'DE', name_fr: 'Allemagne', name_en: 'Germany', is_eu_vat_territory: true },
];

/** French postcodes (metropolitan, Monaco, DOM): exactly 5 digits. */
const FIVE_DIGIT_POSTCODE_COUNTRIES = new Set(['FR', 'MC', 'GP', 'MQ', 'GF', 'RE', 'YT']);

/** Copy and icon of the known payment modules (others show their merchant title only). */
const PAYMENT_COPY: Readonly<Record<string, { label: string; icon: IconName; hint: string }>> = {
  stripe: {
    label: 'Carte bancaire',
    icon: 'card',
    hint: 'Paiement sécurisé opéré par Stripe. Vous serez redirigé vers sa page de paiement.',
  },
  bank_transfer: {
    label: 'Virement bancaire',
    icon: 'bank',
    hint: 'Nos coordonnées bancaires s’affichent après la commande. Expédition à réception du virement.',
  },
};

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
  billingSame: boolean;
  billingFirstName: string;
  billingLastName: string;
  billingStreet1: string;
  billingStreet2: string;
  billingPostcode: string;
  billingCity: string;
  billingCountryCode: string;
  isCompany: boolean;
  companyName: string;
  siren: string;
  vatNumber: string;
  pickupFirstName: string;
  pickupLastName: string;
  pickupPhone: string;
  termsAccepted: boolean;
}

const compact = (value: string) => value.replace(/\s+/g, '');

/** Client-side check matching backend E.164 mobile rules for FR, BE, and LU. */
export function isValidPickupMobile(raw: string, countryCode: string): boolean {
  const cleaned = raw.trim().replace(/[\s.\-()\u00A0]/g, '');
  if (!cleaned) return false;
  const intl = cleaned.startsWith('00') ? `+${cleaned.slice(2)}` : cleaned;
  if (intl.startsWith('+33')) return /^0?[67]\d{8}$/.test(intl.slice(3));
  if (intl.startsWith('+32')) return /^0?4[5-9]\d{7}$/.test(intl.slice(3));
  if (intl.startsWith('+352')) return /^6\d{8}$/.test(intl.slice(4));
  if (intl.startsWith('+')) return false;
  const cc = countryCode.trim().toUpperCase();
  if (cc === 'BE') return /^04[5-9]\d{7}$/.test(intl);
  if (cc === 'LU') return /^6\d{8}$/.test(intl);
  return /^0[67]\d{8}$/.test(intl);
}

/** « 3 à 5 jours ouvrés » / « 2 jours ouvrés » from a shipping rate (not money). */
/** API rule for pick-up recipient names: trimmed, 1–120 characters (`PICKUP_RECIPIENT_NAME_MAX_CHARS`). */
export const PICKUP_RECIPIENT_NAME_MAX = 120;

export function pickupNameError(
  raw: string,
  label: string,
): { kind: string; message: string } | undefined {
  const value = raw.trim();
  if (!value) {
    // Spaces only: `required` lets them through, the API does not.
    return raw.length > 0 ? { kind: 'pickup_name', message: `${label} est obligatoire.` } : undefined;
  }
  return [...value].length > PICKUP_RECIPIENT_NAME_MAX
    ? { kind: 'pickup_name', message: `${label} ne doit pas dépasser ${PICKUP_RECIPIENT_NAME_MAX} caractères.` }
    : undefined;
}

/**
 * First recipient field reported by an `invalid_pickup_recipient` problem (`errors` extension),
 * in DOM order, with its French message — so the focus lands on the field to correct (P14B-027).
 */
export function pickupRecipientFieldInError(errors: unknown): { id: string; message: string } | null {
  if (!errors || typeof errors !== 'object') {
    return null;
  }
  const record = errors as Record<string, unknown>;
  const order: ReadonlyArray<readonly [string, string]> = [
    ['first_name', 'pickupFirstName'],
    ['last_name', 'pickupLastName'],
    ['phone', 'pickupPhone'],
  ];
  for (const [key, id] of order) {
    const messages = record[key];
    if (Array.isArray(messages) && typeof messages[0] === 'string') {
      return { id, message: messages[0] };
    }
  }
  return null;
}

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

/** « 12 rue des Fjords, 35000 Rennes, France » (plus name) for the order summary. */
function addressLine(
  name: string,
  street1: string,
  street2: string,
  postcode: string,
  city: string,
  country: string,
): string {
  return `${name}, ${street1}${street2 ? `, ${street2}` : ''}, ${postcode} ${city}, ${country}`;
}

const WITHDRAWN_SHIPPING = 'Ce mode de livraison n’est plus proposé. Choisissez-en un autre.';
/** A refused order without delivery: only prices or reductions can have changed (P14I-018). */
const CART_CHANGED_WITHOUT_SHIPPING =
  'Le total ou les remises de votre panier ont changé entre-temps. Le récapitulatif est à jour : vérifiez-le, puis validez à nouveau. Vous pouvez aussi retirer le code promo depuis votre panier.';
const RATES_FAILED = 'Les modes de livraison ne peuvent pas être chargés. Réessayez.';
const NOTHING_LEFT =
  'Ce mode de livraison n’est plus proposé, et aucun autre n’est disponible pour cette commande. Réessayez plus tard.';

/**
 * Checkout (maquette « Checkout »): one page, 4 numbered fieldsets (Coordonnées, Adresse + billing
 * address + B2B, Livraison, Paiement), CGV checkbox right above the Art. L221-14 button « Commande
 * avec obligation de paiement ».
 * - Shipping is mandatory exactly when the API says so (`requires_shipping`, `422
 *   shipping_method_required`); the destination drives VAT and rates; `409 price_changed`
 *   refreshes the summary and re-syncs the destination before a new attempt.
 * - Payment methods and the accepted CGV version come from `/bootstrap`: without published CGV
 *   (`terms_version = null`) the storefront takes no order.
 * - A pending Stripe order of this tab (back from Stripe, failed initiation) is resumed through the
 *   retry screen, never re-placed (the cart token is already spent).
 */
@Component({
  selector: 'gelyan-checkout-page',
  imports: [
    CartReductionsComponent,
    FormRoot,
    FormField,
    RouterLink,
    MatFormFieldModule,
    MatSelectModule,
    AlertComponent,
    ButtonComponent,
    FieldComponent,
    IconComponent,
    PickupPointPickerComponent,
    StripeRetryComponent,
    MediatorComponent,
  ],
  template: `
    @if (retryOrder() !== null) {
      <kp-stripe-retry [order]="retryOrder()" [reason]="retryReason()" />
    } @else {
      <div class="kp-stack gap-1.5 border-b-2 border-border-strong pb-4">
        <a class="kp-link kp-sm kp-row gap-1 self-start" routerLink="/cart"><kp-icon name="chevron-left" size="sm" />Retour au panier</a>
        <h1 class="kp-h1">Commande</h1>
        <p class="kp-sm kp-muted">Tous les champs sont obligatoires, sauf mention « facultatif ».</p>
      </div>

      <!-- P14I-033: a reduction that starts, changes or stops applying while the shopper types is
           announced once, politely, with the server total; never the whole recap at each keystroke. -->
      <p class="sr-only" role="status" aria-live="polite" data-testid="checkout-reduction-announcement">{{ reductionAnnouncement() }}</p>

      @if (pageError()) {
        <kp-alert class="mt-4" tone="error" data-testid="checkout-error" id="checkout-error" tabindex="-1">
          {{ pageError() }}
          @if (showCartLink()) {
            <a class="kp-link" routerLink="/cart">Modifier le panier</a>
          }
        </kp-alert>
      }

      @if (store.refreshFailed()) {
        <kp-alert class="mt-4" tone="error" heading="Conditions de vente non vérifiées" data-testid="terms-unverified" id="terms-unverified" tabindex="-1">
          La boutique ne répond pas. Votre saisie est conservée : la commande sera possible dès que la version
          en vigueur des conditions générales de vente sera confirmée.
          <button type="button" class="kp-link min-h-11" (click)="retryTerms()">Réessayer</button>
        </kp-alert>
      }

      @if (redirecting()) {
        <p role="status" class="kp-muted py-6" data-testid="redirecting">Redirection vers la page de paiement sécurisée…</p>
      } @else if (checkoutClosed()) {
        <kp-alert class="mt-6" tone="warning" heading="Commandes en ligne fermées" data-testid="checkout-closed">
          La boutique ne prend pas encore de commandes en ligne : ses conditions générales de vente ne sont
          pas publiées.
        </kp-alert>
      } @else if ((cartState.loading() && !cartState.cart()) || (!store.value() && !store.refreshFailed())) {
        <p role="status" class="kp-muted py-6">Chargement…</p>
      } @else if (store.value() && cartState.cart(); as cart) {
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
                <div #errorSummary tabindex="-1" data-testid="error-summary">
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
                @if (account.customer(); as me) {
                  <p class="clear-both" data-testid="checkout-signed-in">
                    Connecté en tant que <span class="kp-strong">{{ me.email }}</span>. La confirmation et le suivi
                    arriveront à cette adresse, et la commande sera visible dans votre compte.
                  </p>
                } @else {
                  <kp-field label="Adresse e-mail" for="email" hint="Pour la confirmation et le suivi de la commande." [error]="err(checkoutForm.email)">
                    <input class="kp-input" id="email" type="email" autocomplete="email" [formField]="checkoutForm.email"
                      [attr.aria-invalid]="inv(checkoutForm.email)" [attr.aria-describedby]="desc('email', true, checkoutForm.email)" />
                  </kp-field>
                  <p class="kp-sm">Déjà client ?
                    <a class="kp-link" routerLink="/compte/connexion" [queryParams]="{ retour: '/checkout' }">Se connecter</a></p>
                }
              </fieldset>

              @if (!cart.requires_shipping) {
                <p class="kp-calm" role="note" data-testid="virtual-checkout-note">
                  <kp-icon name="mail" /><span>Article immatériel — aucune livraison requise.</span>
                </p>
              }

              <fieldset class="kp-panel kp-pad kp-stack m-0 gap-4" data-testid="address-fieldset">
                <legend class="kp-row float-left mb-4 w-full gap-3">
                  <span class="kp-section-n" aria-hidden="true">2</span>
                  <span class="kp-h4">{{ cart.requires_shipping && !isPickupDelivery() ? 'Adresse de livraison' : isPickupDelivery() && !model().billingSame ? 'Votre adresse' : 'Adresse de facturation' }}</span>
                </legend>
                @if (!cart.requires_shipping || isPickupDelivery()) {
                  <p class="kp-help clear-both">
                    {{ isPickupDelivery() ? (model().billingSame ? 'Votre adresse de facturation. La livraison est assurée au point relais choisi ci-dessous.' : 'La facture est établie à l’adresse de facturation indiquée ci-dessous. La livraison est assurée au point relais choisi plus bas.') : 'Elle figure sur la facture et détermine la TVA applicable.' }}
                  </p>
                }
                @if (savedAddresses().length > 0 && !isPickupDelivery()) {
                  <label class="kp-field clear-both" for="saved-address">
                    <span class="kp-label">Utiliser une adresse enregistrée</span>
                    <select id="saved-address" class="kp-select" data-testid="saved-address-picker"
                            (change)="useSavedAddress($any($event.target).value)">
                      <option value="">Saisir une autre adresse</option>
                      @for (a of savedAddresses(); track a.id) {
                        <option [value]="a.id" [selected]="a.id === pickedAddress()">{{ savedLine(a.address) }}</option>
                      }
                    </select>
                  </label>
                }
                <div class="kp-form2">
                  <kp-field label="Prénom" for="firstName" [error]="err(checkoutForm.firstName)">
                    <input class="kp-input" id="firstName" [attr.autocomplete]="cart.requires_shipping ? 'shipping given-name' : 'billing given-name'" [formField]="checkoutForm.firstName"
                      [attr.aria-invalid]="inv(checkoutForm.firstName)" [attr.aria-describedby]="desc('firstName', false, checkoutForm.firstName)" />
                  </kp-field>
                  <kp-field label="Nom" for="lastName" [error]="err(checkoutForm.lastName)">
                    <input class="kp-input" id="lastName" [attr.autocomplete]="cart.requires_shipping ? 'shipping family-name' : 'billing family-name'" [formField]="checkoutForm.lastName"
                      [attr.aria-invalid]="inv(checkoutForm.lastName)" [attr.aria-describedby]="desc('lastName', false, checkoutForm.lastName)" />
                  </kp-field>
                  <kp-field class="kp-span2" label="Adresse" for="street1" [error]="err(checkoutForm.street1)">
                    <input class="kp-input" id="street1" [attr.autocomplete]="cart.requires_shipping ? 'shipping address-line1' : 'billing address-line1'" [formField]="checkoutForm.street1"
                      [attr.aria-invalid]="inv(checkoutForm.street1)" [attr.aria-describedby]="desc('street1', false, checkoutForm.street1)" />
                  </kp-field>
                  <kp-field class="kp-span2" label="Complément d’adresse" for="street2" [optional]="true">
                    <input class="kp-input" id="street2" [attr.autocomplete]="cart.requires_shipping ? 'shipping address-line2' : 'billing address-line2'" [placeholder]="cart.requires_shipping ? 'Bâtiment, étage, digicode' : 'Bâtiment, étage'" [formField]="checkoutForm.street2" />
                  </kp-field>
                  <div class="kp-form-cp kp-span2">
                    <kp-field label="Code postal" for="postcode" [error]="err(checkoutForm.postcode)">
                      <input class="kp-input" id="postcode" [attr.autocomplete]="cart.requires_shipping ? 'shipping postal-code' : 'billing postal-code'" inputmode="numeric" [formField]="checkoutForm.postcode"
                        [attr.aria-invalid]="inv(checkoutForm.postcode)" [attr.aria-describedby]="desc('postcode', false, checkoutForm.postcode)" />
                    </kp-field>
                    <kp-field label="Ville" for="city" [error]="err(checkoutForm.city)">
                      <input class="kp-input" id="city" [attr.autocomplete]="cart.requires_shipping ? 'shipping address-level2' : 'billing address-level2'" [formField]="checkoutForm.city"
                        [attr.aria-invalid]="inv(checkoutForm.city)" [attr.aria-describedby]="desc('city', false, checkoutForm.city)" />
                    </kp-field>
                  </div>
                  <div class="kp-field">
                    <span class="kp-label" id="country-label">Pays</span>
                    <mat-form-field appearance="outline" subscriptSizing="dynamic" class="kp-mat-field">
                      <mat-select id="country" aria-labelledby="country-label" panelWidth="auto" [formField]="checkoutForm.countryCode">
                        @for (country of countries(); track country.code) {
                          <mat-option [value]="country.code">{{ country.name_fr }}</mat-option>
                        }
                      </mat-select>
                    </mat-form-field>
                  </div>
                  @if (cart.requires_shipping) {
                    <kp-field label="Téléphone" for="phone" [optional]="true" hint="Transmis au transporteur uniquement.">
                      <input class="kp-input" id="phone" type="tel" autocomplete="tel" [formField]="checkoutForm.phone" aria-describedby="phone-hint" />
                    </kp-field>
                  }
                </div>
                @if (destinationError(); as message) {
                  <div id="destination-error" tabindex="-1" role="alert" class="kp-stack gap-3" data-testid="destination-error">
                    <p class="kp-error"><kp-icon name="error" /><span>{{ message }}</span></p>
                    <button kpButton="secondary" type="button" class="self-start" (click)="retryDestination()">Réessayer</button>
                  </div>
                }
                @if (updatingDestination()) {
                  <p role="status" class="kp-sm kp-muted">
                    {{ cart.requires_shipping ? 'Mise à jour des frais de livraison et des taxes…' : 'Mise à jour des taxes…' }}
                  </p>
                }

                @if (cart.requires_shipping) {
                  <label class="kp-check" data-testid="billing-same">
                    <input class="kp-sr" type="checkbox" [attr.aria-controls]="model().billingSame ? null : 'billing'" [formField]="checkoutForm.billingSame" />
                    <span class="kp-check__box"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M20 6 9 17l-5-5"></path></svg></span>
                    <span>{{ isPickupDelivery() ? 'Facturer à cette adresse' : 'Adresse de facturation identique' }}</span>
                  </label>
                  @if (!model().billingSame) {
                    <div id="billing" class="kp-form2 border border-border bg-surface p-4" role="group" aria-labelledby="billing-title">
                      <p id="billing-title" class="kp-span2 kp-strong">Adresse de facturation</p>
                      <kp-field label="Prénom" for="billingFirstName" [error]="err(checkoutForm.billingFirstName)">
                        <input class="kp-input" id="billingFirstName" autocomplete="billing given-name" [formField]="checkoutForm.billingFirstName"
                          [attr.aria-invalid]="inv(checkoutForm.billingFirstName)" [attr.aria-describedby]="desc('billingFirstName', false, checkoutForm.billingFirstName)" />
                      </kp-field>
                      <kp-field label="Nom" for="billingLastName" [error]="err(checkoutForm.billingLastName)">
                        <input class="kp-input" id="billingLastName" autocomplete="billing family-name" [formField]="checkoutForm.billingLastName"
                          [attr.aria-invalid]="inv(checkoutForm.billingLastName)" [attr.aria-describedby]="desc('billingLastName', false, checkoutForm.billingLastName)" />
                      </kp-field>
                      <kp-field class="kp-span2" label="Adresse" for="billingStreet1" [error]="err(checkoutForm.billingStreet1)">
                        <input class="kp-input" id="billingStreet1" autocomplete="billing address-line1" [formField]="checkoutForm.billingStreet1"
                          [attr.aria-invalid]="inv(checkoutForm.billingStreet1)" [attr.aria-describedby]="desc('billingStreet1', false, checkoutForm.billingStreet1)" />
                      </kp-field>
                      <kp-field class="kp-span2" label="Complément d’adresse" for="billingStreet2" [optional]="true">
                        <input class="kp-input" id="billingStreet2" autocomplete="billing address-line2" [formField]="checkoutForm.billingStreet2" />
                      </kp-field>
                      <div class="kp-form-cp kp-span2">
                        <kp-field label="Code postal" for="billingPostcode" [error]="err(checkoutForm.billingPostcode)">
                          <input class="kp-input" id="billingPostcode" autocomplete="billing postal-code" [formField]="checkoutForm.billingPostcode"
                            [attr.aria-invalid]="inv(checkoutForm.billingPostcode)" [attr.aria-describedby]="desc('billingPostcode', false, checkoutForm.billingPostcode)" />
                        </kp-field>
                        <kp-field label="Ville" for="billingCity" [error]="err(checkoutForm.billingCity)">
                          <input class="kp-input" id="billingCity" autocomplete="billing address-level2" [formField]="checkoutForm.billingCity"
                            [attr.aria-invalid]="inv(checkoutForm.billingCity)" [attr.aria-describedby]="desc('billingCity', false, checkoutForm.billingCity)" />
                        </kp-field>
                      </div>
                      <div class="kp-field kp-span2">
                        <span class="kp-label" id="billing-country-label">Pays</span>
                        <mat-form-field appearance="outline" subscriptSizing="dynamic" class="kp-mat-field">
                          <mat-select id="billingCountry" aria-labelledby="billing-country-label" panelWidth="auto" [formField]="checkoutForm.billingCountryCode">
                            @for (country of countries(); track country.code) {
                              <mat-option [value]="country.code">{{ country.name_fr }}</mat-option>
                            }
                          </mat-select>
                        </mat-form-field>
                      </div>
                    </div>
                  }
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
                        [attr.aria-invalid]="inv(checkoutForm.companyName)" [attr.aria-describedby]="desc('companyName', false, checkoutForm.companyName)" />
                    </kp-field>
                    <kp-field label="SIREN" for="siren" [optional]="true" hint="9 chiffres. Figure sur la facture." [error]="err(checkoutForm.siren)">
                      <input class="kp-input" id="siren" inputmode="numeric" placeholder="123 456 789" [formField]="checkoutForm.siren"
                        [attr.aria-invalid]="inv(checkoutForm.siren)" [attr.aria-describedby]="desc('siren', true, checkoutForm.siren)" />
                    </kp-field>
                    <kp-field label="N° de TVA intracommunautaire" for="vatNumber" [optional]="true" hint="Les prix restent affichés TTC." [error]="err(checkoutForm.vatNumber)">
                      <input class="kp-input" id="vatNumber" placeholder="FR 12 345678901" [formField]="checkoutForm.vatNumber"
                        [attr.aria-invalid]="inv(checkoutForm.vatNumber)" [attr.aria-describedby]="desc('vatNumber', true, checkoutForm.vatNumber)" />
                    </kp-field>
                  </div>
                }
              </fieldset>

              @if (cart.requires_shipping) {
                <fieldset id="shipping" tabindex="-1" class="kp-panel kp-pad kp-stack m-0 gap-3" data-testid="shipping-fieldset"
                  [attr.aria-describedby]="shippingNotice() ? 'shipping-error' : null">
                  <legend class="kp-row float-left mb-4 w-full gap-3">
                    <span class="kp-section-n" aria-hidden="true">3</span><span class="kp-h4">Livraison</span>
                  </legend>
                  @if (shippingNotice(); as notice) {
                    <p class="kp-error" id="shipping-error"><kp-icon name="error" /><span>{{ notice }}</span></p>
                  }
                  @if (cartState.shippingRatesLoading() && cartState.shippingRates().length === 0) {
                    <p role="status" class="kp-muted">Recherche des modes de livraison…</p>
                  } @else if (ratesFailed()) {
                    <button kpButton="secondary" type="button" class="self-start" (click)="retryRates()">Recharger les modes de livraison</button>
                  } @else if (cartState.shippingRates().length === 0) {
                    <kp-alert tone="warning" heading="Aucune livraison possible">
                      Aucun mode de livraison n’est disponible pour cette commande. Vérifiez votre adresse, ou réessayez plus tard.
                    </kp-alert>
                  } @else {
                    @for (rate of cartState.shippingRates(); track rateKeyOf(rate)) {
                      <label class="kp-choice kp-check is-radio" data-testid="shipping-option">
                        <input class="kp-sr" type="radio" name="shipping"
                          [value]="rateKeyOf(rate)"
                          [checked]="(choosingShippingKey() ?? selectedShippingKey()) === rateKeyOf(rate)"
                          [disabled]="selectingShipping() || pickupSelecting()"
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
                    @if (selectedRate(); as activeRate) {
                      @if (activeRate.is_pickup_point) {
                        <kp-pickup-point-picker
                          [carrierCode]="activeRate.carrier_code"
                          [methodCode]="activeRate.method_code"
                          [initialCountry]="cart.pickup_point_snapshot?.country_code ?? model().countryCode"
                          [initialPostcode]="cart.pickup_point_snapshot?.postcode ?? model().postcode"
                          [countries]="countries()"
                          [selectedSnapshot]="confirmedPickupPoint()"
                          [allowedCountries]="activeRate.pickup_countries"
                          [methodChanging]="selectingShipping()"
                          (selectingChange)="pickupSelecting.set($event)"
                          (pointSelected)="onPickupPointSelected()"
                          (searchUnavailable)="onPickupSearchUnavailable()"
                        />
                        <div
                          class="kp-form2 border border-border bg-surface p-4"
                          role="group"
                          aria-labelledby="pickup-recipient-title"
                          data-testid="pickup-recipient-section"
                        >
                          <p id="pickup-recipient-title" class="kp-span2 kp-strong">
                            Destinataire qui retire le colis
                          </p>
                          <p class="kp-span2 kp-xs kp-muted">
                            Ces coordonnées identifient la personne qui retire le colis au point relais. Le numéro mobile sert uniquement aux alertes de mise à disposition.
                          </p>
                          <kp-field label="Prénom du destinataire" for="pickupFirstName" [error]="err(checkoutForm.pickupFirstName)">
                            <input
                              class="kp-input"
                              id="pickupFirstName"
                              autocomplete="given-name"
                              data-testid="pickup-first-name"
                              [formField]="checkoutForm.pickupFirstName"
                              [attr.aria-invalid]="inv(checkoutForm.pickupFirstName)"
                              [attr.aria-describedby]="desc('pickupFirstName', false, checkoutForm.pickupFirstName)"
                            />
                          </kp-field>
                          <kp-field label="Nom du destinataire" for="pickupLastName" [error]="err(checkoutForm.pickupLastName)">
                            <input
                              class="kp-input"
                              id="pickupLastName"
                              autocomplete="family-name"
                              data-testid="pickup-last-name"
                              [formField]="checkoutForm.pickupLastName"
                              [attr.aria-invalid]="inv(checkoutForm.pickupLastName)"
                              [attr.aria-describedby]="desc('pickupLastName', false, checkoutForm.pickupLastName)"
                            />
                          </kp-field>
                          <kp-field
                            class="kp-span2"
                            label="Téléphone mobile du destinataire"
                            for="pickupPhone"
                            hint="Mobile FR, BE ou LU (ex. 06 12 34 56 78)."
                            [error]="err(checkoutForm.pickupPhone)"
                          >
                            <input
                              class="kp-input"
                              id="pickupPhone"
                              type="tel"
                              autocomplete="tel"
                              data-testid="pickup-phone"
                              [formField]="checkoutForm.pickupPhone"
                              [attr.aria-invalid]="inv(checkoutForm.pickupPhone)"
                              [attr.aria-describedby]="desc('pickupPhone', true, checkoutForm.pickupPhone)"
                            />
                          </kp-field>
                        </div>
                      }
                    }
                  }
                </fieldset>
              }

              @if (account.customer() && !pickedAddress() && !isPickupDelivery()) {
                <label class="flex items-center gap-2" data-testid="save-address">
                  <input type="checkbox" [checked]="saveAddress()" (change)="saveAddress.set($any($event.target).checked)" />
                  Enregistrer cette adresse dans mon compte
                </label>
              }

              <fieldset class="kp-panel kp-pad kp-stack m-0 gap-3" id="payment" tabindex="-1">
                <legend class="kp-row float-left mb-4 w-full gap-3">
                  <span class="kp-section-n" aria-hidden="true">{{ cart.requires_shipping ? 4 : 3 }}</span><span class="kp-h4">Paiement</span>
                </legend>
                @for (method of store.paymentMethods(); track method.code) {
                  <label class="kp-choice kp-check is-radio" [attr.data-testid]="'pay-' + method.code.replace('_', '-')">
                    <input class="kp-sr" type="radio" name="payment" [value]="method.code" [checked]="paymentMethod() === method.code" (change)="paymentMethod.set(method.code)" />
                    <span class="kp-check__box"></span>
                    <span class="kp-strong">{{ paymentLabel(method.code, method.title) }}</span>
                    @if (paymentCopy(method.code); as copy) {
                      <kp-icon [name]="copy.icon" />
                      <span class="kp-sm kp-muted" style="grid-column: 2 / 4">{{ copy.hint }}</span>
                    }
                  </label>
                } @empty {
                  <kp-alert tone="warning" heading="Paiement indisponible" data-testid="no-payment-method">
                    Aucun moyen de paiement n’est disponible pour le moment. Réessayez plus tard.
                  </kp-alert>
                }
              </fieldset>
            </div>

            <aside class="kp-stack gap-4" aria-labelledby="recap-c">
              <div class="kp-panel kp-pad kp-stack gap-3">
                <h2 id="recap-c" class="kp-h4">Récapitulatif</h2>
                <ul class="kp-stack kp-sm gap-2">
                  @for (item of cart.items; track item.id) {
                    <li class="kp-sum kp-sm">
                      <span>
                        {{ item.parent_name || item.product_name }}&nbsp;×&nbsp;{{ item.qty }}
                        @if ((item.selected_options?.length ?? 0) > 0) {
                          <span class="block kp-xs kp-muted" data-testid="checkout-line-options">
                            @for (opt of item.selected_options; track opt.attribute_code; let last = $last) {
                              {{ opt.attribute_label }} : {{ opt.option_label }}@if (!last) { · }
                            }
                          </span>
                        }
                        <kp-cart-reductions [reductions]="item.cart_reductions" [lineQuantity]="item.qty" />
                      </span>
                      <span>{{ item.row_total_incl_tax_display }}</span>
                    </li>
                  }
                </ul>
                <hr class="kp-hair" />
                <div class="kp-sum"><span>Sous-total</span><span>{{ cart.subtotal_incl_tax_display }}</span></div>
                @if (couponNotApplicable(); as couponNotice) {
                  <kp-alert tone="warning" data-testid="checkout-coupon-not-applicable">
                    {{ couponNotice }}
                  </kp-alert>
                }
                @if (cart.requires_shipping) {
                  <div class="kp-sum" data-testid="summary-shipping">
                    @if (selectedRate(); as rate) {
                      <span>{{ rate.method_title }}</span><span>{{ cart.shipping_incl_tax_display }}</span>
                    } @else {
                      <span>Livraison</span><span class="kp-muted">À choisir</span>
                    }
                  </div>
                } @else {
                  <div class="kp-sum" data-testid="summary-shipping">
                    <span>Livraison</span><span class="kp-muted">Sans livraison (article immatériel)</span>
                  </div>
                }
                @if ((cart.applied_rules ?? []).length > 0) {
                  <div class="kp-stack gap-1" data-testid="checkout-discounts">
                    <p class="kp-xs kp-muted">Remises déjà déduites des montants ci-dessus :</p>
                    @for (rule of cart.applied_rules ?? []; track rule.sales_rule_id) {
                      <div class="kp-sum kp-sm text-sale" data-testid="checkout-discount-line">
                        <span>
                          {{ rule.label }}
                          @if (rule.coupon_code) {
                            <span class="kp-xs kp-muted"> ({{ rule.coupon_code }})</span>
                          }
                        </span>
                        <span>−{{ rule.total_discount_amount_display }}</span>
                      </div>
                    }
                  </div>
                }
                <hr class="kp-rule" />
                <div class="kp-sum kp-sum--total">
                  <span>{{ cart.is_vat_exempt ? 'Total' : 'Total TTC' }}</span><span data-testid="grand-total">{{ cart.grand_total_display }}</span>
                </div>
                @if (!cart.is_vat_exempt) {
                  <p class="kp-sum kp-sm kp-muted -mt-2" data-testid="vat-line"><span>{{ ratesLabel() }}</span><span>{{ cart.tax_amount_display }}</span></p>
                }
                @if (mention(); as text) {
                  <p class="kp-sm kp-muted -mt-2" data-testid="vat-mention">{{ text }}</p>
                }
              </div>
              @if (excludedNames().length > 0) {
                <kp-alert tone="neutral" data-testid="withdrawal-summary">
                  <strong class="kp-strong">{{ excludedNames().join(', ') }}</strong> : pas de droit de rétractation
                  (art. L221-28 du Code de la consommation). La garantie légale de conformité s’applique.
                  @if (excludedNames().length < cart.items.length) {
                    Les autres articles : 14 jours.
                  }
                </kp-alert>
              }
              @if (cart.requires_shipping) {
                <a class="kp-link min-h-11 inline-flex items-center" routerLink="/aide/garanties-legales" target="_blank" rel="noopener noreferrer">
                  Garantie légale de conformité · Lire la notice<span class="kp-sr"> (nouvel onglet)</span>
                </a>
              }
              <kp-mediator />
              <div>
                <label class="kp-check">
                  <input class="kp-sr" id="terms" type="checkbox" [formField]="checkoutForm.termsAccepted"
                    [attr.aria-invalid]="inv(checkoutForm.termsAccepted)"
                    [attr.aria-describedby]="err(checkoutForm.termsAccepted) ? 'terms-error' : null" />
                  <span class="kp-check__box"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M20 6 9 17l-5-5"></path></svg></span>
                  <span class="kp-sm leading-[22px]">J’ai lu et j’accepte les <a class="kp-link" routerLink="/legal/cgv" target="_blank">conditions générales de vente<span class="kp-sr"> (nouvel onglet)</span></a>.</span>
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
  protected readonly store = inject(StoreContextService);
  protected readonly account = inject(AccountService);
  private readonly accountApi = inject(GelyanAPIService);
  protected readonly savedAddresses = signal<SavedAddressDto[]>([]);
  protected readonly pickedAddress = signal<string | null>(null);
  /**
   * Saved-address fields the checkout form has no input for (recipient company, region): sent
   * with the order while the picked address is in use, dropped when another one is chosen.
   */
  private readonly pickedExtras = signal<{ company: string | null; region: string | null }>({ company: null, region: null });
  protected readonly saveAddress = signal(false);
  protected readonly savedLine = savedAddressLine;
  private readonly router = inject(Router);
  private readonly route = inject(ActivatedRoute);
  private readonly document = inject(DOCUMENT);
  private readonly redirect = inject(EXTERNAL_REDIRECT);
  private readonly errorSummary = viewChild<ElementRef<HTMLElement>>('errorSummary');

  protected readonly submitting = signal(false);
  protected readonly selectingShipping = signal(false);
  /** Method just ticked, until the server answers: a refused choice unticks its box again. */
  protected readonly choosingShippingKey = signal<string | null>(null);
  /** A pick-up point selection (`PUT /cart/shipping`) is in flight in the picker. */
  protected readonly pickupSelecting = signal(false);
  protected readonly updatingDestination = signal(false);
  /** The cart does not know the address on screen: its delivery costs and taxes are not known either. */
  private readonly destinationFailure = signal<string | null>(null);
  /** A confirmed pick-up point carries its own destination: the address on screen no longer matters. */
  protected readonly destinationError = computed(() =>
    this.isPickupDelivery() && this.confirmedPickupPoint() ? null : this.destinationFailure(),
  );
  protected readonly ratesFailed = signal(false);
  /** Rates were read at least once: an empty list then means that nothing is offered. */
  private readonly ratesLoaded = signal(false);
  private ratesRefreshSeq = 0;
  /** Latest rates reload: an order waits for it, then reads the methods it returned (P14C-003). */
  private ratesRefresh: Promise<void> = Promise.resolve();
  protected readonly pageError = signal<string | null>(null);
  protected readonly showCartLink = signal(false);
  protected readonly shippingError = signal<string | null>(null);
  protected readonly showErrorSummary = signal(false);
  protected readonly paymentMethod = signal<PaymentMethodCode | null>(null);
  /** Order whose card payment could not be started (503, or no usable `redirect_url`). */
  private readonly initiationFailedOrder = signal<OrderSnapshot | null>(null);
  /** Leaving for the Stripe page: no retry screen flashes meanwhile (reset on a bfcache « Back »). */
  protected readonly redirecting = signal(false);
  /** `true` once the cart was read: from then on the destination effect may sync it. */
  private readonly initialized = signal(false);

  private readonly queryParams = toSignal(this.route.queryParamMap, {
    initialValue: this.route.snapshot.queryParamMap,
  });

  /** No CGV published (`/bootstrap` `terms_version = null`): the storefront takes no order. */
  protected readonly checkoutClosed = computed(() => !!this.store.value() && !this.store.termsVersion());

  /**
   * Retry screen (spec §6.3): Stripe cancel return `?retry_order={id}&payment=stripe_canceled` for this
   * tab's order, a failed initiation, or a still-pending Stripe order of this tab when the cart is
   * empty (back from Stripe with the browser button: the order must be paid, not re-placed).
   * `undefined` = a retry URL for an order this tab does not know.
   */
  protected readonly retryOrder = computed<OrderSnapshot | null | undefined>(() => {
    const failed = this.initiationFailedOrder();
    if (failed) {
      return failed;
    }
    const snapshot = this.cartState.lastOrder();
    const orderId = this.queryParams().get('retry_order');
    if (orderId) {
      if (this.queryParams().get('payment') !== 'stripe_canceled') {
        return undefined;
      }
      return snapshot && snapshot.orderId === orderId ? snapshot : undefined;
    }
    const cart = this.cartState.cart();
    if (
      this.initialized() &&
      !this.redirecting() &&
      (!cart || cart.items.length === 0) &&
      isResumableStripeOrder(snapshot, Date.now())
    ) {
      return snapshot;
    }
    return null;
  });
  protected readonly retryReason = computed<RetryReason>(() => {
    if (this.initiationFailedOrder()) {
      return 'initiation_failed';
    }
    return this.queryParams().get('retry_order') ? 'canceled' : 'interrupted';
  });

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
    billingSame: true,
    billingFirstName: '',
    billingLastName: '',
    billingStreet1: '',
    billingStreet2: '',
    billingPostcode: '',
    billingCity: '',
    billingCountryCode: 'FR',
    isCompany: false,
    companyName: '',
    siren: '',
    vatNumber: '',
    pickupFirstName: '',
    pickupLastName: '',
    pickupPhone: '',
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

      required(p.billingFirstName, { message: 'Indiquez le prénom de facturation.', when: ({ valueOf }) => this.cartState.cart()?.requires_shipping !== false && !valueOf(p.billingSame) });
      required(p.billingLastName, { message: 'Indiquez le nom de facturation.', when: ({ valueOf }) => this.cartState.cart()?.requires_shipping !== false && !valueOf(p.billingSame) });
      required(p.billingStreet1, { message: 'Indiquez l’adresse de facturation.', when: ({ valueOf }) => this.cartState.cart()?.requires_shipping !== false && !valueOf(p.billingSame) });
      required(p.billingCity, { message: 'Indiquez la ville de facturation.', when: ({ valueOf }) => this.cartState.cart()?.requires_shipping !== false && !valueOf(p.billingSame) });
      required(p.billingPostcode, { message: 'Indiquez le code postal de facturation.', when: ({ valueOf }) => this.cartState.cart()?.requires_shipping !== false && !valueOf(p.billingSame) });
      pattern(p.billingPostcode, /^\s*\d{5}\s*$/, {
        message: 'Code postal de facturation : 5 chiffres.',
        when: ({ valueOf }) =>
          this.cartState.cart()?.requires_shipping !== false &&
          !valueOf(p.billingSame) &&
          FIVE_DIGIT_POSTCODE_COUNTRIES.has(valueOf(p.billingCountryCode)),
      });
      required(p.billingCountryCode, { message: 'Choisissez le pays de facturation.', when: ({ valueOf }) => this.cartState.cart()?.requires_shipping !== false && !valueOf(p.billingSame) });

      required(p.pickupFirstName, {
        message: 'Indiquez le prénom du destinataire du colis.',
        when: () => this.isPickupDelivery(),
      });
      required(p.pickupLastName, {
        message: 'Indiquez le nom du destinataire du colis.',
        when: () => this.isPickupDelivery(),
      });
      required(p.pickupPhone, {
        message: 'Indiquez un numéro de téléphone mobile pour le retrait en point relais.',
        when: () => this.isPickupDelivery(),
      });
      // Same rules as the API (trimmed, 1–120 characters), so a refusal is caught field by field.
      validate(p.pickupFirstName, ({ value }) =>
        this.isPickupDelivery() ? pickupNameError(value(), 'Le prénom du destinataire') : undefined,
      );
      validate(p.pickupLastName, ({ value }) =>
        this.isPickupDelivery() ? pickupNameError(value(), 'Le nom du destinataire') : undefined,
      );
      validate(p.pickupPhone, ({ value }) => {
        if (!this.isPickupDelivery()) return undefined;
        const raw = value().trim();
        if (!raw) return undefined;
        const pointCountry = this.cartState.cart()?.pickup_point_snapshot?.country_code ?? this.model().countryCode;
        return isValidPickupMobile(raw, pointCountry)
          ? undefined
          : {
              kind: 'pickup_phone',
              message: 'Saisissez un numéro de téléphone mobile valide (France, Belgique ou Luxembourg).',
            };
      });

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
        onInvalid: () => this.revealErrors(),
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
    ['billingFirstName', 'billingFirstName'],
    ['billingLastName', 'billingLastName'],
    ['billingStreet1', 'billingStreet1'],
    ['billingPostcode', 'billingPostcode'],
    ['billingCity', 'billingCity'],
    ['companyName', 'companyName'],
    ['siren', 'siren'],
    ['vatNumber', 'vatNumber'],
    ['pickupFirstName', 'pickupFirstName'],
    ['pickupLastName', 'pickupLastName'],
    ['pickupPhone', 'pickupPhone'],
    ['termsAccepted', 'terms'],
  ];

  /** Missing shipping method (physical goods, an enabled carrier) — reported with the fields. */
  protected readonly shippingMissing = computed(() => {
    const cart = this.cartState.cart();
    // Rates that failed to load cannot confirm that the chosen method is still offered.
    return (
      !!cart?.requires_shipping &&
      (!this.selectedShippingKey() || this.shippingWithdrawn() || this.ratesFailed())
    );
  });

  /** The cart still names a method the shop no longer offers (refused carrier account, for one). */
  protected readonly shippingWithdrawn = computed(
    () =>
      !!this.selectedShippingKey() &&
      !this.selectedRate() &&
      this.ratesLoaded() &&
      !this.ratesFailed() &&
      !this.cartState.shippingRatesLoading(),
  );

  /** Also explains why no method is checked when the page still holds a withdrawn one. */
  protected readonly shippingNotice = computed(
    () => this.shippingError() ?? (this.shippingWithdrawn() ? this.withdrawnMessage() : null),
  );

  private readonly withdrawnMessage = computed(() =>
    this.cartState.shippingRates().length > 0 ? WITHDRAWN_SHIPPING : NOTHING_LEFT,
  );

  protected readonly isPickupDelivery = computed(() => this.selectedRate()?.is_pickup_point === true);

  /** The cart's frozen point, only when it belongs to the selected carrier and method. */
  protected readonly confirmedPickupPoint = computed(() => {
    const rate = this.selectedRate();
    const snap = this.cartState.cart()?.pickup_point_snapshot;
    return snap && rate?.carrier_code === snap.carrier_code && rate.method_code === snap.method_code
      ? snap
      : null;
  });

  protected readonly pickupPointMissing = computed(
    () => this.isPickupDelivery() && !this.confirmedPickupPoint(),
  );

  protected readonly invalidFields = computed(() => {
    const fields = this.fieldOrder
      .map(([key, id]) => {
        const field = this.checkoutForm[key] as FieldTree<unknown>;
        const message = field().errors()[0]?.message;
        return message ? { id, message } : null;
      })
      .filter((entry): entry is { id: string; message: string } => entry !== null);
    if (this.shippingMissing()) {
      // DOM order: the shipping fieldset comes after the address block and before the CGV.
      const terms = fields.findIndex((f) => f.id === 'terms');
      const entry = { id: 'shipping', message: 'Choisissez un mode de livraison.' };
      terms >= 0 ? fields.splice(terms, 0, entry) : fields.push(entry);
    } else if (this.pickupPointMissing()) {
      const terms = fields.findIndex((f) => f.id === 'terms');
      const entry = { id: 'pickup-picker', message: 'Choisissez un point relais.' };
      terms >= 0 ? fields.splice(terms, 0, entry) : fields.push(entry);
    }
    if (!this.paymentMethod()) {
      fields.push({ id: 'payment', message: 'Aucun moyen de paiement n’est disponible.' });
    }
    return fields;
  });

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
  /** The reductions of the recap, as one comparable text: changes only when a reduction does. */
  private readonly reductionSignature = computed(() => {
    const cart = this.cartState.cart();
    if (!cart) return null;
    const rules = (cart.applied_rules ?? [])
      .map((rule) => `${rule.label} −${rule.total_discount_amount_display}`)
      .join(', ');
    return { rules, pending: this.couponNotApplicable() ?? '' };
  });
  protected readonly reductionAnnouncement = signal('');
  protected readonly couponNotApplicable = computed(() =>
    couponNotApplicableMessage(this.cartState.cart()?.coupon_status),
  );
  protected readonly excludedNames = computed(() =>
    (this.cartState.cart()?.items ?? [])
      .filter((item) => item.is_withdrawal_excluded)
      .map((item) => item.product_name),
  );

  private lastSyncedCountry = '';
  private lastSyncedPostcode = '';
  private destinationSyncSeq = 0;
  /** Debounced destination sync not fired yet (flushed by a submit). */
  private pendingDestinationRun: (() => void) | null = null;
  /** In-flight destination sync / shipping selection, awaited by a submit. */
  private destinationSync: Promise<void> = Promise.resolve();
  private shippingSelection: Promise<void> = Promise.resolve();

  constructor() {
    inject(SeoService).setPage({ title: 'Commande', noindex: true });
    // The answer in hand may come from cached HTML: an order needs the CGV version of today.
    this.store.refresh();
    let shownTerms = this.store.termsVersion();
    effect(() => {
      const version = this.store.termsVersion();
      if (shownTerms && version !== shownTerms) untracked(() => this.askTermsAgain());
      shownTerms = version;
    });

    // Browser « Back » from Stripe restores this page from the bfcache: offer the retry screen.
    const view = this.document.defaultView;
    if (view) {
      const onPageShow = (event: PageTransitionEvent) => {
        if (event.persisted) {
          this.redirecting.set(false);
        }
      };
      view.addEventListener('pageshow', onPageShow);
      inject(DestroyRef).onDestroy(() => view.removeEventListener('pageshow', onPageShow));
    }

    // Announce a change of reductions, not the first reading of the cart (P14I-033).
    let announced: { rules: string; pending: string } | null = null;
    effect(() => {
      const signature = this.reductionSignature();
      if (!signature) return;
      const previous = announced;
      announced = signature;
      if (!previous || (previous.rules === signature.rules && previous.pending === signature.pending)) return;
      const total = this.cartState.cart()?.grand_total_display ?? '';
      const reductions = signature.rules
        ? `Remises appliquées : ${signature.rules}.`
        : 'Aucune remise ne s’applique plus.';
      const pending = signature.pending ? ` ${signature.pending}` : '';
      this.reductionAnnouncement.set(`${reductions}${pending} Nouveau total : ${total}.`);
    });

    // Offer only enabled payment modules; keep the shopper's choice while it stays available.
    effect(() => {
      const methods = this.store.paymentMethods();
      const current = this.paymentMethod();
      if (!methods.some((m) => m.code === current)) {
        this.paymentMethod.set(methods[0]?.code ?? null);
      }
    });

    // Destination drives VAT (EU / DOM / export) and shipping rates: country changes sync at once,
    // postcode keystrokes are debounced by 300 ms; stale responses are ignored. Never before the
    // cart was read and the form aligned on its destination (`initialized`): otherwise the default
    // « FR » would overwrite a destination already saved on the cart.
    effect((onCleanup) => {
      const cart = this.cartState.cart();
      const { countryCode, postcode } = this.model();
      if (!this.initialized() || !cart || cart.items.length === 0 || this.retryOrder() !== null) {
        return;
      }
      // Once a pick-up point is chosen, its country drives destination VAT; never overwrite it
      // when the shopper edits their billing address.
      if (this.isPickupDelivery() && cart.pickup_point_snapshot) {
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
        this.pendingDestinationRun = null;
        this.lastSyncedCountry = country;
        this.lastSyncedPostcode = code;
        this.destinationSync = this.syncDestination(country, code);
      };
      if (countryChanged) {
        run();
        return;
      }
      this.pendingDestinationRun = run;
      const timer = setTimeout(run, 300);
      onCleanup(() => {
        clearTimeout(timer);
        if (this.pendingDestinationRun === run) {
          this.pendingDestinationRun = null;
        }
      });
    });
  }

  ngOnInit(): void {
    let cartAligned: Promise<unknown>;
    if (this.queryParams().get('retry_order')) {
      cartAligned = Promise.resolve(); // Stripe cancel return: the snapshot drives the screen
    } else if (this.cartState.cart()) {
      // Synchronously, before the first change detection runs the destination effect.
      void this.initFrom(this.cartState.cart()!);
      cartAligned = Promise.resolve();
    } else {
      cartAligned = this.cartState
        .loadCart()
        .then((cart) => {
          void this.initFrom(cart);
        })
        .catch((err: unknown) => {
          this.initialized.set(true);
          this.pageError.set(problemMessage(err, 'Impossible de charger votre panier. Réessayez.'));
        });
    }
    void this.loadAccount(cartAligned);
  }

  /**
   * Signed-in customer: account address for the order, saved addresses on offer (P1.4a). The
   * default address is applied only once the form is aligned on the cart (`cartAligned`): in
   * the other order, the cart's saved destination would overwrite the country and postcode of
   * the picked address and leave a composite address. The destination effect then syncs the
   * rates once for the picked address.
   */
  private async loadAccount(cartAligned: Promise<unknown>): Promise<void> {
    const me = await this.account.refresh();
    if (!me) return;
    this.model.update((prev) => ({ ...prev, email: me.email }));
    const [addresses] = await Promise.all([
      firstValueFrom(this.accountApi.listCustomerAddresses()).catch(() => [] as SavedAddressDto[]),
      cartAligned,
    ]);
    this.savedAddresses.set(addresses);
    // A cart without shipping uses the form for the billing address only.
    const needsShipping = this.cartState.cart()?.requires_shipping !== false;
    const preferred =
      addresses.find((a) => (needsShipping ? a.is_default_shipping : a.is_default_billing)) ?? addresses[0];
    const m = this.model();
    const blank = !m.street1.trim() && !m.city.trim() && !m.firstName.trim() && !m.lastName.trim();
    if (preferred && blank) this.useSavedAddress(preferred.id);
  }

  protected useSavedAddress(id: string): void {
    const saved = this.savedAddresses().find((a) => a.id === id);
    this.pickedAddress.set(saved ? saved.id : null);
    if (!saved) {
      this.pickedExtras.set({ company: null, region: null });
      return;
    }
    const a = saved.address;
    this.pickedExtras.set({ company: a.company?.trim() || null, region: a.region?.trim() || null });
    this.model.update((prev) => ({
      ...prev,
      firstName: a.first_name,
      lastName: a.last_name,
      street1: a.street_line1,
      street2: a.street_line2 ?? '',
      postcode: a.postcode,
      city: a.city,
      countryCode: a.country_code,
      // The previous recipient's number never follows another address.
      phone: a.phone ?? '',
    }));
  }

  /** Align the form on the cart's saved destination, then allow destination syncs. */
  private initFrom(cart: CartDto): Promise<void> {
    const country = cart.destination_country.trim().toUpperCase();
    const postcode = (cart.destination_postcode ?? '').trim();
    this.model.update((prev) => ({
      ...prev,
      countryCode: country || prev.countryCode,
      postcode: postcode || prev.postcode,
      billingSame: cart.requires_shipping ? prev.billingSame : true,
    }));
    const synced = this.model();
    this.lastSyncedCountry = synced.countryCode.trim().toUpperCase();
    this.lastSyncedPostcode = synced.postcode.trim();
    this.initialized.set(true);
    return cart.requires_shipping && cart.items.length > 0 ? this.refreshRates() : Promise.resolve();
  }

  protected rateKeyOf(rate: ShippingRateOptionDto): string {
    return `${rate.carrier_code}:${rate.method_code}`;
  }

  protected delay(rate: ShippingRateOptionDto): string | null {
    return deliveryDelay(rate);
  }

  protected paymentCopy(code: string) {
    return PAYMENT_COPY[code] ?? null;
  }

  protected paymentLabel(code: string, title: string): string {
    return PAYMENT_COPY[code]?.label ?? title;
  }

  /** First validation message once the field was touched (or after a submit attempt). */
  protected err(field: FieldTree<unknown>): string | null {
    const state = field();
    if (!state.touched() && !this.showErrorSummary()) {
      return null;
    }
    return state.errors()[0]?.message ?? null;
  }

  /** `aria-invalid` (Signal Forms sets no ARIA): only while the error is displayed. */
  protected inv(field: FieldTree<unknown>): 'true' | null {
    return this.err(field) ? 'true' : null;
  }

  protected desc(id: string, hasHint: boolean, field: FieldTree<unknown>): string | null {
    return describedBy(id, hasHint, this.err(field));
  }

  protected focusField(event: Event, id: string): void {
    event.preventDefault();
    this.document.getElementById(id)?.focus();
  }

  protected chooseShipping(rate: ShippingRateOptionDto): Promise<void> {
    const wasPickup = this.isPickupDelivery();
    if (rate.is_pickup_point) {
      const m = this.model();
      this.model.update((prev) => ({
        ...prev,
        pickupFirstName: prev.pickupFirstName.trim() ? prev.pickupFirstName : m.firstName,
        pickupLastName: prev.pickupLastName.trim() ? prev.pickupLastName : m.lastName,
        pickupPhone: prev.pickupPhone.trim() ? prev.pickupPhone : m.phone,
      }));
      this.saveAddress.set(false);
    }
    this.shippingSelection = this.applyShipping(rate, wasPickup);
    return this.shippingSelection;
  }

  protected onPickupPointSelected(): void {
    this.shippingError.set(null);
    this.pageError.set(null);
    void this.refreshRates();
  }

  /** A refused merchant account withdraws the method: show what is still offered. */
  protected async onPickupSearchUnavailable(): Promise<void> {
    await this.refreshRates();
    this.reportWithdrawnShipping();
  }

  /**
   * Explain a withdrawn method next to the remaining ones. `false` when it is still offered.
   * `chosen` is the method of the order: reading the cart again already clears a withdrawn one.
   */
  private reportWithdrawnShipping(chosen = this.selectedShippingKey()): boolean {
    const offered = this.cartState.shippingRates().some((r) => this.rateKeyOf(r) === chosen);
    if (this.ratesFailed() || !chosen || offered) {
      return false;
    }
    this.shippingError.set(this.withdrawnMessage());
    setTimeout(() => this.document.getElementById('shipping')?.focus());
    return true;
  }

  private async applyShipping(rate: ShippingRateOptionDto, wasPickup: boolean): Promise<void> {
    this.selectingShipping.set(true);
    this.choosingShippingKey.set(this.rateKeyOf(rate));
    this.shippingError.set(null);
    this.pageError.set(null);
    try {
      await this.cartState.selectShipping(rate.carrier_code, rate.method_code);
      // Switching back from a cross-border pick-up point to home delivery must immediately restore
      // the shopper's home destination country/postcode and VAT rates (MR-09).
      if (wasPickup && !rate.is_pickup_point) {
        this.lastSyncedCountry = '';
        this.lastSyncedPostcode = '';
        await this.realignDestination();
      }
    } catch (err) {
      this.shippingError.set(problemMessage(err, 'Ce mode de livraison n’a pas pu être appliqué. Réessayez.'));
      // Not awaited: another choice is possible at once. An order waits for the latest reload anyway.
      void this.refreshRates();
    } finally {
      this.choosingShippingKey.set(null);
      this.selectingShipping.set(false);
    }
  }

  protected async retryRates(): Promise<void> {
    this.shippingError.set(null);
    await this.refreshRates();
  }

  private refreshRates(): Promise<void> {
    this.ratesRefresh = this.loadRates(++this.ratesRefreshSeq);
    return this.ratesRefresh;
  }

  /** Wait until no rates reload is pending, even one started while waiting. */
  private async settledRates(): Promise<void> {
    let pending: Promise<void>;
    do {
      pending = this.ratesRefresh;
      await pending;
    } while (pending !== this.ratesRefresh);
  }

  private async loadRates(seq: number): Promise<void> {
    // Only the latest reload decides: an older one that fails later must not block the order. A
    // failure stays visible until a reload succeeds, so no order leaves while one is pending.
    try {
      await this.cartState.loadShippingRates();
      if (seq === this.ratesRefreshSeq) {
        this.ratesFailed.set(false);
        this.ratesLoaded.set(true);
      }
    } catch (err) {
      if (seq !== this.ratesRefreshSeq) {
        return;
      }
      this.ratesFailed.set(true);
      this.shippingError.set(problemMessage(err, RATES_FAILED));
    }
  }

  private async syncDestination(countryCode: string, postcode: string): Promise<void> {
    const seq = ++this.destinationSyncSeq;
    const previousKey = this.choosingShippingKey() ?? this.selectedShippingKey();
    this.updatingDestination.set(true);
    this.destinationFailure.set(null);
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
        this.destinationFailure.set(problemMessage(err, 'Impossible de recalculer la commande pour cette adresse.'));
      }
    } finally {
      if (seq === this.destinationSyncSeq) {
        this.updatingDestination.set(false);
      }
    }
  }

  protected retryDestination(): Promise<void> {
    this.destinationSync = this.syncDestination(this.lastSyncedCountry, this.lastSyncedPostcode);
    return this.destinationSync;
  }

  /** Re-sync the cart destination when it differs from the address (after a `409 price_changed`). */
  private async realignDestination(): Promise<boolean> {
    const cart = this.cartState.cart();
    // Never overwrite a cross-border pick-up point destination with the buyer's billing address (MR-09).
    if (!cart || (this.isPickupDelivery() && cart.pickup_point_snapshot)) {
      return false;
    }
    const { countryCode, postcode } = this.model();
    const country = countryCode.trim().toUpperCase();
    const code = postcode.trim();
    if (cart.destination_country.trim().toUpperCase() === country && (cart.destination_postcode ?? '').trim() === code) {
      return false;
    }
    this.lastSyncedCountry = country;
    this.lastSyncedPostcode = code;
    this.destinationSync = this.syncDestination(country, code);
    await this.destinationSync; // reloads the rates too
    return true;
  }

  /** Show the error summary and move the focus to it. */
  private revealErrors(): void {
    this.showErrorSummary.set(true);
    setTimeout(() => this.errorSummary()?.nativeElement.focus());
  }

  private async submitOrder(): Promise<void> {
    if (!this.cartState.cart() || this.submitting()) {
      return;
    }
    if (this.pickupSelecting()) {
      // A pick-up point PUT is in flight: never submit for the previously confirmed point.
      this.shippingError.set('Patientez : la sélection du point relais est en cours.');
      setTimeout(() => this.document.getElementById('pickup-picker')?.focus());
      return;
    }
    this.submitting.set(true);
    try {
      // The summary must match the address being sent: run a pending postcode sync now and wait for
      // the in-flight destination / shipping requests (else the API answers 409 price_changed).
      this.pendingDestinationRun?.();
      await this.destinationSync;
      if (this.destinationError()) await this.retryDestination();
      if (this.destinationError()) {
        setTimeout(() => this.document.getElementById('destination-error')?.focus());
        return;
      }
      await this.shippingSelection;
      // The order is checked against the methods of the latest reload, never an older list.
      await this.settledRates();
      // Never order under a CGV version that could not be checked, or that was not accepted.
      const accepted = this.store.termsVersion();
      if (!(await this.store.confirmed())) {
        setTimeout(() => this.document.getElementById('terms-unverified')?.focus());
        return;
      }
      if (this.store.termsVersion() !== accepted) {
        this.askTermsAgain();
        return;
      }
      await this.placeOrder();
    } finally {
      this.submitting.set(false);
    }
  }

  protected async retryTerms(): Promise<void> {
    // The button leaves with the error: the focus goes to the acceptance box.
    if (await this.store.confirmed()) this.document.getElementById('terms')?.focus();
  }

  /** The CGV changed while the page was open: the box was ticked for the previous version. */
  private askTermsAgain(): void {
    if (!this.model().termsAccepted) return;
    this.model.update((model) => ({ ...model, termsAccepted: false }));
    this.pageError.set('Les conditions générales de vente viennent de changer. Relisez-les et acceptez-les à nouveau.');
    setTimeout(() => this.document.getElementById('checkout-error')?.focus());
  }

  private async placeOrder(): Promise<void> {
    const cart = this.cartState.cart();
    const termsVersion = this.store.termsVersion();
    const paymentMethod = this.paymentMethod();
    if (!cart || !termsVersion) {
      return;
    }
    this.pageError.set(null);
    this.showCartLink.set(false);

    if (this.shippingMissing() || this.pickupPointMissing() || !paymentMethod) {
      if (this.shippingMissing()) {
        this.shippingError.set(
          this.ratesFailed()
            ? RATES_FAILED
            : this.shippingWithdrawn()
              ? this.withdrawnMessage()
              : 'Choisissez un mode de livraison pour commander.',
        );
      } else if (this.pickupPointMissing()) {
        this.shippingError.set('Choisissez un point relais avant de valider votre commande.');
      }
      this.revealErrors();
      return;
    }

    const v = this.model();
    const isPickup = this.isPickupDelivery();
    const pickupSnap = this.confirmedPickupPoint();
    const company = v.isCompany ? v.companyName.trim() : '';
    const countryName = (code: string) => this.countries().find((c) => c.code === code)?.name_fr ?? code;
    // A picked saved address keeps its recipient company (delivery at a workplace) and region,
    // whatever the buyer's own tax status. The billing address only ever names the buyer's
    // company: a private buyer is never invoiced as a business.
    const extras = this.pickedAddress() ? this.pickedExtras() : { company: null, region: null };
    const address = {
      first_name: v.firstName.trim(),
      last_name: v.lastName.trim(),
      company: (cart.requires_shipping && !isPickup ? extras.company || company : company) || undefined,
      street_line1: v.street1.trim(),
      street_line2: v.street2.trim() || undefined,
      city: v.city.trim(),
      region: !isPickup ? extras.region || undefined : undefined,
      postcode: v.postcode.trim(),
      country_code: v.countryCode.trim().toUpperCase(),
      phone: v.phone.trim() || undefined,
    };
    // A distinct billing address entered for home delivery stays the billing address in relay
    // mode (P14B-018); the first block is never overwritten, so going back home restores it.
    const billing =
      !cart.requires_shipping
        ? { ...address, company: company || undefined }
        : v.billingSame
        ? { ...address, company: company || undefined }
        : {
            first_name: v.billingFirstName.trim(),
            last_name: v.billingLastName.trim(),
            company: company || undefined,
            street_line1: v.billingStreet1.trim(),
            street_line2: v.billingStreet2.trim() || undefined,
            city: v.billingCity.trim(),
            region: undefined,
            postcode: v.billingPostcode.trim(),
            country_code: v.billingCountryCode.trim().toUpperCase(),
            phone: v.phone.trim() || undefined,
          };
    const line = (a: typeof address) =>
      addressLine(
        `${a.first_name} ${a.last_name}`,
        a.street_line1,
        a.street_line2 ?? '',
        a.postcode,
        a.city,
        countryName(a.country_code),
      );
    const method = this.store.paymentMethods().find((m) => m.code === paymentMethod);

    try {
      const snapshot = await this.cartState.placeOrder(
        {
          customer_email: v.email.trim(),
          customer_first_name: address.first_name,
          customer_last_name: address.last_name,
          billing_address: billing,
          shipping_address: cart.requires_shipping && !isPickup ? address : null,
          expected_pickup_point_id: isPickup && pickupSnap ? pickupSnap.point_id : undefined,
          expected_pickup_country_code:
            isPickup && pickupSnap ? pickupSnap.country_code : undefined,
          pickup_recipient: isPickup
            ? {
                first_name: v.pickupFirstName.trim(),
                last_name: v.pickupLastName.trim(),
                phone: v.pickupPhone.trim(),
              }
            : null,
          shipping_carrier_code: cart.shipping_carrier_code ?? undefined,
          shipping_method_code: cart.shipping_method_code ?? undefined,
          buyer_company_name: company || undefined,
          buyer_siren: v.isCompany && v.siren.trim() ? compact(v.siren) : undefined,
          buyer_vat_number: v.isCompany && v.vatNumber.trim() ? compact(v.vatNumber).toUpperCase() : undefined,
          payment_provider_code: paymentMethod,
          terms_accepted: true,
          terms_version: termsVersion,
          expected_grand_total: { amount: cart.grand_total.amount, currency: cart.currency_code },
          // Decision 25: the order must match the quote the shopper saw, reference prices included.
          pricing_revision: cart.pricing_revision,
          save_address: !isPickup && !!this.account.customer() && !this.pickedAddress() && this.saveAddress(),
        },
        {
          paymentMethod,
          paymentTitle: method ? this.paymentLabel(method.code, method.title) : null,
          customerFirstName: address.first_name,
          customerEmail: v.email.trim(),
          shippingAddressLine: isPickup && pickupSnap
            ? `${pickupSnap.name}, ${pickupSnap.street_lines.join(', ')}, ${pickupSnap.postcode} ${pickupSnap.city}`
            : cart.requires_shipping
            ? line(address)
            : '',
          billingAddressLine: isPickup ? line(billing) : cart.requires_shipping ? (v.billingSame ? null : line(billing)) : line(address),
          companyName: company || null,
          shippingLabel: this.selectedRate()?.method_title ?? null,
        },
      );
      if (snapshot.paymentMethod === 'stripe') {
        if (isSafeRedirect(snapshot.redirectUrl)) {
          this.redirecting.set(true);
          this.redirect(snapshot.redirectUrl);
        } else {
          // Committed order without a usable Stripe page: offer the retry, never a « confirmation ».
          this.initiationFailedOrder.set(snapshot);
        }
        return;
      }
      await this.router.navigate(['/order-confirmation'], {
        queryParams: { order: snapshot.orderNumber },
      });
    } catch (err) {
      await this.handlePlaceOrderError(err);
    }
  }

  private async handlePlaceOrderError(err: unknown): Promise<void> {
    const problem = problemOf(err);
    switch (problem?.code) {
      case 'price_changed':
        // Refresh the summary, put the cart back on the address being sent, refresh the rates.
        await this.cartState.loadCart().catch(() => undefined);
        if (!(await this.realignDestination())) {
          await this.refreshRates();
        }
        this.pageError.set(problemMessage(err, ''));
        break;
      case 'shipping_method_required':
      case 'invalid_shipping_method':
        await this.cartState.loadCart().catch(() => undefined);
        await this.refreshRates();
        this.shippingError.set(problemMessage(err, ''));
        this.revealErrors();
        return;
      case 'pickup_point_unavailable':
      case 'pickup_point_required': {
        const chosen = this.selectedShippingKey();
        await this.cartState.loadCart().catch(() => undefined);
        await this.refreshRates();
        if (this.reportWithdrawnShipping(chosen)) return;
        this.shippingError.set(problemMessage(err, 'Ce point relais n’est plus disponible. Choisissez-en un autre.'));
        setTimeout(() => this.document.getElementById('pickup-picker')?.focus());
        return;
      }
      case 'invalid_pickup_recipient': {
        const target = pickupRecipientFieldInError(problem?.extensions['errors']);
        this.pageError.set(target?.message ?? problemMessage(err, 'Vérifiez les coordonnées du destinataire du colis.'));
        setTimeout(() => this.document.getElementById(target?.id ?? 'pickupPhone')?.focus());
        return;
      }
      case 'cart_changed':
        // Another tab (or a selection still in flight) changed the cart: show the current state.
        await this.cartState.loadCart().catch(() => undefined);
        if (this.cartState.cart()?.requires_shipping !== false) {
          await this.refreshRates();
          this.shippingError.set(problemMessage(err, ''));
          setTimeout(() => this.document.getElementById(this.isPickupDelivery() ? 'pickup-picker' : 'shipping')?.focus());
          return;
        }
        // Without a delivery, only the prices or the reductions can have changed (P14I-018): say
        // so at the top of the page and move the focus there.
        this.showCartLink.set(true);
        this.pageError.set(CART_CHANGED_WITHOUT_SHIPPING);
        setTimeout(() => this.document.getElementById('checkout-error')?.focus());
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
      case 'coupon_usage_exhausted':
        // The limit can be reached only at order time (e.g. per guest e-mail): take the code off the
        // cart so the shopper sees the new total and the next attempt is not refused again (CR-02).
        this.showCartLink.set(true);
        if (this.cartState.cart()?.coupon_code) {
          const removed = await this.cartState
            .removeCoupon()
            .then(() => true)
            .catch(() => false);
          if (removed) {
            this.pageError.set(
              'Ce code promo a atteint sa limite d’utilisation et a été retiré de votre panier. Vérifiez le nouveau total avant de confirmer.',
            );
            break;
          }
        }
        await this.cartState.loadCart().catch(() => undefined);
        this.pageError.set(problemMessage(err, ''));
        break;
      case 'promotion_usage_exhausted':
        // An automatic offer reached its limit for this shopper at order time (counter-review
        // CC-04): the code, if any, stays; the refreshed cart no longer carries that offer.
        this.showCartLink.set(true);
        await this.cartState.loadCart().catch(() => undefined);
        this.pageError.set(problemMessage(err, ''));
        break;
      case 'order_total_zero':
        // Without a code, the advice to remove one would lead nowhere (review P14E-033).
        this.showCartLink.set(true);
        this.pageError.set(
          this.cartState.cart()?.coupon_code
            ? problemMessage(err, '')
            : 'Une commande à 0 € ne peut pas être payée en ligne. Ajoutez un article payant à votre panier, puis validez à nouveau.',
        );
        break;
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

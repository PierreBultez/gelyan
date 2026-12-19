import { HttpErrorResponse } from '@angular/common/http';
import { Component, computed, effect, inject, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { email, form, FormField, FormRoot, maxLength, required, validate } from '@angular/forms/signals';
import {
  GelyanAPIService,
  getAdminLegalInfoResource,
  type SellerInfoDto,
  type UpdateSellerInfoRequestDto,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { AdminAuthService } from '../core/admin-auth.service';
import { AdminScopeService } from '../core/admin-scope.service';
import { adminFieldError } from '../core/admin-error';
import { AdminAlertComponent } from '../ui/admin-alert.component';

interface Draft {
  legal_name: string;
  legal_form: string;
  share_capital_display: string;
  siren: string;
  siret: string;
  vat_number: string;
  registration: string;
  public_phone: string;
  publication_director: string;
  contact_email: string;
  street_line1: string;
  street_line2: string;
  postcode: string;
  city: string;
  country_code: string;
  hosting_provider: string;
  hosting_address: string;
  hosting_phone: string;
  dpo_contact: string;
  privacy_recipients: string;
  privacy_transfers: string;
}

const EMPTY: Draft = {
  legal_name: '', legal_form: '', share_capital_display: '', siren: '', siret: '', vat_number: '',
  registration: '', public_phone: '', publication_director: '', contact_email: '', street_line1: '',
  street_line2: '', postcode: '', city: '', country_code: '', hosting_provider: '', hosting_address: '',
  hosting_phone: '', dpo_contact: '', privacy_recipients: '', privacy_transfers: '',
};

function fromInfo(info: SellerInfoDto): Draft {
  return {
    legal_name: info.legal_name ?? '',
    legal_form: info.legal_form ?? '',
    share_capital_display: info.share_capital_display ?? '',
    siren: info.siren ?? '',
    siret: info.siret ?? '',
    vat_number: info.vat_number ?? '',
    registration: info.registration ?? '',
    public_phone: info.public_phone ?? '',
    publication_director: info.publication_director ?? '',
    contact_email: info.contact_email ?? '',
    street_line1: info.street_line1 ?? '',
    street_line2: info.street_line2 ?? '',
    postcode: info.postcode ?? '',
    city: info.city ?? '',
    country_code: info.country_code ?? '',
    hosting_provider: info.hosting_provider ?? '',
    hosting_address: info.hosting_address ?? '',
    hosting_phone: info.hosting_phone ?? '',
    dpo_contact: info.dpo_contact ?? '',
    privacy_recipients: info.privacy_recipients ?? '',
    privacy_transfers: info.privacy_transfers ?? '',
  };
}

function orNull(value: string): string | null {
  return value.trim() || null;
}

/** « Configuration › Informations légales » (P1.4g): the seller fields used by the generated blocks. */
@Component({
  selector: 'gelyan-admin-legal-info',
  imports: [MatButtonModule, FormField, FormRoot, AdminAlertComponent],
  template: `
    <section class="space-y-5" aria-labelledby="legal-info-title">
      <header class="space-y-1">
        <h1 id="legal-info-title" class="text-2xl font-semibold">Informations légales</h1>
        <p class="text-sm text-text-muted">
          Ces informations alimentent les blocs générés des pages légales. Les champs absents sont signalés sur le tableau de bord.
          Le régime de TVA reste géré dans Fiscalité (TVA).
        </p>
      </header>
      @if (!store()) {
        <p role="status">Choisissez une boutique dans le sélecteur pour afficher ses informations légales.</p>
      } @else if (info.error()) {
        <p role="alert">Les informations légales sont indisponibles.</p>
        <button mat-button type="button" (click)="info.reload()">Réessayer</button>
      } @else if (info.hasValue()) {
        @let current = info.value();
        @if (current.missing_fields.length) {
          <gelyan-admin-alert family="warn" title="Informations à compléter">
            <ul class="list-disc space-y-1 pl-5">
              @for (gap of current.missing_fields; track gap.field) {
                <li>{{ gap.label }}</li>
              }
            </ul>
          </gelyan-admin-alert>
        } @else {
          <gelyan-admin-alert family="done" title="Informations complètes">
            Tous les champs nécessaires aux blocs générés sont renseignés.
          </gelyan-admin-alert>
        }
        <form [formRoot]="seller" class="space-y-5" novalidate>
          <fieldset class="grid gap-4 rounded-lg border border-line bg-surface p-4 md:grid-cols-2" [attr.disabled]="!canWrite() ? '' : null">
            <legend class="px-1 font-semibold">Identité du vendeur</legend>
            <label class="grid gap-1 md:col-span-2">
              <span>Raison sociale</span>
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [formField]="seller.legal_name" />
              @if (seller.legal_name().invalid()) { <span class="text-sm text-danger-ink">Indiquez la raison sociale (200 caractères au plus).</span> }
            </label>
            <label class="grid gap-1">
              Forme juridique
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [formField]="seller.legal_form" />
            </label>
            <label class="grid gap-1">
              Capital social
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [formField]="seller.share_capital_display" />
              <span class="text-xs text-text-muted">Obligatoire sauf pour EI / Entrepreneur individuel.</span>
            </label>
            <label class="grid gap-1">
              SIREN
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [formField]="seller.siren" inputmode="numeric" autocomplete="off" />
              @if (seller.siren().invalid()) { <span class="text-sm text-danger-ink">Le SIREN comporte exactement 9 chiffres.</span> }
            </label>
            <label class="grid gap-1">
              SIRET
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [formField]="seller.siret" inputmode="numeric" autocomplete="off" />
              @if (seller.siret().invalid()) { <span class="text-sm text-danger-ink">Le SIRET comporte 14 chiffres et commence par le SIREN.</span> }
            </label>
            <label class="grid gap-1">
              Numéro de TVA intracommunautaire
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [formField]="seller.vat_number" autocomplete="off" />
              <span class="text-xs text-text-muted">Obligatoire sauf franchise en base de TVA.</span>
            </label>
            <label class="grid gap-1">
              Immatriculation
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [formField]="seller.registration" />
            </label>
            <label class="grid gap-1">
              Téléphone public
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [formField]="seller.public_phone" autocomplete="off" />
            </label>
            <label class="grid gap-1">
              Directeur de la publication
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [formField]="seller.publication_director" />
            </label>
            <label class="grid gap-1 md:col-span-2">
              Adresse e-mail de contact
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" type="email" [formField]="seller.contact_email" autocomplete="email" />
              @if (seller.contact_email().invalid()) { <span class="text-sm text-danger-ink">Indiquez une adresse e-mail valide.</span> }
            </label>
          </fieldset>

          <fieldset class="grid gap-4 rounded-lg border border-line bg-surface p-4 md:grid-cols-2" [attr.disabled]="!canWrite() ? '' : null">
            <legend class="px-1 font-semibold">Siège social</legend>
            <label class="grid gap-1 md:col-span-2">
              Adresse (ligne 1)
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [formField]="seller.street_line1" autocomplete="address-line1" />
            </label>
            <label class="grid gap-1 md:col-span-2">
              Adresse (ligne 2, facultatif)
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [formField]="seller.street_line2" autocomplete="address-line2" />
            </label>
            <label class="grid gap-1">
              Code postal
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [formField]="seller.postcode" autocomplete="postal-code" />
            </label>
            <label class="grid gap-1">
              Ville
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [formField]="seller.city" autocomplete="address-level2" />
            </label>
            <label class="grid gap-1">
              Code pays (ISO 2)
              <input class="min-h-11 rounded-md border border-control bg-surface px-3 uppercase" [formField]="seller.country_code" autocomplete="country" />
            </label>
          </fieldset>

          <fieldset class="grid gap-4 rounded-lg border border-line bg-surface p-4 md:grid-cols-2" [attr.disabled]="!canWrite() ? '' : null">
            <legend class="px-1 font-semibold">Hébergeur</legend>
            <label class="grid gap-1 md:col-span-2">
              Nom de l’hébergeur
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [formField]="seller.hosting_provider" />
            </label>
            <label class="grid gap-1 md:col-span-2">
              Adresse de l’hébergeur
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [formField]="seller.hosting_address" />
            </label>
            <label class="grid gap-1">
              Téléphone de l’hébergeur
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [formField]="seller.hosting_phone" autocomplete="off" />
            </label>
          </fieldset>

          <fieldset class="grid gap-4 rounded-lg border border-line bg-surface p-4" [attr.disabled]="!canWrite() ? '' : null">
            <legend class="px-1 font-semibold">Données personnelles</legend>
            <label class="grid gap-1">
              Contact du délégué à la protection des données (facultatif)
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [formField]="seller.dpo_contact" autocomplete="off" />
            </label>
            <label class="grid gap-1">
              Destinataires des données
              <textarea class="min-h-20 rounded-md border border-control bg-surface p-3" rows="3" [formField]="seller.privacy_recipients"></textarea>
            </label>
            <label class="grid gap-1">
              Transferts hors Union européenne
              <textarea class="min-h-20 rounded-md border border-control bg-surface p-3" rows="3" [formField]="seller.privacy_transfers"></textarea>
            </label>
          </fieldset>

          @if (error()) { <p role="alert" class="text-danger-ink">{{ error() }}</p> }
          @if (message()) { <p role="status" class="text-done-ink" data-testid="legal-info-message">{{ message() }}</p> }
          @if (canWrite()) {
            <button mat-flat-button type="submit" [disabled]="busy()">Enregistrer les informations légales</button>
          } @else {
            <p class="text-sm text-text-muted">Votre rôle permet de consulter ces informations, pas de les modifier.</p>
          }
        </form>
      } @else {
        <p role="status">Chargement des informations légales…</p>
      }
    </section>
  `,
})
export class LegalInfoPageComponent {
  private readonly api = inject(GelyanAPIService);
  private readonly scope = inject(AdminScopeService);
  private readonly auth = inject(AdminAuthService);
  protected readonly canWrite = this.auth.canWriteConfig;
  protected readonly store = this.scope.activeStore;
  protected readonly info = getAdminLegalInfoResource(
    computed(() => {
      const store = this.store();
      return store ? { store_id: store.id } : undefined;
    }),
  );
  protected readonly draft = signal<Draft>({ ...EMPTY });
  protected readonly busy = signal(false);
  protected readonly error = signal('');
  protected readonly message = signal('');
  private loadedStore = '';
  protected readonly seller = form(this.draft, (value) => {
    required(value.legal_name);
    maxLength(value.legal_name, 200);
    required(value.contact_email);
    email(value.contact_email);
    maxLength(value.contact_email, 254);
    validate(value.siren, ({ value: current }) => {
      const siren = current().trim();
      return !siren || /^[0-9]{9}$/.test(siren) ? undefined : { kind: 'siren' };
    });
    validate(value.siret, ({ value: current }) => {
      const siret = current().trim();
      const siren = this.draft().siren.trim();
      return !siret || (/^[0-9]{14}$/.test(siret) && (!siren || siret.startsWith(siren))) ? undefined : { kind: 'siret' };
    });
    maxLength(value.legal_form, 200);
    maxLength(value.share_capital_display, 200);
    maxLength(value.registration, 200);
    maxLength(value.public_phone, 200);
    maxLength(value.publication_director, 200);
    maxLength(value.country_code, 2);
  }, {
    submission: {
      action: async () => {
        await this.save();
      },
      onInvalid: () => {
        this.error.set('Vérifiez les champs signalés avant d’enregistrer.');
      },
    },
  });

  constructor() {
    effect(() => {
      if (!this.info.hasValue()) return;
      const store = this.store();
      if (!store || this.loadedStore === store.id) return;
      this.loadedStore = store.id;
      this.draft.set(fromInfo(this.info.value()));
    });
  }

  protected async save(): Promise<void> {
    const store = this.store();
    if (!store || this.busy() || !this.canWrite()) return;
    this.error.set('');
    this.message.set('');
    const value = this.draft();
    if (!value.legal_name.trim() || !value.contact_email.trim()) {
      this.error.set('La raison sociale et l’adresse e-mail de contact sont obligatoires.');
      return;
    }
    const body: UpdateSellerInfoRequestDto = {
      store_id: store.id,
      legal_name: value.legal_name.trim(),
      legal_form: orNull(value.legal_form),
      share_capital_display: orNull(value.share_capital_display),
      siren: orNull(value.siren),
      siret: orNull(value.siret),
      vat_number: orNull(value.vat_number),
      registration: orNull(value.registration),
      public_phone: orNull(value.public_phone),
      publication_director: orNull(value.publication_director),
      contact_email: value.contact_email.trim(),
      street_line1: orNull(value.street_line1),
      street_line2: orNull(value.street_line2),
      postcode: orNull(value.postcode),
      city: orNull(value.city),
      country_code: orNull(value.country_code)?.toUpperCase() ?? null,
      hosting_provider: orNull(value.hosting_provider),
      hosting_address: orNull(value.hosting_address),
      hosting_phone: orNull(value.hosting_phone),
      dpo_contact: orNull(value.dpo_contact),
      privacy_recipients: orNull(value.privacy_recipients),
      privacy_transfers: orNull(value.privacy_transfers),
    };
    this.busy.set(true);
    try {
      const updated = await firstValueFrom(this.api.updateAdminLegalInfo(body));
      this.draft.set(fromInfo(updated));
      this.message.set('Informations légales enregistrées. Les blocs générés utilisent ces valeurs.');
      this.loadedStore = '';
      this.info.reload();
    } catch (error) {
      const fieldError = error instanceof HttpErrorResponse ? adminFieldError(error, 'legal_name')
        ?? adminFieldError(error, 'contact_email') ?? adminFieldError(error, 'siren')
        ?? adminFieldError(error, 'siret') ?? adminFieldError(error, 'country_code') : null;
      this.error.set(fieldError ?? 'Les informations légales n’ont pas pu être enregistrées. Vérifiez les champs saisis.');
    } finally {
      this.busy.set(false);
    }
  }
}

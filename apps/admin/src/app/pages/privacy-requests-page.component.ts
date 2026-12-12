import { Component, computed, inject, signal } from '@angular/core';
import { FormField, FormRoot, email, form, maxLength, required } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatCheckboxModule } from '@angular/material/checkbox';
import { Router, RouterLink } from '@angular/router';
import { GelyanAPIService, getPrivacyAccessResource, listPrivacyRequestsResource, type PrivacyIntakeStoreDto, type PrivacyRightDto } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { formatAdminDate, formatAdminDateTime } from '../core/admin-dates';
import { translateAdminApiError } from '../core/admin-error';
import {
  PRIVACY_ORIGIN_LABELS, PRIVACY_STATUS_LABELS, privacyIdentityLabel, privacyRightsLabel, privacyStatusLabel,
} from '../core/admin-status-labels';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';

const RIGHTS: { key: PrivacyRightDto; label: string }[] = [
  { key: 'access', label: 'Accès' },
  { key: 'portability', label: 'Portabilité' },
  { key: 'erasure', label: 'Effacement' },
];

@Component({
  selector: 'gelyan-admin-privacy-requests',
  imports: [MatButtonModule, MatCheckboxModule, RouterLink, FormRoot, FormField, AdminStatusBadgeComponent],
  template: `
    <section class="space-y-4" aria-labelledby="privacy-title">
      <div class="flex flex-wrap items-center justify-between gap-3">
        <h1 id="privacy-title" class="text-2xl font-semibold">Demandes RGPD</h1>
        @if (access.value()?.handler || access.value()?.can_manage_grants) {
          <a class="inline-flex min-h-11 items-center text-link underline" routerLink="/privacy/archive">Archive restreinte et conservation</a>
        }
      </div>
      @if (access.error()) {
        <p role="alert">Les droits d’accès n’ont pas pu être vérifiés. Rechargez la page.</p>
      } @else if (access.hasValue() && !access.value().handler) {
        <p role="status" data-testid="privacy-no-grant">
          Cette file est réservée aux personnes habilitées à traiter les demandes sur les données personnelles.
          @if (access.value().can_manage_grants) {
            Vous pouvez accorder cette habilitation depuis la page « Archive restreinte et conservation ».
          }
        </p>
      } @else if (access.hasValue()) {
        <div class="flex flex-wrap items-center gap-x-4 gap-y-2">
          <label class="flex items-center gap-2">
            Statut
            <select class="rounded-md border border-line bg-surface p-2" [value]="status()"
                    (change)="status.set($any($event.target).value); offset.set(0)">
              <option value="">Tous les statuts</option>
              @for (option of statuses; track option[0]) {
                <option [value]="option[0]">{{ option[1].label }}</option>
              }
            </select>
          </label>
          <mat-checkbox [checked]="openOnly()" (change)="openOnly.set($event.checked); offset.set(0)">En cours uniquement</mat-checkbox>
          <button mat-stroked-button type="button" (click)="toggleFiling()" [attr.aria-expanded]="filing()">
            Saisir une demande reçue par un autre canal
          </button>
        </div>

        @if (filing()) {
          <form class="space-y-3 rounded-lg border border-line bg-surface p-4" [formRoot]="assisted" aria-labelledby="assisted-title">
            <h2 id="assisted-title" class="font-semibold">Demande reçue par courrier, téléphone ou en boutique</h2>
            <p class="text-sm text-text-muted">L’identité reste à vérifier après la saisie : aucun lien n’est envoyé automatiquement.</p>
            @if (stores().length !== 1) {
              <label class="grid gap-1">Boutique
                <select class="rounded-md border border-line bg-surface p-2" [formField]="assisted.store">
                  <option value="">Choisir une boutique</option>
                  @for (store of stores(); track store.id) {
                    <option [value]="store.id">{{ store.name }}</option>
                  }
                </select>
              </label>
            }
            <fieldset class="flex flex-wrap gap-4">
              <legend class="mb-1">Demandes</legend>
              @for (right of rights; track right.key) {
                <label class="flex items-center gap-2"><input type="checkbox" [formField]="assisted[right.key]" /> {{ right.label }}</label>
              }
            </fieldset>
            <div class="grid gap-3 sm:grid-cols-2">
              <label class="grid gap-1">Prénom<input class="rounded-md border border-line p-2" [formField]="assisted.given_name" /></label>
              <label class="grid gap-1">Nom<input class="rounded-md border border-line p-2" [formField]="assisted.family_name" /></label>
            </div>
            <label class="grid gap-1">Adresse e-mail de réponse
              <input class="rounded-md border border-line p-2" type="email" [formField]="assisted.reply_email" /></label>
            <label class="grid gap-1">Numéros de commande (facultatif)
              <input class="rounded-md border border-line p-2" [formField]="assisted.order_references" /></label>
            <label class="grid gap-1">Précisions (facultatif)
              <textarea class="rounded-md border border-line p-2" rows="3" [formField]="assisted.details"></textarea></label>
            @if (fileError()) { <p role="alert">{{ fileError() }}</p> }
            <button mat-flat-button type="submit" [disabled]="busy()">Enregistrer la demande</button>
          </form>
        }

        @if (queue.error()) {
          <p role="alert">La file des demandes est indisponible.</p>
          <button mat-button type="button" (click)="queue.reload()">Réessayer</button>
        } @else if (queue.hasValue()) {
          @if (queue.value().length) {
            <ul class="divide-y divide-line rounded-lg border border-line bg-surface">
              @for (item of queue.value(); track item.id) {
                <li class="grid gap-2 p-4 sm:grid-cols-[minmax(0,2fr)_1fr_1fr]">
                  <div class="min-w-0">
                    <a class="inline-flex min-h-11 items-center font-semibold text-link underline" [routerLink]="['/privacy', item.id]">
                      {{ rightsLabel(item.rights) }} · reçue le {{ dateTime(item.received_at) }}
                    </a>
                    <p class="break-all text-sm text-text-muted">{{ item.masked_email ?? 'Coordonnées supprimées' }} · {{ originLabels[item.origin] ?? 'Autre canal' }}</p>
                  </div>
                  <div class="flex flex-wrap items-start gap-2">
                    <gelyan-admin-status-badge [label]="statusLabel(item.status).label" [family]="statusLabel(item.status).family" />
                    @if (item.status === 'verified') {
                      <gelyan-admin-status-badge [label]="identityLabel(item.identity_status).label" [family]="identityLabel(item.identity_status).family" />
                    }
                  </div>
                  <div>
                    <p [class.font-semibold]="item.overdue">
                      @if (item.overdue) { En retard · }
                      Réponse avant le {{ date(item.due_at) }}@if (item.extended) { (délai prolongé)}
                    </p>
                  </div>
                </li>
              }
            </ul>
          } @else {
            <p role="status">Aucune demande pour ces filtres.</p>
          }
          <div class="flex gap-2">
            @if (offset() > 0) {
              <button mat-button type="button" (click)="offset.update(value => value - 50)">Page précédente</button>
            }
            @if (queue.value().length === 50) {
              <button mat-button type="button" (click)="offset.update(value => value + 50)">Page suivante</button>
            }
          </div>
        } @else {
          <p role="status">Chargement des demandes…</p>
        }
      } @else {
        <p role="status">Vérification des droits d’accès…</p>
      }
    </section>
  `,
})
export class PrivacyRequestsPageComponent {
  private readonly api = inject(GelyanAPIService);
  private readonly router = inject(Router);
  protected readonly access = getPrivacyAccessResource();
  protected readonly stores = signal<PrivacyIntakeStoreDto[]>([]);
  protected readonly status = signal('');
  protected readonly openOnly = signal(true);
  protected readonly offset = signal(0);
  protected readonly filing = signal(false);
  protected readonly busy = signal(false);
  protected readonly fileError = signal('');
  protected readonly statuses = Object.entries(PRIVACY_STATUS_LABELS);
  protected readonly originLabels = PRIVACY_ORIGIN_LABELS;
  protected readonly rights = RIGHTS;
  protected readonly statusLabel = privacyStatusLabel;
  protected readonly identityLabel = privacyIdentityLabel;
  protected readonly rightsLabel = privacyRightsLabel;
  protected readonly date = formatAdminDate;
  protected readonly dateTime = formatAdminDateTime;
  private readonly params = computed(() => this.access.value()?.handler
    ? { status: this.status() || undefined, open_only: this.openOnly(), offset: this.offset() }
    : undefined);
  protected readonly queue = listPrivacyRequestsResource(this.params);

  protected readonly draft = signal({
    access: false, portability: false, erasure: false,
    given_name: '', family_name: '', reply_email: '', order_references: '', details: '', store: '',
  });
  protected readonly assisted = form(this.draft, (path) => {
    required(path.given_name);
    required(path.family_name);
    required(path.reply_email);
    email(path.reply_email);
    maxLength(path.given_name, 100);
    maxLength(path.family_name, 100);
    maxLength(path.order_references, 500);
    maxLength(path.details, 2000);
  }, {
    submission: {
      action: async () => this.file(),
      onInvalid: () => this.fileError.set('Renseignez le nom, le prénom et une adresse e-mail valide.'),
    },
  });

  protected async toggleFiling() {
    this.filing.update(open => !open);
    if (!this.filing()) return;
    this.fileError.set('');
    try {
      this.stores.set(await firstValueFrom(this.api.listPrivacyIntakeStores()));
    } catch (error) {
      this.fileError.set(translateAdminApiError(error, 'Les boutiques autorisées sont indisponibles.'));
    }
  }

  private async file() {
    const draft = this.draft();
    const rights = RIGHTS.map(r => r.key).filter(key => draft[key]);
    if (!rights.length) {
      this.fileError.set('Choisissez au moins une demande.');
      return;
    }
    const stores = this.stores();
    const store = stores.length === 1 ? stores[0].id : draft.store;
    if (!store) {
      this.fileError.set('Choisissez la boutique de la demande.');
      return;
    }
    this.busy.set(true);
    this.fileError.set('');
    try {
      const created = await firstValueFrom(this.api.fileAssistedPrivacyRequest({
        rights, given_name: draft.given_name, family_name: draft.family_name, reply_email: draft.reply_email,
        order_references: draft.order_references.trim() || null, details: draft.details.trim() || null,
      }, { store_id: store }));
      await this.router.navigate(['/privacy', created.id]);
    } catch (error) {
      this.fileError.set(translateAdminApiError(error, 'La demande n’a pas pu être enregistrée.'));
    } finally {
      this.busy.set(false);
    }
  }
}

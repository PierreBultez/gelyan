import { Component, computed, inject, output, signal } from '@angular/core';
import { FormField, FormRoot, form, maxLength } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { RouterLink } from '@angular/router';
import {
  GelyanAPIService, getDisposalHealthResource, getPrivacyAccessResource, listPrivacyGrantsResource,
  listAdminScopesResource, listPrivacyHoldsResource, listRetentionPoliciesResource, type RetentionPolicyDto,
} from '@gelyan/sdk-angular';
import { type Observable, firstValueFrom } from 'rxjs';

import { formatAdminDate, formatAdminDateTime } from '../core/admin-dates';
import { translateAdminApiError } from '../core/admin-error';
import {
  ARCHIVE_EXCEPTION_PURPOSE_LABELS, DISPOSAL_HEALTH_LABELS, PRIVACY_RECORD_TYPE_LABELS, RETENTION_CASE_LABELS,
} from '../core/admin-status-labels';
import { ConfirmActionService } from '../core/confirm-action.service';

interface ArchivedOrder {
  id: string; order_number: string; placed_at: string; restricted_at?: string | null; anonymized_at?: string | null;
  retention_until: string; customer_email?: string | null; customer_first_name?: string | null;
  customer_last_name?: string | null; grand_total_display?: string;
  documents?: { id: string; kind: string; number: string; retention_until: string; anonymized_at?: string | null }[];
  exceptions?: { id: string; purpose: string; reason: string; ends_at: string; closed_at?: string | null }[];
  holds?: { id: string; reason: string; review_at: string }[];
}

abstract class ArchiveSection {
  protected readonly api = inject(GelyanAPIService);
  protected readonly confirm = inject(ConfirmActionService);
  protected readonly busy = signal(false);
  protected readonly error = signal('');
  protected readonly message = signal('');
  protected readonly date = formatAdminDate;
  protected readonly dateTime = formatAdminDateTime;

  protected fail(text: string) {
    this.error.set(text);
    this.message.set('');
  }

  protected async run<T>(action: () => Observable<T>, success: string): Promise<T | null> {
    if (this.busy()) return null;
    this.busy.set(true);
    this.error.set('');
    this.message.set('');
    try {
      const result = await firstValueFrom(action());
      if (success) this.message.set(success);
      return result;
    } catch (error) {
      this.error.set(translateAdminApiError(error, 'L’action a échoué ou aucune commande archivée ne correspond.'));
      return null;
    } finally {
      this.busy.set(false);
    }
  }
}

@Component({
  selector: 'gelyan-admin-privacy-archive-tools',
  imports: [MatButtonModule, FormRoot, FormField],
  template: `
    <div class="space-y-4">
      @if (message()) { <p role="status">{{ message() }}</p> }
      @if (error()) { <p role="alert">{{ error() }}</p> }

        <section class="space-y-3 rounded-lg border border-line bg-surface p-4" aria-labelledby="lookup-title">
          <h2 id="lookup-title" class="font-semibold">Consulter une commande archivée</h2>
          <p class="text-sm text-text-muted">Chaque lecture est consignée avec sa finalité.</p>
          <form class="grid gap-3 sm:grid-cols-[1fr_2fr_auto] sm:items-end" [formRoot]="lookupForm">
            <label class="grid gap-1">Numéro de commande<input class="rounded-md border border-line p-2" [formField]="lookupForm.order_number" /></label>
            <label class="grid gap-1">Canal
              <select class="rounded-md border border-line bg-surface p-2" [formField]="lookupForm.channel">
                <option value="">Tous les canaux habilités</option>
                @for (channel of scopes.value()?.channels ?? []; track channel.id) {
                  <option [value]="channel.id">{{ channel.name }}</option>
                }
              </select>
            </label>
            <label class="grid gap-1">Finalité de la consultation<input class="rounded-md border border-line p-2" [formField]="lookupForm.purpose" /></label>
            <button mat-flat-button type="submit" [disabled]="busy()">Consulter</button>
          </form>
          @if (archived(); as record) {
            <dl class="grid gap-2 sm:grid-cols-2" data-testid="archive-record">
              <div><dt class="text-text-muted">Commande</dt><dd>{{ record.order_number }}</dd></div>
              <div><dt class="text-text-muted">Passée le</dt><dd>{{ dateTime(record.placed_at) }}</dd></div>
              <div><dt class="text-text-muted">Client</dt><dd class="break-words">{{ record.customer_first_name }} {{ record.customer_last_name }}</dd></div>
              <div><dt class="text-text-muted">Montant</dt><dd>{{ record.grand_total_display ?? '—' }}</dd></div>
              <div><dt class="text-text-muted">Conservée jusqu’au</dt><dd>{{ date(record.retention_until) }}</dd></div>
              <div><dt class="text-text-muted">État</dt><dd>{{ record.anonymized_at ? 'Anonymisée' : 'Archive restreinte' }}</dd></div>
            </dl>
            @for (document of record.documents ?? []; track document.id) {
              <p class="flex flex-wrap items-center gap-2">
                {{ typeLabels[document.kind] }} {{ document.number }} · {{ date(document.retention_until) }}
                @if (!document.anonymized_at) {
                  <button mat-button type="button" [disabled]="busy()" (click)="downloadDocument(document)">
                    Télécharger le PDF Factur-X
                  </button>
                }
              </p>
            }
            @for (x of record.exceptions ?? []; track x.id) {
              @if (!x.closed_at) {
                <p class="flex flex-wrap items-center gap-2">Accès temporaire « {{ purposeLabels[x.purpose] }} » jusqu’au {{ date(x.ends_at) }}
                  <button mat-button type="button" (click)="closeException(x.id)">Fermer l’accès</button></p>
              }
            }
            <form class="grid gap-3 sm:grid-cols-[1fr_2fr_8rem_auto] sm:items-end" [formRoot]="exceptionForm" aria-label="Ouvrir un accès temporaire">
              <label class="grid gap-1">Finalité
                <select class="rounded-md border border-line bg-surface p-2" [formField]="exceptionForm.purpose">
                  @for (option of purposeOptions; track option[0]) { <option [value]="option[0]">{{ option[1] }}</option> }
                </select></label>
              <label class="grid gap-1">Motif<input class="rounded-md border border-line p-2" [formField]="exceptionForm.reason" /></label>
              <label class="grid gap-1">Jours<input class="rounded-md border border-line p-2" type="number" [formField]="exceptionForm.days" /></label>
              <button mat-stroked-button type="submit" [disabled]="busy()">Ouvrir un accès temporaire</button>
            </form>
          }
        </section>

        <section class="space-y-3 rounded-lg border border-line bg-surface p-4" aria-labelledby="health-title">
          <h2 id="health-title" class="font-semibold">Purge et anonymisation</h2>
          @if (health.hasValue()) {
            <dl class="grid gap-2 sm:grid-cols-3">
              @for (line of healthLines(); track line[0]) {
                <div><dt class="text-text-muted">{{ line[0] }}</dt><dd class="font-semibold">{{ line[1] }}</dd></div>
              }
            </dl>
          } @else if (health.error()) {
            <p role="alert">Indicateurs indisponibles.</p>
          }
        </section>

        <section class="space-y-3 rounded-lg border border-line bg-surface p-4" aria-labelledby="holds-title">
          <h2 id="holds-title" class="font-semibold">Gels de suppression</h2>
          @if (holds.value()?.length) {
            <ul class="divide-y divide-line">
              @for (hold of holds.value(); track hold.id) {
                <li class="flex flex-wrap items-center justify-between gap-2 py-2">
                  <div>
                    <p>{{ typeLabels[hold.target_type] ?? 'Donnée' }} · à réexaminer le {{ date(hold.review_at) }}@if (hold.review_due) { · <strong>réexamen dû</strong>}</p>
                    <p class="whitespace-pre-wrap break-words text-sm">{{ hold.reason }}</p>
                  </div>
                  <button mat-button type="button" (click)="releaseHold(hold.id)">Lever le gel</button>
                </li>
              }
            </ul>
          } @else {
            <p>Aucun gel actif.</p>
          }
          @if (archived(); as record) {
            <form class="grid gap-3 sm:grid-cols-[2fr_8rem_auto] sm:items-end" [formRoot]="holdForm" aria-label="Geler la commande consultée">
              <label class="grid gap-1">Motif du gel de la commande {{ record.order_number }}<input class="rounded-md border border-line p-2" [formField]="holdForm.reason" /></label>
              <label class="grid gap-1">Réexamen (jours)<input class="rounded-md border border-line p-2" type="number" [formField]="holdForm.days" /></label>
              <button mat-stroked-button type="submit" [disabled]="busy()">Geler</button>
            </form>
          }
        </section>

        <section class="space-y-3 rounded-lg border border-line bg-surface p-4" aria-labelledby="policies-title">
          <h2 id="policies-title" class="font-semibold">Durées de conservation des dossiers</h2>
          <ul class="divide-y divide-line">
            @for (policy of policies.value() ?? []; track policy.case_type) {
              <li class="grid gap-2 py-2 sm:grid-cols-[2fr_1fr_auto] sm:items-center">
                <div>
                  <p class="font-semibold">{{ caseLabels[policy.case_type] ?? 'Dossier' }}</p>
                  <p class="text-sm">{{ policy.justification }}</p>
                </div>
                <p>{{ policy.retention_days }} jours</p>
                <button mat-button type="button" (click)="editPolicy(policy)">Modifier</button>
              </li>
            }
          </ul>
          @if (editing(); as policy) {
            <form class="grid gap-3 sm:grid-cols-[8rem_2fr_auto] sm:items-end" [formRoot]="policyForm" aria-label="Modifier la durée">
              <label class="grid gap-1">Jours (30 à 3650)<input class="rounded-md border border-line p-2" type="number" [formField]="policyForm.days" /></label>
              <label class="grid gap-1">Justification<input class="rounded-md border border-line p-2" [formField]="policyForm.reason" /></label>
              <button mat-flat-button type="submit" [disabled]="busy()">Enregistrer</button>
            </form>
          }
        </section>
    </div>
  `,
})
export class PrivacyArchiveToolsComponent extends ArchiveSection {
  protected readonly health = getDisposalHealthResource();
  protected readonly holds = listPrivacyHoldsResource();
  protected readonly policies = listRetentionPoliciesResource();
  protected readonly archived = signal<ArchivedOrder | null>(null);
  protected readonly scopes = listAdminScopesResource();
  protected readonly editing = signal<RetentionPolicyDto | null>(null);
  protected readonly purposeLabels = ARCHIVE_EXCEPTION_PURPOSE_LABELS;
  protected readonly purposeOptions = Object.entries(ARCHIVE_EXCEPTION_PURPOSE_LABELS);
  protected readonly typeLabels = PRIVACY_RECORD_TYPE_LABELS;
  protected readonly caseLabels = RETENTION_CASE_LABELS;
  protected readonly healthLines = computed(() => {
    const counts = (this.health.hasValue() ? this.health.value().counts : {}) as Record<string, number>;
    return Object.entries(DISPOSAL_HEALTH_LABELS).map(([key, label]) => [label, counts[key] ?? 0] as const);
  });

  protected readonly lookupModel = signal({ order_number: '', purpose: '', channel: '' });
  private readonly lastLookupPurpose = signal('');
  protected readonly lookupForm = form(this.lookupModel, (p) => { maxLength(p.order_number, 100); maxLength(p.purpose, 2000); },
    { submission: { action: async () => this.lookup() } });
  protected readonly exceptionModel = signal({ purpose: 'dispute', reason: '', days: 14 });
  protected readonly exceptionForm = form(this.exceptionModel, (p) => { maxLength(p.reason, 2000); },
    { submission: { action: async () => this.openException() } });
  protected readonly holdModel = signal({ reason: '', days: 90 });
  protected readonly holdForm = form(this.holdModel, (p) => { maxLength(p.reason, 2000); },
    { submission: { action: async () => this.placeHold() } });
  protected readonly policyModel = signal({ days: 0, reason: '' });
  protected readonly policyForm = form(this.policyModel, (p) => { maxLength(p.reason, 2000); },
    { submission: { action: async () => this.savePolicy() } });

  private async lookup() {
    const { order_number, purpose, channel } = this.lookupModel();
    if (!order_number.trim() || !purpose.trim()) return this.fail('Indiquez le numéro de commande et la finalité.');
    this.archived.set(null);
    const record = await this.run(() => this.api.readArchivedOrder({ order_number, purpose, channel_id: channel || null }), '');
    if (record) {
      this.lastLookupPurpose.set(purpose);
      this.archived.set(record.record as unknown as ArchivedOrder);
    }
  }

  protected async downloadDocument(document: NonNullable<ArchivedOrder['documents']>[number]) {
    const pdf = await this.run(() => this.api.downloadArchivedAccountingPdf(document.kind, document.id,
      { purpose: this.lastLookupPurpose() }), 'Téléchargement lancé.');
    if (!pdf) return;
    const url = URL.createObjectURL(pdf);
    const link = window.document.createElement('a');
    link.href = url;
    link.download = `${document.number}.pdf`;
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 0);
  }

  private async openException() {
    const order = this.archived();
    const { purpose, reason, days } = this.exceptionModel();
    if (!order || !reason.trim()) return this.fail('Indiquez le motif de l’accès temporaire.');
    if (await this.run(() => this.api.openArchiveException(order.id, { purpose, reason, days: Number(days) }),
      'Accès temporaire ouvert.')) {
      this.archived.set(null);
      this.health.reload();
    }
  }

  protected async closeException(id: string) {
    await this.run(() => this.api.closeArchiveException(id, { reason: 'Finalité close' }), 'Accès temporaire fermé.');
    this.archived.set(null);
    this.health.reload();
  }

  private async placeHold() {
    const order = this.archived();
    const { reason, days } = this.holdModel();
    if (!order || !reason.trim()) return this.fail('Indiquez le motif du gel.');
    if (await this.run(() => this.api.placePrivacyHold({ target_type: 'order', target_id: order.id, reason, review_in_days: Number(days) }),
      'Gel posé.')) {
      this.holds.reload();
      this.health.reload();
    }
  }

  protected async releaseHold(id: string) {
    const ok = await this.confirm.confirm({
      title: 'Lever ce gel ?', message: 'La suppression ou l’anonymisation reprendra à sa date normale.',
      confirmLabel: 'Lever le gel',
    });
    if (!ok) return;
    await this.run(() => this.api.releasePrivacyHold(id, { reason: 'Motif du gel levé' }), 'Gel levé.');
    this.holds.reload();
    this.health.reload();
  }

  protected editPolicy(policy: RetentionPolicyDto) {
    this.editing.set(policy);
    this.policyModel.set({ days: policy.retention_days, reason: policy.justification });
  }

  private async savePolicy() {
    const policy = this.editing();
    const { days, reason } = this.policyModel();
    if (!policy || !reason.trim()) return this.fail('Indiquez la justification.');
    await this.run(() => this.api.updateRetentionPolicy(policy.case_type, { retention_days: Number(days), justification: reason }),
      'Durée enregistrée.');
    this.editing.set(null);
    this.policies.reload();
  }
}

@Component({
  selector: 'gelyan-admin-privacy-grants',
  imports: [MatButtonModule, FormRoot, FormField],
  template: `
    <div class="space-y-4">
      @if (message()) { <p role="status">{{ message() }}</p> }
      @if (error()) { <p role="alert">{{ error() }}</p> }

        <section class="space-y-3 rounded-lg border border-line bg-surface p-4" aria-labelledby="grants-title">
          <h2 id="grants-title" class="font-semibold">Habilitations RGPD</h2>
          <ul class="divide-y divide-line">
            @for (grant of grants.value() ?? []; track grant.id) {
              <li class="flex flex-wrap items-center justify-between gap-2 py-2">
                <div>
                  <p class="font-semibold">{{ grant.admin_name }} · {{ grant.admin_email }}</p>
                  <p class="text-sm">{{ grant.channel_name ?? 'Toutes les boutiques' }} · accordée le {{ date(grant.granted_at) }} par {{ grant.granted_by_name }} · {{ grant.reason }}</p>
                </div>
                <button mat-button type="button" (click)="revoke(grant.id)">Retirer</button>
              </li>
            }
          </ul>
          <form class="grid gap-3 sm:grid-cols-[1fr_2fr_auto] sm:items-end" [formRoot]="grantForm" aria-label="Accorder une habilitation">
            <label class="grid gap-1">Adresse e-mail du compte Admin<input class="rounded-md border border-line p-2" type="email" [formField]="grantForm.email" /></label>
            <label class="grid gap-1">Périmètre de l’habilitation
              <select class="rounded-md border border-line bg-surface p-2" [formField]="grantForm.channel">
                <option value="">Choisir le périmètre</option>
                @for (channel of scopes.value()?.channels ?? []; track channel.id) {
                  <option [value]="channel.id">{{ channel.name }}</option>
                }
                <option value="global">Tous les canaux</option>
              </select>
            </label>
            <label class="grid gap-1">Motif<input class="rounded-md border border-line p-2" [formField]="grantForm.reason" /></label>
            <button mat-flat-button type="submit" [disabled]="busy()">Accorder</button>
          </form>
        </section>
    </div>
  `,
})
export class PrivacyGrantsComponent extends ArchiveSection {
  readonly changed = output<void>();
  protected readonly grants = listPrivacyGrantsResource();
  protected readonly scopes = listAdminScopesResource();
  protected readonly grantModel = signal({ email: '', reason: '', channel: '' });
  protected readonly grantForm = form(this.grantModel, (p) => { maxLength(p.reason, 1000); },
    { submission: { action: async () => this.grant() } });

  private async grant() {
    const { email, reason, channel } = this.grantModel();
    if (!email.trim() || !reason.trim() || !channel) return this.fail('Indiquez l’adresse, le périmètre et le motif.');
    if (await this.run(() => this.api.createPrivacyGrant({
      admin_email: email, reason, channel_id: channel === 'global' ? null : channel,
    }), 'Habilitation accordée.')) {
      this.grantModel.set({ email: '', reason: '', channel: '' });
      this.grants.reload();
      this.changed.emit();
    }
  }

  protected async revoke(id: string) {
    const ok = await this.confirm.confirm({
      title: 'Retirer cette habilitation ?', message: 'La personne n’aura plus accès aux demandes ni à l’archive restreinte.',
      confirmLabel: 'Retirer', destructive: true,
    });
    if (!ok) return;
    await this.run(() => this.api.revokePrivacyGrant(id), 'Habilitation retirée.');
    this.grants.reload();
    this.changed.emit();
  }
}

@Component({
  selector: 'gelyan-admin-privacy-archive',
  imports: [RouterLink, PrivacyArchiveToolsComponent, PrivacyGrantsComponent],
  template: `
    <section class="space-y-4" aria-labelledby="archive-title">
      <a class="inline-flex min-h-11 items-center text-link underline" routerLink="/privacy">Demandes RGPD</a>
      <h1 id="archive-title" class="text-2xl font-semibold">Archive restreinte et conservation</h1>
      @if (access.error()) {
        <p role="alert">Les droits d’accès n’ont pas pu être vérifiés. Rechargez la page.</p>
      } @else if (access.hasValue()) {
        @if (access.value().handler) {
          <gelyan-admin-privacy-archive-tools />
        } @else if (!access.value().can_manage_grants) {
          <p role="status">Page réservée aux personnes habilitées à traiter les données personnelles.</p>
        }
        @if (access.value().can_manage_grants) {
          <gelyan-admin-privacy-grants (changed)="access.reload()" />
        }
      } @else {
        <p role="status">Vérification des droits d’accès…</p>
      }
    </section>
  `,
})
export class PrivacyArchivePageComponent {
  protected readonly access = getPrivacyAccessResource();
}

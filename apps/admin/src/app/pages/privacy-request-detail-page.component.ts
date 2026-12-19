import { Component, computed, inject, input, signal } from '@angular/core';
import { FormField, FormRoot, form, maxLength } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { RouterLink } from '@angular/router';
import { GelyanAPIService, getPrivacyRequestResource, type PrivacyMessageDto, type PrivacyRecordDto } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { formatAdminDate, formatAdminDateTime, parisInstant, parisInstants } from '../core/admin-dates';
import { translateAdminApiError } from '../core/admin-error';
import {
  ARCHIVE_EXCEPTION_PURPOSE_LABELS, PRIVACY_BASIS_LABELS, PRIVACY_EXPORT_SCOPE_LABELS, PRIVACY_MESSAGE_LABELS,
  PRIVACY_NOTICE_LABELS, PRIVACY_ORIGIN_LABELS, PRIVACY_OUTCOME_LABELS, PRIVACY_RECORD_TYPE_LABELS,
  RECEIPT_CHANNEL_LABELS, RETENTION_GROUND_LABELS, mailStateLabel, mailTemplateLabel, privacyAuditLabel, privacyDecisionLabel, privacyIdentityLabel,
  privacyRightsLabel, privacyStatusLabel,
} from '../core/admin-status-labels';
import { ConfirmActionService } from '../core/confirm-action.service';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';

type Mode = 'verify' | 'verifyReply' | 'decide' | 'link' | 'extend' | 'handoff' | 'notice' | 'close';

interface RetentionItem {
  order_number?: string; number?: string; case_reference?: string; kind?: string;
  retained_until?: string; ends_at?: string; ground?: string; purpose?: string; state?: string;
}

const ERASURE_LABELS: Readonly<Record<string, string>> = {
  accounts: 'Comptes effacés',
  addresses: 'Adresses supprimées',
  carts: 'Paniers supprimés',
  sessions_revoked: 'Sessions fermées',
};

@Component({
  selector: 'gelyan-admin-privacy-request-detail',
  imports: [RouterLink, MatButtonModule, FormRoot, FormField, AdminAlertComponent, AdminStatusBadgeComponent],
  template: `
    <section class="space-y-4" aria-labelledby="privacy-detail-title">
      <a class="inline-flex min-h-11 items-center text-link underline" routerLink="/privacy">Demandes RGPD</a>
      <h1 id="privacy-detail-title" class="text-2xl font-semibold">Demande sur les données personnelles</h1>
      @if (resource.error()) {
        <p role="alert">Cette fiche est indisponible ou réservée aux personnes habilitées.</p>
      } @else if (request(); as current) {
        @let summary = current.summary;
        <div class="flex flex-wrap items-center gap-2">
          <gelyan-admin-status-badge [label]="statusLabel(summary.status).label" [family]="statusLabel(summary.status).family" />
          @if (summary.status === 'verified') {
            <gelyan-admin-status-badge [label]="identityLabel(summary.identity_status).label" [family]="identityLabel(summary.identity_status).family" />
          }
          @if (summary.overdue) { <gelyan-admin-status-badge label="En retard" family="danger" /> }
        </div>
        @if (message()) { <p role="status">{{ message() }}</p> }
        @if (error()) { <p role="alert" data-testid="privacy-action-error">{{ error() }}</p> }

        <section class="space-y-2 rounded-lg border border-line bg-surface p-4" aria-labelledby="summary-title">
          <h2 id="summary-title" class="font-semibold">Demande</h2>
          <dl class="grid gap-2 sm:grid-cols-2">
            <div><dt class="text-text-muted">Demandes</dt><dd>{{ rightsLabel(summary.rights) }}</dd></div>
            <div><dt class="text-text-muted">Canal</dt><dd>{{ originLabels[summary.origin] ?? 'Autre canal' }}</dd></div>
            <div><dt class="text-text-muted">Personne</dt><dd class="break-words">{{ current.given_name ?? '—' }} {{ current.family_name ?? '' }}</dd></div>
            <div><dt class="text-text-muted">Adresse de réponse</dt><dd class="break-all">{{ current.reply_email ?? 'Supprimée' }}</dd></div>
            <div><dt class="text-text-muted">Reçue le</dt><dd>{{ dateTime(summary.received_at) }}</dd></div>
            <div><dt class="text-text-muted">Réponse avant le</dt><dd>{{ date(summary.due_at) }}@if (current.extension_notice_refused || current.extension_notice_pending) { · prolongation sans effet pour l’instant} @else if (summary.extended) { · délai prolongé}</dd></div>
            @if (current.order_references) {
              <div><dt class="text-text-muted">Commandes citées</dt><dd class="break-words">{{ current.order_references }}</dd></div>
            }
            @if (current.details) {
              <div class="sm:col-span-2"><dt class="text-text-muted">Précisions</dt><dd class="whitespace-pre-wrap break-words">{{ current.details }}</dd></div>
            }
            @if (current.verified_at) {
              <div class="sm:col-span-2"><dt class="text-text-muted">Identité</dt>
                <dd>{{ current.verification_method === 'assisted' ? 'Vérifiée par l’équipe' : 'Confirmée par lien e-mail' }} le {{ dateTime(current.verified_at) }}
                  @if (current.verification_evidence) { <span class="block whitespace-pre-wrap break-words text-sm">{{ current.verification_evidence }}</span> }
                </dd></div>
            }
            @if (current.extension_reason) {
              <div class="sm:col-span-2"><dt class="text-text-muted">Motif de prolongation</dt><dd class="whitespace-pre-wrap break-words">{{ current.extension_reason }}</dd></div>
            }
            @if (current.outcome_reason) {
              <div class="sm:col-span-2"><dt class="text-text-muted">Réponse</dt><dd class="whitespace-pre-wrap break-words">{{ current.outcome_reason }}</dd></div>
            }
          </dl>
        </section>

        @if (open()) {
          <section class="space-y-3 rounded-lg border border-line bg-surface p-4" aria-labelledby="actions-title">
            <h2 id="actions-title" class="font-semibold">Actions</h2>
            @if (current.extension_notice_refused) {
              <gelyan-admin-alert family="danger" title="L’avis de prolongation n’a pas été remis avec certitude" data-testid="extension-refused">
                Le délai initial s’applique tant que la personne n’est pas informée. Prévenez-la par un autre moyen
                avant ce délai, puis consignez la remise.
              </gelyan-admin-alert>
            } @else if (current.extension_notice_pending) {
              <gelyan-admin-alert family="info" title="L’avis de prolongation est en cours de remise" data-testid="extension-pending">
                Le délai initial s’applique jusqu’à la confirmation de sa livraison. Si elle tarde, prévenez la personne
                par un autre moyen et consignez la remise.
              </gelyan-admin-alert>
            }
            <div class="flex flex-wrap gap-2">
              @if (summary.status === 'received') {
                <button mat-stroked-button type="button" [disabled]="busy()" (click)="resend()">Renvoyer le lien de confirmation</button>
                <button mat-stroked-button type="button" (click)="choose('verify')">Vérifier l’identité par un autre moyen</button>
              }
              @if (summary.status === 'verified') {
                @if (!current.reply_verified) {
                  <button mat-stroked-button type="button" (click)="choose('verifyReply')">Vérifier l’adresse de remise</button>
                }
                <button mat-stroked-button type="button" (click)="choose('link')">Rattacher une donnée</button>
                @if (wantsExport() && current.reply_verified && !liveExport()) {
                  <button mat-stroked-button type="button" [disabled]="busy() || summary.erasure_executed" (click)="prepareExport()">Préparer l’export</button>
                }
                @if (summary.rights.includes('erasure')) {
                  @if (!summary.erasure_executed) {
                    <button mat-stroked-button type="button" [disabled]="busy()" (click)="erase()">Exécuter l’effacement</button>
                  } @else {
                    <button mat-stroked-button type="button" [disabled]="busy()" data-testid="privacy-erasure-retry" (click)="retryErasureFiles()">Relancer la suppression des fichiers</button>
                  }
                }
                <button mat-stroked-button type="button" (click)="choose('notice')">Consigner le suivi d’un destinataire</button>
              }
              @if (current.extension_notice_refused || current.extension_notice_pending) {
                <button mat-stroked-button type="button" (click)="choose('handoff')">Consigner la remise de l’avis</button>
              }
              @if (!summary.extended) {
                <button mat-stroked-button type="button" (click)="choose('extend')">Prolonger le délai</button>
              }
              <button mat-flat-button type="button" (click)="choose('close')">Clôturer et répondre</button>
            </div>
            @if (mode(); as current) {
              <form class="space-y-3" [formRoot]="fields" aria-label="Détails de l’action">
                @switch (current) {
                  @case ('verify') {
                    <label class="grid gap-1">Comment l’identité a-t-elle été vérifiée ?
                      <textarea class="rounded-md border border-line p-2" rows="3" [formField]="fields.text"></textarea></label>
                  }
                  @case ('verifyReply') {
                    <label class="grid gap-1">Comment la personne a-t-elle prouvé qu’elle contrôle l’adresse de remise ?
                      <textarea class="rounded-md border border-line p-2" rows="3" [formField]="fields.text"></textarea></label>
                  }
                  @case ('decide') {
                    <p>{{ decisionTarget()?.include ? 'Inclure' : 'Exclure' }} : {{ recordLabel(decisionTarget()?.record) }}</p>
                    <label class="grid gap-1">Justification
                      <textarea class="rounded-md border border-line p-2" rows="2" [formField]="fields.text"></textarea></label>
                  }
                  @case ('link') {
                    <label class="grid gap-1">Type
                      <select class="rounded-md border border-line bg-surface p-2" [formField]="fields.choice">
                        <option value="order">Commande (numéro)</option>
                        <option value="customer">Compte client (adresse e-mail)</option>
                        <option value="withdrawal">Dossier de rétractation (référence)</option>
                        <option value="cart">Panier invité (référence)</option>
                        <option value="invoice">Facture (numéro)</option>
                        <option value="credit_memo">Avoir (numéro)</option>
                      </select></label>
                    <label class="grid gap-1">Référence<input class="rounded-md border border-line p-2" [formField]="fields.reference" /></label>
                    <label class="grid gap-1">Justification
                      <textarea class="rounded-md border border-line p-2" rows="2" [formField]="fields.text"></textarea></label>
                  }
                  @case ('extend') {
                    <p class="text-sm text-text-muted">Possible une seule fois, pendant le premier mois, de deux mois au plus. La personne est informée par e-mail.</p>
                    <label class="grid gap-1">Durée
                      <select class="rounded-md border border-line bg-surface p-2" [formField]="fields.choice">
                        <option value="1">1 mois</option><option value="2">2 mois</option>
                      </select></label>
                    <label class="grid gap-1">Motif (complexité ou nombre de demandes)
                      <textarea class="rounded-md border border-line p-2" rows="3" [formField]="fields.text"></textarea></label>
                  }
                  @case ('handoff') {
                    <label class="grid gap-1">Moyen de remise
                      <select class="rounded-md border border-line bg-surface p-2" [formField]="fields.choice">
                        @for (option of channelOptions; track option[0]) { <option [value]="option[0]">{{ option[1] }}</option> }
                      </select></label>
                    <label class="grid gap-1">Date et heure réelles de la remise (heure de Paris)
                      <input type="datetime-local" class="rounded-md border border-line p-2" [formField]="fields.reference" /></label>
                    @if (repeatedHour()) {
                      <label class="grid gap-1">Cette heure a eu lieu deux fois (passage à l’heure d’hiver)
                        <select class="rounded-md border border-line bg-surface p-2" [formField]="fields.passage">
                          <option value="first">Premier passage, heure d’été</option>
                          <option value="second">Second passage, heure d’hiver</option>
                        </select></label>
                    }
                  }
                  @case ('notice') {
                    <label class="grid gap-1">Destinataire<input class="rounded-md border border-line p-2" [formField]="fields.reference" /></label>
                    <label class="grid gap-1">Suite donnée
                      <select class="rounded-md border border-line bg-surface p-2" [formField]="fields.choice">
                        @for (option of noticeOptions; track option[0]) { <option [value]="option[0]">{{ option[1] }}</option> }
                      </select></label>
                    <label class="grid gap-1">Note<textarea class="rounded-md border border-line p-2" rows="2" [formField]="fields.text"></textarea></label>
                  }
                  @case ('close') {
                    <label class="grid gap-1">Issue
                      <select class="rounded-md border border-line bg-surface p-2" [formField]="fields.choice">
                        @for (option of outcomeOptions; track option[0]) { <option [value]="option[0]">{{ option[1] }}</option> }
                      </select></label>
                    <label class="grid gap-1">Réponse envoyée à la personne
                      <textarea class="rounded-md border border-line p-2" rows="4" [formField]="fields.text"></textarea></label>
                    <p class="text-sm text-text-muted">La réponse précise aussi ce qui reste conservé, pourquoi et jusqu’à quand, et rappelle le droit de saisir la CNIL.</p>
                  }
                }
                <div class="flex gap-2">
                  <button mat-flat-button type="submit" [disabled]="busy()">Enregistrer</button>
                  <button mat-button type="button" (click)="choose(null)">Annuler</button>
                </div>
              </form>
            }
          </section>
        }

        <section class="space-y-3 rounded-lg border border-line bg-surface p-4" aria-labelledby="records-title">
          <h2 id="records-title" class="font-semibold">Données rattachées</h2>
          @if (current.records.length) {
            <ul class="divide-y divide-line">
              @for (record of current.records; track record.record_type + record.record_id) {
                <li class="flex flex-wrap items-center justify-between gap-2 py-2">
                  <div class="min-w-0">
                    <p class="font-semibold">{{ recordLabel(record) }}</p>
                    <p class="text-sm text-text-muted">{{ basisLabels[record.basis] ?? 'Rapprochement' }}@if (record.holder_name) { · {{ record.holder_name }}}@if (record.archived) { · archive restreinte}</p>
                    @if (record.note) { <p class="whitespace-pre-wrap break-words text-sm">{{ record.note }}</p> }
                  </div>
                  <div class="flex flex-wrap items-center gap-2">
                    <gelyan-admin-status-badge [label]="decisionLabel(record.decision).label" [family]="decisionLabel(record.decision).family" />
                    @if (summary.status === 'verified' && !summary.erasure_executed) {
                      <button mat-button type="button" (click)="decide(record, true)">Inclure</button>
                      <button mat-button type="button" (click)="decide(record, false)">Exclure</button>
                    }
                  </div>
                </li>
              }
            </ul>
          } @else {
            <p>Aucune donnée rattachée pour l’instant.</p>
          }
        </section>

        @if (erasure().length) {
          <section class="space-y-2 rounded-lg border border-line bg-surface p-4" aria-labelledby="erasure-title">
            <h2 id="erasure-title" class="font-semibold">Effacement exécuté</h2>
            <ul class="list-disc ps-6">
              @for (line of erasure(); track line[0]) { <li>{{ line[0] }} : {{ line[1] }}</li> }
            </ul>
          </section>
        }

        <section class="space-y-2 rounded-lg border border-line bg-surface p-4" aria-labelledby="retention-title">
          <h2 id="retention-title" class="font-semibold">Ce qui reste conservé</h2>
          @if (retention().length) {
            <ul class="list-disc ps-6">
              @for (item of retention(); track $index) { <li>{{ item }}</li> }
            </ul>
          } @else {
            <p>Aucune pièce conservée pour cette personne.</p>
          }
        </section>

        <section class="space-y-2 rounded-lg border border-line bg-surface p-4" aria-labelledby="exports-title">
          <h2 id="exports-title" class="font-semibold">Exports et messages</h2>
          <ul class="list-disc ps-6">
            @for (file of current.exports; track file.id) {
              <li>Export {{ scopeLabels[file.scope] ?? '' }} du {{ dateTime(file.created_at) }} ·
                @if (file.deleted_at) { supprimé le {{ dateTime(file.deleted_at) }} }
                @else if (file.delete_failure_code) { suppression en échec, nouvel essai automatique }
                @else if (file.available) { disponible jusqu’au {{ dateTime(file.expires_at) }} }
                @else { indisponible }
                · {{ file.download_count }} téléchargement(s)</li>
            }
            @for (sent of current.messages; track sent.id) {
              <li>{{ messageLabels[sent.kind] ?? 'Message' }} · {{ dateTime(sent.created_at) }}@if (sent.delivery_status) { · {{ mailLabel(sent.delivery_status, sent.simulated).label }}}
                @if (sent.can_retry) {
                  <button mat-button type="button" [disabled]="busy()" (click)="retry(sent)">Renvoyer ce message</button>
                }</li>
            }
            @for (notice of current.notices; track $index) {
              <li>{{ notice.recipient }} · {{ noticeLabels[notice.action] ?? '' }} · {{ dateTime(notice.recorded_at) }}</li>
            }
          </ul>
        </section>

        @if (current.provider_references.length) {
          <section class="space-y-2 rounded-lg border border-line bg-surface p-4" aria-labelledby="references-title">
            <h2 id="references-title" class="font-semibold">Références chez KulaMail</h2>
            <p class="text-sm text-text-muted">À joindre à une demande d’effacement adressée à KulaMail. Ne les transmettez pas à la personne.</p>
            <ul class="list-disc ps-6">
              @for (reference of current.provider_references; track reference.tracking_tag) {
                <li>{{ templateLabel(reference.message) }} · {{ dateTime(reference.sent_at) }} · espace {{ reference.space_name }}
                  <span class="block break-all font-mono text-sm">
                    @if (reference.provider_message_id) { {{ reference.provider_message_id }} }
                    @else { Identifiant inconnu, étiquette de suivi {{ reference.tracking_tag }} }
                  </span></li>
              }
            </ul>
          </section>
        }

        <section class="space-y-2 rounded-lg border border-line bg-surface p-4" aria-labelledby="audit-title">
          <h2 id="audit-title" class="font-semibold">Journal</h2>
          <ol class="space-y-1">
            @for (event of current.audit; track $index) {
              <li>{{ dateTime(event.recorded_at) }} · {{ auditLabel(event.action) }}@if (event.actor_name) { · {{ event.actor_name }}}</li>
            }
          </ol>
        </section>
      } @else {
        <p role="status">Chargement de la demande…</p>
      }
    </section>
  `,
})
export class PrivacyRequestDetailPageComponent {
  readonly id = input.required<string>();
  private readonly api = inject(GelyanAPIService);
  private readonly confirm = inject(ConfirmActionService);
  protected readonly resource = getPrivacyRequestResource(this.id);
  protected readonly request = computed(() => this.resource.hasValue() ? this.resource.value() : null);
  protected readonly open = computed(() => {
    const status = this.request()?.summary.status;
    return status === 'received' || status === 'verified';
  });
  protected readonly wantsExport = computed(() =>
    !!this.request()?.summary.rights.some(right => right === 'access' || right === 'portability'));
  protected readonly liveExport = computed(() => !!this.request()?.exports.some(file => file.available));
  protected readonly retention = computed(() => this.describeRetention(this.request()?.retention ?? {}));
  protected readonly erasure = computed(() => {
    const erased = (this.request()?.erasure_summary as { erased?: Record<string, number> } | null)?.erased ?? {};
    const summary = this.request()?.erasure_summary as { restricted_orders?: number } | null;
    const lines = Object.entries(erased).filter(([key]) => key in ERASURE_LABELS)
      .map(([key, count]) => [ERASURE_LABELS[key], count] as const);
    return summary ? [...lines, ['Commandes placées en archive restreinte', summary.restricted_orders ?? 0] as const] : lines;
  });
  protected readonly statusLabel = privacyStatusLabel;
  protected readonly identityLabel = privacyIdentityLabel;
  protected readonly decisionLabel = privacyDecisionLabel;
  protected readonly rightsLabel = privacyRightsLabel;
  protected readonly auditLabel = privacyAuditLabel;
  protected readonly mailLabel = mailStateLabel;
  protected readonly templateLabel = mailTemplateLabel;
  protected readonly originLabels = PRIVACY_ORIGIN_LABELS;
  protected readonly basisLabels = PRIVACY_BASIS_LABELS;
  protected readonly scopeLabels = PRIVACY_EXPORT_SCOPE_LABELS;
  protected readonly messageLabels = PRIVACY_MESSAGE_LABELS;
  protected readonly noticeLabels = PRIVACY_NOTICE_LABELS;
  protected readonly noticeOptions = Object.entries(PRIVACY_NOTICE_LABELS);
  protected readonly outcomeOptions = Object.entries(PRIVACY_OUTCOME_LABELS);
  protected readonly date = formatAdminDate;
  protected readonly dateTime = formatAdminDateTime;
  protected readonly mode = signal<Mode | null>(null);
  protected readonly decisionTarget = signal<{ record: PrivacyRecordDto; include: boolean } | null>(null);
  protected readonly busy = signal(false);
  protected readonly error = signal('');
  protected readonly message = signal('');
  protected readonly model = signal({ text: '', choice: '', reference: '', passage: 'first' });
  protected readonly repeatedHour = computed(() =>
    this.mode() === 'handoff' && parisInstants(this.model().reference).length > 1);
  protected readonly channelOptions = Object.entries(RECEIPT_CHANNEL_LABELS);
  protected readonly fields = form(this.model, (path) => {
    maxLength(path.text, 4000);
    maxLength(path.reference, 254);
  }, { submission: { action: async () => this.submit(), onInvalid: () => this.error.set('Texte trop long.') } });

  protected recordLabel(record: PrivacyRecordDto | undefined): string {
    if (!record) return '';
    const type = PRIVACY_RECORD_TYPE_LABELS[record.record_type] ?? 'Donnée';
    return record.label ? `${type} ${record.label}` : type;
  }

  protected choose(mode: Mode | null) {
    const defaults: Partial<Record<Mode, string>> = {
      link: 'order', extend: '2', handoff: 'post', notice: 'notified', close: this.defaultOutcome(),
    };
    this.model.set({ text: '', choice: mode ? defaults[mode] ?? '' : '', reference: '', passage: 'first' });
    this.mode.set(mode);
    this.error.set('');
    this.message.set('');
  }

  protected decide(record: PrivacyRecordDto, include: boolean) {
    this.decisionTarget.set({ record, include });
    this.choose('decide');
  }

  private defaultOutcome(): string {
    const summary = this.request()?.summary;
    return summary?.status === 'received' ? 'refused' : 'fulfilled';
  }

  private async submit() {
    const current = this.request();
    const mode = this.mode();
    const { text, choice, reference, passage } = this.model();
    if (!current || !mode) return;
    if (mode === 'handoff') {
      const handed_at = parisInstant(reference, passage);
      if (!handed_at) {
        this.error.set(reference
          ? 'Cette heure n’existe pas à Paris ce jour-là (passage à l’heure d’été).'
          : 'Indiquez la date et l’heure de la remise.');
        return;
      }
      return this.run(() => this.api.recordPrivacyExtensionHandoff(this.id(), {
        revision: current.revision, channel: choice, handed_at,
      }));
    }
    if (!text.trim() || ((mode === 'link' || mode === 'notice') && !reference.trim())) {
      this.error.set('Renseignez tous les champs de l’action.');
      return;
    }
    const revision = current.revision;
    const id = this.id();
    switch (mode) {
      case 'verify':
        return this.run(() => this.api.verifyPrivacyRequestAssisted(id, { revision, evidence: text }));
      case 'verifyReply':
        return this.run(() => this.api.verifyPrivacyReplyAddress(id, { revision, evidence: text }));
      case 'decide': {
        const target = this.decisionTarget();
        if (!target) return;
        return this.run(() => this.api.decidePrivacyRecord(id, {
          revision, record_type: target.record.record_type, record_id: target.record.record_id,
          include: target.include, note: text,
        }));
      }
      case 'link':
        return this.run(() => this.api.linkPrivacyRecord(id, { revision, record_type: choice, reference, note: text }));
      case 'extend':
        return this.run(() => this.api.extendPrivacyDeadline(id, { revision, months: Number(choice), reason: text }));
      case 'notice':
        return this.run(() => this.api.recordPrivacyRecipientNotice(id, { recipient: reference, action: choice, note: text }));
      case 'close':
        return this.run(() => this.api.closePrivacyRequest(id, { revision, outcome: choice, reason: text }));
    }
  }

  protected resend() {
    const current = this.request();
    if (current) void this.run(() => this.api.resendPrivacyVerification(this.id(), { revision: current.revision }));
  }

  protected async retry(sent: PrivacyMessageDto) {
    const current = this.request();
    if (!current) return;
    const ok = await this.confirm.confirm({
      title: 'Renvoyer ce message ?',
      message: 'Vérifiez d’abord auprès du service d’envoi qu’il n’est pas déjà parti : la personne pourrait le recevoir deux fois.',
      confirmLabel: 'Il n’est pas parti, renvoyer',
    });
    if (ok) {
      await this.run(() => this.api.retryPrivacyMessage(this.id(), {
        revision: current.revision, message_id: sent.id, confirmed_not_received: true,
      }));
    }
  }

  protected prepareExport() {
    const current = this.request();
    if (current) void this.run(() => this.api.preparePrivacyExport(this.id(), { revision: current.revision }));
  }

  protected async erase() {
    const current = this.request();
    if (!current) return;
    const ok = await this.confirm.confirm({
      title: 'Exécuter l’effacement ?',
      message: 'Le compte, les adresses et les paniers rattachés sont effacés et les sessions fermées. '
        + 'Les commandes passent en archive restreinte jusqu’à la fin de leur durée légale. Cette action est définitive.',
      confirmLabel: 'Effacer définitivement',
      destructive: true,
    });
    if (ok) await this.run(() => this.api.executePrivacyErasure(this.id(), { revision: current.revision }));
  }

  /** Idempotent replay of the erasure file cleanup after a storage outage (503). */
  protected async retryErasureFiles() {
    const current = this.request();
    if (!current) return;
    await this.run(() => this.api.executePrivacyErasure(this.id(), { revision: current.revision }));
  }

  private async run(action: () => import('rxjs').Observable<unknown>) {
    if (this.busy()) return;
    this.busy.set(true);
    this.error.set('');
    this.message.set('');
    try {
      await firstValueFrom(action());
      this.mode.set(null);
      this.message.set('Action enregistrée.');
    } catch (error) {
      this.error.set(translateAdminApiError(error, 'L’action a échoué. Relisez la fiche avant de réessayer.'));
    } finally {
      this.busy.set(false);
      this.resource.reload();
    }
  }

  private describeRetention(raw: Record<string, unknown>): string[] {
    const list = (key: string) => (Array.isArray(raw[key]) ? raw[key] : []) as RetentionItem[];
    const ground = (item: RetentionItem) => RETENTION_GROUND_LABELS[item.ground ?? ''] ?? 'Obligation légale';
    return [
      ...list('orders').map(o => `Commande ${o.order_number} · ${ground(o)} · jusqu’au ${formatAdminDate(o.retained_until)}`),
      ...list('documents').map(d => `${d.kind === 'credit_memo' ? 'Avoir' : 'Facture'} ${d.number} · ${ground(d)} · jusqu’au ${formatAdminDate(d.retained_until)}`),
      ...list('withdrawals').map(w => `Dossier de rétractation · ${ground(w)} · jusqu’au ${formatAdminDate(w.retained_until)}`),
      ...list('exceptions').map(x => `Commande ${x.order_number} · accès temporaire (${ARCHIVE_EXCEPTION_PURPOSE_LABELS[x.purpose ?? ''] ?? 'finalité en cours'}) jusqu’au ${formatAdminDate(x.ends_at)}`),
    ];
  }
}

import { Clipboard } from '@angular/cdk/clipboard';
import { Component, computed, inject, input, linkedSignal, signal, viewChild } from '@angular/core';
import { FormField, FormRoot, applyEach, form, maxLength, min, required, validate } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatSnackBar } from '@angular/material/snack-bar';
import { RouterLink } from '@angular/router';
import { GelyanAPIService, type WithdrawalDetailDto, getAdminWithdrawalResource } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { formatAdminDate, formatAdminDateTime, parisInstant, parisInstants } from '../core/admin-dates';
import { translateAdminApiError } from '../core/admin-error';
import {
  mailStateLabel, RECEIPT_CHANNEL_LABELS, REFUND_STATUS_LABELS, WITHDRAWAL_ACTION_LABELS, WITHDRAWAL_REVIEW_LABELS, withdrawalStatusLabel,
} from '../core/admin-status-labels';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { MailDetailComponent } from './mail-detail.component';

const EMPTY_HANDOFF = { channel: 'post', handedAt: '', passage: 'first', evidence: '' };

const blank = (file: WithdrawalDetailDto | null) => ({
  order: '', reason: '', evidence: '',
  lines: file?.order_lines.map(line => ({
    order_item_id: line.id, accepted_qty: 0, rejected_qty: 0, reason: '',
  })) ?? [],
});
type Draft = ReturnType<typeof blank>;

type Mode = 'match' | 'follow-up' | 'reject' | 'decision' | 'complete';

@Component({
  selector: 'gelyan-admin-withdrawal-detail',
  imports: [AdminAlertComponent, MailDetailComponent, RouterLink, MatButtonModule, MatFormFieldModule, MatInputModule, FormField, FormRoot],
  templateUrl: './withdrawal-detail-page.component.html',
})
export class WithdrawalDetailPageComponent {
  readonly id = input.required<string>();
  private readonly api = inject(GelyanAPIService);
  protected readonly resource = getAdminWithdrawalResource(this.id);
  protected readonly file = computed(() => this.resource.hasValue() ? this.resource.value() : null);
  protected readonly date = formatAdminDate;
  protected readonly dateTime = formatAdminDateTime;
  protected readonly statusLabel = withdrawalStatusLabel;
  protected readonly mailLabel = mailStateLabel;
  protected refundLabel(status: string) {
    return REFUND_STATUS_LABELS[status as keyof typeof REFUND_STATUS_LABELS]?.label ?? 'État indisponible';
  }
  protected readonly actionLabels = WITHDRAWAL_ACTION_LABELS;
  protected readonly reviewLabels = WITHDRAWAL_REVIEW_LABELS;
  protected readonly mode = signal<Mode | null>(null);
  protected readonly error = signal('');
  protected readonly message = signal('');
  protected readonly busy = signal(false);
  /** Revision on screen when the form was opened or last confirmed. */
  private readonly draftRevision = signal(0);
  // A refresh of the same case keeps the typed draft; another case or other lines start afresh.
  protected readonly model = linkedSignal<WithdrawalDetailDto | null, Draft>({
    source: this.file,
    computation: (file, previous) => {
      const next = blank(file);
      const same = previous && (!file || (previous.source?.summary.id ?? file.summary.id) === file.summary.id
        && previous.value.lines.length === next.lines.length
        && previous.value.lines.every((line, index) => line.order_item_id === next.lines[index].order_item_id));
      return same ? previous.value : next;
    },
  });
  protected readonly fields = form(this.model, (path) => {
    maxLength(path.order, 100);
    maxLength(path.reason, 4000);
    maxLength(path.evidence, 4000);
    applyEach(path.lines, (line) => {
      maxLength(line.reason, 2000);
      min(line.accepted_qty, 0);
      min(line.rejected_qty, 0);
      validate(line.accepted_qty, ({ value }) => Number.isInteger(value()) ? undefined : { kind: 'integer' });
      validate(line.rejected_qty, ({ value }) => Number.isInteger(value()) ? undefined : { kind: 'integer' });
    });
  }, { submission: { action: async () => this.save(), onInvalid: () => this.invalid() } });

  private readonly clipboard = inject(Clipboard);
  private readonly snackbar = inject(MatSnackBar);
  protected readonly channels = RECEIPT_CHANNEL_LABELS;
  protected readonly channelOptions = Object.entries(RECEIPT_CHANNEL_LABELS);
  private readonly mailDetail = viewChild(MailDetailComponent);
  protected readonly handingOver = signal(false);
  protected readonly handoffError = signal('');
  private readonly handoffModel = signal({ ...EMPTY_HANDOFF });
  protected readonly handoff = form(this.handoffModel, (path) => {
    required(path.handedAt, { message: 'Indiquez la date et l’heure de la remise.' });
    validate(path.handedAt, ({ value, valueOf }) => {
      const instants = parisInstants(value());
      const handed = Date.parse(parisInstant(value(), valueOf(path.passage)) ?? '');
      const filed = Date.parse(this.file()?.summary.confirmed_at ?? '');
      // The field has minute precision: a handoff in the filing minute stays acceptable.
      if (value() && !instants.length) {
        return { kind: 'handed-at', message: 'Cette heure n’existe pas à Paris ce jour-là (passage à l’heure d’été).' };
      }
      return value() && (Number.isNaN(handed) || handed > Date.now() || handed < filed - 60_000)
        ? { kind: 'handed-at', message: 'Choisissez une date entre le dépôt et maintenant.' }
        : undefined;
    });
    required(path.evidence, { message: 'Indiquez la preuve conservée.' });
    maxLength(path.evidence, 2000, { message: '2 000 caractères au maximum.' });
  }, { submission: { action: async () => this.recordHandoff() } });

  protected readonly repeatedHour = computed(() => parisInstants(this.handoffModel().handedAt).length > 1);

  protected choose(mode: Mode | null) {
    this.draftRevision.set(this.file()?.revision ?? 0);
    this.mode.set(mode);
    this.error.set('');
    this.message.set('');
  }

  private invalid() {
    this.error.set('Vérifiez les quantités et renseignez le motif et les éléments de suivi.');
  }

  private async save() {
    const file = this.file();
    const mode = this.mode();
    const values = this.model();
    if (!file || this.busy()) return;
    if (file.revision !== this.draftRevision()) {
      this.draftRevision.set(file.revision);
      this.error.set('Le dossier a changé pendant votre saisie. Relisez-le, puis enregistrez de nouveau.');
      return;
    }
    if (!values.reason.trim()) return this.invalid();
    const command = { revision: file.revision, reason: values.reason };
    switch (mode) {
      case 'match':
      case 'follow-up':
        if (!values.evidence.trim() || (mode === 'match' && !values.order.trim())) return this.invalid();
        await this.record(() => firstValueFrom(this.api.matchAdminWithdrawal(this.id(), {
          ...command, order_number: mode === 'match' ? values.order.trim() : null, evidence: values.evidence,
        })));
        break;
      case 'reject':
      case 'decision': {
        const lines = mode === 'decision' ? values.lines.filter(line => line.accepted_qty || line.rejected_qty) : [];
        if (mode === 'reject' ? !values.evidence.trim() : !lines.length || lines.some(line => !line.reason.trim())) {
          return this.invalid();
        }
        await this.record(() => firstValueFrom(this.api.decideAdminWithdrawal(this.id(), {
          ...command, lines, further_information: mode === 'reject' ? values.evidence : null,
        })));
        break;
      }
      case 'complete':
        if (!values.evidence.trim()) return this.invalid();
        await this.record(() => firstValueFrom(this.api.completeAdminWithdrawal(this.id(), {
          ...command, return_evidence: values.evidence,
        })));
        break;
    }
  }

  protected copyReceipt(text: string) {
    const copied = this.clipboard.copy(text);
    this.snackbar.open(copied ? 'Texte copié.' : 'Impossible de copier le texte.', 'Fermer', { duration: 4000 });
  }

  protected startHandoff() {
    this.handoff().reset({ ...EMPTY_HANDOFF });
    this.handoffError.set('');
    this.handingOver.set(true);
  }

  private async recordHandoff() {
    const { channel, handedAt, passage, evidence } = this.handoffModel();
    const handed_at = parisInstant(handedAt, passage);
    if (!handed_at) return;
    this.handoffError.set('');
    try {
      await firstValueFrom(this.api.recordAdminWithdrawalHandoff(this.id(), {
        channel, handed_at, evidence: evidence.trim(),
      }));
      this.handingOver.set(false);
      this.snackbar.open('Remise consignée dans le dossier.', 'Fermer', { duration: 5000 });
      this.resource.reload();
      this.mailDetail()?.refresh();
    } catch (error) {
      this.handoffError.set(translateAdminApiError(
        error, 'La remise n’a pas été consignée. Vérifiez sa date et la preuve.',
      ));
    }
  }

  private async record(action: () => Promise<unknown>) {
    if (this.busy()) return;
    this.busy.set(true);
    this.error.set('');
    this.message.set('');
    try {
      await action();
      this.mode.set(null);
      this.model.set(blank(this.file()));
      this.message.set('Action enregistrée.');
    } catch (error) {
      this.error.set(translateAdminApiError(error, 'L’action a échoué. Vérifiez le dossier avant de réessayer.'));
    } finally {
      this.busy.set(false);
      this.resource.reload();
    }
  }
}

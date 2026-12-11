import { Component, computed, inject, input, linkedSignal, signal } from '@angular/core';
import { FormField, FormRoot, applyEach, form, maxLength, min, validate } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { RouterLink } from '@angular/router';
import { GelyanAPIService, getAdminWithdrawalResource, type WithdrawalDetailDto } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { formatAdminDate, formatAdminDateTime } from '../core/admin-dates';
import { translateAdminApiError } from '../core/admin-error';
import {
  mailOutboxStatusLabel, REFUND_STATUS_LABELS, WITHDRAWAL_ACTION_LABELS, WITHDRAWAL_REVIEW_LABELS, withdrawalStatusLabel,
} from '../core/admin-status-labels';

type Mode = 'match' | 'follow-up' | 'reject' | 'decision' | 'complete';

@Component({
  selector: 'gelyan-admin-withdrawal-detail',
  imports: [RouterLink, MatButtonModule, MatFormFieldModule, MatInputModule, FormField, FormRoot],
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
  protected readonly mailLabel = mailOutboxStatusLabel;
  protected refundLabel(status: string) {
    return REFUND_STATUS_LABELS[status as keyof typeof REFUND_STATUS_LABELS]?.label ?? 'État indisponible';
  }
  protected readonly actionLabels = WITHDRAWAL_ACTION_LABELS;
  protected readonly reviewLabels = WITHDRAWAL_REVIEW_LABELS;
  protected readonly mode = signal<Mode | null>(null);
  protected readonly error = signal('');
  protected readonly message = signal('');
  protected readonly busy = signal(false);
  protected readonly model = linkedSignal(() => ({
    order: '', reason: '', evidence: '',
    lines: this.file()?.order_lines.map(line => ({
      order_item_id: line.id, accepted_qty: 0, rejected_qty: 0, reason: '',
    })) ?? [],
  }));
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

  protected choose(mode: Mode | null) {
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

  protected retryReceipt(file: WithdrawalDetailDto) {
    const id = file.email_id;
    if (!id) return;
    void this.record(() => firstValueFrom(this.api.retryAdminMailOutboxItem(id, { accept_relay_change: false })));
  }

  private async record(action: () => Promise<unknown>) {
    if (this.busy()) return;
    this.busy.set(true);
    this.error.set('');
    this.message.set('');
    try {
      await action();
      this.mode.set(null);
      this.message.set('Action enregistrée.');
    } catch (error) {
      this.error.set(translateAdminApiError(error, 'L’action a échoué. Vérifiez le dossier avant de réessayer.'));
    } finally {
      this.busy.set(false);
      this.resource.reload();
    }
  }
}

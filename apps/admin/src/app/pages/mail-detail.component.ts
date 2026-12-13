import { Component, computed, effect, inject, input, output, signal, untracked } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { MatSnackBar } from '@angular/material/snack-bar';
import { RouterLink } from '@angular/router';
import {
  type AdminMailDecisionBasisDto,
  type AdminMailOutboxDetailDto,
  type AdminMailOutboxItemDto,
  GelyanAPIService,
  getAdminMailOutboxItemResource,
} from '@gelyan/sdk-angular';
import { type Observable, firstValueFrom } from 'rxjs';

import { formatAdminDateTime } from '../core/admin-dates';
import { translateAdminApiError } from '../core/admin-error';
import {
  mailCheckLabel,
  mailContextLabel,
  mailFactLabel,
  mailStateLabel,
  mailStateReasonLabel,
  mailTransportLabel,
} from '../core/admin-status-labels';
import { ConfirmActionService } from '../core/confirm-action.service';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';

const CLOSE_LABELS: Readonly<Record<AdminMailDecisionBasisDto, string>> = {
  confirmed_at_provider: 'Envoi constaté dans KulaMail…',
  not_received_by_provider: 'Absence constatée dans KulaMail…',
  handled_otherwise: 'Traité autrement…',
};

/** What the operator sees of a message: a change of one of these facts makes the detail stale. */
const facts = (item: AdminMailOutboxItemDto): string =>
  JSON.stringify([
    item.status, item.state, item.state_at, item.state_reason, item.attempts, item.needs_attention, item.unconfirmed,
  ]);

const SOURCES: Readonly<Record<string, string>> = { gelyan: 'Gelyan', provider: 'KulaMail' };

/**
 * Suivi d'un message (P1.3e) : état, chronologie unique et actions autorisées par le serveur.
 * Partagé par la file d'envoi, la commande et la rétractation.
 */
@Component({
  selector: 'gelyan-admin-mail-detail',
  imports: [AdminAlertComponent, AdminStatusBadgeComponent, MatButtonModule, RouterLink],
  templateUrl: './mail-detail.component.html',
})
export class MailDetailComponent {
  readonly id = input.required<string>();
  /** Row of the host list, refreshed on its own: the detail follows it. */
  readonly row = input<AdminMailOutboxItemDto | null>(null);
  readonly changed = output<void>();

  private readonly api = inject(GelyanAPIService);
  private readonly confirm = inject(ConfirmActionService);
  private readonly snackbar = inject(MatSnackBar);
  protected readonly resource = getAdminMailOutboxItemResource(this.id);
  protected readonly detail = computed(() =>
    this.resource.hasValue() ? this.resource.value() : null,
  );
  protected readonly busy = signal(false);
  protected readonly error = signal('');

  protected readonly closeLabels = CLOSE_LABELS;
  protected readonly date = formatAdminDateTime;
  protected readonly stateLabel = mailStateLabel;
  protected readonly reasonLabel = mailStateReasonLabel;
  protected readonly factLabel = mailFactLabel;
  protected readonly checkLabel = mailCheckLabel;
  protected readonly contextLabel = mailContextLabel;
  protected readonly transportLabel = mailTransportLabel;

  constructor() {
    effect(() => {
      const row = this.row();
      untracked(() => {
        const shown = this.detail();
        if (row && shown && !this.busy() && facts(row) !== facts(shown.item)) this.resource.reload();
      });
    });
  }

  /** For a host that changed the case the message belongs to. */
  refresh(): void {
    this.resource.reload();
  }

  protected source(fact: { source: string; actor_name?: string | null }): string {
    return fact.actor_name || SOURCES[fact.source] || 'Équipe';
  }

  protected check(): Promise<void> {
    return this.run(
      () => this.api.checkAdminMailOutboxItem(this.id()),
      (detail) => mailCheckLabel(detail.last_check_code) ?? 'Vérification effectuée',
    );
  }

  protected async retry(detail: AdminMailOutboxDetailDto): Promise<void> {
    const basis = detail.actions.required_basis ?? null;
    const changeRelay = detail.item.requires_relay_decision;
    const question =
      basis === 'not_received_by_provider'
        ? 'Confirmez-vous avoir vérifié dans KulaMail que ce message n’a pas été accepté ? S’il l’a été, le client le recevra deux fois.'
        : changeRelay
          ? this.relayQuestion(detail)
          : null;
    if (
      question &&
      !(await this.confirm.confirm({
        title: 'Relancer cet e-mail ?',
        message: question,
        confirmLabel: 'Confirmer et relancer',
      }))
    ) {
      return;
    }
    await this.run(
      () =>
        this.api.retryAdminMailOutboxItem(this.id(), {
          accept_relay_change: changeRelay,
          ...(basis ? { basis } : {}),
        }),
      () => 'Relance programmée.',
    );
  }

  protected relayQuestion(detail: AdminMailOutboxDetailDto): string {
    return detail.item.status === 'uncertain'
      ? 'Le moyen d’envoi a changé depuis la tentative à l’issue incertaine. Le client a peut-être déjà reçu cet e-mail : le relancer peut produire un doublon.'
      : 'Le moyen d’envoi a changé depuis la première demande, qui a été refusée. La relance utilisera le nouveau.';
  }

  /** The decision carries the state on screen: the server refuses it if the message changed since. */
  protected async close(detail: AdminMailOutboxDetailDto, basis: AdminMailDecisionBasisDto): Promise<void> {
    const confirmed = await this.confirm.confirm({
      title: 'Clôturer l’alerte ?',
      message:
        basis === 'confirmed_at_provider'
          ? 'Vous confirmez avoir constaté cet envoi dans KulaMail. L’état connu du message ne change pas.'
          : 'Vous confirmez avoir traité ce message autrement. Son état et sa chronologie restent inchangés.',
      confirmLabel: 'Clôturer l’alerte',
    });
    if (confirmed) {
      await this.run(
        () => this.api.closeAdminMailOutboxItem(this.id(), { basis, revision: detail.revision }),
        () => 'Alerte clôturée. La décision figure dans la chronologie.',
      );
    }
  }

  private async run(
    action: () => Observable<AdminMailOutboxDetailDto>,
    done: (detail: AdminMailOutboxDetailDto) => string,
  ): Promise<void> {
    if (this.busy()) return;
    this.busy.set(true);
    this.error.set('');
    try {
      const detail = await firstValueFrom(action());
      this.resource.set(detail);
      this.snackbar.open(done(detail), 'Fermer', { duration: 5000 });
    } catch (error) {
      this.error.set(translateAdminApiError(error, 'L’action a échoué. Relisez l’état du message.'));
      this.resource.reload();
    } finally {
      this.busy.set(false);
      this.changed.emit();
    }
  }
}

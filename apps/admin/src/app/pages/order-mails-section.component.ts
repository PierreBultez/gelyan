import { Component, computed, input, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { RouterLink } from '@angular/router';
import { listAdminMailOutboxResource } from '@gelyan/sdk-angular';

import { formatAdminDateTime } from '../core/admin-dates';
import { mailStateLabel, mailTemplateLabel } from '../core/admin-status-labels';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';
import { MailDetailComponent } from './mail-detail.component';

/** « E-mails » d'une commande (P1.3e), réservé aux rôles autorisés sur la file d'envoi. */
@Component({
  selector: 'gelyan-admin-order-mails-section',
  imports: [AdminAlertComponent, AdminStatusBadgeComponent, MailDetailComponent, MatButtonModule, RouterLink],
  template: `
    <section
      id="order-mails-panel"
      class="rounded-lg border border-line bg-surface"
      aria-labelledby="order-mails-heading"
    >
      <div class="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
        <h2 id="order-mails-heading" class="font-semibold">E-mails</h2>
        <a routerLink="/mail" class="text-sm text-link underline">Tous les envois</a>
      </div>
      @if (mails.error()) {
        <div class="px-4 pb-4">
          <gelyan-admin-alert family="danger">Impossible de charger les e-mails de la commande.</gelyan-admin-alert>
          <button matButton type="button" (click)="mails.reload()">Réessayer</button>
        </div>
      } @else if (mails.hasValue()) {
        <ul class="divide-y divide-line border-t border-line">
          @for (item of mails.value().items; track item.id) {
            @let state = stateLabel(item.state, item.simulated);
            <li class="space-y-3 p-4">
              <div class="flex flex-wrap items-center gap-x-3 gap-y-2 text-sm">
                <button
                  type="button"
                  class="text-left font-medium text-link underline"
                  (click)="toggle(item.id)"
                  [attr.aria-expanded]="selected() === item.id"
                >
                  {{ templateLabel(item.template_id) }}
                </button>
                <gelyan-admin-status-badge [label]="state.label" [family]="state.family" />
                <span class="text-text-muted">{{ date(item.created_at) }}</span>
                @if (item.needs_attention) { <strong>À traiter</strong> }
              </div>
              @if (selected() === item.id) {
                <gelyan-admin-mail-detail [id]="item.id" [row]="item" (changed)="mails.reload()" />
              }
            </li>
          } @empty {
            <li class="p-4 text-sm text-text-muted">Aucun e-mail pour cette commande.</li>
          }
        </ul>
        @if (mails.value().total > mails.value().items.length) {
          <p class="border-t border-line p-4 text-sm text-text-muted">
            Seuls les {{ mails.value().items.length }} envois les plus récents sont affichés.
          </p>
        }
      } @else {
        <p role="status" class="px-4 pb-4 text-sm text-text-muted">Chargement des e-mails…</p>
      }
    </section>
  `,
})
export class OrderMailsSectionComponent {
  readonly orderId = input.required<string>();
  protected readonly mails = listAdminMailOutboxResource(
    computed(() => ({ order_id: this.orderId(), limit: 50 })),
  );
  protected readonly selected = signal<string | null>(null);
  protected readonly date = formatAdminDateTime;
  protected readonly stateLabel = mailStateLabel;
  protected readonly templateLabel = mailTemplateLabel;

  protected toggle(id: string): void {
    this.selected.update((current) => (current === id ? null : id));
  }
}

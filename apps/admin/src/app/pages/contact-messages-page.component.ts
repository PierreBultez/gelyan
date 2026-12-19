import { Component, computed, inject, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { RouterLink } from '@angular/router';
import {
  GelyanAPIService,
  listAdminContactMessagesResource,
  type ContactMessageDto,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { AdminScopeService } from '../core/admin-scope.service';
import { formatAdminDateTime } from '../core/admin-dates';
import { CONTACT_MESSAGE_HANDLED_LABELS } from '../core/admin-status-labels';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';

/** « Ventes › Messages » (P1.4g): contact messages, masking follows the caller's permission. */
@Component({
  selector: 'gelyan-admin-contact-messages',
  imports: [MatButtonModule, RouterLink, AdminStatusBadgeComponent],
  template: `
    <section class="space-y-4" aria-labelledby="contact-messages-title">
      <header class="space-y-1">
        <h1 id="contact-messages-title" class="text-2xl font-semibold">Messages</h1>
        <p class="text-sm text-text-muted">
          Messages reçus depuis le formulaire de contact. Ils sont supprimés automatiquement après le délai de conservation du magasin.
        </p>
      </header>
      @if (!store()) {
        <p role="status">Choisissez une boutique dans le sélecteur pour afficher ses messages.</p>
      } @else {
        <form class="flex flex-wrap items-end gap-x-4 gap-y-2" role="search" (submit)="search($event, q.value)">
          <label class="flex flex-col gap-1">
            <span class="text-sm">{{ list.value()?.can_see_addresses ? 'Nom, adresse ou référence de commande' : 'Nom' }}</span>
            <input #q class="min-h-11 rounded-md border border-control bg-surface px-3" type="search" name="q" autocomplete="off" [value]="query()" />
          </label>
          <label class="flex flex-col gap-1">
            <span class="text-sm">État</span>
            <select class="min-h-11 rounded-md border border-line bg-surface p-2" [value]="state()" (change)="state.set($any($event.target).value); page.set(1)">
              <option value="">Tous les messages</option>
              <option value="pending">À traiter</option>
              <option value="handled">Traités</option>
            </select>
          </label>
          <button mat-stroked-button type="submit">Rechercher</button>
        </form>
        @if (list.error()) {
          <p role="alert">La liste des messages est indisponible.</p>
          <button mat-button type="button" (click)="list.reload()">Réessayer</button>
        } @else if (list.hasValue()) {
          @let result = list.value();
          @if (!result.can_see_addresses) {
            <p class="text-sm text-text-muted">Les adresses e-mail sont masquées pour votre rôle.</p>
          }
          @if (error()) { <p role="alert" class="text-danger-ink">{{ error() }}</p> }
          @if (result.messages.length) {
            <ul class="space-y-3">
              @for (m of result.messages; track m.id) {
                @let handled = status(m.handled_at);
                <li class="rounded-lg border border-line bg-surface p-4" data-testid="contact-message-row">
                  <div class="flex flex-wrap items-start justify-between gap-3">
                    <div class="min-w-0 space-y-1">
                      <p class="font-semibold">{{ m.subject_label }} · {{ m.name }}</p>
                      <p class="break-all text-sm text-text-muted">
                        {{ m.email }}
                        @if (m.email_masked) { <span class="text-xs">(masquée)</span> }
                        · reçu le {{ dateTime(m.created_at) }}
                      </p>
                      @if (m.order_reference) {
                        <p class="text-sm">
                          Référence de commande :
                          @if (m.order_id) {
                            <a class="text-link underline" [routerLink]="['/orders', m.order_id]">{{ m.order_reference }}</a>
                          } @else {
                            {{ m.order_reference }}
                          }
                        </p>
                      }
                    </div>
                    <gelyan-admin-status-badge [label]="handled.label" [family]="handled.family" />
                  </div>
                  <p class="mt-3 whitespace-pre-wrap break-words">{{ m.message }}</p>
                  <div class="mt-3 flex flex-wrap items-center gap-2">
                    <button mat-stroked-button type="button" [disabled]="busyId() === m.id" (click)="toggleHandled(m)">
                      {{ m.handled_at ? 'Rouvrir le message' : 'Marquer comme traité' }}
                    </button>
                    @if (m.handled_at) {
                      <span class="text-xs text-text-muted">Traité le {{ dateTime(m.handled_at) }}</span>
                    }
                  </div>
                </li>
              }
            </ul>
          } @else {
            <p role="status">Aucun message pour cette recherche.</p>
          }
          <div class="flex items-center gap-2">
            @if (page() > 1) {
              <button mat-button type="button" (click)="page.update((p) => p - 1)">Page précédente</button>
            }
            <span class="text-sm text-text-muted">Page {{ page() }} sur {{ pages() }}</span>
            @if (page() < pages()) {
              <button mat-button type="button" (click)="page.update((p) => p + 1)">Page suivante</button>
            }
          </div>
        } @else {
          <p role="status">Chargement des messages…</p>
        }
      }
    </section>
  `,
})
export class ContactMessagesPageComponent {
  private readonly api = inject(GelyanAPIService);
  private readonly scope = inject(AdminScopeService);
  protected readonly store = this.scope.activeStore;
  protected readonly query = signal('');
  protected readonly state = signal<'' | 'pending' | 'handled'>('');
  protected readonly page = signal(1);
  protected readonly busyId = signal<string | null>(null);
  protected readonly error = signal('');
  protected readonly dateTime = formatAdminDateTime;
  protected readonly status = (handledAt: string | null | undefined) =>
    handledAt ? CONTACT_MESSAGE_HANDLED_LABELS.handled : CONTACT_MESSAGE_HANDLED_LABELS.pending;
  protected readonly params = computed(() => {
    const store = this.store();
    if (!store) return undefined;
    return {
      store_id: store.id,
      page: this.page(),
      handled: this.state() === 'pending' ? false : this.state() === 'handled' ? true : undefined,
      q: this.query() || undefined,
    };
  });
  protected readonly list = listAdminContactMessagesResource(this.params);
  protected readonly pages = computed(() => {
    const value = this.list.hasValue() ? this.list.value() : null;
    return value ? Math.max(1, Math.ceil(value.total / value.page_size)) : 1;
  });

  protected search(event: Event, value: string): void {
    event.preventDefault();
    this.query.set(value.trim());
    this.page.set(1);
  }

  protected async toggleHandled(message: ContactMessageDto): Promise<void> {
    const store = this.store();
    if (!store || this.busyId()) return;
    this.error.set('');
    this.busyId.set(message.id);
    try {
      await firstValueFrom(this.api.markAdminContactMessageHandled(message.id, {
        store_id: store.id,
        handled: !message.handled_at,
      }));
      this.list.reload();
    } catch {
      this.error.set('L’état du message n’a pas pu être modifié. Réessayez dans un instant.');
    } finally {
      this.busyId.set(null);
    }
  }
}

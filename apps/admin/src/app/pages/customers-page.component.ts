import { Component, computed, inject, input, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { MatSnackBar } from '@angular/material/snack-bar';
import { RouterLink } from '@angular/router';
import {
  GelyanAPIService,
  getAdminCustomerResource,
  listAdminCustomersResource,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { formatAdminDate, formatAdminDateTime } from '../core/admin-dates';
import { translateAdminApiError } from '../core/admin-error';
import {
  type AdminCustomerAction,
  CUSTOMER_ACTION_COPY,
  customerAccountLabel,
  orderStatusLabel,
} from '../core/admin-status-labels';
import { ConfirmActionService } from '../core/confirm-action.service';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';

/**
 * « Clients » (P1.4a, spec §7): search and filters, masked email for roles that cannot manage
 * accounts. Customers are never created here: they register on the storefront.
 */
@Component({
  selector: 'gelyan-admin-customers',
  imports: [MatButtonModule, RouterLink, AdminStatusBadgeComponent],
  template: `
    <section class="space-y-4" aria-labelledby="customers-title">
      <h1 id="customers-title" class="text-2xl font-semibold">Clients</h1>
      <form class="flex flex-wrap items-end gap-x-4 gap-y-2" role="search" (submit)="search($event, q.value)">
        <label class="flex flex-col gap-1">
          <span class="text-sm">Nom ou adresse e-mail</span>
          <input #q class="min-h-11 rounded-md border border-control bg-surface px-3" type="search" name="q"
                 autocomplete="off" [value]="query()" />
        </label>
        <button mat-stroked-button type="submit">Rechercher</button>
        <label class="flex flex-col gap-1">
          <span class="text-sm">État</span>
          <select class="min-h-11 rounded-md border border-line bg-surface p-2" [value]="state()"
                  (change)="state.set($any($event.target).value); page.set(1)">
            <option value="">Tous les comptes</option>
            <option value="active">Actifs</option>
            <option value="unverified">Adresse non confirmée</option>
            <option value="inactive">Désactivés</option>
          </select>
        </label>
      </form>
      @if (list.error()) {
        <p role="alert">La liste des clients est indisponible.</p>
        <button mat-button type="button" (click)="list.reload()">Réessayer</button>
      } @else if (list.hasValue()) {
        @let result = list.value();
        @if (!result.can_manage) {
          <p class="text-sm text-text-muted">Les adresses e-mail sont masquées pour votre rôle.</p>
        }
        @if (result.customers.length) {
          <div class="overflow-x-auto rounded-lg border border-line bg-surface">
            <table class="w-full text-left text-sm">
              <caption class="sr-only">Clients, {{ result.total }} au total</caption>
              <thead>
                <tr class="border-b border-line">
                  <th scope="col" class="p-3">Client</th>
                  <th scope="col" class="p-3">Adresse e-mail</th>
                  <th scope="col" class="p-3">État</th>
                  <th scope="col" class="p-3">Commandes</th>
                  <th scope="col" class="p-3">Créé le</th>
                </tr>
              </thead>
              <tbody>
                @for (c of result.customers; track c.id) {
                  @let state = accountLabel(c.is_active, c.is_verified);
                  <tr class="border-b border-line last:border-0" data-testid="customer-row">
                    <th scope="row" class="p-3 font-semibold">
                      <a class="inline-flex min-h-11 items-center text-link underline" [routerLink]="['/customers', c.id]">
                        {{ c.first_name }} {{ c.last_name }}</a>
                      <span class="block text-xs font-normal text-text-muted">{{ c.channel_name }}</span>
                    </th>
                    <td class="break-all p-3" data-testid="customer-email">{{ c.email }}</td>
                    <td class="p-3"><gelyan-admin-status-badge [label]="state.label" [family]="state.family" /></td>
                    <td class="p-3">{{ c.order_count }}</td>
                    <td class="p-3">{{ date(c.created_at) }}</td>
                  </tr>
                }
              </tbody>
            </table>
          </div>
        } @else {
          <p role="status">Aucun client pour cette recherche.</p>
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
        <p role="status">Chargement des clients…</p>
      }
    </section>
  `,
})
export class CustomersPageComponent {
  protected readonly query = signal('');
  protected readonly state = signal<'' | 'active' | 'unverified' | 'inactive'>('');
  protected readonly page = signal(1);
  protected readonly accountLabel = customerAccountLabel;
  protected readonly date = formatAdminDate;
  private readonly params = computed(() => {
    const state = this.state();
    return {
      q: this.query() || undefined,
      active: state === 'inactive' ? false : state === 'active' || state === 'unverified' ? true : undefined,
      verified: state === 'unverified' ? false : state === 'active' ? true : undefined,
      page: this.page(),
    };
  });
  protected readonly list = listAdminCustomersResource(this.params);
  protected readonly pages = computed(() => {
    const value = this.list.hasValue() ? this.list.value() : null;
    return value ? Math.max(1, Math.ceil(value.total / value.page_size)) : 1;
  });

  protected search(event: Event, value: string): void {
    event.preventDefault();
    this.query.set(value.trim());
    this.page.set(1);
  }
}

@Component({
  selector: 'gelyan-admin-customer-detail',
  imports: [MatButtonModule, RouterLink, AdminStatusBadgeComponent],
  template: `
    <section class="space-y-6" aria-labelledby="customer-title">
      <a class="inline-flex min-h-11 items-center text-link underline" routerLink="/customers">Retour aux clients</a>
      @if (detail.error()) {
        <p role="alert">Ce client est introuvable.</p>
      } @else if (detail.hasValue()) {
        @let d = detail.value();
        @let c = d.customer;
        @let state = accountLabel(c.is_active, c.is_verified);
        <header class="space-y-2">
          <h1 id="customer-title" class="text-2xl font-semibold">{{ c.first_name }} {{ c.last_name }}</h1>
          <p class="break-all" data-testid="customer-email">{{ c.email }}</p>
          <gelyan-admin-status-badge [label]="state.label" [family]="state.family" />
        </header>

        <dl class="grid gap-x-6 gap-y-2 rounded-lg border border-line bg-surface p-4 sm:grid-cols-2">
          <div><dt class="text-sm text-text-muted">Boutique</dt><dd>{{ c.channel_name }}</dd></div>
          <div><dt class="text-sm text-text-muted">Compte créé le</dt><dd>{{ date(c.created_at) }}</dd></div>
          <div><dt class="text-sm text-text-muted">Adresse confirmée le</dt><dd>{{ d.email_verified_at ? dateTime(d.email_verified_at) : 'Pas encore confirmée' }}</dd></div>
          <div><dt class="text-sm text-text-muted">Dernière connexion</dt><dd>{{ d.last_login_at ? dateTime(d.last_login_at) : 'Jamais' }}</dd></div>
          <div><dt class="text-sm text-text-muted">Sessions ouvertes</dt><dd>{{ d.active_session_count }}</dd></div>
          @if (d.phone) { <div><dt class="text-sm text-text-muted">Téléphone</dt><dd>{{ d.phone }}</dd></div> }
          @if (d.company_name) { <div><dt class="text-sm text-text-muted">Société</dt><dd>{{ d.company_name }}</dd></div> }
          @if (d.siren) { <div><dt class="text-sm text-text-muted">SIREN</dt><dd>{{ d.siren }}</dd></div> }
          @if (d.vat_number) { <div><dt class="text-sm text-text-muted">TVA intracommunautaire</dt><dd>{{ d.vat_number }}</dd></div> }
        </dl>

        @if (d.can_manage) {
          <section class="space-y-3" aria-labelledby="customer-actions-title">
            <h2 id="customer-actions-title" class="text-lg font-semibold">Actions sur le compte</h2>
            <div class="flex flex-wrap gap-2">
              @if (c.is_active) {
                <!-- A reset only applies to a confirmed address; an unconfirmed one gets its link again. -->
                @if (c.is_verified) {
                  <button mat-stroked-button type="button" [disabled]="busy()" (click)="run('send_password_reset')">{{ copy.send_password_reset.label }}</button>
                } @else {
                  <button mat-stroked-button type="button" [disabled]="busy()" (click)="run('resend_verification')">{{ copy.resend_verification.label }}</button>
                }
                <button mat-stroked-button type="button" [disabled]="busy() || d.active_session_count === 0" (click)="run('revoke_sessions')">{{ copy.revoke_sessions.label }}</button>
                <button mat-stroked-button type="button" class="admin-destructive-button" [disabled]="busy()" (click)="run('deactivate')">{{ copy.deactivate.label }}</button>
              } @else {
                <button mat-stroked-button type="button" [disabled]="busy()" (click)="run('reactivate')">{{ copy.reactivate.label }}</button>
              }
            </div>
            <p class="text-sm text-text-muted">Pour effacer un compte, utilisez une demande RGPD : les factures restent archivées le temps légal.</p>
          </section>
        } @else {
          <p class="text-sm text-text-muted">Votre rôle permet de consulter ce client, pas d’agir sur son compte.</p>
        }

        <section class="space-y-3" aria-labelledby="customer-orders-title">
          <h2 id="customer-orders-title" class="text-lg font-semibold">Commandes</h2>
          @if (d.orders_total > d.orders_page_size) {
            <p class="text-sm text-text-muted" data-testid="customer-orders-range">
              Commandes {{ (d.orders_page - 1) * d.orders_page_size + 1 }} à
              {{ (d.orders_page - 1) * d.orders_page_size + d.orders.length }} sur {{ d.orders_total }}, des plus récentes aux plus anciennes.
            </p>
          }
          @if (d.orders.length) {
            <ul class="divide-y divide-line rounded-lg border border-line bg-surface">
              @for (o of d.orders; track o.id) {
                @let status = orderStatus(o.order_status);
                <li class="flex flex-wrap items-center justify-between gap-3 p-3">
                  <a class="inline-flex min-h-11 items-center font-semibold text-link underline" [routerLink]="['/orders', o.id]">{{ o.order_number }}</a>
                  <span>{{ date(o.created_at) }}</span>
                  <gelyan-admin-status-badge [label]="status.label" [family]="status.family" />
                  <span>{{ o.grand_total_display }}</span>
                </li>
              }
            </ul>
            @if (d.orders_total > d.orders_page_size) {
              <nav class="flex flex-wrap gap-2" aria-label="Pages des commandes du client">
                <button mat-stroked-button type="button" [disabled]="d.orders_page <= 1" (click)="ordersPage.set(d.orders_page - 1)">Commandes plus récentes</button>
                <button mat-stroked-button type="button" [disabled]="d.orders_page * d.orders_page_size >= d.orders_total" (click)="ordersPage.set(d.orders_page + 1)">Commandes plus anciennes</button>
              </nav>
            }
          } @else {
            <p>Aucune commande rattachée à ce compte.</p>
          }
        </section>

        <section class="space-y-3" aria-labelledby="customer-addresses-title">
          <h2 id="customer-addresses-title" class="text-lg font-semibold">Adresses enregistrées</h2>
          @if (d.addresses.length) {
            <ul class="grid gap-3 sm:grid-cols-2">
              @for (a of d.addresses; track a.id) {
                <li class="rounded-lg border border-line bg-surface p-3 text-sm">
                  <address class="not-italic">
                    {{ a.address.first_name }} {{ a.address.last_name }}<br />
                    @if (a.address.company) { {{ a.address.company }}<br /> }
                    {{ a.address.street_line1 }}<br />
                    @if (a.address.street_line2) { {{ a.address.street_line2 }}<br /> }
                    {{ a.address.postcode }} {{ a.address.city }} · {{ a.address.country_code }}
                  </address>
                  @if (a.is_default_shipping) { <p class="mt-1 text-xs text-text-muted">Livraison par défaut</p> }
                  @if (a.is_default_billing) { <p class="text-xs text-text-muted">Facturation par défaut</p> }
                </li>
              }
            </ul>
          } @else {
            <p>Aucune adresse enregistrée.</p>
          }
        </section>
      } @else {
        <p role="status">Chargement du client…</p>
      }
    </section>
  `,
})
export class CustomerDetailPageComponent {
  readonly id = input.required<string>();
  private readonly api = inject(GelyanAPIService);
  private readonly confirmAction = inject(ConfirmActionService);
  private readonly snackbar = inject(MatSnackBar);
  protected readonly ordersPage = signal(1);
  protected readonly detail = getAdminCustomerResource(this.id, computed(() => ({ orders_page: this.ordersPage() })));
  protected readonly busy = signal(false);
  protected readonly copy = CUSTOMER_ACTION_COPY;
  protected readonly accountLabel = customerAccountLabel;
  protected readonly orderStatus = orderStatusLabel;
  protected readonly date = formatAdminDate;
  protected readonly dateTime = formatAdminDateTime;

  protected async run(action: AdminCustomerAction): Promise<void> {
    const copy = CUSTOMER_ACTION_COPY[action];
    const confirmed = await this.confirmAction.confirm({
      title: copy.title,
      message: copy.message,
      confirmLabel: copy.confirm,
      destructive: copy.destructive,
    });
    if (!confirmed) return;
    this.busy.set(true);
    try {
      const result = await firstValueFrom(this.api.postAdminCustomerAction(this.id(), { action }));
      // Nothing is sent while the reset is suspended after an address change: say so.
      const message = result.outcome === 'reset_embargoed'
        ? `Aucun lien envoyé : l’adresse e-mail vient de changer, la réinitialisation est suspendue jusqu’au ${formatAdminDateTime(result.reset_available_at ?? null)}.`
        : copy.done;
      this.snackbar.open(message, 'Fermer', { duration: result.outcome === 'reset_embargoed' ? 10000 : 5000, politeness: 'polite' });
      this.detail.reload();
    } catch (err) {
      this.snackbar.open(translateAdminApiError(err, 'L’action n’a pas abouti. Réessayez.'), 'Fermer', {
        duration: 8000,
        politeness: 'assertive',
      });
    } finally {
      this.busy.set(false);
    }
  }
}

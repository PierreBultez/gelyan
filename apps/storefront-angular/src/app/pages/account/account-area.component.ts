import { Component, ElementRef, afterNextRender, computed, effect, inject, input, signal } from '@angular/core';
import { FormField, FormRoot, email, form, maxLength, minLength, required, validate } from '@angular/forms/signals';
import { Router, RouterLink, RouterLinkActive, RouterOutlet } from '@angular/router';
import {
  type CustomerDocumentDto,
  type CustomerOrderDetailDto,
  type CustomerOrderSummaryDto,
  GelyanAPIService,
  type SavedAddressDto,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { AccountService } from '../../core/account.service';
import { addressLine, downloadErrorMessage, orderStatusLabel, policyMessage, saveBlob } from '../../core/account-text';
import { formatDateFr } from '../../core/format';
import { problemOf, problemOfDownload } from '../../core/problem';
import { SeoService } from '../../core/seo.service';
import { localViolations } from '../../core/password-policy';
import { FieldComponent, describedBy } from '../../ui/field.component';
import { PasswordChecklistComponent } from '../../ui/password-checklist.component';
import { OrderDetailViewComponent } from './order-detail-view.component';

/** Read state of a customer-area list: a failure is never shown as an empty account. */
type LoadState = 'loading' | 'ready' | 'error';

const AREA_LINKS = [
  { path: '/compte', label: 'Tableau de bord', exact: true },
  { path: '/compte/commandes', label: 'Mes commandes', exact: false },
  { path: '/compte/adresses', label: 'Mes adresses', exact: false },
  { path: '/compte/informations', label: 'Mes informations', exact: false },
  { path: '/compte/confidentialite', label: 'Confidentialité', exact: false },
];

/**
 * Customer area shell: browser-only (the SSR shell is generic), revalidates the session on entry
 * and redirects to the sign-in page as soon as it is over (here or in another tab). Cart changes
 * made at sign-in are announced by the app shell (`kp-cart-notice`).
 */
@Component({
  selector: 'gelyan-account-area',
  imports: [RouterOutlet, RouterLink, RouterLinkActive],
  template: `
    <div class="kp-section kp-stack gap-6">
      @if (logoutFailed()) {
        <div id="logout-error" class="kp-alert kp-alert--warning kp-stack gap-3" role="alert" tabindex="-1" data-testid="logout-error">
          <p>La déconnexion n’a pas pu être confirmée : votre session est peut-être encore ouverte sur cet appareil.
            Vérifiez votre connexion, puis réessayez.</p>
          <button class="kp-btn kp-btn--primary self-start" type="button" (click)="logout()" [disabled]="loggingOut()">Réessayer la déconnexion</button>
        </div>
      } @else if (account.customer(); as me) {
        <div class="flex flex-wrap items-center justify-between gap-x-6">
          <p class="kp-lead">Bonjour {{ me.first_name }}</p>
          <button class="kp-btn kp-btn--tertiary" type="button" (click)="logout()" [disabled]="loggingOut()" data-testid="logout">
            Se déconnecter
          </button>
        </div>
        <nav aria-label="Mon compte" class="kp-tabs max-md:flex-wrap">
          @for (link of links; track link.path) {
            <a class="kp-tab" [routerLink]="link.path" routerLinkActive #rla="routerLinkActive"
               [routerLinkActiveOptions]="{ exact: link.exact }"
               [attr.aria-current]="rla.isActive ? 'page' : null">{{ link.label }}</a>
          }
        </nav>
        <div>
          <router-outlet />
        </div>
      } @else if (unavailable()) {
        <div class="kp-alert kp-alert--warning kp-stack gap-3" role="alert" data-testid="account-unavailable">
          <p>Votre compte est momentanément indisponible. Réessayez dans un instant.</p>
          <button class="kp-btn kp-btn--secondary self-start" type="button" (click)="check()">Réessayer</button>
        </div>
      } @else {
        <p role="status">Chargement de votre compte…</p>
      }
    </div>
  `,
})
export class AccountAreaComponent {
  protected readonly account = inject(AccountService);
  private readonly router = inject(Router);
  protected readonly links = AREA_LINKS;
  protected readonly logoutFailed = signal(false);
  protected readonly loggingOut = signal(false);
  protected readonly unavailable = signal(false);
  private checked = false;

  constructor() {
    inject(SeoService).setPage({ title: 'Mon compte', noindex: true });
    afterNextRender(() => this.check());
    // Session over (expiry, sign-out in another tab, erasure): leave the account pages.
    effect(() => {
      if (this.checked && this.account.customer() === null && !this.loggingOut()) {
        void this.toSignIn();
      }
    });
  }

  /** Revalidate the session on entry; a transient failure is not a sign-out. */
  protected async check(): Promise<void> {
    this.unavailable.set(false);
    const me = await this.account.refresh(true);
    this.checked = true;
    if (me === null) {
      await this.toSignIn();
    } else if (me === undefined) {
      this.unavailable.set(true);
    }
  }

  private async toSignIn(): Promise<void> {
    await this.router.navigate(['/compte/connexion'], { queryParams: { retour: this.router.url } });
  }

  /**
   * Leave only once the server confirmed the sign-out. Otherwise hide the account data, say the
   * session may still be open and offer to try again.
   */
  protected async logout(): Promise<void> {
    if (this.loggingOut()) return;
    this.loggingOut.set(true);
    try {
      const result = await this.account.logout();
      if (result === 'signed_out') {
        this.logoutFailed.set(false);
        await this.router.navigateByUrl('/');
      } else {
        this.logoutFailed.set(true);
        requestAnimationFrame(() => document.getElementById('logout-error')?.focus());
      }
    } finally {
      this.loggingOut.set(false);
    }
  }
}

/** Orders of the customer: number, date, status badge, total. The date joins the number on a phone. */
@Component({
  selector: 'gelyan-orders-table',
  imports: [RouterLink],
  template: `
    <table class="kp-table">
      <caption class="sr-only">{{ caption() }}</caption>
      <thead>
        <tr>
          <th scope="col">Commande</th><th scope="col" class="max-sm:hidden">Date</th>
          <th scope="col">Statut</th><th scope="col" class="r">Total</th>
        </tr>
      </thead>
      <tbody>
        @for (o of orders(); track o.id) {
          <tr>
            <th scope="row">
              <a class="kp-link" [routerLink]="['/compte/commandes', o.id]">{{ o.order_number }}</a>
              <span class="kp-xs kp-muted block sm:hidden">{{ date(o.created_at) }}</span>
            </th>
            <td class="max-sm:hidden">{{ date(o.created_at) }}</td>
            <td><span class="kp-badge kp-badge--wrap">{{ status(o.order_status) }}</span></td>
            <td class="r whitespace-nowrap">{{ o.grand_total_display }}</td>
          </tr>
        }
      </tbody>
    </table>
  `,
})
class OrdersTableComponent {
  readonly orders = input.required<readonly CustomerOrderSummaryDto[]>();
  readonly caption = input.required<string>();
  protected readonly status = orderStatusLabel;

  protected date(iso: string): string {
    return formatDateFr(iso) ?? '';
  }
}

// ---------------------------------------------------------------------------
// Dashboard
// ---------------------------------------------------------------------------

@Component({
  selector: 'gelyan-account-dashboard',
  imports: [OrdersTableComponent, RouterLink],
  template: `
    <section class="kp-stack gap-6" aria-labelledby="dashboard-title">
      <h1 id="dashboard-title" class="kp-h1">Mon compte</h1>
      <section class="kp-stack gap-3" aria-labelledby="dashboard-orders">
        <h2 id="dashboard-orders" class="kp-h2">Dernières commandes</h2>
        @if (ordersState() === 'loading') {
          <p role="status">Chargement de vos commandes…</p>
        } @else if (ordersState() === 'error') {
          <div class="kp-alert kp-alert--warning kp-stack gap-2" role="alert" data-testid="dashboard-orders-error">
            <p>Vos commandes n’ont pas pu être chargées.</p>
            <button class="kp-btn kp-btn--secondary self-start" type="button" (click)="load()">Réessayer</button>
          </div>
        } @else if (orders().length === 0) {
          <p>Vous n’avez pas encore commandé avec ce compte.</p>
        } @else {
          <gelyan-orders-table [orders]="orders()" caption="Mes dernières commandes" />
          <a class="kp-link" routerLink="/compte/commandes">Toutes mes commandes</a>
        }
      </section>
      <section class="kp-stack gap-3" aria-labelledby="dashboard-addresses">
        <h2 id="dashboard-addresses" class="kp-h2">Adresses par défaut</h2>
        @if (addressesState() === 'loading') {
          <p role="status">Chargement de vos adresses…</p>
        } @else if (addressesState() === 'error') {
          <div class="kp-alert kp-alert--warning kp-stack gap-2" role="alert" data-testid="dashboard-addresses-error">
            <p>Vos adresses n’ont pas pu être chargées.</p>
            <button class="kp-btn kp-btn--secondary self-start" type="button" (click)="load()">Réessayer</button>
          </div>
        } @else {
          @if (defaultShipping(); as a) {
            <p>Livraison : {{ line(a.address) }}</p>
          }
          @if (defaultBilling(); as a) {
            <p>Facturation : {{ line(a.address) }}</p>
          }
          @if (!defaultShipping() && !defaultBilling()) {
            <p>Aucune adresse enregistrée.</p>
          }
        }
        <a class="kp-link" routerLink="/compte/adresses">Gérer mes adresses</a>
      </section>
      <p class="kp-sm">
        Un article à retourner ? <a class="kp-link" routerLink="/retractation">Exercer mon droit de rétractation</a>
      </p>
    </section>
  `,
})
export class AccountDashboardComponent {
  private readonly api = inject(GelyanAPIService);
  protected readonly orders = signal<CustomerOrderSummaryDto[]>([]);
  protected readonly addresses = signal<SavedAddressDto[]>([]);
  protected readonly ordersState = signal<LoadState>('loading');
  protected readonly addressesState = signal<LoadState>('loading');
  protected readonly defaultShipping = computed(() => this.addresses().find((a) => a.is_default_shipping));
  protected readonly defaultBilling = computed(() => this.addresses().find((a) => a.is_default_billing));
  protected readonly line = addressLine;

  constructor() {
    afterNextRender(() => this.load());
  }

  /** A failed read is shown as such, never as an empty account. */
  protected async load(): Promise<void> {
    this.ordersState.set('loading');
    this.addressesState.set('loading');
    await Promise.all([
      firstValueFrom(this.api.listCustomerOrders({ page: 1 })).then(
        (page) => {
          this.orders.set(page.orders.slice(0, 3));
          this.ordersState.set('ready');
        },
        () => this.ordersState.set('error'),
      ),
      firstValueFrom(this.api.listCustomerAddresses()).then(
        (list) => {
          this.addresses.set(list);
          this.addressesState.set('ready');
        },
        () => this.addressesState.set('error'),
      ),
    ]);
  }
}


// ---------------------------------------------------------------------------
// Orders
// ---------------------------------------------------------------------------

@Component({
  selector: 'gelyan-account-orders',
  imports: [OrdersTableComponent, RouterLink],
  template: `
    <section class="kp-stack gap-5" aria-labelledby="orders-title">
      <h1 id="orders-title" class="kp-h1">Mes commandes</h1>
      @if (state() === 'error') {
        <div class="kp-alert kp-alert--warning kp-stack gap-2" role="alert" data-testid="orders-error">
          <p>Vos commandes n’ont pas pu être chargées.</p>
          <button class="kp-btn kp-btn--secondary self-start" type="button" (click)="go(page())">Réessayer</button>
        </div>
      } @else if (state() === 'loading') {
        <p role="status">Chargement de vos commandes…</p>
      } @else if (orders().length === 0) {
        <p>Vous n’avez pas encore commandé avec ce compte.</p>
        <p class="kp-sm">Une commande passée sans compte se suit avec le lien reçu par e-mail.
          <a class="kp-link" routerLink="/suivi-commande">Suivre une commande</a></p>
      } @else {
        <gelyan-orders-table [orders]="orders()" caption="Mes commandes, de la plus récente à la plus ancienne" />
        @if (pages() > 1) {
          <nav aria-label="Pages de commandes" class="flex items-center gap-3">
            <button class="kp-btn kp-btn--secondary" type="button" [disabled]="page() <= 1" (click)="go(page() - 1)">Page précédente</button>
            <span>Page {{ page() }} sur {{ pages() }}</span>
            <button class="kp-btn kp-btn--secondary" type="button" [disabled]="page() >= pages()" (click)="go(page() + 1)">Page suivante</button>
          </nav>
        }
      }
    </section>
  `,
})
export class AccountOrdersComponent {
  private readonly api = inject(GelyanAPIService);
  protected readonly orders = signal<CustomerOrderSummaryDto[]>([]);
  protected readonly state = signal<LoadState>('loading');
  protected readonly page = signal(1);
  protected readonly pages = signal(1);

  constructor() {
    afterNextRender(() => this.go(1));
  }

  /** Load one page; a failure shows an error with a retry of that page, never the previous one. */
  protected async go(page: number): Promise<void> {
    this.state.set('loading');
    this.page.set(page);
    try {
      const result = await firstValueFrom(this.api.listCustomerOrders({ page }));
      this.orders.set(result.orders);
      this.page.set(result.page);
      this.pages.set(Math.max(1, Math.ceil(result.total / result.page_size)));
      this.state.set('ready');
    } catch {
      this.orders.set([]);
      this.state.set('error');
    }
  }
}

@Component({
  selector: 'gelyan-account-order',
  imports: [RouterLink, OrderDetailViewComponent],
  template: `
    <section class="kp-stack gap-5" aria-labelledby="order-title">
      <a class="kp-link" routerLink="/compte/commandes">Retour à mes commandes</a>
      <h1 id="order-title" class="kp-h1">Ma commande</h1>
      @if (order(); as o) {
        <gelyan-order-detail-view [order]="o" (download)="download($event)" />
      } @else if (missing()) {
        <p role="alert">Cette commande est introuvable.</p>
      } @else if (loadFailed()) {
        <div class="kp-alert kp-alert--warning kp-stack gap-2" role="alert" data-testid="order-error">
          <p>Cette commande n’a pas pu être chargée.</p>
          <button class="kp-btn kp-btn--secondary self-start" type="button" (click)="load()">Réessayer</button>
        </div>
      }
      @if (error()) { <p class="kp-error" role="alert">{{ error() }}</p> }
    </section>
  `,
})
export class AccountOrderComponent {
  private readonly api = inject(GelyanAPIService);
  readonly id = input.required<string>();
  protected readonly order = signal<CustomerOrderDetailDto | null>(null);
  protected readonly missing = signal(false);
  protected readonly loadFailed = signal(false);
  protected readonly error = signal('');

  constructor() {
    afterNextRender(() => this.load());
  }

  protected async load(): Promise<void> {
    this.missing.set(false);
    this.loadFailed.set(false);
    try {
      this.order.set(await firstValueFrom(this.api.getCustomerOrder(this.id())));
    } catch (err) {
      // 404 is the only answer for an order that is not this customer's (spec §5).
      if (problemOf(err)?.status === 404) this.missing.set(true);
      else this.loadFailed.set(true);
    }
  }

  protected async download(doc: CustomerDocumentDto): Promise<void> {
    this.error.set('');
    try {
      const blob = await firstValueFrom(doc.kind === 'credit_memo'
        ? this.api.downloadCustomerCreditMemoPdf(doc.id)
        : this.api.downloadCustomerInvoicePdf(doc.id));
      saveBlob(blob, `${doc.number}.pdf`);
    } catch (err) {
      this.error.set(downloadErrorMessage(await problemOfDownload(err)));
    }
  }
}

// ---------------------------------------------------------------------------
// Addresses
// ---------------------------------------------------------------------------

const EMPTY_ADDRESS = {
  first_name: '', last_name: '', company: '', street_line1: '', street_line2: '',
  postcode: '', city: '', region: '', country_code: 'FR', phone: '',
  is_default_billing: false, is_default_shipping: false,
};

@Component({
  selector: 'gelyan-account-addresses',
  imports: [FormRoot, FormField, FieldComponent],
  template: `
    <section class="kp-stack gap-5" aria-labelledby="addresses-title">
      <h1 id="addresses-title" class="kp-h1">Mes adresses</h1>
      <p id="addresses-status" class="sr-only" role="status">{{ status() }}</p>
      @if (actionError()) {
        <p id="addresses-action-error" class="kp-error" role="alert" tabindex="-1" data-testid="addresses-action-error">{{ actionError() }}</p>
      }
      @if (listState() === 'loading') {
        <p role="status">Chargement de vos adresses…</p>
      } @else if (listState() === 'error') {
        <div class="kp-alert kp-alert--warning kp-stack gap-2" role="alert" data-testid="addresses-error">
          <p>Vos adresses n’ont pas pu être chargées.</p>
          <button class="kp-btn kp-btn--secondary self-start" type="button" (click)="load()">Réessayer</button>
        </div>
      } @else if (addresses().length === 0) {
        <p>Aucune adresse enregistrée.</p>
      }
      <ul class="grid gap-4 sm:grid-cols-2">
        @for (a of addresses(); track a.id) {
          <li class="kp-card kp-stack gap-2 p-4" data-testid="saved-address">
            <address class="not-italic">{{ line(a.address) }}</address>
            @if (a.is_default_shipping) { <span class="kp-sm kp-strong">Adresse de livraison par défaut</span> }
            @if (a.is_default_billing) { <span class="kp-sm kp-strong">Adresse de facturation par défaut</span> }
            <div class="flex flex-wrap gap-2">
              <button class="kp-btn kp-btn--secondary" type="button" (click)="edit(a)">
                Modifier<span class="sr-only"> l’adresse {{ line(a.address) }}</span></button>
              @if (!a.is_default_shipping || !a.is_default_billing) {
                <button class="kp-btn kp-btn--ghost" type="button" (click)="makeDefault(a)">
                  Utiliser par défaut<span class="sr-only"> : {{ line(a.address) }}</span></button>
              }
              <button class="kp-btn kp-btn--ghost" type="button" (click)="remove(a)">
                Supprimer<span class="sr-only"> l’adresse {{ line(a.address) }}</span></button>
            </div>
          </li>
        }
      </ul>
      @if (!editing() && listState() === 'ready' && addresses().length < 20) {
        <button class="kp-btn kp-btn--primary self-start" type="button" (click)="edit(null)">Ajouter une adresse</button>
      }
      @if (editing()) {
        <form id="address-form" class="kp-stack gap-4" [formRoot]="addressForm" novalidate aria-labelledby="address-form-title">
          <h2 id="address-form-title" class="kp-h2" tabindex="-1">{{ editingId() ? 'Modifier l’adresse' : 'Nouvelle adresse' }}</h2>
          @if (error()) { <p id="account-error" class="kp-error" role="alert" tabindex="-1">{{ error() }}</p> }
          <div class="grid gap-4 sm:grid-cols-2">
            <kp-field label="Prénom" for="addr-first" [error]="err('first_name', 'Indiquez un prénom.')">
              <input id="addr-first" class="kp-input w-full" autocomplete="given-name" [formField]="addressForm.first_name"
                     [attr.aria-invalid]="err('first_name', 'x') ? 'true' : null"
                     [attr.aria-describedby]="describedBy('addr-first', false, err('first_name', 'x'))" />
            </kp-field>
            <kp-field label="Nom" for="addr-last" [error]="err('last_name', 'Indiquez un nom.')">
              <input id="addr-last" class="kp-input w-full" autocomplete="family-name" [formField]="addressForm.last_name"
                     [attr.aria-invalid]="err('last_name', 'x') ? 'true' : null"
                     [attr.aria-describedby]="describedBy('addr-last', false, err('last_name', 'x'))" />
            </kp-field>
          </div>
          <kp-field label="Société" for="addr-company" [optional]="true">
            <input id="addr-company" class="kp-input w-full" autocomplete="organization" [formField]="addressForm.company" />
          </kp-field>
          <kp-field label="Adresse" for="addr-street" [error]="err('street_line1', 'Indiquez une adresse.')">
            <input id="addr-street" class="kp-input w-full" autocomplete="address-line1" [formField]="addressForm.street_line1"
                   [attr.aria-invalid]="err('street_line1', 'x') ? 'true' : null"
                   [attr.aria-describedby]="describedBy('addr-street', false, err('street_line1', 'x'))" />
          </kp-field>
          <kp-field label="Complément d’adresse" for="addr-street2" [optional]="true">
            <input id="addr-street2" class="kp-input w-full" autocomplete="address-line2" [formField]="addressForm.street_line2" />
          </kp-field>
          <div class="grid gap-4 sm:grid-cols-[10rem_1fr]">
            <kp-field label="Code postal" for="addr-postcode" [error]="err('postcode', 'Indiquez un code postal.')">
              <input id="addr-postcode" class="kp-input w-full" autocomplete="postal-code" [formField]="addressForm.postcode"
                     [attr.aria-invalid]="err('postcode', 'x') ? 'true' : null"
                     [attr.aria-describedby]="describedBy('addr-postcode', false, err('postcode', 'x'))" />
            </kp-field>
            <kp-field label="Ville" for="addr-city" [error]="err('city', 'Indiquez une ville.')">
              <input id="addr-city" class="kp-input w-full" autocomplete="address-level2" [formField]="addressForm.city"
                     [attr.aria-invalid]="err('city', 'x') ? 'true' : null"
                     [attr.aria-describedby]="describedBy('addr-city', false, err('city', 'x'))" />
            </kp-field>
          </div>
          <kp-field label="Région, État ou province" for="addr-region" [optional]="true">
            <input id="addr-region" class="kp-input w-full" autocomplete="address-level1" [formField]="addressForm.region" />
          </kp-field>
          <kp-field label="Pays (code à deux lettres, par exemple FR)" for="addr-country" [error]="err('country_code', 'Indiquez un code pays à deux lettres.')">
            <input id="addr-country" class="kp-input w-24" autocomplete="country" [formField]="addressForm.country_code"
                   [attr.aria-invalid]="err('country_code', 'x') ? 'true' : null"
                   [attr.aria-describedby]="describedBy('addr-country', false, err('country_code', 'x'))" />
          </kp-field>
          <kp-field label="Téléphone" for="addr-phone" [optional]="true">
            <input id="addr-phone" class="kp-input w-full" type="tel" autocomplete="tel" [formField]="addressForm.phone" />
          </kp-field>
          <label class="flex items-center gap-2"><input type="checkbox" [formField]="addressForm.is_default_shipping" /> Adresse de livraison par défaut</label>
          <label class="flex items-center gap-2"><input type="checkbox" [formField]="addressForm.is_default_billing" /> Adresse de facturation par défaut</label>
          <div class="flex gap-3">
            <button class="kp-btn kp-btn--primary" type="submit" [disabled]="busy()">Enregistrer l’adresse</button>
            <button class="kp-btn kp-btn--ghost" type="button" (click)="cancel()">Annuler</button>
          </div>
        </form>
      }
    </section>
  `,
})
export class AccountAddressesComponent {
  private readonly api = inject(GelyanAPIService);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  protected readonly describedBy = describedBy;
  protected readonly line = addressLine;
  protected readonly addresses = signal<SavedAddressDto[]>([]);
  protected readonly editing = signal(false);
  protected readonly editingId = signal<string | null>(null);
  protected readonly announced = signal(false);
  protected readonly busy = signal(false);
  protected readonly error = signal('');
  protected readonly actionError = signal('');
  protected readonly status = signal('');
  protected readonly listState = signal<LoadState>('loading');
  protected readonly model = signal({ ...EMPTY_ADDRESS });
  protected readonly addressForm = form(this.model, (v) => {
    for (const f of [v.first_name, v.last_name, v.street_line1, v.postcode, v.city, v.country_code]) required(f);
    minLength(v.country_code, 2);
    maxLength(v.country_code, 2);
    maxLength(v.street_line1, 255);
  }, {
    submission: {
      action: async () => this.save(),
      onInvalid: () => {
        this.announced.set(true);
        this.error.set('Vérifiez les champs signalés.');
        this.focus('account-error');
      },
    },
  });

  constructor() {
    afterNextRender(() => this.load());
  }

  protected err(field: keyof typeof EMPTY_ADDRESS, message: string): string | null {
    return this.announced() && this.addressForm[field]().invalid() ? message : null;
  }

  protected async load(): Promise<void> {
    try {
      this.addresses.set(await firstValueFrom(this.api.listCustomerAddresses()));
      this.listState.set('ready');
    } catch {
      // Keep what is on screen after a mutation; a first failed read shows the error state.
      if (this.listState() !== 'ready') this.listState.set('error');
    }
  }

  private focus(id: string): void {
    requestAnimationFrame(() => this.host.nativeElement.querySelector<HTMLElement>(`#${id}`)?.focus());
  }

  protected edit(a: SavedAddressDto | null): void {
    this.announced.set(false);
    this.error.set('');
    this.editingId.set(a?.id ?? null);
    this.model.set(a ? {
      first_name: a.address.first_name, last_name: a.address.last_name, company: a.address.company ?? '',
      street_line1: a.address.street_line1, street_line2: a.address.street_line2 ?? '',
      postcode: a.address.postcode, city: a.address.city, region: a.address.region ?? '',
      country_code: a.address.country_code,
      phone: a.address.phone ?? '',
      is_default_billing: a.is_default_billing, is_default_shipping: a.is_default_shipping,
    } : { ...EMPTY_ADDRESS });
    this.editing.set(true);
    this.focus('address-form-title');
  }

  protected cancel(): void {
    this.editing.set(false);
  }

  private async save(): Promise<void> {
    if (this.busy()) return;
    this.busy.set(true);
    const m = this.model();
    const body = {
      address: {
        first_name: m.first_name, last_name: m.last_name, company: m.company.trim() || null,
        street_line1: m.street_line1, street_line2: m.street_line2.trim() || null,
        postcode: m.postcode, city: m.city, region: m.region.trim() || null,
        country_code: m.country_code.trim().toUpperCase(),
        phone: m.phone.trim() || null,
      },
      is_default_billing: m.is_default_billing,
      is_default_shipping: m.is_default_shipping,
    };
    try {
      const id = this.editingId();
      await firstValueFrom(id ? this.api.updateCustomerAddress(id, body) : this.api.createCustomerAddress(body));
      this.editing.set(false);
      this.status.set('Adresse enregistrée.');
      await this.load();
    } catch (err) {
      const code = problemOf(err)?.code;
      this.error.set(code === 'address_limit_reached'
        ? 'Vous avez atteint le nombre maximal de 20 adresses. Supprimez-en une pour en ajouter.'
        : code === 'validation_failed' || problemOf(err)?.status === 422
          ? 'Vérifiez l’adresse saisie : le pays et le code postal doivent être valides.'
          : 'L’enregistrement n’a pas abouti. Réessayez dans un instant.');
      this.focus('account-error');
    } finally {
      this.busy.set(false);
    }
  }

  protected async makeDefault(a: SavedAddressDto): Promise<void> {
    await this.mutate(
      () => firstValueFrom(this.api.setCustomerDefaultAddress(a.id, { billing: true, shipping: true })),
      'Adresse par défaut mise à jour.',
      'L’adresse par défaut n’a pas été modifiée. Réessayez dans un instant.',
    );
  }

  protected async remove(a: SavedAddressDto): Promise<void> {
    if (!confirm(`Supprimer l’adresse ${addressLine(a.address)} ?`)) return;
    await this.mutate(
      () => firstValueFrom(this.api.deleteCustomerAddress(a.id)),
      'Adresse supprimée.',
      'L’adresse n’a pas été supprimée. Réessayez dans un instant.',
    );
  }

  /** Announce a success only once the server confirmed it; on failure keep the list and say so. */
  private async mutate(run: () => Promise<unknown>, done: string, failed: string): Promise<void> {
    if (this.busy()) return;
    this.busy.set(true);
    this.status.set('');
    this.actionError.set('');
    try {
      await run();
      this.status.set(done);
      await this.load();
    } catch (err) {
      this.actionError.set(problemOf(err)?.status === 404 ? 'Cette adresse n’existe plus. La liste a été mise à jour.' : failed);
      if (problemOf(err)?.status === 404) await this.load();
      this.focus('addresses-action-error');
    } finally {
      this.busy.set(false);
    }
  }
}

// ---------------------------------------------------------------------------
// Profile, password, email
// ---------------------------------------------------------------------------

@Component({
  selector: 'gelyan-account-profile',
  imports: [FormRoot, FormField, FieldComponent, PasswordChecklistComponent],
  template: `
    <div class="kp-stack gap-8">
      <h1 class="kp-h1">Mes informations</h1>
      <p class="sr-only" role="status">{{ status() }}</p>

      <form class="kp-stack gap-4" [formRoot]="profileForm" novalidate aria-labelledby="profile-title">
        <h2 id="profile-title" class="kp-h2">Profil</h2>
        @if (profileError()) { <p class="kp-error" role="alert">{{ profileError() }}</p> }
        <div class="grid gap-4 sm:grid-cols-2">
          <kp-field label="Prénom" for="me-first"><input id="me-first" class="kp-input w-full" autocomplete="given-name" [formField]="profileForm.first_name" /></kp-field>
          <kp-field label="Nom" for="me-last"><input id="me-last" class="kp-input w-full" autocomplete="family-name" [formField]="profileForm.last_name" /></kp-field>
        </div>
        <kp-field label="Téléphone" for="me-phone" [optional]="true"><input id="me-phone" class="kp-input w-full" type="tel" autocomplete="tel" [formField]="profileForm.phone" /></kp-field>
        <kp-field label="Société" for="me-company" [optional]="true"><input id="me-company" class="kp-input w-full" autocomplete="organization" [formField]="profileForm.company_name" /></kp-field>
        <div class="grid gap-4 sm:grid-cols-2">
          <kp-field label="SIREN" for="me-siren" [optional]="true" hint="9 chiffres."><input id="me-siren" class="kp-input w-full" inputmode="numeric" aria-describedby="me-siren-hint" [formField]="profileForm.siren" /></kp-field>
          <kp-field label="Numéro de TVA intracommunautaire" for="me-vat" [optional]="true"><input id="me-vat" class="kp-input w-full" [formField]="profileForm.vat_number" /></kp-field>
        </div>
        <p class="kp-sm">Vos commandes passées gardent les informations du moment de la commande.</p>
        <button class="kp-btn kp-btn--primary self-start" type="submit">Enregistrer mon profil</button>
      </form>

      <form class="kp-stack gap-4" [formRoot]="passwordForm" novalidate aria-labelledby="password-title">
        <h2 id="password-title" class="kp-h2">Mot de passe</h2>
        @if (passwordError()) { <p class="kp-error" role="alert">{{ passwordError() }}</p> }
        <kp-field label="Mot de passe actuel" for="pw-current">
          <input id="pw-current" class="kp-input w-full" type="password" autocomplete="current-password" [formField]="passwordForm.current" />
        </kp-field>
        <kp-field label="Nouveau mot de passe" for="pw-new">
          <input id="pw-new" class="kp-input w-full" type="password" autocomplete="new-password" aria-describedby="pw-new-hint" [formField]="passwordForm.next" />
          <kp-password-checklist for="pw-new" [password]="password().next" [email]="account.customer()?.email ?? null" />
        </kp-field>
        <p class="kp-sm">Vos autres sessions ouvertes seront fermées.</p>
        <button class="kp-btn kp-btn--primary self-start" type="submit">Changer mon mot de passe</button>
      </form>

      <form class="kp-stack gap-4" [formRoot]="emailForm" novalidate aria-labelledby="email-title">
        <h2 id="email-title" class="kp-h2">Adresse e-mail</h2>
        <p>Adresse actuelle : <span class="kp-strong">{{ account.customer()?.email }}</span></p>
        @if (account.customer()?.email_change_pending) {
          <p class="kp-sm">Un changement d’adresse attend votre confirmation dans la nouvelle boîte de réception.</p>
        }
        @if (emailError()) { <p class="kp-error" role="alert">{{ emailError() }}</p> }
        <kp-field label="Nouvelle adresse e-mail" for="em-new">
          <input id="em-new" class="kp-input w-full" type="email" autocomplete="email" [formField]="emailForm.email" />
        </kp-field>
        <kp-field label="Mot de passe actuel" for="em-password">
          <input id="em-password" class="kp-input w-full" type="password" autocomplete="current-password" [formField]="emailForm.password" />
        </kp-field>
        <p class="kp-sm">Nous enverrons un lien de confirmation à la nouvelle adresse et un avis à l’adresse actuelle.</p>
        <button class="kp-btn kp-btn--primary self-start" type="submit">Changer mon adresse e-mail</button>
      </form>
    </div>
  `,
})
export class AccountProfileComponent {
  private readonly api = inject(GelyanAPIService);
  protected readonly account = inject(AccountService);
  protected readonly status = signal('');
  protected readonly profileError = signal('');
  protected readonly passwordError = signal('');
  protected readonly emailError = signal('');

  protected readonly profile = signal({ first_name: '', last_name: '', phone: '', company_name: '', siren: '', vat_number: '' });
  protected readonly profileForm = form(this.profile, (v) => {
    required(v.first_name);
    required(v.last_name);
  }, { submission: { action: async () => this.saveProfile(), onInvalid: () => this.profileError.set('Indiquez votre prénom et votre nom.') } });

  protected readonly password = signal({ current: '', next: '' });
  protected readonly passwordForm = form(this.password, (v) => {
    required(v.current);
    required(v.next);
    validate(v.next, ({ value }) =>
      localViolations(value(), this.account.customer()?.email).length > 0 ? { kind: 'password_policy' } : undefined);
  }, {
    submission: {
      action: async () => this.changePassword(),
      onInvalid: () => this.passwordError.set(this.password().current
        ? policyMessage(localViolations(this.password().next, this.account.customer()?.email))
        : 'Indiquez votre mot de passe actuel.'),
    },
  });

  protected readonly emailModel = signal({ email: '', password: '' });
  protected readonly emailForm = form(this.emailModel, (v) => {
    required(v.email);
    email(v.email);
    required(v.password);
  }, { submission: { action: async () => this.changeEmail(), onInvalid: () => this.emailError.set('Indiquez une adresse e-mail valide et votre mot de passe.') } });

  constructor() {
    afterNextRender(async () => {
      const me = await this.account.refresh();
      if (me) {
        this.profile.set({
          first_name: me.first_name, last_name: me.last_name, phone: me.phone ?? '',
          company_name: me.company_name ?? '', siren: me.siren ?? '', vat_number: me.vat_number ?? '',
        });
      }
    });
  }

  private async saveProfile(): Promise<void> {
    this.profileError.set('');
    try {
      const p = this.profile();
      this.account.setCustomer(await firstValueFrom(this.api.updateCustomerProfile(p)));
      this.status.set('Profil enregistré.');
    } catch (err) {
      const fields = problemOf(err)?.extensions['errors'];
      this.profileError.set(fields && typeof fields === 'object' && 'siren' in fields
        ? 'Le SIREN doit compter 9 chiffres et être valide.'
        : 'Vérifiez les informations saisies.');
    }
  }

  private async changePassword(): Promise<void> {
    this.passwordError.set('');
    const { current, next } = this.password();
    try {
      await firstValueFrom(this.api.changeCustomerPassword({ current_password: current, new_password: next }));
      this.password.set({ current: '', next: '' });
      this.status.set('Mot de passe changé. Vos autres sessions sont fermées.');
    } catch (err) {
      const problem = problemOf(err);
      this.passwordError.set(problem?.code === 'password_policy_violation'
        ? policyMessage(problem.extensions['rules'])
        : problem?.code === 'invalid_credentials' ? 'Le mot de passe actuel est incorrect.'
          : problem?.status === 429 ? 'Trop de tentatives. Réessayez plus tard.'
            : 'Le changement n’a pas abouti. Réessayez dans un instant.');
    }
  }

  private async changeEmail(): Promise<void> {
    this.emailError.set('');
    const { email: address, password } = this.emailModel();
    try {
      await firstValueFrom(this.api.requestCustomerEmailChange({ new_email: address, current_password: password }));
      this.emailModel.set({ email: '', password: '' });
      this.status.set('Un lien de confirmation a été envoyé à la nouvelle adresse.');
      await this.account.refresh(true);
    } catch (err) {
      const problem = problemOf(err);
      this.emailError.set(problem?.code === 'invalid_credentials' ? 'Le mot de passe actuel est incorrect.'
        : problem?.status === 429 ? 'Trop de tentatives. Réessayez plus tard.'
          : 'Vérifiez la nouvelle adresse e-mail.');
    }
  }
}

// ---------------------------------------------------------------------------
// Privacy
// ---------------------------------------------------------------------------

@Component({
  selector: 'gelyan-account-privacy',
  imports: [RouterLink],
  template: `
    <section class="kp-stack gap-4" aria-labelledby="account-privacy-title">
      <h1 id="account-privacy-title" class="kp-h1">Confidentialité</h1>
      <p>Vous pouvez demander l’accès à vos données, leur récupération dans un fichier, ou leur effacement.</p>
      <p>
        Fermer votre compte efface votre compte, vos adresses et vos paniers. Vos factures restent archivées
        le temps prévu par la loi, puis sont anonymisées.
      </p>
      <a class="kp-link" routerLink="/confidentialite">Exercer mes droits ou fermer mon compte</a>
    </section>
  `,
})
export class AccountPrivacyComponent {}

import { Component, DestroyRef, ElementRef, afterNextRender, inject, signal } from '@angular/core';
import { FormField, FormRoot, email, form, maxLength, required } from '@angular/forms/signals';
import { RouterLink } from '@angular/router';
import { type CustomerDocumentDto, type CustomerOrderDetailDto, GelyanAPIService } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { downloadErrorMessage, onLinkToken, saveBlob } from '../../core/account-text';
import { problemOf, problemOfDownload } from '../../core/problem';
import { SeoService } from '../../core/seo.service';
import { FieldComponent, describedBy } from '../../ui/field.component';
import { OrderDetailViewComponent } from './order-detail-view.component';

/** Filled by the confirmation page through the history entry: neither value ever enters the address. */
function fromConfirmation(): { order_number: string; email: string } {
  const state = (typeof history === 'undefined' ? null : history.state) as Record<string, unknown> | null;
  const text = (value: unknown) => (typeof value === 'string' ? value : '');
  return { order_number: text(state?.['order_number']), email: text(state?.['email']) };
}

/**
 * Guest order tracking (spec §6): `/suivi-commande#t=<token>`. The fragment is read once in the
 * browser, removed from the address bar, and posted in a body; the token is held in memory only.
 * A wrong or expired link always shows the same message and the new-link form, which never
 * reveals whether an order exists.
 */
@Component({
  selector: 'gelyan-tracking-page',
  imports: [FormRoot, FormField, RouterLink, FieldComponent, OrderDetailViewComponent],
  template: `
    <section class="kp-section kp-stack mx-auto max-w-[48rem] gap-6" aria-labelledby="tracking-title">
      <h1 id="tracking-title" class="kp-h1">Suivre ma commande</h1>
      @switch (state()) {
        @case ('loading') { <p role="status">Chargement de votre commande…</p> }
        @case ('unavailable') {
          <div id="tracking-unavailable" class="kp-alert kp-alert--warning kp-stack gap-3" role="alert" tabindex="-1" data-testid="tracking-unavailable">
            <p>Le suivi de commande est momentanément indisponible. Votre lien reste valable : réessayez dans un instant.</p>
            <button class="kp-btn kp-btn--secondary self-start" type="button" (click)="retry()">Réessayer</button>
          </div>
        }
        @case ('order') {
          @if (order(); as o) {
            <gelyan-order-detail-view [order]="o" (download)="download($event)" />
            @if (downloadError()) { <p class="kp-error" role="alert">{{ downloadError() }}</p> }
            <p class="kp-sm">Ce lien est personnel : ne le transférez pas.
              <a class="kp-link" routerLink="/retractation">Exercer mon droit de rétractation</a></p>
          }
        }
        @default {
          @if (state() === 'invalid') {
            <p id="tracking-invalid" class="kp-alert kp-alert--warning" role="alert" tabindex="-1" data-testid="tracking-invalid">
              Ce lien de suivi n’est pas valable ou a expiré. Demandez-en un nouveau ci-dessous.
            </p>
          }
          @if (sent()) {
            <p id="tracking-sent" role="status" tabindex="-1" data-testid="tracking-sent">
              Si ces informations correspondent à une commande passée sans compte, un nouveau lien vient d’être
              envoyé à l’adresse e-mail de la commande. L’ancien lien ne fonctionne plus.
            </p>
          } @else {
            <p>Indiquez le numéro de votre commande et l’adresse e-mail utilisée pour la passer. Nous vous enverrons un lien de suivi.</p>
            <form class="kp-panel kp-pad kp-stack gap-4" [formRoot]="request" novalidate>
              @if (error()) { <p id="account-error" class="kp-error" role="alert" tabindex="-1">{{ error() }}</p> }
              <kp-field label="Numéro de commande" for="track-number" hint="Il figure dans l’e-mail de confirmation."
                        [error]="announced() && request.order_number().invalid() ? 'Indiquez le numéro de commande.' : null">
                <input id="track-number" class="kp-input w-full" [formField]="request.order_number"
                       [attr.aria-invalid]="announced() && request.order_number().invalid() ? 'true' : null"
                       [attr.aria-describedby]="describedBy('track-number', true, announced() && request.order_number().invalid() ? 'x' : null)" />
              </kp-field>
              <kp-field label="Adresse e-mail" for="track-email"
                        [error]="announced() && request.email().invalid() ? 'Indiquez une adresse e-mail valide.' : null">
                <input id="track-email" class="kp-input w-full" type="email" autocomplete="email" [formField]="request.email"
                       [attr.aria-invalid]="announced() && request.email().invalid() ? 'true' : null"
                       [attr.aria-describedby]="describedBy('track-email', false, announced() && request.email().invalid() ? 'x' : null)" />
              </kp-field>
              <button class="kp-btn kp-btn--primary self-start" type="submit" [disabled]="busy()">Recevoir un lien de suivi</button>
            </form>
          }
          <p class="kp-sm">Vous avez un compte ? <a class="kp-link" routerLink="/compte/commandes">Voir mes commandes</a></p>
        }
      }
    </section>
  `,
})
export class TrackingPageComponent {
  private readonly api = inject(GelyanAPIService);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  protected readonly describedBy = describedBy;
  protected readonly state = signal<'form' | 'loading' | 'order' | 'invalid' | 'unavailable'>('form');
  protected readonly order = signal<CustomerOrderDetailDto | null>(null);
  protected readonly sent = signal(false);
  protected readonly busy = signal(false);
  protected readonly announced = signal(false);
  protected readonly error = signal('');
  protected readonly downloadError = signal('');
  /** Last link opened (kept in memory for a retry after a transient failure). */
  private token: string | null = null;
  /** Token of the order on screen: downloads always match the order shown. */
  private shownToken: string | null = null;
  /** Each look-up gets a generation; a slower answer to an older link is ignored. */
  private generation = 0;

  protected readonly model = signal(fromConfirmation());
  protected readonly request = form(this.model, (v) => {
    required(v.order_number);
    maxLength(v.order_number, 64);
    required(v.email);
    email(v.email);
  }, {
    submission: {
      action: async () => this.ask(),
      onInvalid: () => {
        this.announced.set(true);
        this.error.set('Vérifiez les champs signalés.');
        this.focus('account-error');
      },
    },
  });

  constructor() {
    inject(SeoService).setPage({ title: 'Suivre ma commande', noindex: true });
    const destroyRef = inject(DestroyRef);
    afterNextRender(() =>
      onLinkToken(destroyRef, (token) => {
        this.token = token;
        if (token) {
          this.sent.set(false);
          void this.lookup(token);
        }
      }),
    );
  }

  private focus(id: string): void {
    requestAnimationFrame(() => this.host.nativeElement.querySelector<HTMLElement>(`#${id}`)?.focus());
  }

  private async lookup(token: string): Promise<void> {
    const generation = ++this.generation;
    this.state.set('loading');
    this.order.set(null);
    this.shownToken = null;
    this.downloadError.set('');
    try {
      const order = await firstValueFrom(this.api.lookupTrackedOrder({ token }, { transferCache: false }));
      if (generation !== this.generation) return;
      this.order.set(order);
      this.shownToken = token;
      this.state.set('order');
    } catch (err) {
      if (generation !== this.generation) return;
      const problem = problemOf(err);
      if (problem?.code === 'tracking_link_invalid' || problem?.status === 404) {
        // The server's answer for a wrong, expired or revoked link: offer a new one.
        this.token = null;
        this.state.set('invalid');
        this.focus('tracking-invalid');
      } else {
        // Network or server failure: the link may still be valid, keep it for a retry.
        this.state.set('unavailable');
        this.focus('tracking-unavailable');
      }
    }
  }

  protected retry(): void {
    if (this.token) void this.lookup(this.token);
  }

  private async ask(): Promise<void> {
    if (this.busy()) return;
    this.busy.set(true);
    this.error.set('');
    try {
      const { order_number, email: address } = this.model();
      await firstValueFrom(this.api.requestTrackingLink({ order_number: order_number.trim(), email: address }));
      this.sent.set(true);
      this.focus('tracking-sent');
    } catch (err) {
      this.error.set(problemOf(err)?.status === 429
        ? 'Trop de demandes. Patientez quelques minutes, puis réessayez.'
        : 'La demande n’a pas abouti. Réessayez dans un instant.');
      this.focus('account-error');
    } finally {
      this.busy.set(false);
    }
  }

  protected async download(doc: CustomerDocumentDto): Promise<void> {
    const token = this.shownToken;
    if (!token) return;
    this.downloadError.set('');
    try {
      const blob = await firstValueFrom(this.api.downloadTrackedOrderDocument(doc.id, { token, kind: doc.kind }));
      saveBlob(blob, `${doc.number}.pdf`);
    } catch (err) {
      this.downloadError.set(downloadErrorMessage(await problemOfDownload(err)));
    }
  }
}

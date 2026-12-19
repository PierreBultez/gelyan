import { isPlatformBrowser } from '@angular/common';
import { HttpErrorResponse } from '@angular/common/http';
import { Component, ElementRef, PLATFORM_ID, effect, inject, signal } from '@angular/core';
import { FormField, FormRoot, email, form, maxLength, required, validate } from '@angular/forms/signals';
import { RouterLink } from '@angular/router';
import { GelyanAPIService, type ContactMessageRequestDto } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { StoreContextService } from '../core/store-context.service';

interface Draft {
  name: string;
  email: string;
  subject: 'order' | 'product' | 'return_withdrawal' | 'other';
  order_reference: string;
  message: string;
  website: string;
}

const SUBJECTS: readonly { value: Draft['subject']; label: string }[] = [
  { value: 'order', label: 'Une commande' },
  { value: 'product', label: 'Un produit' },
  { value: 'return_withdrawal', label: 'Un retour ou une rétractation' },
  { value: 'other', label: 'Autre' },
];

interface FormToken {
  token: string;
  issuedAt: number;
  minFillSeconds: number;
}

/** Contact form (`docs/specs/legal-cms-sitemap-and-contact.md §4`). */
@Component({
  selector: 'kp-contact-form',
  imports: [FormRoot, FormField, RouterLink],
  template: `
    <section class="kp-stack gap-4 border-t border-border pt-6" aria-labelledby="contact-form-title">
      <h2 id="contact-form-title" class="kp-h2">Formulaire de contact</h2>
      @if (sent()) {
        <div class="kp-stack gap-3" role="status" tabindex="-1" data-testid="contact-confirmation">
          <p>Votre message a bien été envoyé au vendeur.</p>
          <button class="kp-btn self-start" type="button" (click)="reset()">Envoyer un autre message</button>
        </div>
      } @else {
        <form class="kp-stack gap-4" [formRoot]="contact" novalidate>
          @if (validationAnnounced()) {
            <p id="contact-errors" role="alert" tabindex="-1">Vérifiez les champs signalés avant d’envoyer votre message.</p>
          }
          <div class="grid gap-3 sm:grid-cols-2">
            <label class="grid gap-1">
              <span>Nom</span>
              <input class="kp-input w-full" autocomplete="name" [formField]="contact.name"
                     [attr.aria-invalid]="validationAnnounced() && contact.name().invalid() ? 'true' : null"
                     [attr.aria-describedby]="validationAnnounced() && contact.name().invalid() ? 'contact-name-error' : null" />
              @if (validationAnnounced() && contact.name().invalid()) {
                <span id="contact-name-error" class="kp-sm">Indiquez votre nom (100 caractères au plus).</span>
              }
            </label>
            <label class="grid gap-1">
              <span>Adresse e-mail</span>
              <input class="kp-input w-full" type="email" autocomplete="email" [formField]="contact.email"
                     [attr.aria-invalid]="validationAnnounced() && contact.email().invalid() ? 'true' : null"
                     [attr.aria-describedby]="validationAnnounced() && contact.email().invalid() ? 'contact-email-error' : null" />
              @if (validationAnnounced() && contact.email().invalid()) {
                <span id="contact-email-error" class="kp-sm">Indiquez une adresse e-mail valide.</span>
              }
            </label>
          </div>
          <label class="grid gap-1">
            <span>Sujet</span>
            <select class="kp-input w-full" [formField]="contact.subject">
              @for (option of subjects; track option.value) {
                <option [value]="option.value">{{ option.label }}</option>
              }
            </select>
          </label>
          <label class="grid gap-1">
            Numéro de commande (facultatif)
            <span class="kp-sm">Nous ne vérifions pas ce numéro et ne l’affichons pas dans la confirmation.</span>
            <input class="kp-input w-full" autocomplete="off" [formField]="contact.order_reference"
                   [attr.aria-describedby]="validationAnnounced() && contact.order_reference().invalid() ? 'contact-order-error' : null" />
            @if (validationAnnounced() && contact.order_reference().invalid()) {
              <span id="contact-order-error" class="kp-sm">Limitez la référence à 120 caractères.</span>
            }
          </label>
          <label class="grid gap-1">
            <span>Message</span>
            <textarea class="kp-input w-full" rows="6" [formField]="contact.message"
                      [attr.aria-invalid]="validationAnnounced() && contact.message().invalid() ? 'true' : null"
                      [attr.aria-describedby]="validationAnnounced() && contact.message().invalid() ? 'contact-message-error' : null"></textarea>
            @if (validationAnnounced() && contact.message().invalid()) {
              <span id="contact-message-error" class="kp-sm">Écrivez un message de 5 000 caractères au plus.</span>
            }
          </label>
          <label class="hidden" aria-hidden="true">
            Site web (ne pas remplir)
            <input type="text" tabindex="-1" autocomplete="off" [formField]="contact.website" />
          </label>
          @if (error()) {
            <p id="contact-submit-error" role="alert" tabindex="-1">{{ error() }}</p>
          }
          <button class="kp-btn kp-btn--primary self-start" type="submit" [disabled]="submitting()">
            {{ submitting() ? 'Envoi…' : 'Envoyer le message' }}
          </button>
        </form>
        <p class="kp-sm">
          Les informations saisies sont traitées par {{ store.legalEntityName() }} pour répondre à votre demande
          (mesures précontractuelles ou intérêt légitime). Les champs nom, adresse e-mail et message sont obligatoires
          pour vous répondre ; sans eux, nous ne pouvons pas traiter la demande.
          Elles sont conservées {{ store.contactRetentionHandledDays() }} jours après leur traitement,
          ou {{ store.contactRetentionUnhandledDays() }} jours sans traitement, puis supprimées.
          <a class="kp-link" routerLink="/legal/donnees-personnelles">Politique de confidentialité</a>.
        </p>
      }
    </section>
  `,
})
export class ContactFormComponent {
  protected readonly store = inject(StoreContextService);
  private readonly api = inject(GelyanAPIService);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly browser = isPlatformBrowser(inject(PLATFORM_ID));
  protected readonly subjects = SUBJECTS;
  protected readonly draft = signal<Draft>({
    name: '',
    email: '',
    subject: 'order',
    order_reference: '',
    message: '',
    website: '',
  });
  protected readonly error = signal('');
  protected readonly validationAnnounced = signal(false);
  protected readonly submitting = signal(false);
  protected readonly sent = signal(false);
  private token: FormToken | null = null;

  protected readonly contact = form(this.draft, (value) => {
    required(value.name);
    validate(value.name, ({ value: current }) =>
      current().trim().length === 0
        ? { kind: 'required' }
        : [...current()].length <= 100
          ? undefined
          : { kind: 'maxLength' });
    required(value.email);
    email(value.email);
    maxLength(value.email, 254);
    validate(value.email, ({ value: current }) => {
      const address = current().trim();
      if (!address) return undefined;
      const separator = address.lastIndexOf('@');
      const domain = separator >= 0 ? address.slice(separator + 1) : '';
      return domain.includes('.') ? undefined : { kind: 'email' };
    });
    required(value.message);
    validate(value.message, ({ value: current }) =>
      current().trim().length === 0
        ? { kind: 'required' }
        : [...current()].length <= 5000
          ? undefined
          : { kind: 'maxLength' });
    validate(value.order_reference, ({ value: current }) =>
      [...current()].length <= 120 ? undefined : { kind: 'maxLength' });
  }, {
    submission: {
      action: async () => {
        const draft = this.draft();
        if (!draft.name.trim() || !draft.email.trim() || !draft.message.trim()) {
          this.announceValidation();
          return;
        }
        await this.send();
      },
      onInvalid: () => this.announceValidation(),
    },
  });

  constructor() {
    if (this.browser) {
      effect(() => {
        // The token is bound to the store; wait for the shared bootstrap to know its code.
        if (this.store.storeCode()) void this.loadToken();
      });
    }
  }

  private async loadToken(): Promise<void> {
    try {
      const response = await firstValueFrom(
        this.api.getContactFormToken(
          this.store.storeCode() ? { store: this.store.storeCode() } : undefined,
          { transferCache: false },
        ),
      );
      this.token = {
        token: response.token,
        issuedAt: Date.now(),
        minFillSeconds: response.min_fill_seconds,
      };
    } catch {
      this.token = null;
    }
  }

  private async send(): Promise<void> {
    if (this.submitting()) return;
    this.submitting.set(true);
    this.error.set('');
    const draft = this.draft();
    try {
      if (!this.token) await this.loadToken();
      if (!this.token) {
        this.error.set('Le formulaire n’est pas disponible pour le moment. Réessayez dans un instant.');
        this.focus('contact-submit-error');
        return;
      }
      const wait = this.token.minFillSeconds * 1000 - (Date.now() - this.token.issuedAt);
      if (wait > 0) {
        await new Promise<void>((resolve) => setTimeout(resolve, wait));
      }
      const body: ContactMessageRequestDto = {
        name: draft.name.trim(),
        email: draft.email.trim(),
        subject: draft.subject,
        order_reference: draft.order_reference.trim() || null,
        message: draft.message.trim(),
        website: draft.website,
        store: this.store.storeCode() || undefined,
        form_token: this.token.token,
      };
      await firstValueFrom(this.api.createContactMessage(body, { transferCache: false }));
      this.validationAnnounced.set(false);
      this.sent.set(true);
      this.token = null;
      this.focus('contact-confirmation');
    } catch (error) {
      const apiType =
        error instanceof HttpErrorResponse
          ? String((error.error as { type?: string } | null)?.type ?? '')
          : '';
      if (error instanceof HttpErrorResponse && error.status === 429) {
        this.error.set('Trop de messages envoyés en peu de temps. Patientez avant de réessayer.');
      } else if (
        error instanceof HttpErrorResponse &&
        error.status === 422 &&
        (apiType.endsWith('invalid_contact_form_token') ||
          apiType.endsWith('contact_form_too_fast'))
      ) {
        // Keep the draft and obtain a fresh token. The next click waits for the minimum fill
        // delay again, so an old tab never remains permanently unusable.
        this.token = null;
        await this.loadToken();
        this.error.set(
          'Le formulaire a été renouvelé. Votre message est conservé : renvoyez-le pour continuer.',
        );
      } else if (error instanceof HttpErrorResponse && error.status === 422) {
        this.error.set('Le formulaire contient une information invalide. Vérifiez votre saisie puis réessayez.');
      } else {
        this.error.set('Nous n’avons pas pu envoyer votre message. Réessayez dans un instant.');
      }
      this.focus('contact-submit-error');
    } finally {
      this.submitting.set(false);
    }
  }

  protected reset(): void {
    this.sent.set(false);
    this.draft.set({ name: '', email: '', subject: 'order', order_reference: '', message: '', website: '' });
    this.token = null;
    if (this.browser) void this.loadToken();
  }

  private announceValidation(): void {
    this.validationAnnounced.set(true);
    this.focus('contact-errors');
  }

  private focus(id: string): void {
    requestAnimationFrame(() => this.host.nativeElement.querySelector<HTMLElement>(`#${id}`)?.focus());
  }
}

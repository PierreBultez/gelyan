import { HttpErrorResponse } from '@angular/common/http';
import { Component, ElementRef, inject, signal } from '@angular/core';
import { FormField, FormRoot, email, form, maxLength, required, validate } from '@angular/forms/signals';
import { GelyanAPIService, type PrivacyAcknowledgementDto, type PrivacyRightDto } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { SeoService } from '../core/seo.service';
import { StoreContextService } from '../core/store-context.service';

interface Draft {
  access: boolean;
  portability: boolean;
  erasure: boolean;
  given_name: string;
  family_name: string;
  reply_email: string;
  order_references: string;
  details: string;
}

const RIGHTS: { key: PrivacyRightDto; label: string; hint: string }[] = [
  { key: 'access', label: 'Accéder à mes données', hint: 'Une copie de vos données et des informations sur leur traitement.' },
  { key: 'portability', label: 'Récupérer mes données dans un fichier réutilisable', hint: 'Les données que vous avez fournies, dans un fichier JSON.' },
  { key: 'erasure', label: 'Effacer mes données', hint: 'Votre compte, vos adresses et vos paniers. Les pièces comptables restent archivées le temps prévu par la loi.' },
];

@Component({
  selector: 'gelyan-privacy-request-page',
  imports: [FormRoot, FormField],
  template: `
    <section class="kp-section kp-stack mx-auto max-w-[42rem] gap-5" aria-labelledby="privacy-title">
      <h1 id="privacy-title" class="kp-h1" tabindex="-1">Exercer mes droits sur mes données</h1>
      @if (ack(); as copy) {
        <div id="privacy-ack" class="kp-stack gap-3" role="status" tabindex="-1" data-testid="privacy-ack">
          <h2 class="kp-h2">Demande reçue</h2>
          <p>
            Si cette adresse correspond à une demande à traiter, vous allez recevoir un lien de confirmation.
            Il reste valable {{ copy.verification_minutes }} minutes et ne sert qu’une fois.
          </p>
          <dl>
            <dt class="font-semibold">Reçue le</dt><dd>{{ copy.received_at_display }}</dd>
            <dt class="font-semibold">Réponse au plus tard le</dt><dd>{{ copy.response_due_display }}</dd>
          </dl>
          <p>Sans message dans quelques minutes, vérifiez vos courriers indésirables ou déposez une nouvelle demande.</p>
        </div>
      } @else {
        <p>
          Vous pouvez demander l’accès à vos données, leur récupération ou leur effacement, sans compte client.
          Nous vous enverrons un lien pour confirmer que l’adresse e-mail est bien la vôtre.
        </p>
        @if (store.demoMode()) {
          <p>Boutique de démonstration : les messages sont capturés et ne partent pas.</p>
        }
        <form class="kp-stack gap-4" [formRoot]="request" novalidate>
          @if (validationAnnounced()) {
            <p id="privacy-errors" role="alert" tabindex="-1">Vérifiez les champs signalés avant d’envoyer votre demande.</p>
          }
          <fieldset class="kp-stack gap-3" [attr.aria-invalid]="validationAnnounced() && !anyRight() ? 'true' : null"
                    aria-describedby="privacy-rights-hint">
            <legend class="font-semibold">Ce que vous demandez</legend>
            <p id="privacy-rights-hint" class="kp-sm">Choisissez au moins une demande.</p>
            @for (right of rights; track right.key) {
              <label class="flex items-start gap-3">
                <input type="checkbox" class="mt-1" [formField]="request[right.key]" [attr.aria-describedby]="'privacy-hint-' + right.key" />
                <span class="grid gap-1">
                  <span>{{ right.label }}</span>
                  <span class="kp-sm" [id]="'privacy-hint-' + right.key">{{ right.hint }}</span>
                </span>
              </label>
            }
          </fieldset>
          <div class="grid gap-3 sm:grid-cols-2">
            <label class="grid gap-1">
              <span id="privacy-first-label">Prénom</span>
              <input class="kp-input w-full" autocomplete="given-name" [formField]="request.given_name"
                     aria-labelledby="privacy-first-label"
                     [attr.aria-invalid]="validationAnnounced() && (request.given_name().invalid() || !draft().given_name.trim()) ? 'true' : null"
                     [attr.aria-describedby]="validationAnnounced() && (request.given_name().invalid() || !draft().given_name.trim()) ? 'privacy-first-error' : null" />
              @if (validationAnnounced() && (request.given_name().invalid() || !draft().given_name.trim())) {
                <span id="privacy-first-error" class="kp-sm">Indiquez un prénom de 100 caractères au plus.</span>
              }
            </label>
            <label class="grid gap-1">
              <span id="privacy-last-label">Nom</span>
              <input class="kp-input w-full" autocomplete="family-name" [formField]="request.family_name"
                     aria-labelledby="privacy-last-label"
                     [attr.aria-invalid]="validationAnnounced() && (request.family_name().invalid() || !draft().family_name.trim()) ? 'true' : null"
                     [attr.aria-describedby]="validationAnnounced() && (request.family_name().invalid() || !draft().family_name.trim()) ? 'privacy-last-error' : null" />
              @if (validationAnnounced() && (request.family_name().invalid() || !draft().family_name.trim())) {
                <span id="privacy-last-error" class="kp-sm">Indiquez un nom de 100 caractères au plus.</span>
              }
            </label>
          </div>
          <label class="grid gap-1">
            <span id="privacy-email-label">Adresse e-mail pour la réponse</span>
            <input class="kp-input w-full" type="email" autocomplete="email" [formField]="request.reply_email"
                   aria-labelledby="privacy-email-label"
                   [attr.aria-invalid]="validationAnnounced() && request.reply_email().invalid() ? 'true' : null"
                   [attr.aria-describedby]="validationAnnounced() && request.reply_email().invalid() ? 'privacy-email-error' : null" />
            @if (validationAnnounced() && request.reply_email().invalid()) {
              <span id="privacy-email-error" class="kp-sm">Indiquez une adresse e-mail valide, de 254 caractères au plus.</span>
            }
          </label>
          <label class="grid gap-1">
            Numéros de commande (facultatif)
            <span class="kp-sm">Utile si vous avez commandé sans compte.</span>
            <input class="kp-input w-full" [formField]="request.order_references"
                   [attr.aria-describedby]="validationAnnounced() && request.order_references().invalid() ? 'privacy-references-error' : null" />
            @if (validationAnnounced() && request.order_references().invalid()) {
              <span id="privacy-references-error" class="kp-sm">Limitez les références à 500 caractères.</span>
            }
          </label>
          <label class="grid gap-1">
            Précisions (facultatif)
            <textarea class="kp-input w-full" rows="3" [formField]="request.details"
                      [attr.aria-describedby]="validationAnnounced() && request.details().invalid() ? 'privacy-details-error' : null"></textarea>
            @if (validationAnnounced() && request.details().invalid()) {
              <span id="privacy-details-error" class="kp-sm">Limitez les précisions à 2 000 caractères.</span>
            }
          </label>
          @if (error()) {
            <p id="privacy-submit-error" role="alert" tabindex="-1">{{ error() }}</p>
          }
          <button class="kp-btn kp-btn--primary self-start" type="submit" [disabled]="submitting()">Envoyer ma demande</button>
        </form>
      }
    </section>
  `,
})
export class PrivacyRequestPageComponent {
  protected readonly store = inject(StoreContextService);
  private readonly api = inject(GelyanAPIService);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  protected readonly rights = RIGHTS;
  protected readonly draft = signal<Draft>({
    access: false, portability: false, erasure: false,
    given_name: '', family_name: '', reply_email: '', order_references: '', details: '',
  });
  protected readonly ack = signal<PrivacyAcknowledgementDto | null>(null);
  protected readonly error = signal('');
  protected readonly validationAnnounced = signal(false);
  protected readonly submitting = signal(false);

  protected readonly request = form(this.draft, (value) => {
    required(value.given_name);
    required(value.family_name);
    required(value.reply_email);
    email(value.reply_email);
    maxLength(value.given_name, 100);
    maxLength(value.family_name, 100);
    maxLength(value.reply_email, 254);
    maxLength(value.order_references, 500);
    maxLength(value.details, 2000);
    validate(value.erasure, () => (this.anyRight() ? undefined : { kind: 'right_required' }));
  }, {
    submission: {
      action: async () => {
        const draft = this.draft();
        if (!this.anyRight() || !draft.given_name.trim() || !draft.family_name.trim()) {
          this.announceValidation();
          return;
        }
        await this.send();
      },
      onInvalid: () => this.announceValidation(),
    },
  });

  constructor() {
    inject(SeoService).setPage({ title: 'Exercer mes droits sur mes données', noindex: true });
  }

  protected anyRight(): boolean {
    const { access, portability, erasure } = this.draft();
    return access || portability || erasure;
  }

  private async send() {
    if (this.submitting()) return;
    this.submitting.set(true);
    this.error.set('');
    const draft = this.draft();
    try {
      const ack = await firstValueFrom(this.api.submitPrivacyRequest({
        rights: RIGHTS.map(r => r.key).filter(key => draft[key]),
        given_name: draft.given_name,
        family_name: draft.family_name,
        reply_email: draft.reply_email,
        order_references: draft.order_references.trim() || null,
        details: draft.details.trim() || null,
      }, { transferCache: false }));
      this.validationAnnounced.set(false);
      this.ack.set(ack);
      this.focus('privacy-ack');
    } catch (error) {
      this.error.set(error instanceof HttpErrorResponse && error.status === 429
        ? 'Trop de demandes en peu de temps. Patientez une minute puis réessayez.'
        : error instanceof HttpErrorResponse && error.status === 422
          ? 'Vérifiez votre adresse e-mail et les informations saisies, puis réessayez.'
          : 'Nous n’avons pas pu enregistrer votre demande. Réessayez dans un instant.');
      this.focus('privacy-submit-error');
    } finally {
      this.submitting.set(false);
    }
  }

  private announceValidation() {
    this.validationAnnounced.set(true);
    this.focus('privacy-errors');
  }

  private focus(id: string) {
    requestAnimationFrame(() => this.host.nativeElement.querySelector<HTMLElement>(`#${id}`)?.focus());
  }
}

import { HttpErrorResponse } from '@angular/common/http';
import { Component, DestroyRef, ElementRef, afterNextRender, inject, signal } from '@angular/core';
import { NavigationEnd, Router, RouterLink } from '@angular/router';
import { GelyanAPIService } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { SeoService } from '../core/seo.service';

type State = 'idle' | 'missing' | 'working' | 'done' | 'unavailable' | 'error';

/**
 * Read the capability token from the link's fragment (never sent to a server, never in SSR
 * state) and drop it from the address bar and history at once. Opening the page consumes
 * nothing: only the explicit button does.
 */
function takeFragmentToken(): string | null {
  const fragment = window.location.hash;
  if (!fragment) return null;
  history.replaceState(history.state, '', window.location.pathname);
  try {
    const token = decodeURIComponent(fragment.slice(1)).trim();
    return token && token.length <= 200 ? token : null;
  } catch {
    return null;
  }
}

abstract class CapabilityPage {
  protected readonly api = inject(GelyanAPIService);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  protected readonly state = signal<State>('idle');
  private token: string | null = null;

  constructor(title: string) {
    inject(SeoService).setPage({ title, noindex: true });
    const destroy = inject(DestroyRef);
    const router = inject(Router);
    afterNextRender(() => {
      const receiveLink = () => {
        this.token = takeFragmentToken();
        this.state.set(this.token ? 'idle' : 'missing');
      };
      receiveLink();
      const navigation = router.events.subscribe(event => {
        if (event instanceof NavigationEnd && window.location.hash && window.location.hash !== '#contenu') {
          receiveLink();
        }
      });
      destroy.onDestroy(() => navigation.unsubscribe());
    });
  }

  protected abstract perform(token: string): Promise<void>;

  protected async run() {
    const token = this.token;
    if (!token || this.state() === 'working') return;
    this.state.set('working');
    try {
      await this.perform(token);
      if (this.token === token) this.state.set('done');
    } catch (error) {
      if (this.token === token) {
        this.state.set(error instanceof HttpErrorResponse && (error.status === 409 || error.status === 404)
          ? 'unavailable' : 'error');
      }
    } finally {
      if (this.token === token) {
        if (this.state() === 'unavailable') this.token = null;
        requestAnimationFrame(() => this.host.nativeElement.querySelector<HTMLElement>('#privacy-outcome')?.focus());
      }
    }
  }
}

const UNAVAILABLE = `
  <div id="privacy-outcome" role="alert" tabindex="-1" class="kp-stack gap-3" data-testid="privacy-unavailable">
    <p>Ce lien n’est plus valable : il a expiré, a déjà servi ou a été remplacé par un lien plus récent.</p>
    <a class="kp-link self-start" routerLink="/confidentialite">Déposer une nouvelle demande</a>
  </div>`;

@Component({
  selector: 'gelyan-privacy-verification-page',
  imports: [RouterLink],
  template: `
    <section class="kp-section kp-stack mx-auto max-w-[42rem] gap-5" aria-labelledby="privacy-verify-title">
      <h1 id="privacy-verify-title" class="kp-h1">Confirmer ma demande</h1>
      @switch (state()) {
        @case ('done') {
          <div id="privacy-outcome" role="status" tabindex="-1" data-testid="privacy-verified">
            <p>Merci, votre demande est confirmée. Nous vous répondrons à cette adresse avant la date indiquée dans notre premier message.</p>
          </div>
        }
        @case ('unavailable') { ${UNAVAILABLE} }
        @case ('missing') { ${UNAVAILABLE} }
        @default {
          <p>Vous avez demandé à exercer vos droits sur vos données. Confirmez que cette demande vient bien de vous.</p>
          <p class="kp-sm">Si vous n’êtes pas à l’origine de cette demande, fermez simplement cette page.</p>
          @if (state() === 'error') {
            <p id="privacy-outcome" role="alert" tabindex="-1">La confirmation n’a pas abouti. Réessayez dans un instant.</p>
          }
          <button class="kp-btn kp-btn--primary self-start" type="button" [disabled]="state() === 'working'"
                  (click)="run()">Confirmer ma demande</button>
        }
      }
    </section>
  `,
})
export class PrivacyVerificationPageComponent extends CapabilityPage {
  constructor() {
    super('Confirmer ma demande');
  }

  protected async perform(token: string) {
    await firstValueFrom(this.api.confirmPrivacyVerification({ token }, { transferCache: false }));
  }
}

@Component({
  selector: 'gelyan-privacy-download-page',
  imports: [RouterLink],
  template: `
    <section class="kp-section kp-stack mx-auto max-w-[42rem] gap-5" aria-labelledby="privacy-download-title">
      <h1 id="privacy-download-title" class="kp-h1">Télécharger mes données</h1>
      @switch (state()) {
        @case ('unavailable') { ${UNAVAILABLE} }
        @case ('missing') { ${UNAVAILABLE} }
        @default {
          <p>
            Votre fichier est prêt. Il est au format JSON et reste disponible 24 heures après sa préparation.
            Conservez-le en lieu sûr : il contient vos données personnelles.
          </p>
          @if (state() === 'done') {
            <p id="privacy-outcome" role="status" tabindex="-1" data-testid="privacy-downloaded">Téléchargement lancé.</p>
          }
          @if (state() === 'error') {
            <p id="privacy-outcome" role="alert" tabindex="-1">Le téléchargement n’a pas abouti. Réessayez dans un instant.</p>
          }
          <button class="kp-btn kp-btn--primary self-start" type="button" [disabled]="state() === 'working'"
                  (click)="run()">Télécharger mes données</button>
        }
      }
    </section>
  `,
})
export class PrivacyDownloadPageComponent extends CapabilityPage {
  constructor() {
    super('Télécharger mes données');
  }

  protected async perform(token: string) {
    const data = await firstValueFrom(this.api.downloadPrivacyExport({ token }, { transferCache: false }));
    const blob = new Blob([JSON.stringify(data, null, 2)], { type: 'application/json' });
    const url = URL.createObjectURL(blob);
    const link = document.createElement('a');
    link.href = url;
    link.download = 'mes-donnees.json';
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 0);
  }
}

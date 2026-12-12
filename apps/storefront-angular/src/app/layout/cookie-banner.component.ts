import { Component, afterNextRender, inject, signal } from '@angular/core';
import { RouterLink } from '@angular/router';

import { TrackerChoices, CHOICE_LIFETIME } from '../core/tracker-choices';
import { StoreContextService } from '../core/store-context.service';

export const COOKIE_NOTICE_STORAGE_KEY = 'kopang_cookie_notice_dismissed_at';
/** CNIL: an information notice may be remembered; 6 months then shown again. */
export const COOKIE_NOTICE_TTL_MS = CHOICE_LIFETIME;

/** `true` when the notice was dismissed less than 6 months ago (`now` injectable for tests). */
export function isCookieNoticeDismissed(raw: string | null, now: number): boolean {
  if (!raw) {
    return false;
  }
  const at = Number.parseInt(raw, 10);
  return Number.isFinite(at) && at <= now && now - at < COOKIE_NOTICE_TTL_MS;
}

/**
 * CNIL strictly-necessary cookie baseline (README §5 « Cookie banner »): information only, no
 * consent to collect (only cart, session and security storage are used; no analytics, no ads),
 * non-modal, at the end of the DOM, never a cookie wall. Rendered in the browser only, so cached
 * SSR HTML never carries per-visitor state; the dismissal date lives in `localStorage`.
 */
@Component({
  selector: 'kp-cookie-banner',
  imports: [RouterLink],
  styles: `.kp-cookie.kp-choices { max-height: 85dvh; overflow-y: auto; flex-direction: column; align-items: stretch; gap: .75rem; }`,
  template: `
    <span class="kp-sr" role="status">{{ choices.announcement() }}</span>
    @if (choices.visible()) {
      <section class="kp-cookie-dock" aria-labelledby="kp-choice-title">
        <div class="kp-cookie kp-choices">
          <h2 class="kp-h3" id="kp-choice-title" tabindex="-1">Vos choix de cookies</h2>
          <p>{{ store.legalEntityName() }} utilise les cookies indispensables au panier et à la sécurité.
            Les autres sont facultatifs. Vous pouvez les refuser sans conséquence et changer d’avis
            dans « Gérer mes cookies » en bas de page.
            <a class="kp-link" routerLink="/legal/cookies">Destinataires, durées et transferts</a>
          </p>
          @for (purpose of choices.purposes(); track purpose.id) {
            <label class="flex min-h-11 items-center gap-3">
              <input type="checkbox" class="size-5 shrink-0 accent-current"
                [checked]="choices.selected()[purpose.id]" (change)="choices.toggle(purpose.id)" />
              <span><strong>{{ purpose.label }}</strong> · {{ purpose.detail }} Opérateur · {{ purpose.operator }}</span>
            </label>
          }
          <div class="grid gap-2 sm:grid-cols-3">
            <button type="button" class="kp-btn kp-btn--secondary" (click)="choices.save(false)">Tout refuser</button>
            <button type="button" class="kp-btn kp-btn--secondary" (click)="choices.save(true)">Tout accepter</button>
            <button type="button" class="kp-btn kp-btn--primary" (click)="choices.save()">Valider mes choix</button>
          </div>
        </div>
      </section>
    } @else if (!choices.purposes().length && visible()) {
      <section class="kp-cookie-dock" aria-labelledby="kp-cookie-title">
        <div class="kp-cookie">
          <h2 id="kp-cookie-title" class="kp-sr">Cookies</h2>
          <p class="flex-1">
            Ce site utilise seulement les cookies indispensables à son fonctionnement : panier,
            connexion, sécurité. Aucun cookie publicitaire ni de mesure d’audience, donc aucun
            consentement à donner.
            <a class="kp-link" routerLink="/legal/cookies">En savoir plus</a>
          </p>
          <button type="button" class="kp-btn kp-btn--primary shrink-0" (click)="dismiss()">
            J’ai compris
          </button>
        </div>
      </section>
    }
  `,
})
export class CookieBannerComponent {
  protected readonly choices = inject(TrackerChoices);
  protected readonly store = inject(StoreContextService);
  protected readonly visible = signal(false);

  constructor() {
    afterNextRender(() => {
      let stored: string | null = null;
      try {
        stored = window.localStorage.getItem(COOKIE_NOTICE_STORAGE_KEY);
      } catch {
        stored = null;
      }
      this.visible.set(!isCookieNoticeDismissed(stored, Date.now()));
    });
  }

  protected dismiss(): void {
    try {
      window.localStorage.setItem(COOKIE_NOTICE_STORAGE_KEY, String(Date.now()));
    } catch {
      // Private mode: the notice simply shows again on the next visit.
    }
    this.visible.set(false);
  }
}

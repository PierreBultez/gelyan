import { Component, afterNextRender, signal } from '@angular/core';
import { RouterLink } from '@angular/router';

export const COOKIE_NOTICE_STORAGE_KEY = 'kopang_cookie_notice_dismissed_at';
/** CNIL: an information notice may be remembered; 6 months then shown again. */
export const COOKIE_NOTICE_TTL_MS = 183 * 24 * 60 * 60 * 1000;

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
  template: `
    @if (visible()) {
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

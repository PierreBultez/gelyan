import { isPlatformServer } from '@angular/common';
import { Component, PLATFORM_ID, RESPONSE_INIT, inject } from '@angular/core';
import { RouterLink } from '@angular/router';

import { MAIN_NAVIGATION } from '../core/navigation';
import { SeoService } from '../core/seo.service';

/** 404 (maquette « Page 404 »): big numeral, home link, department links; real HTTP 404 in SSR. */
@Component({
  selector: 'gelyan-not-found-page',
  imports: [RouterLink],
  template: `
    <section class="kp-section kp-cols kp-cols--57 items-end" aria-labelledby="nf-title">
      <p class="kp-big" aria-hidden="true">404</p>
      <div class="kp-stack gap-4">
        <p class="kp-overline kp-muted">Erreur 404</p>
        <h1 id="nf-title" class="kp-h1">Page introuvable</h1>
        <p class="kp-lead">Cette page n’existe pas ou a été déplacée.</p>
        <div class="flex flex-wrap gap-3">
          <a class="kp-btn kp-btn--primary" routerLink="/">Retour à l’accueil</a>
        </div>
        <nav aria-label="Rayons">
          <ul class="flex flex-wrap gap-x-4">
            @for (link of navigation; track link.path) {
              <li><a class="kp-link inline-flex min-h-11 items-center" [routerLink]="link.path">{{ link.label }}</a></li>
            }
          </ul>
        </nav>
      </div>
    </section>
  `,
})
export class NotFoundPageComponent {
  protected readonly navigation = MAIN_NAVIGATION;

  constructor() {
    const responseInit = inject(RESPONSE_INIT, { optional: true });
    if (isPlatformServer(inject(PLATFORM_ID)) && responseInit) {
      responseInit.status = 404;
    }
    inject(SeoService).setPage({ title: 'Page introuvable', noindex: true });
  }
}

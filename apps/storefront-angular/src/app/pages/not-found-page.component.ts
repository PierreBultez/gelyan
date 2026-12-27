import { isPlatformServer } from '@angular/common';
import { Component, PLATFORM_ID, RESPONSE_INIT, inject } from '@angular/core';
import { Router, RouterLink } from '@angular/router';

import { SeoService } from '../core/seo.service';
import { StoreContextService } from '../core/store-context.service';
import { IconComponent } from '../ui/icon.component';

/** 404 (maquette « Page 404 »): big numeral, home link, department links; real HTTP 404 in SSR. */
@Component({
  selector: 'gelyan-not-found-page',
  imports: [IconComponent, RouterLink],
  template: `
    <section class="kp-section kp-cols kp-cols--57 items-end" aria-labelledby="nf-title">
      <p class="kp-big" aria-hidden="true">404</p>
      <div class="kp-stack gap-4">
        <p class="kp-overline kp-muted">Erreur 404</p>
        <h1 id="nf-title" class="kp-h1">Page introuvable</h1>
        <p class="kp-lead">Cette page n’existe pas ou a été déplacée.</p>
        <!-- A plain GET form: it also works before (or without) hydration. -->
        <form class="kp-field" action="/recherche" method="get" (submit)="search($event, q.value)">
          <label class="kp-label" for="nf-q">Rechercher un produit</label>
          <div class="flex">
            <input #q id="nf-q" name="q" type="search" class="kp-input min-w-0 flex-1" placeholder="Ex. chemise en laine" autocomplete="off" />
            <button class="kp-btn kp-btn--primary" type="submit"><kp-icon name="search" />Rechercher</button>
          </div>
        </form>
        <div class="flex flex-wrap gap-3">
          <a class="kp-btn kp-btn--secondary" routerLink="/">Retour à l’accueil</a>
          <a class="kp-btn kp-btn--tertiary" routerLink="/aide/contact">Nous contacter</a>
        </div>
      </div>
      @if (menu().length) {
        <nav aria-label="Rayons" class="col-span-full border-t-2 border-border-strong pt-3">
          <ul class="flex flex-wrap gap-x-6">
            @for (link of menu(); track link.url) {
              <li>
                <a class="kp-caps kp-sm inline-flex min-h-11 items-center gap-1.5 no-underline hover:underline" [routerLink]="link.url">
                  {{ link.label }}<kp-icon name="arrow-right" size="sm" />
                </a>
              </li>
            }
          </ul>
        </nav>
      }
    </section>
  `,
})
export class NotFoundPageComponent {
  protected readonly menu = inject(StoreContextService).mainMenu;
  private readonly router = inject(Router);

  constructor() {
    const responseInit = inject(RESPONSE_INIT, { optional: true });
    if (isPlatformServer(inject(PLATFORM_ID)) && responseInit) {
      responseInit.status = 404;
    }
    inject(SeoService).setPage({ title: 'Page introuvable', noindex: true });
  }

  protected search(event: Event, text: string): void {
    event.preventDefault();
    void this.router.navigate(['/recherche'], { queryParams: { q: text.trim() } });
  }
}

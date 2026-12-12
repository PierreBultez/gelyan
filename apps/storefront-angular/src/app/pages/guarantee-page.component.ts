import { Component, computed, inject } from '@angular/core';
import { RouterLink } from '@angular/router';
import { StoreContextService } from '../core/store-context.service';
import { SeoService } from '../core/seo.service';

@Component({
  selector: 'kp-guarantee-page',
  imports: [RouterLink],
  template: `
    <article class="kp-section mx-auto max-w-[48rem] kp-stack gap-5">
      <h1 class="kp-h1">Garantie légale de conformité</h1>
      <p class="kp-lead">La garantie légale reste applicable même si le droit de rétractation est exclu.</p>
      <a class="kp-link self-start" routerLink="/aide/garanties-legales" fragment="texte-garantie"
        (click)="textTitle.focus()">Lire la notice en texte accessible</a>
      <section class="lg:order-2 kp-stack gap-4 text-base leading-relaxed [overflow-wrap:anywhere]">
        <h2 #textTitle id="texte-garantie" tabindex="-1" class="kp-h2">Notice en texte accessible</h2>
        @for (paragraph of paragraphs(); track $index) {
          <p class="whitespace-pre-line">{{ paragraph }}</p>
        }
        <a class="kp-link self-start" href="https://europa.eu/youreurope/garanties" rel="noreferrer">Your Europe, la page du code QR</a>
      </section>
      <figure class="lg:order-1">
        <a [href]="artwork" class="block">
          <img class="block h-auto w-full" width="1654" height="2339" [src]="artwork"
            alt="Agrandir la notice officielle de garantie légale de l’Union européenne. Version texte sur cette page." />
        </a>
        <figcaption class="kp-sm kp-muted mt-2">© Union européenne, 2026 · Commission européenne · Notice harmonisée, règlement (UE) 2025/1960, annexe I.</figcaption>
      </figure>
      <aside class="lg:order-3">
        <h2 class="kp-h2">Précision de la boutique</h2>
        <p>Le label GARAN illustré dans la notice concerne une garantie de durabilité du producteur, gratuite,
        couvrant le bien entier pendant plus de deux ans. Sa présence dans la notice ne signifie pas que
        votre produit en bénéficie.</p>
      </aside>
    </article>
  `,
})
export class GuaranteePageComponent {
  protected readonly store = inject(StoreContextService);
  protected readonly paragraphs = computed(() => this.store.value()?.guarantee_text?.trim().split('\n\n') ?? []);
  protected readonly artwork = '/garantie-legale-ue-fr-2025-1960.png';
  constructor() {
    inject(SeoService).setPage({ title: 'Garantie légale de conformité' });
  }
}

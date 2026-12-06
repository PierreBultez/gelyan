import { Component, computed, inject } from '@angular/core';
import { toSignal } from '@angular/core/rxjs-interop';
import { ActivatedRoute, RouterLink } from '@angular/router';

import { SeoService } from '../core/seo.service';

/**
 * Placeholder for the legal / help pages and the withdrawal form, which arrive with the CMS and the
 * 2-step withdrawal flow in P1 (their wording must first be specified in `docs/specs/`). It states
 * so plainly instead of improvising legal copy, and is never indexed.
 */
@Component({
  selector: 'gelyan-pending-page',
  imports: [RouterLink],
  template: `
    <section class="kp-section kp-stack max-w-[42rem] gap-4" aria-labelledby="pending-title">
      <p class="kp-overline kp-muted">Boutique de démonstration</p>
      <h1 id="pending-title" class="kp-h1">{{ title() }}</h1>
      <p class="kp-lead">Cette page sera publiée avec la version 1.0 de la boutique de démonstration.</p>
      <a class="kp-btn kp-btn--primary self-start" routerLink="/">Retour à l’accueil</a>
    </section>
  `,
})
export class PendingPageComponent {
  private readonly data = toSignal(inject(ActivatedRoute).data, { initialValue: {} });
  protected readonly title = computed(() => String((this.data() as { title?: string }).title ?? 'Information'));

  constructor() {
    const seo = inject(SeoService);
    seo.setPage({ title: this.title(), noindex: true });
  }
}

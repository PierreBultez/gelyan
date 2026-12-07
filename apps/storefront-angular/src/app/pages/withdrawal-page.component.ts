import { Component, inject } from '@angular/core';
import { RouterLink } from '@angular/router';

import { SeoService } from '../core/seo.service';
import { StoreContextService } from '../core/store-context.service';
import { AlertComponent } from '../ui/alert.component';

/**
 * `/retractation`, target of the permanent « Renoncer au contrat ici » footer link (Art. D221-5).
 * The built-in 2-step withdrawal flow ships in P1.3 (wording first specified in `docs/specs/`).
 * Until then the page says so plainly:
 * - a merchant-configured external withdrawal page (`withdrawal_url`) is linked directly;
 * - the demo store concludes no real sale, so there is no contract to withdraw from;
 * - a pre-production instance (`GELYAN_ALLOW_UNIMPLEMENTED_WITHDRAWAL=true`) points to the
 *   unambiguous written statement Art. L221-21 always accepts.
 * Never indexed.
 */
@Component({
  selector: 'gelyan-withdrawal-page',
  imports: [AlertComponent, RouterLink],
  template: `
    <section class="kp-section kp-stack max-w-[42rem] gap-4" aria-labelledby="withdrawal-title">
      @if (store.demoMode()) {
        <p class="kp-overline kp-muted">Boutique de démonstration</p>
      }
      <h1 id="withdrawal-title" class="kp-h1">Renoncer au contrat</h1>
      @if (store.value()) {
        @if (store.withdrawalUrl(); as withdrawalUrl) {
          <p class="kp-lead">
            Vous disposez de 14 jours pour changer d’avis. Le formulaire de rétractation en ligne de
            {{ store.legalEntityName() }} s’ouvre dans un nouvel onglet.
          </p>
          <a
            class="kp-btn kp-btn--primary self-start"
            data-testid="withdrawal-external"
            [href]="withdrawalUrl"
            target="_blank"
            rel="noopener noreferrer"
            >Renoncer au contrat ici<span class="sr-only"> (nouvel onglet)</span></a
          >
        } @else {
          <kp-alert tone="info" role="note" heading="Rétractation en ligne en cours de déploiement" data-testid="withdrawal-pending">
            Le parcours de rétractation en ligne en 2 étapes prévu par l’article D221-5 du Code de la
            consommation arrive avec la version P1.3 de Gelyan.
          </kp-alert>
          @if (store.demoMode()) {
            <p class="kp-lead" data-testid="withdrawal-demo">
              Cette boutique est une démonstration : aucune vente réelle n’y est conclue, aucune
              commande n’est expédiée ni débitée. Il n’y a donc aucun contrat à rétracter.
            </p>
          } @else {
            <p class="kp-lead" data-testid="withdrawal-preprod">
              Cette boutique est en pré-production. Pour exercer votre droit de rétractation sur une
              commande, adressez à {{ store.legalEntityName() }} une déclaration dénuée d’ambiguïté
              exprimant votre volonté de vous rétracter, en indiquant votre numéro de commande
              (article L221-21 du Code de la consommation).
            </p>
            <a class="kp-link self-start" routerLink="/aide/contact">Nous contacter</a>
          }
        }
      }
      <a class="kp-btn kp-btn--secondary self-start" routerLink="/">Retour à l’accueil</a>
    </section>
  `,
})
export class WithdrawalPageComponent {
  protected readonly store = inject(StoreContextService);

  constructor() {
    inject(SeoService).setPage({ title: 'Renoncer au contrat', noindex: true });
  }
}

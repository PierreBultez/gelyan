import { Component, inject } from '@angular/core';
import { SeoService } from '../core/seo.service';

@Component({
  selector: 'kp-guarantee-page',
  template: `
    <article class="kp-section mx-auto max-w-[48rem] kp-stack gap-5">
      <h1 class="kp-h1">Garantie légale de conformité</h1>
      <p class="kp-lead">La garantie légale reste applicable même si le droit de rétractation est exclu.</p>
      <a class="kp-link self-start" href="#texte-garantie">Lire la notice en texte accessible</a>
      <figure>
        <a [href]="artwork" class="block">
          <img class="block h-auto w-full" width="1654" height="2339" [src]="artwork"
            alt="Agrandir la notice officielle de garantie légale de l’Union européenne. Version texte ci-dessous." />
        </a>
        <figcaption class="kp-sm kp-muted mt-2">© Union européenne, 2026 · Commission européenne · Notice harmonisée, règlement (UE) 2025/1960, annexe I.</figcaption>
      </figure>
      <h2 id="texte-garantie" tabindex="-1" class="kp-h2">Vos droits dans l’Union européenne</h2>
      <p>Les biens vendus dans l’Union européenne bénéficient d’une garantie légale d’au moins deux ans.
        Certains pays prévoient une durée plus longue. Pour les biens d’occasion, certains pays autorisent
        une durée plus courte, avec un minimum d’un an.</p>
      <p>Vous pouvez faire valoir vos droits si, par exemple, le bien ne correspond pas à sa description
        ou ne fonctionne pas comme prévu. Le vendeur répond des défauts de conformité présents à la livraison
        qui apparaissent pendant la période de garantie.</p>
      <p>Vous avez droit à une réparation ou à un remplacement sans frais. Dans certains cas, vous pouvez
        obtenir une réduction de prix ou un remboursement intégral.</p>
      <h2 class="kp-h2">Comment agir en cas de défaut</h2>
      <ol class="list-decimal pl-6">
        <li>Signalez le problème au vendeur dès que possible.</li>
        <li>Présentez une preuve d’achat, par exemple un ticket, une facture ou un relevé bancaire.</li>
      </ol>
      <p>Pour connaître vos droits selon le pays, interrogez le vendeur ou consultez
        <a class="kp-link" href="https://europa.eu/youreurope/garanties" rel="noreferrer">Your Europe, la page du code QR</a>.</p>
      <h2 class="kp-h2">Garanties commerciales</h2>
      <p>Le vendeur ou le producteur peut proposer une garantie commerciale distincte de la garantie légale.
        Le label GARAN illustré dans la notice concerne une garantie de durabilité du producteur, gratuite,
        couvrant le bien entier pendant plus de deux ans. Sa présence dans la notice ne signifie pas que
        votre produit en bénéficie.</p>
    </article>
  `,
})
export class GuaranteePageComponent {
  protected readonly artwork = '/garantie-legale-ue-fr-2025-1960.png';
  constructor() {
    inject(SeoService).setPage({ title: 'Garantie légale de conformité' });
  }
}

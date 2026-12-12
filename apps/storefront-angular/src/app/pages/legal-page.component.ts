import { Component, inject } from '@angular/core';
import { ActivatedRoute, RouterLink } from '@angular/router';
import { getStorefrontTermsResource } from '@gelyan/sdk-angular';

import { SeoService } from '../core/seo.service';
import { StoreContextService } from '../core/store-context.service';
import { MediatorComponent } from '../ui/mediator.component';
import { TrackerChoices } from '../core/tracker-choices';

@Component({
  selector: 'kp-terms',
  template: `
    @if (terms.hasValue() && terms.value(); as publication) {
      @if (publication.version === store.termsVersion()) {
        <p class="kp-overline mb-4">Version {{ publication.version }}</p>
        <div class="whitespace-pre-wrap [overflow-wrap:anywhere]" data-testid="sale-terms">{{ publication.text }}</div>
      } @else {
        <p role="alert">Les conditions ont changé. Rechargez la boutique avant de commander.</p>
      }
    } @else if (terms.error()) {
      <p role="alert">Les conditions de vente sont indisponibles. Contactez le vendeur avant de commander.</p>
    } @else {
      <p role="status">Chargement des conditions de vente…</p>
    }
  `,
})
class TermsComponent {
  protected readonly store = inject(StoreContextService);
  protected readonly terms = getStorefrontTermsResource();
}

@Component({
  selector: 'kp-legal-page',
  imports: [RouterLink, MediatorComponent, TermsComponent],
  template: `
    <article class="kp-section kp-stack mx-auto max-w-[42rem] gap-5 [overflow-wrap:anywhere]">
      <h1 class="kp-h1">{{ title }}</h1>
      @switch (path) {
        @case ('legal/cgv') {
          @if (store.termsVersion()) {
            <kp-terms />
            @if (store.value()?.mediator; as mediator) {
              <a class="kp-link self-start" [href]="mediator.website" rel="noreferrer">
                {{ store.demoMode() ? 'La médiation sur economie.gouv.fr' : 'Site du médiateur' }}
              </a>
            }
          } @else if (store.value()) {
            <p>Les ventes sont fermées. Aucune condition de vente n’est publiée.</p>
          }
          <a class="kp-link self-start" routerLink="/aide/garanties-legales">Notice de garantie légale</a>
        }
        @case ('legal/mentions-legales') {
          <h2 class="kp-h2">Éditeur de la boutique {{ store.storeName() }}</h2>
          <p>{{ store.legalEntityName() }}</p>
          @if (store.value()?.registered_office; as address) {
            <p>Siège social · {{ address }}</p>
          }
          @if (store.withdrawalContact(); as email) {
            <p>E-mail · <a class="kp-link" [href]="'mailto:' + email">{{ email }}</a></p>
          }
          @if (store.value()?.seller_siren; as siren) {
            <p>SIREN · {{ siren }}</p>
          }
          @if (store.value()?.seller_notice; as seller) {
            @if (seller.legal_form) { <p>Forme juridique · {{ seller.legal_form }}</p> }
            @if (seller.share_capital_display) { <p>Capital social · {{ seller.share_capital_display }}</p> }
            @if (seller.registration) { <p>Immatriculation · {{ seller.registration }}</p> }
            @if (seller.vat_number) { <p>TVA intracommunautaire · {{ seller.vat_number }}</p> }
            @if (seller.public_phone) { <p>Téléphone · {{ seller.public_phone }}</p> }
            @if (seller.publication_director) { <p>Direction de la publication · {{ seller.publication_director }}</p> }
            @if (seller.hosting_provider) {
              <h2 class="kp-h2">Hébergeur</h2>
              <p>{{ seller.hosting_provider }} · {{ seller.hosting_address }} · {{ seller.hosting_phone }}</p>
            }
          }
          @if (store.demoMode()) {
            <p>Les coordonnées et les identifiants de cette boutique de démonstration sont fictifs.</p>
          }
          <a class="kp-link self-start" routerLink="/aide/contact">Contact et médiation</a>
          <a class="kp-link self-start" routerLink="/legal/cgv">Conditions générales de vente</a>
        }
        @case ('legal/donnees-personnelles') {
          <h2 class="kp-h2">Responsable du traitement</h2>
          <p>{{ store.legalEntityName() }} · {{ store.value()?.registered_office }} · {{ store.withdrawalContact() }}</p>
          @if (store.value()?.seller_notice; as seller) {
            @if (seller.dpo_contact) { <p>Délégué à la protection des données · {{ seller.dpo_contact }}</p> }
            <h2 class="kp-h2">Pourquoi utiliser vos données ?</h2>
            <p>Pour exécuter le contrat, nous traitons le panier, les coordonnées, le paiement et la livraison.
              Sans les informations obligatoires, nous ne pouvons pas traiter la commande.
              La facturation, les rétractations et les demandes relatives à vos droits répondent à nos obligations légales.
              Notre intérêt légitime à sécuriser la boutique justifie les contrôles contre les abus.
              La mesure facultative repose sur votre consentement, que vous pouvez retirer à tout moment pour l’avenir.</p>
            <h2 class="kp-h2">Destinataires et transferts</h2>
            <p>{{ seller.privacy_recipients }}</p>
            <p>{{ seller.privacy_transfers }}</p>
            <h2 class="kp-h2">Durées de conservation</h2>
            <p>Panier actif · expiration après 14 jours, puis suppression sous 7 jours.
              Les pièces comptables sont conservées dix ans après la clôture de l’exercice.
              Une livraison différée peut prolonger cette durée. En cas d’effacement, l’accès aux pièces conservées est restreint.</p>
            <p>Après clôture, sauf gel justifié, les preuves de rétractation sont conservées {{ seller.decided_days }} jours
              pour un dossier traité et {{ seller.unmatched_days }} jours pour un dossier non identifié.
              Les demandes relatives aux données sont conservées {{ seller.privacy_days }} jours.
              Les liens de vérification expirent après 30 minutes et les exports après 24 heures.</p>
            <h3 class="kp-h3">Copie de votre adresse e-mail pour les envois</h3>
            <p>Pour suivre chaque envoi, nous conservons une copie de l’adresse du destinataire.
              Nous la supprimons 30 jours après l’acceptation du message par le serveur d’envoi.
              Si l’envoi reste en attente, échoue ou reste incertain, nous la supprimons 90 jours après la dernière mise à jour.</p>
            <p>Pour les e-mails relatifs à vos droits sur vos données, ces délais sont réduits à un jour après
              acceptation et à 7 jours après la dernière mise à jour en cas d’échec ou d’incertitude.
              Si la commande associée est anonymisée ou placée en archive restreinte, la copie est supprimée plus tôt.</p>
          }
          <h2 class="kp-h2">Vos droits</h2>
          <p>Vous pouvez demander l’accès, la rectification, l’effacement, la limitation et la portabilité,
            ou exercer votre droit d’opposition dans les conditions prévues par le RGPD.
            Utilisez le formulaire ou écrivez au vendeur. Vous pouvez aussi
            <a class="kp-link" href="https://www.cnil.fr/fr/plaintes" rel="noreferrer">adresser une réclamation à la CNIL</a>.</p>
          <a class="kp-link self-start" routerLink="/confidentialite">Exercer mes droits sur mes données</a>
          <a class="kp-link self-start" routerLink="/legal/cookies">Cookies et préférences</a>
        }
        @case ('legal/cookies') {
          <p>Le stockage indispensable permet de conserver votre panier et de sécuriser la connexion.
            Votre choix est mémorisé sur ce navigateur pendant six mois. Vous pouvez le modifier à tout moment.</p>
          @if (choices.purposes().length) {
            @for (purpose of choices.purposes(); track purpose.id) {
              <h2 class="kp-h2">{{ purpose.label }}</h2>
              <p>{{ purpose.detail }} Opérateur · {{ purpose.operator }}.</p>
              <p>Destinataires · {{ purpose.recipients }}. Conservation des mesures · {{ purpose.retention }}.
                Transferts · {{ purpose.transfers }}.</p>
              <p>Le cookie et le marqueur local kp_{{ purpose.id }} expirent avec le choix (183 jours maximum).
                Le choix est enregistré sous kopang_choice_{{ purpose.id }}.</p>
              <a class="kp-link self-start" [href]="purpose.policy" rel="noreferrer">Politique de {{ purpose.operator }}</a>
            }
            <button type="button" class="kp-btn self-start" (click)="choices.open()">Modifier mes choix</button>
          } @else {
            <p>Aucun traceur facultatif n’est activé.</p>
          }
        }
        @case ('aide/livraison-retours') {
          <p>Le panier et le récapitulatif de commande indiquent les modes de livraison disponibles et leur prix.
            Les articles immatériels ne nécessitent pas d’expédition.</p>
          <p>Pour les biens éligibles, vous disposez de 14 jours après réception du dernier bien pour
            déclarer votre rétractation. Vous pouvez aussi envoyer au vendeur le formulaire reçu avec la commande.</p>
          @if (store.withdrawalUrl() || store.nativeWithdrawal()) {
            <a class="kp-link self-start" [href]="store.withdrawalUrl() ?? '/retractation'" rel="noreferrer">Déclarer une rétractation</a>
          }
          <a class="kp-link self-start" routerLink="/legal/cgv">Conditions générales de vente</a>
        }
        @default {
          <p>Pour une question ou une réclamation, écrivez au vendeur. Précisez la référence de votre commande si vous la connaissez.</p>
          <kp-mediator />
          @if (store.value()?.mediator) {
            <button class="kp-btn self-start" type="button" (click)="download()">Télécharger les coordonnées du médiateur</button>
          }
          <a class="kp-link self-start" routerLink="/legal/cgv">Conditions générales de vente</a>
        }
      }
      <div class="kp-sm border-t border-border pt-4">
        <p>Vendeur · {{ store.legalEntityName() }}</p>
        @if (path !== 'legal/mentions-legales' && store.withdrawalContact(); as email) {
          <a class="kp-link" [href]="'mailto:' + email">{{ email }}</a>
        }
      </div>
    </article>
  `,
})
export class LegalPageComponent {
  protected readonly store = inject(StoreContextService);
  protected readonly choices = inject(TrackerChoices);
  private readonly route = inject(ActivatedRoute).snapshot;
  protected readonly title = String(this.route.data['title']);
  protected readonly path = this.route.routeConfig?.path;

  constructor() {
    inject(SeoService).setPage({ title: this.title });
  }

  protected download(): void {
    const mediator = this.store.value()?.mediator;
    if (!mediator) return;
    const text = [
      this.store.legalEntityName(), 'Médiation de la consommation',
      'Si votre réclamation écrite reste sans solution, vous pouvez saisir gratuitement le médiateur.',
      mediator.name, mediator.contact, mediator.website,
    ].join('\n');
    const link = document.createElement('a');
    link.href = URL.createObjectURL(new Blob([text], { type: 'text/plain;charset=utf-8' }));
    link.download = 'mediation.txt';
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 1000);
  }
}

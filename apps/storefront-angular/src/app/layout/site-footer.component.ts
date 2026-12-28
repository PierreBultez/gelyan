import { NgTemplateOutlet } from '@angular/common';
import { Component, inject, input } from '@angular/core';
import { RouterLink } from '@angular/router';

import { MediatorComponent } from '../ui/mediator.component';
import { TrackerChoices } from '../core/tracker-choices';
import { StoreContextService } from '../core/store-context.service';
import { withFinalStop } from '../ui/badges.component';

/**
 * Footer (README §5): ink surface, name of the shop (wordmark in demo mode), permanent « Renoncer au contrat ici » link
 * (Art. L221-18 / D221-5, visible without login), price-basis line. The withdrawal link opens the
 * merchant's external withdrawal page when configured and the native form when active (or when
 * `/bootstrap` failed: the link never disappears, and the page offers to try again).
 */
@Component({
  selector: 'kp-site-footer',
  imports: [NgTemplateOutlet, RouterLink, MediatorComponent],
  host: { class: 'block' },
  template: `
    <footer class="kp-footer surface-inverse">
    <div class="kp-container">
      @if (!compact()) {
        <div class="kp-footer__cols">
          <div
            class="col-span-full flex flex-wrap items-end justify-between gap-4 border-b border-text-muted pb-6"
          >
            @if (!store.demoMode()) {
              <p class="kp-logo__name">{{ store.storeName() }}</p>
            } @else {
              <img src="/kopang-wordmark-inverse.svg" alt="Kopang" width="148" height="32" class="block h-8 w-auto" />
              <p class="kp-sm max-w-[420px] text-text-inverse-muted">
                Vêtements de travail et de plein air, taillés pour durer. Laine, cuir, toile : rien de
                superflu.
              </p>
            }
          </div>
          @if (store.mainMenu().length) {
            <div>
              <p class="kp-footer__h">Boutique</p>
              <ul class="kp-footer__list">
                @for (link of store.mainMenu(); track link.url) {
                  <li><a [routerLink]="link.url">{{ link.label }}</a></li>
                }
              </ul>
            </div>
          }
          <div>
            <p class="kp-footer__h">Aide</p>
            <ul class="kp-footer__list">
              <li><a routerLink="/suivi-commande">Suivre une commande</a></li>
              <li><a routerLink="/aide/livraison-retours">Livraison et retours</a></li>
              <li><a routerLink="/aide/garanties-legales">Garanties légales</a></li>
              <li><a routerLink="/aide/contact">Nous contacter</a></li>
            </ul>
          </div>
          <div>
            <p class="kp-footer__h">Informations légales</p>
            <ul class="kp-footer__list">
              <li><a routerLink="/legal/mentions-legales">Mentions légales</a></li>
              <li><a routerLink="/legal/cgv">Conditions générales de vente</a></li>
              <li><a routerLink="/legal/donnees-personnelles">Données personnelles</a></li>
              <li><a routerLink="/confidentialite" data-testid="privacy-rights-link">Exercer mes droits sur mes données</a></li>
              <li><a routerLink="/legal/cookies">Cookies</a></li>
            </ul>
          </div>
          <div>
            <p class="kp-footer__h">Rétractation</p>
            <p class="kp-sm mb-3 text-text-inverse-muted">
              14 jours pour changer d’avis, sans compte client.
            </p>
            <ng-container [ngTemplateOutlet]="withdrawalLink" />
          </div>
        </div>
      }
      <div class="flex flex-wrap items-center justify-between gap-4 py-4">
        <kp-mediator class="max-w-[35rem]" />
        @if (choices.purposes().length) {
          <button type="button" class="kp-link min-h-11" (click)="choices.open()">Gérer mes cookies</button>
        }
      </div>
      <div class="kp-footer__legal" [class.border-t-0]="compact()">
        <span>
          © {{ year }}
          @if (store.demoMode()) { Kopang — marque fictive de démonstration } @else { {{ store.value()?.legal_entity_name }} }
          · Propulsé par Gelyan
        </span>
        @if (compact()) {
          <ng-container [ngTemplateOutlet]="withdrawalLink" />
        }
        <span>{{ priceBasis() }}</span>
      </div>
    </div>
    </footer>
    <ng-template #withdrawalLink>
            @if (store.withdrawalUrl(); as withdrawalUrl) {
              <a
                class="kp-withdraw"
                data-testid="withdrawal-link"
                [href]="withdrawalUrl"
                target="_blank"
                rel="noopener noreferrer"
                >Renoncer au contrat ici<span class="sr-only"> (nouvel onglet)</span></a
              >
            } @else if (store.nativeWithdrawal() || store.unavailable()) {
              <a class="kp-withdraw" data-testid="withdrawal-link" routerLink="/retractation"
                >Renoncer au contrat ici</a
              >
             } @else if (store.withdrawalContact(); as contact) {
              <a class="kp-withdraw" data-testid="withdrawal-link" [href]="'mailto:' + contact">
                Renoncer au contrat ici
              </a>
            }
    </ng-template>
  `,
})
export class SiteFooterComponent {
  /** Checkout keeps a reduced footer (README §6: reduced chrome, no distraction). */
  readonly compact = input(false);
  protected readonly choices = inject(TrackerChoices);
  protected readonly store = inject(StoreContextService);
  protected readonly year = new Date().getFullYear();

  /** Nothing while the VAT regime of the shop is unknown. */
  protected priceBasis(): string {
    if (!this.store.value()) return '';
    const mention = this.store.vatExemptionMention();
    return mention ? `Prix en euros. ${withFinalStop(mention)}` : 'Prix en euros, TTC, TVA française incluse.';
  }
}

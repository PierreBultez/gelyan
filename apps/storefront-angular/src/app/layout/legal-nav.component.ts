import { Component } from '@angular/core';
import { RouterLink, RouterLinkActive } from '@angular/router';

const LINKS = [
  { path: '/legal/mentions-legales', label: 'Mentions légales' },
  { path: '/legal/cgv', label: 'Conditions générales de vente' },
  { path: '/legal/donnees-personnelles', label: 'Données personnelles' },
  { path: '/legal/cookies', label: 'Cookies' },
  { path: '/aide/livraison-retours', label: 'Livraison et retours' },
  { path: '/aide/garanties-legales', label: 'Garanties légales' },
  { path: '/aide/contact', label: 'Nous contacter' },
  { path: '/retractation', label: 'Droit de rétractation' },
];

/**
 * Side menu of the legal and help pages (maquette « Pages légales »). Below 1024 px the footer, right
 * under the text, already lists the same pages.
 */
@Component({
  selector: 'kp-legal-nav',
  imports: [RouterLink, RouterLinkActive],
  host: { class: 'kp-d block' },
  template: `
    <nav aria-label="Pages légales et aide" class="kp-sidenav">
      <ul>
        @for (link of links; track link.path) {
          <li><a [routerLink]="link.path" routerLinkActive ariaCurrentWhenActive="page">{{ link.label }}</a></li>
        }
      </ul>
    </nav>
  `,
})
export class LegalNavComponent {
  protected readonly links = LINKS;
}

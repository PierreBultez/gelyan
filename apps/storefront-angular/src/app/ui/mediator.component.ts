import { Component, inject } from '@angular/core';
import { StoreContextService } from '../core/store-context.service';

@Component({
  selector: 'kp-mediator',
  host: { class: 'block kp-sm [overflow-wrap:anywhere]' },
  template: `
    @if (store.value()?.mediator; as mediator) {
      <p class="font-semibold">Médiation de la consommation</p>
      <p>Si votre réclamation écrite reste sans solution, vous pouvez saisir gratuitement le médiateur.</p>
      <p class="mt-2">{{ mediator.name }}<br />{{ mediator.contact }}</p>
      <a class="kp-link inline-flex min-h-11 items-center" rel="noreferrer" [href]="mediator.website">
        {{ store.demoMode() ? 'La médiation sur economie.gouv.fr' : 'Site du médiateur' }}
      </a>
    }
  `,
})
export class MediatorComponent {
  protected readonly store = inject(StoreContextService);
}

import { Component } from '@angular/core';

/** Demo banner (README §5): every page, not dismissible, driven by the store demo mode. */
@Component({
  selector: 'kp-demo-banner',
  host: {
    class: 'kp-demo surface-inverse block',
    role: 'note',
    'aria-label': 'Boutique de démonstration',
  },
  template: `
    <div class="kp-demo__inner">
      <span class="kp-demo__tag">Démo</span>
      <span>Kopang est une marque fictive. Aucune commande n’est expédiée ni débitée.</span>
    </div>
  `,
})
export class DemoBannerComponent {}

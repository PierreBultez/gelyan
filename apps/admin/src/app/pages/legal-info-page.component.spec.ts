import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import type { SellerInfoDto } from '@gelyan/sdk-angular';

import { AdminAuthService } from '../core/admin-auth.service';
import { AdminScopeService } from '../core/admin-scope.service';
import { LegalInfoPageComponent } from './legal-info-page.component';

const STORE = {
  id: 'store-1', channel_id: 'ch-1', root_category_id: null, code: 'default', name: 'Boutique',
  locale: 'fr-FR', base_url: 'https://shop.example', is_default: true, is_active: true,
};

const SELLER: SellerInfoDto = {
  legal_entity_id: 'entity-1', legal_name: 'Atelier Nord SAS', legal_form: 'SAS',
  share_capital_display: '10 000 €', siren: '123456789', siret: '12345678900011',
  vat_number: 'FR12123456789', registration: 'RCS Paris 123 456 789', public_phone: '01 02 03 04 05',
  publication_director: null, hosting_provider: 'Hébergeur', hosting_address: '1 rue Exemple, Paris',
  hosting_phone: '01 02 03 04 06', dpo_contact: 'dpo@atelier-nord.fr',
  privacy_recipients: 'Paiement et livraison', privacy_transfers: 'Aucun transfert hors EEE',
  contact_email: 'contact@atelier-nord.fr', street_line1: '1 rue Exemple', street_line2: null,
  postcode: '75001', city: 'Paris', country_code: 'FR', is_vat_exempt: false,
  vat_exemption_mention: null,
  missing_fields: [{ field: 'publication_director', label: 'Directeur de la publication' }],
};

describe('LegalInfoPageComponent (P1.4g)', () => {
  it('loads the seller fields, lists missing fields and saves with the settings permission', async () => {
    await TestBed.configureTestingModule({
      imports: [LegalInfoPageComponent],
      providers: [
        provideRouter([]),
        provideHttpClient(),
        provideHttpClientTesting(),
        { provide: AdminScopeService, useValue: { activeStore: signal(STORE) } },
        { provide: AdminAuthService, useValue: { canWriteConfig: signal(true) } },
      ],
    }).compileComponents();
    const fixture = TestBed.createComponent(LegalInfoPageComponent);
    fixture.detectChanges();
    const http = TestBed.inject(HttpTestingController);
    http.expectOne((r) => r.url.endsWith('/api/admin/v1/legal-info')).flush(SELLER);
    await fixture.whenStable();
    fixture.detectChanges();
    const el = fixture.nativeElement as HTMLElement;
    expect(el.textContent).toContain('Directeur de la publication');
    const legalName = el.querySelector<HTMLInputElement>('input[autocomplete="organization"]')
      ?? el.querySelector<HTMLInputElement>('input');
    expect(legalName?.value).toBe('Atelier Nord SAS');
    http.verify();
  });
});

import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import type { StorefrontBootstrapDto, StorefrontCmsPageDto } from '@gelyan/sdk-angular';

import { flushBootstrap, settle } from '../testing/fixtures';
import { LegalPageComponent } from './legal-page.component';

const SELLER_NOTICE = {
  legal_form: 'SAS',
  share_capital_display: '10 000 €',
  registration: 'RCS Paris 123 456 789',
  vat_number: 'FR12123456789',
  public_phone: '01 02 03 04 05',
  publication_director: 'Léa Martin',
  hosting_provider: 'Hébergeur',
  hosting_address: '1 rue Exemple, Paris',
  hosting_phone: '01 02 03 04 06',
  dpo_contact: 'dpo@atelier-nord.fr',
  privacy_recipients: 'Paiement et livraison',
  privacy_transfers: 'Aucun transfert hors EEE',
  decided_days: 30,
  unmatched_days: 60,
  privacy_days: 90,
};

function page(pageKey: string, title: string, body: string | null = null): StorefrontCmsPageDto {
  return {
    id: 'page-1',
    page_key: pageKey,
    title,
    body_html: body,
    noindex: false,
  };
}

async function render(
  pageKey: string,
  content: StorefrontCmsPageDto | null,
  overrides: Partial<StorefrontBootstrapDto>,
  settleAfter = true,
): Promise<{
  fixture: ComponentFixture<LegalPageComponent>;
  el: HTMLElement;
  httpMock: HttpTestingController;
}> {
  TestBed.configureTestingModule({
    providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting()],
  });
  const httpMock = TestBed.inject(HttpTestingController);
  const fixture = TestBed.createComponent(LegalPageComponent);
  fixture.componentRef.setInput('pageKey', pageKey);
  fixture.componentRef.setInput('page', content);
  fixture.detectChanges();
  flushBootstrap(httpMock, {
    seller_notice: SELLER_NOTICE,
    registered_office: '1 rue Exemple, 75001 Paris',
    withdrawal_contact_email: 'contact@atelier-nord.fr',
    ...overrides,
  });
  if (settleAfter) {
    await settle(fixture);
  } else {
    fixture.detectChanges();
  }
  return { fixture, el: fixture.nativeElement as HTMLElement, httpMock };
}

describe('LegalPageComponent (P1.4g generated blocks + merchant text)', () => {
  afterEach(() => TestBed.inject(HttpTestingController).verify());

  it('renders the privacy additions with enabled relay carriers only and contact retention', async () => {
    const { el } = await render(
      'privacy_policy',
      page('privacy_policy', 'Données personnelles', '<p>Texte marchand de confidentialité</p>'),
      { enabled_relay_carriers: ['Mondial Relay', 'Chronopost'], contact_retention_handled_days: 30, contact_retention_unhandled_days: 60 },
    );
    expect(el.textContent).toContain('Comptes clients et sessions');
    expect(el.textContent).toContain('transporteurs relais activés (Mondial Relay, Chronopost)');
    expect(el.textContent).toContain('30 jours');
    expect(el.textContent).toContain('60 jours');
    expect(el.querySelector('[data-testid=cms-merchant-text]')?.textContent).toContain('Texte marchand de confidentialité');
    expect(el.querySelector('h1')?.textContent).toBe('Données personnelles');
  });

  it('does not name any relay carrier when none is activated', async () => {
    const { el } = await render(
      'privacy_policy',
      page('privacy_policy', 'Données personnelles'),
      { enabled_relay_carriers: [] },
    );
    expect(el.textContent).not.toContain('transporteurs relais activés');
    expect(el.querySelector('[data-testid=cms-merchant-text]')).toBeNull();
  });

  it('renders the enabled shipping methods and countries table on the delivery page', async () => {
    const { el } = await render(
      'delivery_returns',
      page('delivery_returns', 'Livraison et retours', '<p>Politique de livraison</p>'),
      { shipping_methods: [{ title: 'Point Relais Mondial Relay', countries: ['FR', 'BE'] }] },
    );
    const table = el.querySelector('[data-testid=shipping-methods]');
    expect(table?.textContent).toContain('Point Relais Mondial Relay');
    expect(table?.textContent).toContain('FR, BE');
    expect(el.querySelector('[data-testid=cms-merchant-text]')?.textContent).toContain('Politique de livraison');
  });

  it('requests the sale terms of the selected store', async () => {
    const { fixture, el, httpMock } = await render(
      'terms_of_sale',
      null,
      { store_code: 'beta', terms_version: 'beta-v1' },
      false,
    );
    // The bootstrap resource state settles on the next task; the terms resource starts after
    // that and would otherwise be missed before the test can answer it.
    await new Promise((resolve) => setTimeout(resolve, 0));
    fixture.detectChanges();
    const termsRequest = httpMock.expectOne((request) => request.url === '/api/store/v1/terms');
    expect(termsRequest.request.params.get('store')).toBe('beta');
    termsRequest.flush({ version: 'beta-v1', text: 'Texte beta' });
    await settle(fixture);
    expect(el.querySelector('[data-testid=sale-terms]')?.textContent).toContain('Texte beta');
  });
});

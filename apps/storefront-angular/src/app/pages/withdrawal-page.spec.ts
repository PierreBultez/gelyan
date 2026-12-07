import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { type Type } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { Meta } from '@angular/platform-browser';
import { provideRouter } from '@angular/router';

import { SiteFooterComponent } from '../layout/site-footer.component';
import { bootstrapFixture, flushBootstrap, settle } from '../testing/fixtures';
import { WithdrawalPageComponent } from './withdrawal-page.component';

const EXTERNAL = 'https://boutique.example.test/retractation-en-ligne';

async function render<T>(component: Type<T>, overrides: Parameters<typeof bootstrapFixture>[0] = {}) {
  TestBed.configureTestingModule({
    providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting()],
  });
  const httpMock = TestBed.inject(HttpTestingController);
  const fixture = TestBed.createComponent(component);
  fixture.detectChanges();
  flushBootstrap(httpMock, overrides);
  await settle(fixture);
  return fixture.nativeElement as HTMLElement;
}

describe('« Renoncer au contrat ici » (Art. D221-5)', () => {
  afterEach(() => TestBed.inject(HttpTestingController).verify());

  it('footer links to /retractation when no external withdrawal page is configured', async () => {
    const el = await render(SiteFooterComponent);
    const link = el.querySelector<HTMLAnchorElement>('[data-testid=withdrawal-link]');
    expect(link?.textContent?.trim()).toBe('Renoncer au contrat ici');
    expect(link?.getAttribute('href')).toBe('/retractation');
    expect(link?.hasAttribute('target')).toBe(false);
  });

  it('footer opens the configured withdrawal_url in a new tab, announced to screen readers', async () => {
    const el = await render(SiteFooterComponent, { demo_mode: false, withdrawal_url: EXTERNAL });
    const link = el.querySelector<HTMLAnchorElement>('[data-testid=withdrawal-link]');
    expect(link?.getAttribute('href')).toBe(EXTERNAL);
    expect(link?.getAttribute('target')).toBe('_blank');
    expect(link?.getAttribute('rel')).toBe('noopener noreferrer');
    expect(link?.textContent?.replace(/\s+/g, ' ').trim()).toBe('Renoncer au contrat ici (nouvel onglet)');
    expect(link?.querySelector('.sr-only')?.textContent).toBe(' (nouvel onglet)');
  });

  it('/retractation explains the P1.3 rollout and that the demo concludes no real sale', async () => {
    const el = await render(WithdrawalPageComponent);
    expect(el.querySelector('h1')?.textContent).toBe('Renoncer au contrat');
    const notice = el.querySelector('[data-testid=withdrawal-pending]');
    expect(notice?.getAttribute('role')).toBe('note');
    expect(notice?.textContent).toContain('article D221-5 du Code de la consommation');
    expect(notice?.textContent).toContain('P1.3');
    expect(el.querySelector('[data-testid=withdrawal-demo]')?.textContent).toContain('aucune vente réelle');
    expect(el.querySelector('[data-testid=withdrawal-preprod]')).toBeNull();
    expect(TestBed.inject(Meta).getTag('name="robots"')?.content).toBe('noindex');
  });

  it('/retractation outside demo mode states the pre-production status and the L221-21 statement', async () => {
    const el = await render(WithdrawalPageComponent, { demo_mode: false, legal_entity_name: 'Atelier Test SAS' });
    expect(el.querySelector('[data-testid=withdrawal-pending]')).not.toBeNull();
    const preprod = el.querySelector('[data-testid=withdrawal-preprod]')?.textContent ?? '';
    expect(preprod).toContain('pré-production');
    expect(preprod).toContain('Atelier Test SAS');
    expect(preprod).toContain('L221-21');
    expect(el.querySelector('[data-testid=withdrawal-demo]')).toBeNull();
  });

  it('/retractation links to the configured external withdrawal page', async () => {
    const el = await render(WithdrawalPageComponent, { demo_mode: false, withdrawal_url: EXTERNAL });
    expect(el.querySelector('[data-testid=withdrawal-pending]')).toBeNull();
    const link = el.querySelector<HTMLAnchorElement>('[data-testid=withdrawal-external]');
    expect(link?.getAttribute('href')).toBe(EXTERNAL);
    expect(link?.getAttribute('target')).toBe('_blank');
    expect(link?.getAttribute('rel')).toBe('noopener noreferrer');
  });
});

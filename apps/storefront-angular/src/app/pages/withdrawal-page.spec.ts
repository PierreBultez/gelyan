import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { type Type } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { Meta } from '@angular/platform-browser';
import { provideRouter } from '@angular/router';

import { SiteFooterComponent } from '../layout/site-footer.component';
import { bootstrapFixture, failBootstrap, flushBootstrap, settle } from '../testing/fixtures';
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

  it('offers guest filing when the native worker is enabled', async () => {
    const el = await render(WithdrawalPageComponent);
    expect(el.querySelector('h1')?.textContent).toBe('Renoncer au contrat');
    expect(el.querySelector('form')?.textContent).toContain('Relire ma déclaration');
    expect(el.textContent).not.toContain('Confirmer la rétractation');
    expect(TestBed.inject(Meta).getTag('name="robots"')?.content).toBe('noindex');
  });

  it('offers the merchant’s contact address when native filing is disabled', async () => {
    const el = await render(WithdrawalPageComponent, { demo_mode: false, native_withdrawal: false });
    expect(el.querySelector('form')).toBeNull();
    expect(el.querySelector('a')?.getAttribute('href')).toBe('mailto:contact@example.test');
  });

  it('explains an outage, then shows the form once the shop answers again', async () => {
    TestBed.configureTestingModule({
      providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting()],
    });
    const http = TestBed.inject(HttpTestingController);
    const fixture = TestBed.createComponent(WithdrawalPageComponent);
    fixture.detectChanges();
    failBootstrap(http);
    await settle(fixture);
    const el = fixture.nativeElement as HTMLElement;
    expect(el.querySelector('[data-testid=withdrawal-unavailable]')?.textContent).toContain('réessayez');
    expect(el.querySelector('a[href="/aide/contact"]')).not.toBeNull();
    el.querySelector<HTMLButtonElement>('button')!.click();
    fixture.detectChanges();
    expect(el.querySelector('[data-testid=withdrawal-unavailable]')).not.toBeNull();
    flushBootstrap(http);
    await settle(fixture);
    expect(el.querySelector('[data-testid=withdrawal-unavailable]')).toBeNull();
    expect(el.querySelector('form')).not.toBeNull();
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

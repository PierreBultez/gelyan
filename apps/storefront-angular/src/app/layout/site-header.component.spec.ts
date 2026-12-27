import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { Component } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { Router, provideRouter } from '@angular/router';

import { NotFoundPageComponent } from '../pages/not-found-page.component';
import { failBootstrap, flushBootstrap, settle } from '../testing/fixtures';
import { DemoBannerComponent } from './demo-banner.component';
import { SiteFooterComponent } from './site-footer.component';
import { SiteHeaderComponent } from './site-header.component';

@Component({ template: '' })
class BlankComponent {}

async function render(
  type: typeof SiteHeaderComponent | typeof SiteFooterComponent | typeof NotFoundPageComponent,
  menu?: { label: string; path: string; children: never[] }[],
) {
  TestBed.configureTestingModule({
    providers: [
      provideRouter([{ path: '**', component: BlankComponent }]),
      provideHttpClient(),
      provideHttpClientTesting(),
    ],
  });
  const fixture = TestBed.createComponent<unknown>(type as never);
  document.body.appendChild(fixture.nativeElement);
  fixture.detectChanges();
  flushBootstrap(TestBed.inject(HttpTestingController), menu ? { main_menu: menu } : {});
  await settle(fixture);
  return { fixture, el: fixture.nativeElement as HTMLElement };
}

const hrefs = (root: ParentNode, selector: string) =>
  [...root.querySelectorAll(selector)].map((a) => a.getAttribute('href'));

afterEach(() => document.body.replaceChildren());

describe('main menu of the shop', () => {
  it('desktop: the link opens the page, the button opens the sub-categories', async () => {
    const { fixture, el } = await render(SiteHeaderComponent);
    const nav = el.querySelector('nav[aria-label="Navigation principale"]')!;
    expect(hrefs(nav, 'a')).toEqual(['/c/homme', '/c/homme/pulls', '/c/homme/vestes', '/c/maison-entretien']);
    const toggles = nav.querySelectorAll<HTMLButtonElement>('button');
    expect(toggles).toHaveLength(1);
    const toggle = toggles[0]!;
    const list = document.getElementById(toggle.getAttribute('aria-controls')!)!;
    expect(toggle.getAttribute('aria-label')).toBe('Sous-catégories : Homme');
    expect([toggle.getAttribute('aria-expanded'), list.hidden]).toEqual(['false', true]);
    toggle.click();
    fixture.detectChanges();
    expect([toggle.getAttribute('aria-expanded'), list.hidden]).toEqual(['true', false]);

    list.querySelector('a')!.focus();
    document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    fixture.detectChanges();
    expect(list.hidden).toBe(true);
    expect(document.activeElement).toBe(toggle);
  });

  it('mobile: sub-categories are reachable, Escape closes one level at a time', async () => {
    const { fixture, el } = await render(SiteHeaderComponent);
    const burger = el.querySelector<HTMLButtonElement>('[data-menu-toggle]')!;
    burger.click();
    fixture.detectChanges();
    const panel = el.querySelector('#kp-mobile-nav')!;
    const toggle = panel.querySelector('button')!;
    toggle.click();
    fixture.detectChanges();
    expect(panel.querySelector('ul ul')!.hasAttribute('hidden')).toBe(false);
    const escape = () => {
      document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
      fixture.detectChanges();
    };
    toggle.focus();
    escape();
    expect(panel.querySelector('ul ul')!.hasAttribute('hidden')).toBe(true);
    expect(document.activeElement).toBe(toggle);
    escape();
    expect(el.querySelector('#kp-mobile-nav')).toBeNull();
    expect(document.activeElement).toBe(burger);
  });

  it('mobile: the open list stays while the mouse is pressed on another entry', async () => {
    const { fixture, el } = await render(SiteHeaderComponent);
    el.querySelector<HTMLButtonElement>('[data-menu-toggle]')!.click();
    fixture.detectChanges();
    const panel = el.querySelector('#kp-mobile-nav')!;
    const toggle = panel.querySelector('button')!;
    toggle.click();
    toggle.focus();
    // The focus moves at the press; the click only comes at the release.
    panel.querySelector<HTMLAnchorElement>('a[href="/c/maison-entretien"]')!.focus();
    fixture.detectChanges();
    expect(panel.querySelector('ul ul')!.hasAttribute('hidden')).toBe(false);
  });

  it('marks the page and its department, and closes on navigation', async () => {
    const { fixture, el } = await render(SiteHeaderComponent);
    el.querySelector<HTMLButtonElement>('nav button')!.click();
    await TestBed.inject(Router).navigateByUrl('/c/homme/pulls?tri=prix');
    fixture.detectChanges();
    expect(el.querySelector('a[href="/c/homme"]')?.getAttribute('aria-current')).toBe('true');
    expect(el.querySelector('a[href="/c/homme/pulls"]')?.getAttribute('aria-current')).toBe('page');
    expect(el.querySelector('nav ul ul')!.hasAttribute('hidden')).toBe(true);
  });

  it('a shop without a menu shows neither navigation nor button', async () => {
    const { el } = await render(SiteHeaderComponent, []);
    expect(el.querySelector('nav')).toBeNull();
    expect(el.querySelector('[data-menu-toggle]')).toBeNull();
  });

  it('the footer states neither a seller nor a VAT regime it does not know', async () => {
    TestBed.configureTestingModule({
      providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting()],
    });
    const fixture = TestBed.createComponent(SiteFooterComponent);
    fixture.detectChanges();
    failBootstrap(TestBed.inject(HttpTestingController));
    await settle(fixture);
    const el = fixture.nativeElement as HTMLElement;
    const legal = el.querySelector('.kp-footer__legal')!.textContent!;
    expect(legal).toContain('©');
    expect(legal).not.toContain('Kopang');
    expect(legal).not.toMatch(/TVA|TTC/);
    expect(el.querySelector('[data-testid=withdrawal-link]')?.getAttribute('href')).toBe('/retractation');
  });

  it('the footer and the 404 page read the same list', async () => {
    const footer = await render(SiteFooterComponent);
    expect(hrefs(footer.el, 'a[href^="/c/"]')).toEqual(['/c/homme', '/c/maison-entretien']);
    TestBed.resetTestingModule();
    const missing = await render(NotFoundPageComponent);
    expect(hrefs(missing.el, 'a[href^="/c/"]')).toEqual(['/c/homme', '/c/maison-entretien']);
  });
});

describe('name of the shop (P15D-001, P15D-009)', () => {
  const shell = async (answer: (http: HttpTestingController) => void, type: typeof SiteHeaderComponent | typeof SiteFooterComponent) => {
    TestBed.resetTestingModule();
    TestBed.configureTestingModule({ providers: [provideRouter([]), provideHttpClient(), provideHttpClientTesting()] });
    const fixture = TestBed.createComponent<unknown>(type as never);
    fixture.detectChanges();
    answer(TestBed.inject(HttpTestingController));
    await settle(fixture);
    return fixture.nativeElement as HTMLElement;
  };
  const real = (http: HttpTestingController) =>
    flushBootstrap(http, { demo_mode: false, store_name: 'Boutique Dupont', legal_entity_name: 'Dupont SARL' });

  it('a real shop shows its own name, never the fictional brand', async () => {
    const header = await shell(real, SiteHeaderComponent);
    expect(header.querySelector('.kp-logo')!.textContent!.trim()).toBe('Boutique Dupont — accueil');
    const footer = await shell(real, SiteFooterComponent);
    expect(footer.textContent).toContain('Boutique Dupont');
    for (const el of [header, footer]) expect(el.innerHTML).not.toMatch(/kopang/i);
  });

  it('the demo keeps its wordmark', async () => {
    const header = await shell((http) => flushBootstrap(http, { demo_mode: true }), SiteHeaderComponent);
    expect(header.querySelector('.kp-logo img')!.getAttribute('alt')).toBe('Kopang — accueil');
  });

  it('a demo whose settings never arrive is still a demo', async () => {
    const meta = document.head.appendChild(document.createElement('meta'));
    meta.name = 'gelyan-demo';
    try {
      const header = await shell(failBootstrap, SiteHeaderComponent);
      expect(header.querySelector('.kp-logo img')).not.toBeNull();
      const banner = TestBed.createComponent(DemoBannerComponent);
      banner.detectChanges();
      expect((banner.nativeElement as HTMLElement).textContent).toContain('marque fictive');
    } finally {
      meta.remove();
    }
  });
});

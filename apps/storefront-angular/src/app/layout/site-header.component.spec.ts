import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { Component } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { Router, provideRouter } from '@angular/router';

import { NotFoundPageComponent } from '../pages/not-found-page.component';
import { flushBootstrap, settle } from '../testing/fixtures';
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

  it('the footer and the 404 page read the same list', async () => {
    const footer = await render(SiteFooterComponent);
    expect(hrefs(footer.el, 'a[href^="/c/"]')).toEqual(['/c/homme', '/c/maison-entretien']);
    TestBed.resetTestingModule();
    const missing = await render(NotFoundPageComponent);
    expect(hrefs(missing.el, 'a[href^="/c/"]')).toEqual(['/c/homme', '/c/maison-entretien']);
  });
});

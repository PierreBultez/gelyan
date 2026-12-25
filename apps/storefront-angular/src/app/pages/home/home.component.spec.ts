import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { PLATFORM_ID, RESPONSE_INIT } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import type { StorefrontHomeDto } from '@gelyan/sdk-angular';

import { LISTING_CACHE_HEADER } from '../../core/listing-url';
import { provideGelyanImageLoader } from '../../core/media-image';
import { flushBootstrap, homeFixture, imageFixture, settle, summaryFixture } from '../../testing/fixtures';
import { planHomeSections } from './home-layout';
import { HomeComponent } from './home.component';

const isHome = (r: { url: string }) => r.url.endsWith('/api/store/v1/home');
const isBootstrap = (r: { url: string }) => r.url.endsWith('/api/store/v1/bootstrap');

function setup(extra: unknown[] = []) {
  TestBed.configureTestingModule({
    providers: [
      provideRouter([]),
      provideHttpClient(),
      provideHttpClientTesting(),
      provideGelyanImageLoader(),
      ...(extra as []),
    ],
  });
  return TestBed.inject(HttpTestingController);
}

async function render(overrides: Partial<StorefrontHomeDto> = {}) {
  const httpMock = setup();
  const fixture = TestBed.createComponent(HomeComponent);
  fixture.detectChanges();
  flushBootstrap(httpMock);
  httpMock.expectOne(isHome).flush(homeFixture(overrides));
  await settle(fixture);
  return fixture.nativeElement as HTMLElement;
}

const order = (el: HTMLElement) =>
  [...el.querySelectorAll('[data-section]')].map((section) => section.getAttribute('data-section'));
const eager = (el: HTMLElement) =>
  [...el.querySelectorAll('img[loading="eager"], img[fetchpriority="high"]')].map((img) => img.getAttribute('src'));

afterEach(() => TestBed.inject(HttpTestingController, null, { optional: true })?.verify());

describe('home layouts', () => {
  for (const [key, expected, title] of [
    ['campaign', ['campaign', 'departments', 'new_products', 'editorial'], 'Taillé pour le froid'],
    ['catalogue', ['new_products', 'departments', 'campaign', 'editorial'], 'Nouveautés'],
    ['story', ['campaign', 'editorial', 'departments', 'new_products'], 'Taillé pour le froid'],
    ['theme-inconnu', ['campaign', 'departments', 'new_products', 'editorial'], 'Taillé pour le froid'],
    ['constructor', ['campaign', 'departments', 'new_products', 'editorial'], 'Taillé pour le froid'],
  ] as const) {
    it(`${key}: order of the sections, one h1 in the first`, async () => {
      const el = await render({ layout_key: key });
      expect(order(el)).toEqual(expected);
      expect([...el.querySelectorAll('h1')].map((h) => h.textContent)).toEqual([title]);
      expect(el.querySelector('[data-section] h1')?.closest('[data-section]')?.getAttribute('data-section')).toBe(expected[0]);
    });
  }

  it('gives the eager image to the first section only', async () => {
    expect(eager(await render())).toEqual(['/media/large.webp']);
  });

  it('gives it to the first product that has a photo in the catalogue layout', async () => {
    const el = await render({
      layout_key: 'catalogue',
      new_products: {
        title: 'Nouveautés',
        products: [summaryFixture('p1'), summaryFixture('p2', { image_url: '/media/p2.webp' })],
      },
    });
    expect(eager(el)).toHaveLength(1);
    expect(eager(el)[0]).toContain('p2');
  });

  it('shows the remaining sections when each one is off', async () => {
    const all = ['campaign', 'departments', 'new_products', 'editorial'] as const;
    for (const off of all) {
      const el = await render({ [off]: null });
      const rest = all.filter((id) => id !== off);
      expect(order(el)).toEqual(rest);
      expect(el.querySelectorAll('h1')).toHaveLength(1);
      expect(el.querySelector('h1')?.closest('[data-section]')?.getAttribute('data-section')).toBe(rest[0]);
      TestBed.resetTestingModule();
    }
  });
});

describe('every layout with every set of sections', () => {
  const ids = ['campaign', 'departments', 'new_products', 'editorial'] as const;
  const layouts = {
    campaign: ['campaign', 'departments', 'new_products', 'editorial'],
    catalogue: ['new_products', 'departments', 'campaign', 'editorial'],
    story: ['campaign', 'editorial', 'departments', 'new_products'],
  };
  for (const [layout_key, order] of Object.entries(layouts)) {
    it(`${layout_key}: order, one h1 and one eager section per width`, () => {
      for (let mask = 1; mask < 16; mask += 1) {
        for (const bandText of ['Texte', null]) {
          const off = Object.fromEntries(ids.filter((_, bit) => !(mask & (1 << bit))).map((id) => [id, null]));
          const editorial = { ...homeFixture().editorial!, text: bandText };
          const plan = planHomeSections(homeFixture({ layout_key, editorial, ...off }));
          expect(plan.map((s) => s.id)).toEqual(order.filter((id) => !(id in off)));
          const phone = plan.filter((s) => !s.hiddenOnPhone);
          for (const [shown, h1] of [[phone, ['h1', 'h1-phone']], [plan, ['h1']]] as const) {
            expect(shown.filter((s) => (h1 as readonly string[]).includes(s.heading))).toEqual([shown[0]]);
          }
          expect(phone.filter((s) => s.priority)).toEqual([phone[0]]);
        }
      }
    });

    it(`${layout_key}: no heading level is skipped`, async () => {
      const el = await render({ layout_key });
      const levels = [...el.querySelectorAll('h1, h2, h3, h4')].map((h) => Number(h.tagName[1]));
      levels.forEach((level, i) => expect(level - (levels[i - 1] ?? 0), `${levels}`).toBeLessThanOrEqual(1));
    });
  }
});

describe('coming back to the home page', () => {
  it('draws the kept content at once, asks again, and survives a failure', async () => {
    const httpMock = setup();
    const first = TestBed.createComponent(HomeComponent);
    first.detectChanges();
    flushBootstrap(httpMock);
    httpMock.expectOne(isHome).flush(homeFixture());
    await settle(first);
    first.destroy();

    const back = TestBed.createComponent(HomeComponent);
    back.detectChanges();
    expect(order(back.nativeElement)).toHaveLength(4);
    httpMock.expectOne(isHome).flush(null, { status: 503, statusText: 'Service Unavailable' });
    await settle(back);
    expect(order(back.nativeElement)).toHaveLength(4);
  });
});

describe('home sections', () => {
  it('serves the mobile campaign image below 640 px, WebP only when it is preloaded', async () => {
    const picture = (await render()).querySelector('[data-section="campaign"] picture')!;
    const sources = [...picture.querySelectorAll('source')];
    expect(sources).toHaveLength(1);
    expect(sources[0]!.getAttribute('media')).toBe('(max-width: 39.99rem)');
    expect(sources[0]!.getAttribute('srcset')).toContain('/media/mobile-800w.webp 800w');
    const img = picture.querySelector('img')!;
    expect(img.getAttribute('alt')).toBe('Manteau devant la mer');
    expect([img.getAttribute('width'), img.getAttribute('height')]).toEqual(['2400', '1600']);
  });

  it('crops the wide image when there is no mobile one', async () => {
    const campaign = { ...homeFixture().campaign!, mobile_image: null };
    const picture = (await render({ campaign })).querySelector('[data-section="campaign"] picture')!;
    expect(picture.querySelectorAll('source')).toHaveLength(0);
  });

  it('shows a mobile image alone on phones only', async () => {
    const campaign = { ...homeFixture().campaign!, wide_image: null };
    const frame = (await render({ campaign })).querySelector('[data-section="campaign"] .kp-img')!;
    expect(frame.classList).toContain('sm:hidden');
    const source = frame.querySelector('source')!;
    expect(source.getAttribute('media')).toBe('(max-width: 39.99rem)');
    expect(source.getAttribute('srcset')).toContain('/media/mobile-800w.webp');
    // Wider, the browser falls back to this one: nothing is downloaded.
    expect(frame.querySelector('img')?.getAttribute('src')).toMatch(/^data:image\/gif/);
  });

  it('renders the campaign and the band without an image', async () => {
    const { campaign, editorial } = homeFixture();
    const el = await render({
      campaign: { ...campaign!, wide_image: null, mobile_image: null },
      editorial: { ...editorial!, image: null },
    });
    expect(el.querySelector('[data-section="campaign"] img, [data-section="editorial"] img')).toBeNull();
    expect(el.querySelector('[data-section="campaign"]')?.textContent).toContain('Taillé pour le froid');
    expect([...el.querySelectorAll('[data-section="campaign"] a')].map((a) => a.getAttribute('href')))
      .toEqual(['/c/homme', '/legal/journal']);
  });

  it('links each department, with an empty alt or the placeholder', async () => {
    const tiles = [...(await render()).querySelectorAll('[data-section="departments"] li')];
    expect(tiles.map((tile) => tile.querySelector('a')?.getAttribute('href'))).toEqual(['/c/homme', '/c/maison-entretien']);
    expect(tiles[0]!.querySelector('img')?.getAttribute('alt')).toBe('');
    expect(tiles[1]!.querySelector('img')).toBeNull();
    expect(tiles[1]!.querySelector('.kp-img')).not.toBeNull();
  });
});

describe('editorial band without a text', () => {
  const editorial = { ...homeFixture().editorial!, text: null };

  it('is hidden on a phone and loads nothing there', async () => {
    const el = await render({ editorial });
    const band = el.querySelector('kp-home-editorial')!;
    expect(band.classList).toContain('max-sm:hidden');
    expect(band.querySelector('source')?.getAttribute('srcset')).toMatch(/^data:image\/gif/);
  });

  it('stays when it is the only section, or when it has a text', async () => {
    const alone = await render({ editorial, campaign: null, departments: null, new_products: null });
    expect(alone.querySelector('kp-home-editorial')!.classList).not.toContain('max-sm:hidden');
    expect(alone.querySelectorAll('h1')).toHaveLength(1);
    TestBed.resetTestingModule();
    expect((await render()).querySelector('kp-home-editorial')!.classList).not.toContain('max-sm:hidden');
  });

  it('leading a page, leaves the h1 of phones to the next section', () => {
    const plan = planHomeSections(homeFixture({ layout_key: 'story', campaign: null, editorial }));
    expect(plan.map(({ id, heading, priority }) => [id, heading, priority])).toEqual([
      ['editorial', 'h1', true],
      ['departments', 'h1-phone', true],
      ['new_products', 'h2', false],
    ]);
  });

  it('without a title either, still gives the page an h1', async () => {
    const only = { alt: 'Atelier', title: null, text: null, link: null, image: imageFixture('b', 2520, 1080) };
    const el = await render({ editorial: only, campaign: null, departments: null, new_products: null });
    expect(el.querySelector('h1')?.textContent).toBe('Accueil');
  });
});

describe('shop without content', () => {
  const empty = { campaign: null, departments: null, editorial: null, is_fallback: true };

  it('shows its name, then the new products', async () => {
    const el = await render(empty);
    expect([...el.querySelectorAll('h1')].map((h) => h.textContent)).toEqual(['Boutique France']);
    expect(order(el)).toEqual(['new_products']);
    expect(el.querySelector('[data-section] h2')?.textContent).toBe('Nouveautés');
  });

  it('shows its name when it sells nothing yet', async () => {
    const el = await render({ ...empty, new_products: { title: 'Nouveautés', products: [] } });
    expect(el.querySelector('h1')?.textContent).toBe('Boutique France');
    expect(order(el)).toEqual([]);
  });
});

describe('home when the API fails', () => {
  async function degraded(homeStatus: number, bootstrapStatus: number, body: unknown = homeFixture()) {
    const init: ResponseInit = {};
    const httpMock = setup([
      { provide: PLATFORM_ID, useValue: 'server' },
      { provide: RESPONSE_INIT, useValue: init },
    ]);
    const fixture = TestBed.createComponent(HomeComponent);
    fixture.detectChanges();
    const failure = { status: 503, statusText: 'Service Unavailable' };
    if (bootstrapStatus === 200) flushBootstrap(httpMock);
    else for (const req of httpMock.match(isBootstrap)) req.flush(null, failure);
    const home = httpMock.expectOne(isHome);
    if (homeStatus === 200) home.flush(body as never);
    else home.flush(null, failure);
    await settle(fixture);
    return { el: fixture.nativeElement as HTMLElement, init, headers: new Headers(init.headers) };
  }

  it('/home alone: name, menu and search stay, and the page is not cached', async () => {
    const { el, init, headers } = await degraded(503, 200);
    expect(el.querySelector('h1')?.textContent).toBe('Boutique France');
    expect([...el.querySelectorAll('nav a')].map((a) => a.getAttribute('href')))
      .toEqual(['/c/homme', '/c/maison-entretien', '/recherche']);
    expect(init.status).toBeUndefined();
    expect(headers.get(LISTING_CACHE_HEADER)).toBe('no-store');
  });

  it('/bootstrap alone: the content stays, and the page is not cached', async () => {
    const { el, init, headers } = await degraded(200, 503);
    expect(order(el)).toHaveLength(4);
    expect(init.status).toBeUndefined();
    expect(headers.get(LISTING_CACHE_HEADER)).toBe('no-store');
  });

  it.each([
    ['{}', {}],
    ['null', null],
    ['no section', homeFixture({ campaign: null, departments: null, new_products: null, editorial: null })],
  ])('an answer without content (%s) counts as a failure', async (_, body) => {
    const { el, headers } = await degraded(200, 200, body);
    expect(el.querySelectorAll('h1')).toHaveLength(1);
    expect(el.querySelector('a[href="/recherche"]')).not.toBeNull();
    expect(headers.get(LISTING_CACHE_HEADER)).toBe('no-store');
  });

  it('both: 503, answered by the maintenance page', async () => {
    expect((await degraded(503, 503)).init.status).toBe(503);
  });

  it('none: normal cache', async () => {
    const { init, headers } = await degraded(200, 200);
    expect(init.status).toBeUndefined();
    expect(headers.has(LISTING_CACHE_HEADER)).toBe(false);
  });
});

import { DOCUMENT } from '@angular/common';
import { provideHttpClient } from '@angular/common/http';
import { HttpTestingController, provideHttpClientTesting } from '@angular/common/http/testing';
import { TestBed } from '@angular/core/testing';
import type { StorefrontBootstrapDto } from '@gelyan/sdk-angular';

import { bootstrapFixture, imageFixture } from '../testing/fixtures';
import { type PageMeta, SeoService } from './seo.service';

const PAGE: PageMeta = { title: 'Femme', description: 'Le rayon femme.', canonicalPath: '/c/femme' };

/** Sets the page first: the shop settings arrive after it, as on a slow connection. */
async function show(page: PageMeta, shop: Partial<StorefrontBootstrapDto>) {
  TestBed.configureTestingModule({ providers: [provideHttpClient(), provideHttpClientTesting()] });
  TestBed.inject(SeoService).setPage(page);
  TestBed.tick();
  TestBed.inject(HttpTestingController)
    .expectOne((r) => r.url.includes('/bootstrap'))
    .flush(bootstrapFixture({ store_name: 'Boutique Dupont', base_url: 'https://dupont.example', ...shop }));
  await new Promise((resolve) => setTimeout(resolve));
  TestBed.tick();
  const doc = TestBed.inject(DOCUMENT);
  return {
    title: doc.title,
    og: (name: string) => doc.head.querySelector(`meta[property="og:${name}"]`)?.getAttribute('content') ?? null,
    card: doc.head.querySelector('meta[name="twitter:card"]')?.getAttribute('content') ?? null,
  };
}

describe('SeoService: names and sharing image (P1.5d)', () => {
  it('a real shop carries its own name and never a picture of the theme', async () => {
    const head = await show(PAGE, { demo_mode: false });
    expect(head.title).toBe('Femme — Boutique Dupont');
    expect(head.og('site_name')).toBe('Boutique Dupont');
    expect(head.og('title')).toBe('Femme');
    expect(head.og('url')).toBe('https://dupont.example/c/femme');
    expect(head.og('image')).toBeNull();
    expect(head.card).toBeNull();
  });

  it('uses the picture of the page first, then the sharing image of the merchant', async () => {
    const sharing_image = imageFixture('partage', 2400, 1260);
    const own = await show({ ...PAGE, image: { url: '/media/femme.webp' } }, { sharing_image });
    expect(own.og('image')).toBe('https://dupont.example/media/femme.webp');
    TestBed.resetTestingModule();
    const shared = await show(PAGE, { demo_mode: false, sharing_image });
    expect(shared.og('image')).toBe(`https://dupont.example${sharing_image.url}`);
    expect(shared.card).toBe('summary_large_image');
    expect([shared.og('image:width'), shared.og('image:height')]).toEqual(['2400', '1260']);
    expect(shared.og('image:alt')).toBe('Boutique Dupont');
  });

  it('gives the size and the text of a photo, and no wide frame to a portrait one (P15D-024)', async () => {
    const image = { url: '/media/hoodie.webp', width: 1600, height: 2000, alt: 'Hoodie vert, de face' };
    const portrait = await show({ ...PAGE, image }, {});
    expect(portrait.card).toBe('summary');
    expect([portrait.og('image:width'), portrait.og('image:height')]).toEqual(['1600', '2000']);
    expect(portrait.og('image:alt')).toBe('Hoodie vert, de face');
    TestBed.resetTestingModule();
    const unknown = await show({ ...PAGE, image: { url: '/media/ancien.webp' } }, {});
    expect([unknown.og('image:width'), unknown.og('image:alt')]).toEqual([null, 'Femme']);
  });

  it('adds the name of the shop unless the title already says it as a whole word (P15D-012)', async () => {
    const title = async (page: string, store_name: string) => {
      TestBed.resetTestingModule();
      return (await show({ ...PAGE, title: page }, { demo_mode: false, store_name })).title;
    };
    expect(await title('Articles de sport', 'Art')).toBe('Articles de sport — Art');
    expect(await title('Pulls | ART', 'Art')).toBe('Pulls | ART');
    expect(await title('Écharpes', 'Éch')).toBe('Écharpes — Éch');
    expect(await title('Cafés (Paris) : la sélection', 'Cafés (Paris)')).toBe('Cafés (Paris) : la sélection');
  });

  it('a cart is not meant to be shared', async () => {
    const head = await show({ title: 'Panier', noindex: true }, { sharing_image: imageFixture('partage', 2400, 1260) });
    expect(head.og('title')).toBeNull();
    expect(head.og('image')).toBeNull();
  });

  it('the demo shop carries the name of its fictional brand', async () => {
    expect((await show(PAGE, { demo_mode: true })).title).toBe('Femme — Kopang');
  });

  it('writes the same head whether the shop settings arrive before or after the page', async () => {
    const shop = { demo_mode: true, sharing_image: imageFixture('partage', 2400, 1260) };
    const render = async (settingsFirst: boolean) => {
      TestBed.resetTestingModule();
      TestBed.configureTestingModule({ providers: [provideHttpClient(), provideHttpClientTesting()] });
      const doc = TestBed.inject(DOCUMENT);
      doc.head.innerHTML = '<title>Boutique</title><link rel="icon" href="/favicon.ico">';
      const seo = TestBed.inject(SeoService);
      const setPage = () => {
        seo.setPage(PAGE);
        seo.setJsonLd('product', { name: 'Hoodie' });
        seo.setJsonLd('breadcrumb', { name: 'Femme' });
        TestBed.tick();
      };
      if (!settingsFirst) setPage();
      TestBed.tick();
      TestBed.inject(HttpTestingController)
        .expectOne((r) => r.url.includes('/bootstrap'))
        .flush(bootstrapFixture(shop));
      await new Promise((resolve) => setTimeout(resolve));
      TestBed.tick();
      if (settingsFirst) setPage();
      return doc.head.innerHTML;
    };
    const before = document.head.innerHTML;
    try {
      const early = await render(true);
      expect(early).toContain('og:site_name');
      expect(early).toContain('name="robots"');
      expect(await render(false)).toBe(early);
    } finally {
      document.head.innerHTML = before;
    }
  });
});

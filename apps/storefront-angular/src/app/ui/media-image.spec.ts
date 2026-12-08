import { Component, signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';

import {
  type MediaVariant,
  avifSrcset,
  gelyanImageLoader,
  provideGelyanImageLoader,
  webpDescriptors,
} from '../core/media-image';
import { MediaImageComponent } from './media-image.component';

const VARIANTS: MediaVariant[] = [
  { format: 'webp', width: 800, url: '/media/x-800w.webp' },
  { format: 'avif', width: 800, url: '/media/x-800w.avif' },
  { format: 'avif', width: 400, url: '/media/x-400w.avif' },
  { format: 'webp', width: 400, url: '/media/x-400w.webp' },
  { format: 'webp', width: 1200, url: '/media/x.webp' },
  { format: 'avif', width: 1200, url: '/media/x-1200w.avif' },
];

describe('media-image helpers (m21)', () => {
  it('maps a requested width to the stored WebP variant and never invents a URL', () => {
    const params = { variants: VARIANTS };
    expect(gelyanImageLoader({ src: '/media/x.webp', width: 400, loaderParams: params })).toBe('/media/x-400w.webp');
    expect(gelyanImageLoader({ src: '/media/x.webp', width: 1200, loaderParams: params })).toBe('/media/x.webp');
    expect(gelyanImageLoader({ src: '/media/x.webp', width: 640, loaderParams: params })).toBe('/media/x.webp');
    expect(gelyanImageLoader({ src: '/media/x.webp' })).toBe('/media/x.webp');
    expect(gelyanImageLoader({ src: '/logo.svg', width: 256 })).toBe('/logo.svg');
    expect(gelyanImageLoader({ src: '/media/x.webp', width: 400, loaderParams: { variants: 'nope' } })).toBe(
      '/media/x.webp',
    );
  });

  it('builds sorted WebP descriptors and AVIF srcset, empty for legacy media', () => {
    expect(webpDescriptors(VARIANTS)).toBe('400w, 800w, 1200w');
    expect(avifSrcset(VARIANTS)).toBe('/media/x-400w.avif 400w, /media/x-800w.avif 800w, /media/x-1200w.avif 1200w');
    expect(webpDescriptors([])).toBe('');
    expect(avifSrcset([])).toBe('');
  });
});

@Component({
  imports: [MediaImageComponent],
  template: `
    <div class="kp-img kp-r-45" style="position: relative; width: 200px; height: 250px">
      <kp-media-image [src]="src()" [variants]="variants()" [priority]="priority()" alt="Photo" sizes="50vw" />
    </div>
  `,
})
class HostComponent {
  readonly src = signal('/media/x.webp');
  readonly variants = signal<MediaVariant[]>(VARIANTS);
  readonly priority = signal(false);
}

describe('kp-media-image (m24)', () => {
  let ngMessages: string[];
  const collect = (...args: unknown[]) => {
    const text = args.map(String).join(' ');
    if (/NG0\d{4}/.test(text)) {
      ngMessages.push(text);
    }
  };

  beforeEach(() => {
    ngMessages = [];
    vi.spyOn(console, 'warn').mockImplementation(collect);
    vi.spyOn(console, 'error').mockImplementation(collect);
    TestBed.configureTestingModule({ providers: [provideGelyanImageLoader()] });
  });
  afterEach(() => {
    vi.restoreAllMocks();
    expect(ngMessages).toEqual([]);
  });

  const render = (setup: (host: HostComponent) => void = () => undefined) => {
    const fixture = TestBed.createComponent(HostComponent);
    setup(fixture.componentInstance);
    fixture.detectChanges();
    return { fixture, el: fixture.nativeElement as HTMLElement };
  };

  it('lazy-loads a <picture> with an AVIF source and a WebP NgOptimizedImage fallback', () => {
    const { el } = render();
    const source = el.querySelector('picture > source')!;
    expect(source.getAttribute('type')).toBe('image/avif');
    expect(source.getAttribute('srcset')).toBe(avifSrcset(VARIANTS));
    expect(source.getAttribute('sizes')).toBe('auto, 50vw');
    const img = el.querySelector('picture > img')!;
    expect(img.getAttribute('ng-img')).toBe('true');
    expect(img.getAttribute('loading')).toBe('lazy');
    expect(img.getAttribute('src')).toBe('/media/x.webp');
    expect(img.getAttribute('srcset')).toBe('/media/x-400w.webp 400w, /media/x-800w.webp 800w, /media/x.webp 1200w');
    expect(img.getAttribute('sizes')).toBe('auto, 50vw');
    expect(img.getAttribute('alt')).toBe('Photo');
    expect((img as HTMLImageElement).style.position).toBe('absolute');
  });

  it('marks the LCP image priority (eager, fetchpriority high) without an AVIF source', () => {
    const { el } = render((h) => h.priority.set(true));
    expect(el.querySelector('picture > source')).toBeNull();
    const img = el.querySelector('picture > img')!;
    expect(img.getAttribute('loading')).toBe('eager');
    expect(img.getAttribute('fetchpriority')).toBe('high');
    expect(img.getAttribute('srcset')).toContain('/media/x-400w.webp 400w');
  });

  it('renders legacy media (no variants) from the primary URL with no generated srcset', () => {
    const { el } = render((h) => h.variants.set([]));
    expect(el.querySelector('picture > source')).toBeNull();
    const img = el.querySelector('picture > img')!;
    expect(img.getAttribute('src')).toBe('/media/x.webp');
    expect(img.hasAttribute('srcset')).toBe(false);
  });

  it('re-creates the image when the source changes (gallery) instead of mutating NgOptimizedImage inputs', () => {
    const { fixture, el } = render();
    const first = el.querySelector('picture > img');
    fixture.componentInstance.src.set('/media/y.webp');
    fixture.componentInstance.variants.set([{ format: 'webp', width: 400, url: '/media/y-400w.webp' }]);
    fixture.detectChanges();
    const second = el.querySelector('picture > img')!;
    expect(second).not.toBe(first);
    expect(second.getAttribute('src')).toBe('/media/y.webp');
    expect(second.getAttribute('srcset')).toBe('/media/y-400w.webp 400w');
  });
});

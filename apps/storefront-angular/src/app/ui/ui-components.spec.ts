import { Component, signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import type { OmnibusReferenceDto } from '@gelyan/sdk-angular';

import { isCookieNoticeDismissed, COOKIE_NOTICE_TTL_MS } from '../layout/cookie-banner.component';
import { AlertComponent } from './alert.component';
import { StockBadgeComponent, WithdrawalNoticeComponent } from './badges.component';
import { ButtonComponent } from './button.component';
import { PriceBlockComponent } from './price-block.component';
import { type ProductCardData, ProductCardComponent } from './product-card.component';
import { QuantityComponent } from './quantity.component';

const N = ' ';
const omnibus = (show: boolean): OmnibusReferenceDto =>
  ({
    is_on_sale: true,
    show_discount_badge: show,
    discount_percent: 21,
    current_price: { amount: '79.00', currency: 'EUR' },
    current_price_display: `79,00${N}€`,
    reference_price: { amount: '100.00', currency: 'EUR' },
    reference_price_display: `100,00${N}€`,
  }) as OmnibusReferenceDto;

@Component({
  imports: [PriceBlockComponent],
  template: `<kp-price-block [priceDisplay]="price" [omnibus]="omni()" [unitPriceDisplay]="unit" [variant]="variant()" taxLine="TTC · TVA 20 % incluse" />`,
})
class PriceHost {
  price = `1${N}299,00${N}€`;
  unit = `29,80${N}€ / l`;
  omni = signal<OmnibusReferenceDto | null>(null);
  variant = signal<'card' | 'page'>('page');
}

@Component({
  imports: [ButtonComponent],
  template: `<button kpButton="primary" type="button" [loading]="loading()" (click)="clicks = clicks + 1">Commander</button>`,
})
class ButtonHost {
  loading = signal(false);
  clicks = 0;
}

@Component({
  imports: [QuantityComponent],
  template: `<kp-quantity inputId="q" productName="Hoodie" [max]="3" [(value)]="qty" />`,
})
class QuantityHost {
  qty = signal(1);
}

describe('kp-price-block', () => {
  it('renders the server *_display strings verbatim (never reformatted)', () => {
    const fixture = TestBed.createComponent(PriceHost);
    fixture.detectChanges();
    const el: HTMLElement = fixture.nativeElement;
    expect(el.querySelector('[data-testid=price]')?.textContent?.trim()).toBe(`1${N}299,00${N}€`);
    expect(el.querySelector('[data-testid=unit-price]')?.textContent?.trim()).toBe(`soit 29,80${N}€ / l`);
    expect(el.querySelector('[data-testid=tax-line]')?.textContent).toContain('TVA 20 % incluse');
  });

  it('shows sale colour, −X % and the 30-day reference only when show_discount_badge is true', () => {
    const fixture = TestBed.createComponent(PriceHost);
    fixture.componentInstance.omni.set(omnibus(true));
    fixture.detectChanges();
    const el: HTMLElement = fixture.nativeElement;
    expect(el.querySelector('.kp-badge--sale')?.textContent).toBe(`−21${N}%`);
    expect(el.querySelector('[data-testid=omnibus-ref]')?.textContent).toContain(`Prix antérieur (30 j.) : 100,00${N}€`);
    expect(el.querySelector('[data-testid=price]')?.classList).toContain('text-sale');
    expect(el.textContent).toContain('Promotion');
  });

  it('shows none of the promotion signals for a non-Omnibus-approved (fake) promotion', () => {
    const fixture = TestBed.createComponent(PriceHost);
    fixture.componentInstance.omni.set(omnibus(false));
    fixture.componentInstance.variant.set('card');
    fixture.detectChanges();
    const el: HTMLElement = fixture.nativeElement;
    expect(el.querySelector('.kp-badge--sale')).toBeNull();
    expect(el.querySelector('[data-testid=omnibus-ref]')).toBeNull();
    expect(el.querySelector('.kp-price--sale')).toBeNull();
  });
});

describe('kp-product-card', () => {
  const card = (data: Partial<ProductCardData> = {}) => {
    TestBed.configureTestingModule({ providers: [provideRouter([])] });
    const fixture = TestBed.createComponent(ProductCardComponent);
    fixture.componentRef.setInput('product', {
      name: 'Chaussure',
      path: 'chaussure',
      price_display: `79,00${N}€`,
      in_stock: false,
      ...data,
    });
    fixture.detectChanges();
    return fixture.nativeElement as HTMLElement;
  };

  it('has one tab stop (the title link) and a placeholder when the image is missing', () => {
    const el = card();
    expect(el.querySelectorAll('a').length).toBe(1);
    expect(el.querySelector('a')?.getAttribute('href')).toBe('/p/chaussure');
    expect(el.textContent).toContain('Photo à venir');
    expect(el.querySelector('.kp-stock.is-out')?.textContent).toContain('Rupture');
  });

  it('hides the corner badge from assistive tech and announces the promotion in text', () => {
    const el = card({ omnibus: omnibus(true), in_stock: true });
    expect(el.querySelector('.kp-card__badge')?.getAttribute('aria-hidden')).toBe('true');
    expect(el.querySelector('.kp-sr')?.textContent).toContain(`Promotion −21${N}%`);
  });
});

describe('badges and alerts', () => {
  it('stock badge carries an icon AND a text label', () => {
    const fixture = TestBed.createComponent(StockBadgeComponent);
    fixture.componentRef.setInput('inStock', true);
    fixture.detectChanges();
    const el: HTMLElement = fixture.nativeElement;
    expect(el.textContent).toContain('En stock');
    expect(el.querySelector('svg[aria-hidden=true]')).not.toBeNull();
  });

  it('L221-28 notice uses the exact legal copy as a note', () => {
    const fixture = TestBed.createComponent(WithdrawalNoticeComponent);
    fixture.detectChanges();
    const el: HTMLElement = fixture.nativeElement;
    expect(el.querySelector('[role=note]')).not.toBeNull();
    expect(el.textContent).toContain('pas de droit de rétractation');
    expect(el.textContent).toContain('art. L221-28 du Code de la consommation');
    expect(el.textContent).toContain('garantie légale de conformité');
  });

  it('alert role follows the tone (error → alert, success → status, other → note)', () => {
    const fixture = TestBed.createComponent(AlertComponent);
    fixture.componentRef.setInput('tone', 'error');
    fixture.detectChanges();
    expect(fixture.nativeElement.getAttribute('role')).toBe('alert');
    fixture.componentRef.setInput('tone', 'success');
    fixture.detectChanges();
    expect(fixture.nativeElement.getAttribute('role')).toBe('status');
    fixture.componentRef.setInput('tone', 'neutral');
    fixture.detectChanges();
    expect(fixture.nativeElement.getAttribute('role')).toBe('note');
  });
});

describe('kp button', () => {
  it('stays focusable while loading (aria-disabled) and swallows double submits', () => {
    const fixture = TestBed.createComponent(ButtonHost);
    fixture.componentInstance.loading.set(true);
    fixture.detectChanges();
    const button: HTMLButtonElement = fixture.nativeElement.querySelector('button');
    expect(button.disabled).toBe(false);
    expect(button.getAttribute('aria-disabled')).toBe('true');
    expect(button.querySelector('.kp-spinner')).not.toBeNull();
    button.click();
    expect(fixture.componentInstance.clicks).toBe(0);
  });
});

describe('kp-quantity', () => {
  it('names its buttons with the product and enforces min / max', () => {
    const fixture = TestBed.createComponent(QuantityHost);
    fixture.detectChanges();
    const el: HTMLElement = fixture.nativeElement;
    const [minus, plus] = Array.from(el.querySelectorAll('button'));
    expect(minus!.getAttribute('aria-label')).toBe('Diminuer la quantité de Hoodie');
    expect(minus!.disabled).toBe(true);
    plus!.click();
    plus!.click();
    fixture.detectChanges();
    expect(fixture.componentInstance.qty()).toBe(3);
    expect(plus!.disabled).toBe(true);
    expect(el.textContent).toContain('Maximum : 3 par commande.');
  });
});

describe('cookie notice', () => {
  it('stays dismissed for 6 months, then shows again', () => {
    const now = Date.UTC(2026, 11, 6);
    expect(isCookieNoticeDismissed(null, now)).toBe(false);
    expect(isCookieNoticeDismissed(String(now - 1000), now)).toBe(true);
    expect(isCookieNoticeDismissed(String(now - COOKIE_NOTICE_TTL_MS - 1), now)).toBe(false);
    expect(isCookieNoticeDismissed('garbage', now)).toBe(false);
  });
});

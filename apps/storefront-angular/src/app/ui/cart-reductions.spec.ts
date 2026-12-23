import { Component, signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import type { CartReductionDto } from '@gelyan/sdk-angular';

import { couponNotApplicableMessage } from '../core/cart-state.service';
import { CartReductionsComponent } from './cart-reductions.component';

const N = ' ';
const NOEL20: CartReductionDto = {
  sales_rule_id: '01950000-0000-7000-8000-000000000099',
  label: 'Code NOEL20 (−20 %)',
  reference_unit_price: { amount: '80.00', currency: 'EUR' },
  reference_unit_price_display: `80,00${N}€`,
  discounted_quantity: '1',
  discount_amount: { amount: '36.00', currency: 'EUR' },
  discount_amount_display: `36,00${N}€`,
  resulting_line_amount: { amount: '64.00', currency: 'EUR' },
  resulting_line_amount_display: `64,00${N}€`,
};

@Component({
  imports: [CartReductionsComponent],
  template: `<kp-cart-reductions [reductions]="reductions()" [lineQuantity]="quantity()" />`,
})
class Host {
  reductions = signal<CartReductionDto[]>([]);
  quantity = signal<string | null>(null);
}

describe('P1.4i announced cart reductions (storefront)', () => {
  it('renders the server displays verbatim, each value tied to its label', () => {
    const fixture = TestBed.createComponent(Host);
    fixture.componentInstance.reductions.set([NOEL20]);
    fixture.detectChanges();
    const el = fixture.nativeElement as HTMLElement;
    const list = el.querySelector('[data-testid="cart-reduction"]');
    expect(list?.tagName).toBe('DL');
    const terms = Array.from(list?.querySelectorAll('dt') ?? []).map((dt) => dt.textContent?.trim());
    expect(terms).toContain('Prix de référence (30 jours) par article');
    const reference = el.querySelector('[data-testid="cart-reduction-reference"]');
    expect(reference?.previousElementSibling?.textContent).toContain('Prix de référence (30 jours) par article');
    expect(reference?.textContent?.trim()).toBe(`80,00${N}€`);
    expect(list?.textContent).toContain(`−36,00${N}€`);
    expect(list?.textContent).toContain(`64,00${N}€`);
  });

  it('P14I-017: says how many units of the line the reduction reaches', () => {
    const fixture = TestBed.createComponent(Host);
    fixture.componentInstance.reductions.set([NOEL20]);
    fixture.componentInstance.quantity.set('2');
    fixture.detectChanges();
    const el = fixture.nativeElement as HTMLElement;
    const quantity = el.querySelector('[data-testid="cart-reduction-quantity"]');
    expect(quantity?.previousElementSibling?.textContent?.trim()).toBe('Articles remisés');
    expect(quantity?.textContent?.trim()).toBe('1 sur 2');
    fixture.componentInstance.reductions.set([{ ...NOEL20, discounted_quantity: '2' }]);
    fixture.detectChanges();
    expect(quantity?.textContent?.trim()).toBe('2 sur 2');
  });

  it('renders nothing for legacy or unaffected lines', () => {
    const fixture = TestBed.createComponent(Host);
    fixture.detectChanges();
    expect((fixture.nativeElement as HTMLElement).querySelector('[data-testid="cart-reduction"]')).toBeNull();
  });

  it('explains a code waiting for its 30-day reference price', () => {
    expect(
      couponNotApplicableMessage({
        status: 'not_applicable',
        code: 'NOEL20',
        reason: { code: 'reference_pending' },
      }),
    ).toContain('prix de référence sur 30 jours');
  });
});

import { Component, computed, input, model } from '@angular/core';

import { IconComponent } from './icon.component';

/**
 * Quantity selector `kp-quantity` (README §5): labelled numeric input + two buttons named with the
 * product (« Diminuer la quantité de … »). The buttons are never `disabled` (a disabled button drops
 * the keyboard focus, WCAG 2.4.3): at the bounds or while `busy` they carry `aria-disabled="true"`
 * and ignore activation, and the input turns `readonly`. At the maximum the « Maximum : N par
 * commande. » hint is announced. Two-way bound through `model()`.
 */
@Component({
  selector: 'kp-quantity',
  imports: [IconComponent],
  template: `
    <div class="kp-qty" [class.kp-qty--lg]="size() === 'lg'">
      <button
        type="button"
        [attr.aria-label]="'Diminuer la quantité de ' + productName()"
        [attr.aria-disabled]="busy() || value() <= min() ? 'true' : null"
        (click)="step(-1)"
      >
        <kp-icon name="minus" />
      </button>
      <input
        [id]="inputId()"
        type="text"
        inputmode="numeric"
        autocomplete="off"
        [attr.aria-label]="labelledExternally() ? null : 'Quantité de ' + productName()"
        [attr.aria-describedby]="atMax() ? inputId() + '-max' : null"
        [value]="value()"
        [readOnly]="busy()"
        (change)="onChange($event)"
      />
      <button
        type="button"
        [attr.aria-label]="'Augmenter la quantité de ' + productName()"
        [attr.aria-disabled]="busy() || value() >= max() ? 'true' : null"
        (click)="step(1)"
      >
        <kp-icon name="plus" />
      </button>
    </div>
    @if (atMax()) {
      <p class="kp-help mt-1" [id]="inputId() + '-max'">Maximum : {{ max() }} par commande.</p>
    }
  `,
})
export class QuantityComponent {
  readonly value = model(1);
  readonly productName = input.required<string>();
  readonly inputId = input.required<string>();
  readonly min = input(1);
  readonly max = input(10);
  /** `true` while the owner saves a change (cart line): activation is ignored, focus is kept. */
  readonly busy = input(false);
  readonly size = input<'md' | 'lg'>('md');
  /** `true` when a visible `<label for>` names the input (product page). */
  readonly labelledExternally = input(false);

  protected readonly atMax = computed(() => this.value() >= this.max());

  protected step(delta: number): void {
    if (!this.busy()) {
      this.set(this.value() + delta);
    }
  }

  protected set(next: number): void {
    const clamped = Math.min(this.max(), Math.max(this.min(), Math.floor(next)));
    if (clamped !== this.value()) {
      this.value.set(clamped);
    }
  }

  protected onChange(event: Event): void {
    const input = event.target as HTMLInputElement;
    if (!this.busy()) {
      const parsed = Number.parseInt(input.value, 10);
      this.set(Number.isFinite(parsed) ? parsed : this.min());
    }
    input.value = String(this.value());
  }
}

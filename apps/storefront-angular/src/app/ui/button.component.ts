import { Component, DestroyRef, ElementRef, computed, inject, input } from '@angular/core';

export type ButtonVariant = 'primary' | 'secondary' | 'tertiary' | 'danger' | 'ghost' | 'inverse';

/**
 * Kopang button on a native `<button>` or `<a>` (README §5 « Button »).
 * Loading keeps the control focusable (`aria-disabled="true"`, never `disabled`), shows a spinner
 * next to the action label and blocks double submits (clicks are swallowed while loading).
 */
@Component({
  selector: 'button[kpButton], a[kpButton]',
  host: {
    '[class]': 'classes()',
    '[attr.aria-disabled]': 'loading() ? "true" : null',
    '[attr.aria-busy]': 'loading() ? "true" : null',
  },
  template: `
    @if (loading()) {
      <span class="kp-spinner" aria-hidden="true"></span>
    }
    <ng-content />
  `,
})
export class ButtonComponent {
  readonly variant = input<ButtonVariant>('secondary', { alias: 'kpButton' });
  readonly size = input<'md' | 'lg'>('md');
  readonly block = input(false);
  readonly loading = input(false);

  protected readonly classes = computed(() => {
    const variant = this.variant() || 'secondary';
    return [
      'kp-btn',
      `kp-btn--${variant}`,
      this.size() === 'lg' ? 'kp-btn--lg' : '',
      this.block() ? 'kp-btn--block' : '',
      this.loading() ? 'is-loading' : '',
    ]
      .filter(Boolean)
      .join(' ');
  });

  constructor() {
    // Capture phase: runs before the consumer's own (click) handler and before form submission.
    const element = inject<ElementRef<HTMLElement>>(ElementRef).nativeElement;
    const guard = (event: Event) => {
      if (this.loading()) {
        event.preventDefault();
        event.stopImmediatePropagation();
      }
    };
    element.addEventListener('click', guard, { capture: true });
    inject(DestroyRef).onDestroy(() => element.removeEventListener('click', guard, { capture: true }));
  }
}

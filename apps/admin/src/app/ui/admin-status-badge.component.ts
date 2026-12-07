import { Component, input } from '@angular/core';

import type { AdminStatusFamily } from '../core/admin-status-labels';

/** Status badge (README §7 `.g-badge--*`): text + dot, never colour alone. */
@Component({
  selector: 'gelyan-admin-status-badge',
  host: { class: 'inline-flex' },
  template: `
    <span
      class="inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-xs font-medium whitespace-nowrap"
      [class]="familyClass()"
      [attr.data-family]="family()"
    >
      <span class="size-1.5 rounded-full bg-current" aria-hidden="true"></span>
      {{ label() }}
    </span>
  `,
})
export class AdminStatusBadgeComponent {
  readonly label = input.required<string>();
  readonly family = input<AdminStatusFamily>('neutral');

  protected familyClass(): string {
    switch (this.family()) {
      case 'todo':
        return 'border-todo-border bg-todo-surface text-todo-ink';
      case 'info':
        return 'border-info-border bg-info-surface text-info-ink';
      case 'done':
        return 'border-done-surface bg-done-surface text-done-ink';
      case 'warn':
        return 'border-warn-border bg-warn-surface text-warn-ink';
      case 'danger':
        return 'border-danger-border bg-danger-surface text-danger-ink';
      case 'neutral':
        return 'border-neutral-border bg-neutral-surface text-neutral-ink';
    }
  }
}

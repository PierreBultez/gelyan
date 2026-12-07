import { Component, computed, input } from '@angular/core';

import type { AdminStatusFamily } from '../core/admin-status-labels';
import { AdminIconComponent, type AdminIconName } from './admin-icon.component';

/**
 * Standalone alert (README §7 `.g-alert--*`): `role="alert"` for danger, `role="status"` otherwise.
 * The optional title is bold, the projected content explains the situation and the next step.
 */
@Component({
  selector: 'gelyan-admin-alert',
  imports: [AdminIconComponent],
  host: { class: 'block' },
  template: `
    <div
      class="flex gap-3 rounded-lg border p-4 text-base"
      [class]="familyClass()"
      [attr.role]="family() === 'danger' ? 'alert' : 'status'"
      [attr.data-family]="family()"
    >
      <gelyan-admin-icon [name]="icon()" class="mt-0.5" />
      <div class="min-w-0 flex-1 space-y-1">
        @if (title(); as title) {
          <p class="font-semibold">{{ title }}</p>
        }
        <div><ng-content /></div>
      </div>
    </div>
  `,
})
export class AdminAlertComponent {
  readonly family = input<AdminStatusFamily>('info');
  readonly title = input<string | null>(null);

  protected readonly icon = computed<AdminIconName>(() =>
    this.family() === 'danger' || this.family() === 'warn' ? 'alert' : 'info',
  );

  protected familyClass(): string {
    switch (this.family()) {
      case 'todo':
        return 'border-todo-border bg-todo-surface text-todo-ink';
      case 'warn':
        return 'border-warn-border bg-warn-surface text-warn-ink';
      case 'danger':
        return 'border-danger-border bg-danger-surface text-danger-ink';
      case 'neutral':
        return 'border-neutral-border bg-neutral-surface text-neutral-ink';
      case 'done':
      case 'info':
        return 'border-info-border bg-info-surface text-info-ink';
    }
  }
}

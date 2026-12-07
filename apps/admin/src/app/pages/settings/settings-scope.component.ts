import { Component, computed, inject, input, linkedSignal, output, signal } from '@angular/core';
import { disabled, FormField, form } from '@angular/forms/signals';

import { AdminScopeService, GLOBAL_SCOPE } from '../../core/admin-scope.service';
import { ConfirmActionService } from '../../core/confirm-action.service';
import { confirmUnsavedChanges } from '../../core/unsaved-changes.guard';

/** Tax pricing is channel-scoped. A store selection maps to its channel on that page. */
export function settingsChannelScope(scope: AdminScopeService) {
  const selected = scope.selectedScope();
  if (selected.scopeType !== 'store') return selected;
  const channelId = scope.activeStore()?.channel_id;
  return scope.options().find((option) => option.key === `channel:${channelId}`) ?? GLOBAL_SCOPE;
}

@Component({
  selector: 'gelyan-settings-scope',
  imports: [FormField],
  template: `
    <div class="flex flex-wrap items-center gap-x-4 gap-y-2 rounded-lg border border-line bg-surface-2 p-3">
      <label for="settings-scope" class="font-semibold">Réglages pour</label>
      <select #select id="settings-scope" [formField]="scopeField" (change)="changeScope(select.value)"
        class="max-w-full rounded-md border border-control bg-surface px-3 py-2 text-sm">
        @for (option of options(); track option.key) {
          <option [value]="option.key">{{ option.label }}</option>
        }
      </select>
      @if (channelsOnly()) {
        <p class="text-sm text-text-muted">La politique de prix s’applique par canal.</p>
      } @else {
        <p class="text-sm text-text-muted">Un champ non personnalisé reprend la valeur de « Tous les canaux ».</p>
      }
    </div>
  `,
})
export class SettingsScopeComponent {
  readonly channelsOnly = input(false);
  readonly changes = input(0);
  readonly saving = input(false);
  readonly scopeChanged = output<void>();
  private readonly scope = inject(AdminScopeService);
  private readonly confirm = inject(ConfirmActionService);
  private readonly confirming = signal(false);
  private readonly selected = computed(() => this.channelsOnly() ? settingsChannelScope(this.scope) : this.scope.selectedScope());
  private readonly selection = linkedSignal(() => this.selected().key);
  protected readonly scopeField = form(this.selection, (path) => disabled(path, () => this.saving()));
  protected readonly options = computed(() => this.scope.options().filter((option) => !this.channelsOnly() || option.scopeType !== 'store'));

  protected async changeScope(key: string): Promise<void> {
    if (this.saving() || this.confirming()) return;
    if (key === this.selected().key) return;
    this.confirming.set(true);
    try {
      if (await confirmUnsavedChanges(this.confirm, this.changes())) {
        this.scope.selectScopeKey(key);
        this.scopeChanged.emit();
      } else {
        this.scopeField().reset(this.selected().key);
      }
    } finally {
      this.confirming.set(false);
    }
  }
}

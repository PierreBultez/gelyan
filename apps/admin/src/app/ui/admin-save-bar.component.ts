import { Component, computed, input, output } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';

/**
 * Sticky save bar for editable state (README §2.5, §7 `.g-savebar`): visible while `count > 0`,
 * announces the number of unsaved changes politely, « Annuler » reverts, « Enregistrer » saves.
 */
@Component({
  selector: 'gelyan-admin-save-bar',
  imports: [MatButtonModule],
  host: { class: 'contents' },
  template: `
    @if (count() > 0) {
      <div
        role="region"
        aria-label="Modifications non enregistrées"
        class="sticky bottom-4 z-(--z-savebar) mx-auto mt-6 flex max-w-3xl flex-wrap items-center justify-between gap-3 rounded-lg bg-navy-500 px-5 py-3 text-text-inverse shadow-savebar"
      >
        <div>
          <p aria-live="polite" class="text-base font-medium">
            {{ message() }}@if (sections()) { · {{ sections() }} }
          </p>
          @if (disabledReason()) {
            <p class="text-sm text-text-inverse-muted">{{ disabledReason() }}</p>
          }
        </div>
        <div class="flex items-center gap-2">
          <button
            matButton="text"
            type="button"
            class="text-text-inverse!"
            [disabled]="saving()"
            (click)="discard.emit()"
          >
            Annuler
          </button>
          <button
            matButton="filled"
            type="button"
            class="admin-btn--accent"
            [disabled]="saving() || !!disabledReason()"
            (click)="save.emit()"
          >
            Enregistrer
          </button>
        </div>
      </div>
    }
  `,
})
export class AdminSaveBarComponent {
  readonly count = input.required<number>();
  readonly saving = input(false);
  readonly sections = input('');
  readonly disabledReason = input('');
  readonly save = output<void>();
  readonly discard = output<void>();

  protected readonly message = computed(() =>
    this.count() === 1 ? '1 modification non enregistrée' : `${this.count()} modifications non enregistrées`,
  );
}

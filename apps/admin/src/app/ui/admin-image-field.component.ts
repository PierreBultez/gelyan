import { NgOptimizedImage } from '@angular/common';
import { Component, computed, input, output, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import type { StoredImageDto } from '@gelyan/sdk-angular';

/** Mirrors the API cap (`MAX_MEDIA_UPLOAD_BYTES`, 10 MiB) to fail fast without uploading. */
const MAX_IMAGE_BYTES = 10 * 1024 * 1024;
const IMAGE_TYPES = ['image/jpeg', 'image/png', 'image/webp', 'image/gif'];

/** One optional store image: framed preview, « Choisir » / « Remplacer », « Retirer ». */
@Component({
  selector: 'gelyan-admin-image-field',
  imports: [MatButtonModule, NgOptimizedImage],
  host: { class: 'block' },
  template: `
    <div role="group" [attr.aria-label]="label()" class="flex flex-wrap items-start gap-3 rounded-lg border border-line p-3">
      <div class="relative w-24 shrink-0 sm:w-36 overflow-hidden rounded bg-surface-2" [style.aspect-ratio]="ratio()">
        @if (image(); as current) {
          <img [ngSrc]="current.url" fill alt="" class="object-cover" />
        } @else {
          <span class="absolute inset-0 grid place-items-center text-xs text-text-muted">Aucune image</span>
        }
      </div>
      <div class="min-w-0 flex-1 space-y-2">
        <p class="font-semibold">{{ label() }}</p>
        <p class="text-sm text-text-muted">{{ help() }} JPEG, PNG, WebP ou GIF, 10 Mo maximum.</p>
        <input #picker type="file" class="hidden!" [accept]="accept" (change)="choose($event)" />
        <div class="flex flex-wrap gap-2">
          <button matButton="outlined" type="button" class="max-lg:min-h-11" [disabled]="disabled() || busy()"
            [attr.aria-label]="chooseLabel() + ' : ' + label()" (click)="picker.click()">
            {{ busy() ? 'Envoi…' : chooseLabel() }}
          </button>
          @if (image()) {
            <button matButton type="button" class="max-lg:min-h-11" [disabled]="disabled() || busy()"
              [attr.aria-label]="'Retirer : ' + label()" (click)="removed.emit()">Retirer</button>
          }
        </div>
        @if (localError() || error(); as message) {
          <p role="alert" class="text-sm text-danger-ink">{{ message }}</p>
        }
      </div>
    </div>
  `,
})
export class AdminImageFieldComponent {
  readonly label = input.required<string>();
  readonly help = input('');
  /** CSS `aspect-ratio` of the frame the storefront uses. */
  readonly ratio = input('4 / 5');
  readonly image = input<StoredImageDto | null>(null);
  readonly disabled = input(false);
  readonly busy = input(false);
  readonly error = input('');
  readonly chosen = output<File>();
  readonly removed = output<void>();

  protected readonly accept = IMAGE_TYPES.join(',');
  protected readonly localError = signal('');
  protected readonly chooseLabel = computed(() => (this.image() ? 'Remplacer' : 'Choisir une image'));

  protected choose(event: Event): void {
    const picker = event.target as HTMLInputElement;
    const file = picker.files?.[0];
    // Reset so choosing the same file again re-triggers `change`.
    picker.value = '';
    if (!file) return;
    if (!IMAGE_TYPES.includes(file.type)) {
      this.localError.set('Choisissez une image JPEG, PNG, WebP ou GIF.');
    } else if (file.size > MAX_IMAGE_BYTES) {
      this.localError.set('Image trop lourde : 10 Mo maximum.');
    } else {
      this.localError.set('');
      this.chosen.emit(file);
    }
  }
}

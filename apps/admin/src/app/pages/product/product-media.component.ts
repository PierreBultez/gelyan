import { NgOptimizedImage } from '@angular/common';
import { CdkDrag, CdkDragHandle, CdkDropList, type CdkDragDrop, moveItemInArray } from '@angular/cdk/drag-drop';
import { HttpErrorResponse, type HttpEvent, HttpEventType } from '@angular/common/http';
import { Component, DestroyRef, inject, input, linkedSignal, output, signal } from '@angular/core';
import { applyEach, FormField, form, required } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { type AdminProductDetailDto, GelyanAPIService, type ProductMediaDto } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { ConfirmActionService } from '../../core/confirm-action.service';
import { AdminAlertComponent } from '../../ui/admin-alert.component';

// Must match the `product_media.role` CHECK constraint (no 'swatch').
const MEDIA_ROLES = ['main', 'gallery', 'thumbnail'] as const;
const MEDIA_ROLE_LABELS: Record<string, string> = {
  main: 'Image principale',
  gallery: 'Galerie',
  thumbnail: 'Vignette',
};
/** Mirrors the API cap (`MAX_MEDIA_UPLOAD_BYTES`, 10 MiB) to fail fast without uploading. */
const MAX_MEDIA_UPLOAD_BYTES = 10 * 1024 * 1024;

interface MediaUploadTask {
  id: number;
  fileName: string;
  previewUrl: string;
  progress: number;
  phase: 'uploading' | 'processing' | 'error';
  error: string | null;
  file: File;
}

@Component({
  selector: 'gelyan-product-media',
  imports: [NgOptimizedImage, AdminAlertComponent, CdkDrag, CdkDragHandle, CdkDropList, FormField, MatButtonModule, MatFormFieldModule, MatInputModule],
  templateUrl: './product-media.component.html',
})
export class ProductMediaComponent {
  readonly product = input.required<AdminProductDetailDto>();
  readonly changed = output<readonly ProductMediaDto[]>();
  private readonly api = inject(GelyanAPIService);
  private readonly confirmAction = inject(ConfirmActionService);
  private readonly destroy = inject(DestroyRef);
  protected readonly mediaRoles = MEDIA_ROLES;
  protected readonly mediaItems = linkedSignal(() => [...this.product().media] as readonly ProductMediaDto[]);
  protected readonly busy = signal(false);
  protected readonly errorMessage = signal('');
  protected readonly pending = signal<readonly File[]>([]);
  protected readonly dropzoneActive = signal(false);
  protected readonly uploads = signal<readonly MediaUploadTask[]>([]);
  protected readonly uploadAnnouncement = signal('');
  private readonly uploadModel = signal({ alt: '', role: 'gallery' });
  protected readonly uploadFields = form(this.uploadModel, (path) => required(path.alt));
  private readonly mediaDraft = linkedSignal<readonly ProductMediaDto[], { id: string; alt: string; role: string }[]>({
    source: this.mediaItems,
    computation: (items, previous) => items.map((item) => {
      const existing = previous?.source.find((row) => row.id === item.id);
      if (existing === item) {
        const draft = previous?.value.find((row) => row.id === item.id);
        if (draft) return draft;
      }
      return { id: item.id, alt: this.mediaAltFr(item.alt_i18n), role: item.role };
    }),
  });
  protected readonly mediaFields = form(this.mediaDraft, (path) => applyEach(path, (field) => required(field.alt)));
  private uploadSeq = 0;

  constructor() {
    this.destroy.onDestroy(() => this.uploads().forEach((task) => URL.revokeObjectURL(task.previewUrl)));
  }

  protected uploadAltFr(): string {
    return this.uploadModel().alt;
  }

  private uploadRole(): string {
    return this.uploadModel().role;
  }

  protected mediaAltFr(alt: ProductMediaDto['alt_i18n']): string {
    return typeof alt['fr-FR'] === 'string' ? alt['fr-FR'] : typeof alt['fr'] === 'string' ? alt['fr'] : '';
  }

  private chooseFiles(files: File[]): void {
    if (this.busy() || !files.length) return;
    const images = files.filter(({ type }) => ['image/jpeg', 'image/png', 'image/webp', 'image/gif'].includes(type));
    this.errorMessage.set(images.length === files.length ? '' : 'Choisissez des images JPEG, PNG, WebP ou GIF.');
    if (!images.length) return;
    if (this.uploadAltFr().trim()) void this.uploadFiles(images);
    else this.pending.set(images);
  }

  protected uploadPending(): void {
    void this.uploadFiles([...this.pending()]);
  }

  protected mediaRoleLabel(role: string): string {
    return MEDIA_ROLE_LABELS[role] ?? 'Image';
  }

  protected onDropzoneDragOver(event: DragEvent): void {
    event.preventDefault();
    this.dropzoneActive.set(true);
  }

  protected onDropzoneDrop(event: DragEvent): void {
    event.preventDefault();
    this.dropzoneActive.set(false);
    this.chooseFiles(Array.from(event.dataTransfer?.files ?? []));
  }

  protected onFilesChosen(event: Event): void {
    const input = event.target as HTMLInputElement;
    const files = Array.from(input.files ?? []);
    // Reset so choosing the same file again re-triggers `change`.
    input.value = '';
    this.chooseFiles(files);
  }

  protected dismissUpload(taskId: number): void {
    const task = this.uploads().find((t) => t.id === taskId);
    if (task) URL.revokeObjectURL(task.previewUrl);
    this.uploads.update((list) => list.filter((t) => t.id !== taskId));
  }

  /** Uploads start immediately on selection/drop, one after the other, with live progress. */
  private async uploadFiles(files: File[]): Promise<void> {
    if (this.busy() || !this.uploadAltFr().trim()) return;
    this.busy.set(true);
    this.errorMessage.set('');
    const prod = this.product();
    const images = files;
    const altFr = this.uploadAltFr().trim();
    this.pending.set([]);
    const role = this.uploadRole();
    this.uploadFields().reset({ alt: '', role: 'gallery' });

    const tasks: MediaUploadTask[] = images.map((file) => ({
      id: ++this.uploadSeq,
      fileName: file.name,
      previewUrl: URL.createObjectURL(file),
      progress: 0,
      phase: 'uploading',
      error: null,
      file,
    }));
    this.uploads.update((list) => [...list, ...tasks]);
    this.uploadAnnouncement.set(
      tasks.length > 1 ? `Envoi de ${tasks.length} images…` : `Envoi de ${tasks[0]!.fileName}…`,
    );

    for (const task of tasks) {
      if (this.destroy.destroyed) break;
      if (task.file.size > MAX_MEDIA_UPLOAD_BYTES) {
        this.patchUpload(task.id, {
          phase: 'error',
          error: 'Image trop lourde : 10 Mo maximum.',
        });
        continue;
      }
      try {
        const created = await new Promise<ProductMediaDto>((resolve, reject) => {
          this.api
            .uploadAdminProductMedia(
              prod.id,
              { file: task.file, role: this.mediaItems().length === 0 ? 'main' : role, alt_fr: altFr },
              { observe: 'events', reportProgress: true },
            )
            .subscribe({
              next: (event: HttpEvent<ProductMediaDto>) => {
                if (event.type === HttpEventType.UploadProgress) {
                  const pct = event.total ? Math.round((event.loaded * 100) / event.total) : 0;
                  this.patchUpload(task.id, {
                    progress: Math.min(pct, 100),
                    phase: pct >= 100 ? 'processing' : 'uploading',
                  });
                } else if (event.type === HttpEventType.Response && event.body) {
                  resolve(event.body);
                }
              },
              error: reject,
              complete: () => reject(new Error("Upload ended without a response")),
            });
        });
        URL.revokeObjectURL(task.previewUrl);
        this.uploads.update((list) => list.filter((t) => t.id !== task.id));
        // A new 'main' image demotes the previous one: re-read roles from the server order.
        this.mediaItems.update((items) =>
          [
            ...items.map((m) =>
              created.role === 'main' && m.role === 'main' ? { ...m, role: 'gallery' } : m,
            ),
            created,
          ].sort((x, y) => x.position - y.position),
        );
        this.changed.emit(this.mediaItems());
        this.uploadAnnouncement.set(`${task.fileName} ajoutée à la galerie.`);
      } catch (err) {
        this.patchUpload(task.id, {
          phase: 'error',
          error: err instanceof HttpErrorResponse && err.status === 422
            ? "Le fichier est endommagé ou son format n’est pas pris en charge."
            : "Impossible d’envoyer cette image.",
        });
        this.uploadAnnouncement.set(`Échec de l'envoi de ${task.fileName}.`);
      }
    }
    this.busy.set(false);
  }

  private patchUpload(taskId: number, patch: Partial<MediaUploadTask>): void {
    this.uploads.update((list) => list.map((t) => (t.id === taskId ? { ...t, ...patch } : t)));
  }

  protected onDropMedia(event: CdkDragDrop<readonly ProductMediaDto[]>): void {
    void this.reorder(event.previousIndex, event.currentIndex);
  }

  protected async reorder(from: number, to: number): Promise<void> {
    const prod = this.product();
    const before = this.mediaItems();
    if (this.busy() || from === to || to < 0 || to >= before.length) return;
    const copy = [...before];
    moveItemInArray(copy, from, to);
    this.mediaItems.set(copy);
    this.busy.set(true);
    this.errorMessage.set('');
    try {
      const res = await firstValueFrom(this.api.reorderAdminProductMedia(prod.id, { media_ids: copy.map(({ id }) => id) }));
      this.mediaItems.set([...res.items]);
      this.uploadAnnouncement.set(`Image déplacée en position ${to + 1} sur ${copy.length}.`);
      this.changed.emit(res.items);
    } catch {
      this.mediaItems.set(before);
      this.errorMessage.set('Impossible de réordonner les médias.');
    } finally {
      this.busy.set(false);
    }
  }

  protected async saveMedia(item: ProductMediaDto, index: number): Promise<void> {
    if (this.busy()) return;
    const { alt, role } = this.mediaDraft()[index];
    if (!alt.trim()) {
      this.errorMessage.set("Renseignez le texte alternatif de cette image.");
      return;
    }
    this.busy.set(true);
    this.errorMessage.set('');
    try {
      const updated = await firstValueFrom(this.api.updateAdminProductMedia(this.product().id, item.id, {
        alt_i18n: { ...item.alt_i18n, fr: alt.trim(), 'fr-FR': alt.trim() }, role,
      }));
      this.mediaItems.update((items) => items.map((entry) => entry.id === item.id ? updated
        : updated.role === 'main' && entry.role === 'main' ? { ...entry, role: 'gallery' } : entry));
      this.changed.emit(this.mediaItems());
      this.uploadAnnouncement.set('Image enregistrée.');
    } catch {
      this.errorMessage.set("Impossible d’enregistrer l’image.");
    } finally {
      this.busy.set(false);
    }
  }

  protected async deleteMedia(mediaId: string): Promise<void> {
    const prod = this.product();
    if (!prod) return;
    const confirmed = await this.confirmAction.confirm({
      title: 'Supprimer cette image ?',
      message: "L'image et son fichier WebP seront supprimés définitivement.",
      confirmLabel: 'Supprimer définitivement',
      destructive: true,
    });
    if (!confirmed) return;
    this.busy.set(true);
    this.errorMessage.set('');
    try {
      await firstValueFrom(this.api.deleteAdminProductMedia(prod.id, mediaId));
      // Only the gallery changes: never re-hydrate the whole form (it would drop unsaved edits).
      this.mediaItems.update((items) => items.filter((m) => m.id !== mediaId));
      this.changed.emit(this.mediaItems());
      this.uploadAnnouncement.set('Image supprimée.');
    } catch {
      this.errorMessage.set('Impossible de supprimer cette image.');
    } finally {
      this.busy.set(false);
    }
  }

}

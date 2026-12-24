import { CdkDrag, CdkDragHandle, CdkDragPreview, CdkDropList, type CdkDragDrop, type CdkDragMove } from '@angular/cdk/drag-drop';
import { CdkTreeModule } from '@angular/cdk/tree';
import { Component, computed, DOCUMENT, effect, inject, signal, untracked, viewChild } from '@angular/core';
import { disabled, FormField, form, required } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatSlideToggleModule } from '@angular/material/slide-toggle';
import { MatSnackBar } from '@angular/material/snack-bar';
import { RouterLink } from '@angular/router';
import { type AdminCategoryTreeNodeDto, GelyanAPIService, type StoredImageDto, type UpdateAdminCategoryRequestDto } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { adminProblemCode, translateAdminApiError } from '../core/admin-error';
import { AdminScopeService } from '../core/admin-scope.service';
import { ConfirmActionService } from '../core/confirm-action.service';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminImageFieldComponent } from '../ui/admin-image-field.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';

const EMPTY_CATEGORY = {
  name: '', slug: '', parentId: '', description: '', metaTitle: '', metaDescription: '',
  isActive: true, includeInMenu: true,
};

function categoryError(error: unknown, fallback: string): string {
  switch (adminProblemCode(error)) {
    case 'category_slug_conflict':
      return 'Cette adresse est déjà utilisée par une catégorie au même niveau.';
    case 'category_outside_store_tree':
      return 'Choisissez une catégorie parente de cette boutique.';
    case 'category_in_use':
      return 'Déplacez ses sous-catégories et vérifiez les racines des boutiques avant de supprimer cette catégorie.';
    default: return fallback;
  }
}

function flattenNodes(
  nodes: readonly AdminCategoryTreeNodeDto[],
  out: AdminCategoryTreeNodeDto[] = [],
): AdminCategoryTreeNodeDto[] {
  for (const node of nodes) {
    out.push(node);
    if (node.children.length > 0) {
      flattenNodes(node.children, out);
    }
  }
  return out;
}

/**
 * Category under the pointer when a drag ends. Sorting is disabled on the drop list, so the drop
 * target is the node the category was released ON (never an index whose meaning depends on the
 * drag direction). The CDK drag preview has `pointer-events: none`, so it is never the hit.
 */
export function categoryIdAtPoint(
  doc: Pick<Document, 'elementFromPoint'>,
  point: { x: number; y: number },
): string | null {
  const hit = doc.elementFromPoint(point.x, point.y);
  return hit?.closest('[data-category-id]')?.getAttribute('data-category-id') ?? null;
}

function isDescendant(
  ancestor: AdminCategoryTreeNodeDto,
  candidateId: string,
): boolean {
  for (const child of ancestor.children) {
    if (child.id === candidateId || isDescendant(child, candidateId)) {
      return true;
    }
  }
  return false;
}

@Component({
  selector: 'gelyan-admin-categories-page',
  imports: [
    AdminAlertComponent, AdminImageFieldComponent, AdminStatusBadgeComponent, CdkDrag, CdkDragHandle, CdkDragPreview,
    CdkDropList, CdkTreeModule, FormField, MatButtonModule, MatFormFieldModule, MatInputModule,
    MatSlideToggleModule, RouterLink,
  ],
  templateUrl: './categories-page.component.html',
})
export class CategoriesPageComponent {
  protected readonly scopeService = inject(AdminScopeService);
  private readonly api = inject(GelyanAPIService);
  private readonly confirmAction = inject(ConfirmActionService);
  private readonly snack = inject(MatSnackBar);
  private readonly document = inject(DOCUMENT);
  private readonly tree = viewChild<{ expand(node: AdminCategoryTreeNodeDto): void }>('tree');
  protected readonly childrenAccessor = (node: AdminCategoryTreeNodeDto) => node.children;
  protected readonly nodeKey = (node: AdminCategoryTreeNodeDto) => node.id;
  protected readonly trackNode = (_: number, node: AdminCategoryTreeNodeDto) => this.nodeKey(node);
  protected indent(node: AdminCategoryTreeNodeDto): number {
    return Math.min(5, Math.max(0, node.depth - (this.roots()[0]?.depth ?? node.depth))) * 0.75;
  }

  protected readonly storeId = computed(() => this.scopeService.workingStore()?.id ?? '');
  private readonly loadedStoreId = signal<string | null>(null);
  protected readonly roots = signal<AdminCategoryTreeNodeDto[]>([]);
  private readonly rootCategoryId = signal<string | null>(null);
  protected readonly selectedCategoryId = signal<string | null>(null);
  protected readonly loading = signal(false);
  protected readonly busy = signal(false);
  protected readonly creating = signal(false);
  protected readonly imageBusy = signal(false);
  protected readonly imageError = signal('');
  protected readonly errorMessage = signal<string | null>(null);
  protected readonly announcement = signal('');
  protected readonly flatCategories = computed(() => flattenNodes(this.roots()));
  protected readonly selectedCategory = computed(() => this.findNode(this.selectedCategoryId()));
  private readonly baseline = signal(EMPTY_CATEGORY);
  protected readonly draft = signal(EMPTY_CATEGORY);
  protected readonly fields = form(this.draft, (path) => {
    required(path.name);
    required(path.slug);
    disabled(path.parentId, () => !this.creating() && !!this.selectedCategory()?.is_store_root);
  });
  private loadSequence = 0;

  protected readonly draggedCategory = signal<AdminCategoryTreeNodeDto | null>(null);
  protected readonly dropTargetId = signal<string | null>(null);

  protected readonly dropTarget = computed(() => {
    const id = this.dropTargetId();
    return id ? (this.flatCategories().find((c) => c.id === id) ?? null) : null;
  });

  protected readonly dragHint = computed(() => {
    const dragged = this.draggedCategory();
    if (!dragged) {
      return 'Glissez la catégorie par sa poignée. Au clavier, utilisez Alt + ↑ ou ↓ pour réordonner, Alt + → ou ← pour changer de niveau.';
    }
    const target = this.dropTarget();
    if (!target) {
      return `Déplacement de « ${dragged.name} » : survolez la catégorie parente souhaitée.`;
    }
    const reason = this.invalidDropReason(dragged, target);
    return reason
      ? `Impossible de déposer « ${dragged.name} » dans « ${target.name} » : ${reason}.`
      : `Relâchez pour placer « ${dragged.name} » dans « ${target.name} ».`;
  });

  protected rowState(
    node: AdminCategoryTreeNodeDto,
  ): 'dragging' | 'drop-valid' | 'drop-invalid' | 'selected' | 'idle' {
    const dragged = this.draggedCategory();
    if (dragged) {
      if (dragged.id === node.id) return 'dragging';
      if (this.dropTargetId() === node.id) {
        return this.invalidDropReason(dragged, node) ? 'drop-invalid' : 'drop-valid';
      }
    }
    return this.selectedCategoryId() === node.id ? 'selected' : 'idle';
  }

  /** Why `dragged` cannot be dropped into `target` (or `null` when the move is allowed). */
  private invalidDropReason(
    dragged: AdminCategoryTreeNodeDto,
    target: AdminCategoryTreeNodeDto,
  ): string | null {
    if (target.id === dragged.id) return "c'est la même catégorie";
    if (target.id === dragged.parent_id) return "c'est déjà son parent";
    if (isDescendant(dragged, target.id)) return "c'est une de ses sous-catégories";
    return null;
  }

  protected onCategoryDragStarted(node: AdminCategoryTreeNodeDto): void {
    this.draggedCategory.set(node);
    this.dropTargetId.set(null);
  }

  protected onCategoryDragMoved(event: Pick<CdkDragMove, 'pointerPosition'>): void {
    this.dropTargetId.set(categoryIdAtPoint(this.document, event.pointerPosition));
  }

  protected onCategoryDragEnded(): void {
    this.draggedCategory.set(null);
    this.dropTargetId.set(null);
  }

  protected readonly validMoveParents = computed(() => {
    const current = this.creating() ? null : this.selectedCategory();
    return this.flatCategories().filter((node) => !current || (node.id !== current.id && !isDescendant(current, node.id)));
  });
  protected readonly parentPath = computed(() => {
    const parent = this.findNode(this.draft().parentId)?.canonical_path;
    return parent ? `/c/${parent}/` : '/c/';
  });
  protected readonly slugChanged = computed(() => {
    const node = this.creating() ? null : this.selectedCategory();
    return node?.canonical_path && this.draft().slug.trim() !== this.baseline().slug ? `/c/${node.canonical_path}` : null;
  });
  protected readonly deleteReason = computed(() => {
    const node = this.selectedCategory();
    if (node?.is_store_root) return 'La catégorie racine ne peut pas être supprimée.';
    if (node?.children.length) return 'Déplacez ses sous-catégories avant de la supprimer.';
    if (node?.product_count) return 'Retirez les produits de cette catégorie avant de la supprimer.';
    return '';
  });

  constructor() {
    effect(() => {
      const id = this.storeId();
      if (id) untracked(() => void this.openStore(id));
    });
    let expandedStore = '';
    effect(() => {
      const tree = this.tree();
      const roots = this.roots();
      const store = this.loadedStoreId() ?? '';
      if (tree && roots.length && store !== expandedStore) {
        roots.forEach((root) => tree.expand(root));
        expandedStore = store;
      }
    });
  }

  private async openStore(nextStoreId: string): Promise<void> {
    const previous = this.loadedStoreId();
    if (previous === nextStoreId) return;
    if (previous && this.unsavedChangesCount() > 0) {
      if (!await this.canDiscard()) {
        if (nextStoreId === this.storeId()) {
          this.scopeService.selectWorkingStore(previous);
        }
        return;
      }
    }
    if (nextStoreId !== this.storeId()) return;
    this.loadedStoreId.set(nextStoreId);
    this.creating.set(false);
    this.selectedCategoryId.set(null);
    this.roots.set([]);
    this.resetEditor(EMPTY_CATEGORY);
    await this.loadTree(nextStoreId);
  }

  unsavedChangesCount(): number {
    if (!this.creating() && !this.selectedCategory()) return 0;
    const draft = this.draft();
    const baseline = this.baseline();
    return (Object.keys(draft) as (keyof typeof draft)[]).filter((key) => draft[key] !== baseline[key]).length;
  }

  protected async chooseCategory(node: AdminCategoryTreeNodeDto): Promise<void> {
    if (!this.busy() && (this.creating() || this.selectedCategoryId() !== node.id) && await this.canDiscard()) {
      this.selectCategory(node);
    }
  }

  protected async startCreation(): Promise<void> {
    if (this.busy() || !await this.canDiscard()) return;
    this.creating.set(true);
    this.resetEditor({ ...EMPTY_CATEGORY, parentId: this.selectedCategoryId() ?? this.rootCategoryId() ?? '' });
    this.document.defaultView?.requestAnimationFrame(() => this.document.getElementById('edit-cat-name')?.focus());
  }

  protected discard(): void {
    if (this.creating()) {
      this.selectCategory(this.selectedCategory());
    } else {
      this.resetEditor(this.baseline());
    }
  }

  protected async onDropCategory(event: Pick<CdkDragDrop<AdminCategoryTreeNodeDto[]>, 'item' | 'dropPoint'>): Promise<void> {
    const dragged = event.item.data as AdminCategoryTreeNodeDto | undefined;
    const target = this.findNode(categoryIdAtPoint(this.document, event.dropPoint));
    if (!dragged?.parent_id || dragged.is_store_root || !target || this.busy()) return;
    const reason = this.invalidDropReason(dragged, target);
    if (reason) {
      this.announcement.set(`Déplacement impossible : ${reason}.`);
      return;
    }
    await this.executeMove(dragged, target, target.children.length);
  }

  protected async moveWithKeyboard(event: KeyboardEvent, node: AdminCategoryTreeNodeDto): Promise<void> {
    if (!event.altKey || !['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight'].includes(event.key)) return;
    event.preventDefault();
    event.stopPropagation();
    if (this.busy() || node.is_store_root) return;
    const parent = this.findNode(node.parent_id);
    const siblings = parent?.children ?? [];
    const index = siblings.findIndex(({ id }) => id === node.id);
    if (parent && event.key === 'ArrowUp' && index > 0) {
      await this.executeMove(node, parent, index - 1);
    } else if (parent && event.key === 'ArrowDown' && index < siblings.length - 1) {
      await this.executeMove(node, parent, index + 1);
    } else if (event.key === 'ArrowRight' && index > 0) {
      const previous = siblings[index - 1];
      await this.executeMove(node, previous, previous.children.length);
    } else if (event.key === 'ArrowLeft' && parent?.parent_id) {
      const grandparent = this.findNode(parent.parent_id);
      if (grandparent) await this.executeMove(node, grandparent, grandparent.children.findIndex(({ id }) => id === parent.id) + 1);
    } else {
      this.announcement.set(`« ${node.name} » ne peut pas être déplacée dans cette direction.`);
    }
  }

  protected async saveCategory(event: Event): Promise<void> {
    event.preventDefault();
    const storeId = this.storeId();
    if (!storeId || this.busy() || this.fields().invalid() || !this.unsavedChangesCount()) return;
    const current = this.draft();
    const previous = this.baseline();
    const name = current.name.trim();
    const slug = current.slug.trim();
    if (!name || !slug) return;
    const category = this.creating() ? null : this.selectedCategory();
    const parent = this.findNode(current.parentId);
    const moving = !!category && !!parent && parent.id !== category.parent_id;
    if (moving && (!await this.confirmMove(category, parent) || storeId !== this.storeId())) return;
    this.busy.set(true);
    this.errorMessage.set(null);
    try {
      if (!category) {
        const created = await firstValueFrom(this.api.createAdminCategory({
          store_id: storeId,
          parent_id: current.parentId || null,
          name, slug,
          description: current.description.trim() || null,
          meta_title: current.metaTitle.trim() || null,
          meta_description: current.metaDescription.trim() || null,
          is_active: current.isActive,
          include_in_menu: current.includeInMenu,
        }));
        await this.loadTree(storeId, created.id);
        this.expandAncestors(created.id);
        this.snack.open(`Catégorie « ${created.name} » créée.`, undefined, { duration: 4500 });
        return;
      }
      const payload: UpdateAdminCategoryRequestDto = { store_id: storeId };
      if (current.name !== previous.name) payload.name = name;
      if (current.slug !== previous.slug) payload.slug = slug;
      if (current.description !== previous.description) {
        if (current.description.trim()) payload.description = current.description.trim();
        else payload.clear_description = true;
      }
      if (current.metaTitle !== previous.metaTitle) {
        if (current.metaTitle.trim()) payload.meta_title = current.metaTitle.trim();
        else payload.clear_meta_title = true;
      }
      if (current.metaDescription !== previous.metaDescription) {
        if (current.metaDescription.trim()) payload.meta_description = current.metaDescription.trim();
        else payload.clear_meta_description = true;
      }
      if (current.isActive !== previous.isActive) payload.is_active = current.isActive;
      if (current.includeInMenu !== previous.includeInMenu) payload.include_in_menu = current.includeInMenu;
      if (Object.keys(payload).length > 1) {
        await firstValueFrom(this.api.updateAdminCategory(category.id, payload));
        this.baseline.set({ ...current, parentId: previous.parentId });
      }
      if (moving) await this.move(storeId, category, parent, parent.children.length);
      else this.snack.open('Catégorie enregistrée.', undefined, { duration: 4500 });
      await this.loadTree(storeId, category.id);
      if (moving) this.expandAncestors(category.id);
    } catch (error) {
      this.errorMessage.set(categoryError(error, "Impossible d'enregistrer la catégorie."));
    } finally {
      this.busy.set(false);
    }
  }

  /** The image is saved at once, apart from the form: unsaved edits stay in place. */
  protected async uploadImage(node: AdminCategoryTreeNodeDto, file: File): Promise<void> {
    if (this.imageBusy()) return;
    this.imageBusy.set(true);
    this.imageError.set('');
    try {
      const image = await firstValueFrom(this.api.uploadAdminCategoryImage(node.id, { file }));
      this.setImage(node.id, image);
      this.announcement.set(`Image de « ${node.name} » enregistrée.`);
    } catch (error) {
      this.showImageError(node, translateAdminApiError(error, "Impossible d'envoyer cette image."));
    } finally {
      this.imageBusy.set(false);
    }
  }

  protected async removeImage(node: AdminCategoryTreeNodeDto): Promise<void> {
    if (this.imageBusy() || !await this.confirmAction.confirm({
      title: `Retirer l'image de « ${node.name} » ?`,
      message: "L'image sera supprimée. Vous pourrez en envoyer une autre.",
      confirmLabel: "Retirer l'image",
      destructive: true,
    })) return;
    this.imageBusy.set(true);
    this.imageError.set('');
    try {
      await firstValueFrom(this.api.deleteAdminCategoryImage(node.id));
      this.setImage(node.id, null);
      this.announcement.set(`Image de « ${node.name} » retirée.`);
    } catch (error) {
      this.showImageError(node, translateAdminApiError(error, "Impossible de retirer l'image."));
    } finally {
      this.imageBusy.set(false);
    }
  }

  /** The editor may show another category by the time a request fails. */
  private showImageError(node: AdminCategoryTreeNodeDto, message: string): void {
    if (this.selectedCategoryId() === node.id) this.imageError.set(message);
    else this.snack.open(`« ${node.name} » : ${message}`, undefined, { duration: 6000 });
  }

  private setImage(id: string, image: StoredImageDto | null): void {
    const patch = (nodes: readonly AdminCategoryTreeNodeDto[]): AdminCategoryTreeNodeDto[] =>
      nodes.map((node) => node.id === id ? { ...node, image } : { ...node, children: patch(node.children) });
    this.roots.update(patch);
  }

  protected async deleteSelectedCategory(): Promise<void> {
    const node = this.selectedCategory();
    const storeId = this.storeId();
    if (!node || !storeId || this.busy() || this.deleteReason()) return;
    if (!await this.confirmAction.confirm({
      title: `Supprimer la catégorie « ${node.name} » ?`,
      message: 'La catégorie, ses adresses et ses redirections seront supprimées définitivement.',
      confirmLabel: 'Supprimer définitivement',
      destructive: true,
    })) return;
    this.busy.set(true);
    try {
      await firstValueFrom(this.api.deleteAdminCategory(node.id));
      await this.loadTree(storeId, node.parent_id);
      this.snack.open(`Catégorie « ${node.name} » supprimée.`, undefined, { duration: 4500 });
    } catch (error) {
      this.errorMessage.set(categoryError(error, 'Impossible de supprimer la catégorie.'));
    } finally {
      this.busy.set(false);
    }
  }

  private findNode(id: string | null | undefined): AdminCategoryTreeNodeDto | null {
    return this.flatCategories().find((node) => node.id === id) ?? null;
  }

  private resetEditor(draft: typeof EMPTY_CATEGORY): void {
    this.baseline.set(draft);
    this.fields().reset(draft);
  }

  private selectCategory(node: AdminCategoryTreeNodeDto | null): void {
    this.creating.set(false);
    this.selectedCategoryId.set(node?.id ?? null);
    this.imageError.set('');
    this.resetEditor(node ? {
      name: node.name, slug: node.slug, parentId: node.parent_id ?? '',
      description: node.description ?? '', metaTitle: node.meta_title ?? '',
      metaDescription: node.meta_description ?? '', isActive: node.is_active,
      includeInMenu: node.include_in_menu,
    } : EMPTY_CATEGORY);
  }

  private async canDiscard(): Promise<boolean> {
    const count = this.unsavedChangesCount();
    return count === 0 || this.confirmAction.confirm({
      title: 'Quitter sans enregistrer ?',
      message: count === 1 ? 'Votre modification sera perdue.' : `Vos ${count} modifications seront perdues.`,
      confirmLabel: 'Quitter sans enregistrer',
      cancelLabel: 'Rester sur la page',
      destructive: true,
    });
  }

  private confirmMove(node: AdminCategoryTreeNodeDto, parent: AdminCategoryTreeNodeDto): Promise<boolean> {
    return this.confirmAction.confirm({
      title: `Déplacer « ${node.name} » sous « ${parent.name} » ?`,
      message: 'Les anciennes adresses de cette catégorie et de ses sous-catégories redirigeront vers les nouvelles.',
      confirmLabel: 'Déplacer',
    });
  }

  private async executeMove(node: AdminCategoryTreeNodeDto, parent: AdminCategoryTreeNodeDto, position: number): Promise<void> {
    const storeId = this.storeId();
    if (!storeId || this.busy() || !await this.canDiscard()) return;
    this.busy.set(true);
    this.errorMessage.set(null);
    try {
      if (node.parent_id !== parent.id && !await this.confirmMove(node, parent)) return;
      if (storeId !== this.storeId()) return;
      await this.move(storeId, node, parent, position);
      await this.loadTree(storeId, node.id);
      this.expandAncestors(node.id);
      this.document.defaultView?.requestAnimationFrame(() => {
        this.document.querySelector<HTMLElement>(`[data-category-id="${node.id}"] button[aria-keyshortcuts]`)?.focus();
      });
    } catch (error) {
      this.errorMessage.set(categoryError(error, 'Impossible de déplacer la catégorie.'));
    } finally {
      this.busy.set(false);
    }
  }

  private expandAncestors(id: string): void {
    let parent = this.findNode(this.findNode(id)?.parent_id);
    const tree = this.tree();
    while (tree && parent) {
      tree.expand(parent);
      parent = this.findNode(parent.parent_id);
    }
  }

  private async move(storeId: string, node: AdminCategoryTreeNodeDto, parent: AdminCategoryTreeNodeDto, position: number): Promise<void> {
    const moved = await firstValueFrom(this.api.moveAdminCategory(node.id, {
      store_id: storeId, new_parent_id: parent.id, new_position: position,
    }));
    const message = node.parent_id === parent.id
      ? `« ${node.name} » déplacée à la position ${position + 1}.`
      : `« ${node.name} » déplacée sous « ${parent.name} ».`;
    const redirects = moved.redirects_generated;
    const outcome = redirects
      ? `${message} ${redirects} ${redirects === 1 ? 'redirection 301 créée' : 'redirections 301 créées'}.`
      : message;
    this.announcement.set(outcome);
    this.snack.open(outcome, undefined, { duration: 5500 });
  }

  private async loadTree(storeId: string, selection = this.selectedCategoryId()): Promise<void> {
    const sequence = ++this.loadSequence;
    this.loading.set(true);
    try {
      const tree = await firstValueFrom(this.api.getAdminCategoryTree({ store_id: storeId }));
      if (sequence !== this.loadSequence || storeId !== this.storeId()) return;
      this.roots.set(tree.roots);
      this.rootCategoryId.set(tree.root_category_id ?? null);
      this.selectCategory(this.findNode(selection) ?? tree.roots[0] ?? null);
    } catch (error) {
      if (sequence === this.loadSequence) this.errorMessage.set(categoryError(error, "Impossible de charger l'arborescence."));
    } finally {
      if (sequence === this.loadSequence) this.loading.set(false);
    }
  }
}

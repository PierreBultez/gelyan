import { NgTemplateOutlet } from '@angular/common';
import { Component, computed, effect, inject, linkedSignal, signal, untracked } from '@angular/core';
import { disabled, type FieldState, form, FormField, maxLength, validate } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatRadioModule } from '@angular/material/radio';
import { MatSlideToggleModule } from '@angular/material/slide-toggle';
import { MatSnackBar } from '@angular/material/snack-bar';
import { RouterLink } from '@angular/router';
import {
  type AdminCategoryTreeNodeDto,
  type AdminHomeContentDto,
  GelyanAPIService,
  type StoredImageDto,
} from '@gelyan/sdk-angular';
import { catchError, firstValueFrom, forkJoin, of } from 'rxjs';

import { AdminAuthService } from '../../core/admin-auth.service';
import { adminFieldError, adminProblemCode, translateAdminApiError } from '../../core/admin-error';
import { AdminScopeService } from '../../core/admin-scope.service';
import { ConfirmActionService } from '../../core/confirm-action.service';
import { confirmUnsavedChanges, type HasUnsavedChanges } from '../../core/unsaved-changes.guard';
import { AdminAlertComponent } from '../../ui/admin-alert.component';
import { AdminImageFieldComponent } from '../../ui/admin-image-field.component';
import { AdminSaveBarComponent } from '../../ui/admin-save-bar.component';
import {
  EMPTY_HOME_DRAFT,
  HOME_LAYOUTS,
  HOME_SECTION_LABELS,
  type HomeDraft,
  homeDraft,
  type HomeLayout,
  homeSections,
} from './home-content.model';
import { HomePreviewComponent } from './home-preview.component';

type ImageField = 'campaignWide' | 'campaignMobile' | 'editorialImage' | 'sharingImage';
type PathField = 'campaignPath1' | 'campaignPath2' | 'editorialPath';
interface LinkTarget { path: string; label: string }

const LINK_PAIRS = [
  ['campaignLabel1', 'campaignPath1'],
  ['campaignLabel2', 'campaignPath2'],
  ['editorialLabel', 'editorialPath'],
] as const;

const MAX_LENGTHS = [
  ['campaignAlt', 250], ['campaignOverline', 80], ['campaignTitle', 120], ['campaignText', 600],
  ['campaignLabel1', 60], ['campaignLabel2', 60], ['newTitle', 120], ['editorialAlt', 250],
  ['editorialTitle', 120], ['editorialText', 600], ['editorialLabel', 60],
] as const;

const INVALID_LINK = 'Choisissez une page en ligne de cette boutique : /c/…, /p/… ou une page publiée.';

function categoryTargets(nodes: readonly AdminCategoryTreeNodeDto[], trail = ''): LinkTarget[] {
  return nodes.flatMap((node) => {
    const label = trail && !node.is_store_root ? `${trail} › ${node.name}` : node.name;
    const own = node.is_active && node.canonical_path && !node.is_store_root
      ? [{ path: `/c/${node.canonical_path}`, label }] : [];
    return [...own, ...categoryTargets(node.children, node.is_store_root ? '' : label)];
  });
}

/** « Contenu › Page d'accueil » (P1.5a): layout and four sections of a store's home
 * page, plus the image shown when its pages are shared (P1.5d). */
@Component({
  selector: 'gelyan-admin-home-content-page',
  imports: [
    AdminAlertComponent, AdminImageFieldComponent, AdminSaveBarComponent, FormField,
    HomePreviewComponent, MatButtonModule, MatFormFieldModule, MatInputModule, MatRadioModule,
    MatSlideToggleModule, NgTemplateOutlet, RouterLink,
  ],
  templateUrl: './home-content-page.component.html',
})
export class HomeContentPageComponent implements HasUnsavedChanges {
  private readonly api = inject(GelyanAPIService);
  private readonly auth = inject(AdminAuthService);
  private readonly scope = inject(AdminScopeService);
  private readonly confirmAction = inject(ConfirmActionService);
  private readonly snack = inject(MatSnackBar);

  protected readonly layouts = HOME_LAYOUTS;
  protected readonly store = this.scope.workingStore;
  protected readonly canEdit = this.auth.canManageCms;
  private readonly loadedStoreId = signal<string | null>(null);
  protected readonly content = signal<AdminHomeContentDto | null>(null);
  protected readonly loading = signal(false);
  protected readonly busy = signal(false);
  protected readonly conflict = signal(false);
  protected readonly errorMessage = signal('');
  protected readonly announcement = signal('');
  protected readonly uploading = signal<ImageField | null>(null);
  protected readonly uploadErrors = signal<Partial<Record<ImageField, string>>>({});
  protected readonly linkTargets = signal<readonly LinkTarget[]>([]);
  protected readonly images = signal<ReadonlyMap<string, StoredImageDto>>(new Map());
  protected readonly brokenPaths = computed(() => new Set(this.content()?.broken_link_paths ?? []));

  private readonly baseline = signal(EMPTY_HOME_DRAFT);
  protected readonly draft = signal(EMPTY_HOME_DRAFT);
  /** Links the server refused at the last save, until each one is edited or cancelled. */
  private readonly refusedLinks = {
    campaignPath1: this.refusedLink('campaignPath1'),
    campaignPath2: this.refusedLink('campaignPath2'),
    editorialPath: this.refusedLink('editorialPath'),
  };
  protected readonly fields = form(this.draft, (path) => {
    disabled(path, () => !this.canEdit());
    for (const [field, max] of MAX_LENGTHS) {
      maxLength(path[field], max, { message: `${max} caractères maximum.` });
    }
    validate(path.campaignTitle, ({ value, valueOf }) =>
      valueOf(path.campaignEnabled) && !value().trim()
        ? { kind: 'required', message: 'Donnez un titre à la campagne pour l’afficher.' } : null);
    validate(path.newTitle, ({ value, valueOf }) =>
      valueOf(path.newEnabled) && !value().trim()
        ? { kind: 'required', message: 'Donnez un titre aux nouveautés pour les afficher.' } : null);
    for (const [label, target] of LINK_PAIRS) {
      validate(path[label], ({ value, valueOf }) =>
        valueOf(path[target]).trim() && !value().trim()
          ? { kind: 'required', message: 'Écrivez le libellé de ce lien.' } : null);
      validate(path[target], ({ value, valueOf }) => {
        const wanted = value().trim();
        if (!wanted) {
          return valueOf(path[label]).trim() ? { kind: 'required', message: 'Choisissez la page de ce lien.' } : null;
        }
        return !/^\/[\w-]+(\/[\w-]+)*$/.test(wanted) || this.refusedLinks[target]()
          ? { kind: 'internal-link', message: INVALID_LINK } : null;
      });
    }
  });
  protected readonly isCustomLayout = computed(() =>
    !HOME_LAYOUTS.some(({ key }) => key === this.draft().layout));
  protected readonly saveBlocked = computed(() => {
    if (!this.canEdit()) return 'Votre rôle ne permet pas de modifier cette page.';
    if (this.conflict()) return 'Rechargez d’abord la version enregistrée.';
    if (this.uploading()) return 'Envoi de l’image en cours…';
    return this.fields().invalid() ? 'Corrigez les champs signalés avant d’enregistrer.' : '';
  });

  constructor() {
    effect(() => {
      const id = this.store()?.id;
      if (id) untracked(() => void this.openStore(id));
    });
  }

  unsavedChangesCount(): number {
    const draft = this.draft();
    const baseline = this.baseline();
    return (Object.keys(draft) as (keyof HomeDraft)[]).filter((key) => draft[key] !== baseline[key]).length;
  }

  protected layoutSummary({ order }: HomeLayout): string {
    return order.map((section) => HOME_SECTION_LABELS[section]).join(', ');
  }

  protected imageOf(id: string): StoredImageDto | null {
    return this.images().get(id) ?? null;
  }

  protected fieldError(field: Pick<FieldState<string>, 'errors'>): string {
    return field.errors()[0]?.message ?? '';
  }

  private async openStore(next: string): Promise<void> {
    const previous = this.loadedStoreId();
    if (previous === next) return;
    if (previous && !(await confirmUnsavedChanges(this.confirmAction, this.unsavedChangesCount()))) {
      if (next === this.store()?.id) this.scope.selectWorkingStore(previous);
      return;
    }
    if (next !== this.store()?.id) return;
    this.loadedStoreId.set(next);
    this.content.set(null);
    this.apply(EMPTY_HOME_DRAFT);
    await Promise.all([this.load(next), this.loadLinkTargets(next)]);
  }

  private async load(storeId: string): Promise<void> {
    this.loading.set(true);
    this.errorMessage.set('');
    try {
      const content = await firstValueFrom(this.api.getAdminStoreHome(storeId));
      if (storeId === this.loadedStoreId()) this.show(content);
    } catch (error) {
      if (storeId === this.loadedStoreId()) {
        this.errorMessage.set(translateAdminApiError(error, "Impossible de charger la page d'accueil."));
      }
    } finally {
      if (storeId === this.loadedStoreId()) this.loading.set(false);
    }
  }

  /** Suggestions of the link fields. Without them, a path can still be typed. */
  private async loadLinkTargets(storeId: string): Promise<void> {
    const { tree, pages } = await firstValueFrom(forkJoin({
      tree: this.api.getAdminCategoryTree({ store_id: storeId }).pipe(catchError(() => of(null))),
      pages: this.api.listAdminCmsPages({ store_id: storeId }).pipe(catchError(() => of([]))),
    }));
    if (storeId !== this.loadedStoreId()) return;
    this.linkTargets.set([
      ...categoryTargets(tree?.roots ?? []),
      // The legal pages are online with their default text, even before the merchant edits them.
      ...pages
        .filter(({ slug, is_system, current_version_id }) => slug && (is_system || current_version_id))
        .map(({ slug, display_title }) => ({ path: `/${slug}`, label: display_title })),
    ]);
  }

  private show(content: AdminHomeContentDto): void {
    this.content.set(content);
    this.images.set(new Map(content.media.map(({ id, image }) => [id, image])));
    this.clearRefusedLinks();
    this.uploadErrors.set({});
    this.conflict.set(false);
    this.apply(homeDraft(content));
  }

  private apply(draft: HomeDraft): void {
    this.baseline.set(draft);
    this.fields().reset(draft);
  }

  protected discard(): void {
    this.errorMessage.set('');
    this.uploadErrors.set({});
    this.clearRefusedLinks();
    this.fields().reset(this.baseline());
    this.announcement.set('Modifications annulées.');
  }

  protected async reload(): Promise<void> {
    const storeId = this.loadedStoreId();
    if (!storeId) return;
    await this.load(storeId);
    if (!this.errorMessage()) this.announcement.set('Version enregistrée rechargée.');
  }

  protected async upload(field: ImageField, file: File): Promise<void> {
    const storeId = this.loadedStoreId();
    if (!storeId || this.uploading()) return;
    this.uploading.set(field);
    this.uploadErrors.update((errors) => ({ ...errors, [field]: '' }));
    try {
      const media = await firstValueFrom(this.api.uploadAdminStoreHomeMedia(storeId, { file }));
      if (storeId !== this.loadedStoreId()) return;
      this.images.update((images) => new Map(images).set(media.id, media.image));
      this.fields[field]().value.set(media.id);
      this.announcement.set('Image ajoutée. Enregistrez pour la publier.');
    } catch (error) {
      this.uploadErrors.update((errors) => ({
        ...errors, [field]: translateAdminApiError(error, "Impossible d'envoyer cette image."),
      }));
    } finally {
      this.uploading.set(null);
    }
  }

  protected removeImage(field: ImageField): void {
    this.fields[field]().value.set('');
    this.announcement.set('Image retirée. Enregistrez pour confirmer.');
  }

  protected async save(): Promise<void> {
    const storeId = this.loadedStoreId();
    const content = this.content();
    if (!storeId || !content || this.busy() || this.saveBlocked()) return;
    const draft = this.draft();
    this.busy.set(true);
    this.errorMessage.set('');
    try {
      const saved = await firstValueFrom(this.api.saveAdminStoreHome(storeId, {
        expected_revision: content.revision,
        layout_key: draft.layout,
        sections: homeSections(draft),
      }));
      if (storeId !== this.loadedStoreId()) return;
      // The fields stay editable during the save: what was typed since is kept, still to be saved.
      const since = this.draft();
      this.show(saved);
      this.draft.update((shown) => ({
        ...shown,
        ...Object.fromEntries(Object.entries(since).filter(([key, value]) => value !== draft[key as keyof HomeDraft])),
      }));
      this.snack.open("Page d'accueil enregistrée.", undefined, { duration: 4500 });
    } catch (error) {
      switch (adminProblemCode(error)) {
        case 'home_content_conflict':
          this.conflict.set(true);
          break;
        case 'invalid_internal_link':
          this.markRefusedLinks(error, draft);
          this.errorMessage.set('Un lien ne mène à aucune page en ligne de cette boutique. Corrigez le champ signalé.');
          break;
        default:
          this.errorMessage.set(translateAdminApiError(error, "Impossible d'enregistrer la page d'accueil."));
      }
    } finally {
      this.busy.set(false);
    }
  }

  private refusedLink(field: PathField) {
    return linkedSignal({ source: () => this.draft()[field], computation: () => false });
  }

  private clearRefusedLinks(): void {
    for (const refused of Object.values(this.refusedLinks)) refused.set(false);
  }

  private markRefusedLinks(error: unknown, draft: HomeDraft): void {
    const sent = homeSections(draft);
    const refused = [
      ...sent.campaign.links.map(({ path }, index) => ({ path, field: `campaign.links.${index}.path` })),
      ...(sent.editorial.link ? [{ path: sent.editorial.link.path, field: 'editorial.link.path' }] : []),
    ].filter(({ field }) => adminFieldError(error, field)).map(({ path }) => path);
    for (const field of ['campaignPath1', 'campaignPath2', 'editorialPath'] satisfies PathField[]) {
      if (!refused.includes(draft[field].trim()) || draft[field] !== this.draft()[field]) continue;
      this.refusedLinks[field].set(true);
      this.fields[field]().markAsTouched();
    }
  }
}

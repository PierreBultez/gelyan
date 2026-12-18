import { HttpErrorResponse } from '@angular/common/http';
import { Component, ViewEncapsulation, computed, effect, inject, input, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { Router, RouterLink } from '@angular/router';
import {
  type CmsPageDetailDto,
  GelyanAPIService,
  getAdminCmsPageResource,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { AdminAuthService } from '../core/admin-auth.service';
import { AdminScopeService } from '../core/admin-scope.service';
import { formatAdminDate, formatAdminDateTime } from '../core/admin-dates';
import { ConfirmActionService } from '../core/confirm-action.service';
import { RichTextEditorComponent } from '../ui/rich-text-editor.component';

const GENERATED_BLOCKS: Readonly<Record<string, string>> = {
  legal_notice: 'identité du vendeur, siège social, forme juridique, capital, immatriculation, TVA, téléphone, directeur de la publication et hébergeur',
  terms_of_sale: 'version publiée, lien vers le médiateur et notice de garantie légale',
  privacy_policy: 'responsable du traitement, DPO, finalités, destinataires, transferts, durées de conservation et droits — avec les ajouts P1.4g (comptes, transporteurs relais activés, messages de contact)',
  cookies: 'stockage essentiel, finalités de consentement et cookie de session client',
  delivery_returns: 'délai de rétractation, lien vers /retractation et tableau des modes de livraison activés',
  legal_guarantees: 'notice harmonisée de garantie légale de conformité',
  contact: 'e-mail du vendeur, médiateur et formulaire de contact',
};

/** « Contenu › Pages › Éditeur » (P1.4g): ProseMirror limited to the allow-list, version history. */
@Component({
  selector: 'gelyan-admin-content-page-edit',
  imports: [MatButtonModule, RouterLink, RichTextEditorComponent],
  encapsulation: ViewEncapsulation.None,
  template: `
    <section class="space-y-5" aria-labelledby="cms-editor-title">
      <a class="inline-flex min-h-11 items-center text-link underline" routerLink="/content/pages">Retour aux pages</a>

      @if (isNew()) {
        <header class="space-y-1">
          <h1 id="cms-editor-title" class="text-2xl font-semibold">Nouvelle page</h1>
          <p class="text-sm text-text-muted">Page libre : le texte publié est affiché après l’en-tête de la page.</p>
        </header>
        @if (!store()) {
          <p role="alert">Choisissez une boutique avant de créer une page.</p>
        } @else {
          <div class="grid gap-4 rounded-lg border border-line bg-surface p-4">
            <label class="grid gap-1">
              <span class="text-sm">Adresse de la page (slug)</span>
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [value]="slug()" (input)="slug.set($any($event.target).value)" placeholder="notre-histoire" autocomplete="off" />
              <span class="text-xs text-text-muted">Segments en minuscules séparés par /, par exemple notre-histoire. Les routes de la boutique (p/, c/, cart, compte…) sont réservées.</span>
            </label>
            <label class="grid gap-1">
              <span class="text-sm">Titre</span>
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [value]="title()" (input)="title.set($any($event.target).value)" autocomplete="off" />
            </label>
            <label class="grid gap-1">
              <span class="text-sm">Titre de référencement (facultatif)</span>
              <input class="min-h-11 rounded-md border border-control bg-surface px-3" [value]="metaTitle()" (input)="metaTitle.set($any($event.target).value)" autocomplete="off" />
            </label>
            <label class="grid gap-1">
              <span class="text-sm">Description de référencement (facultatif)</span>
              <textarea class="min-h-20 rounded-md border border-control bg-surface p-3" rows="2" [value]="metaDescription()" (input)="metaDescription.set($any($event.target).value)"></textarea>
            </label>
            <div class="grid gap-1">
              <span class="text-sm">Texte de la page</span>
              <gelyan-rich-text-editor [(value)]="bodyHtml" />
            </div>
            @if (previewHtml(); as html) {
              <section class="cms-preview rounded-lg border border-line bg-panel p-4" aria-label="Aperçu du texte marchand" [innerHTML]="html"></section>
            }
            @if (error()) { <p role="alert" class="text-danger-ink">{{ error() }}</p> }
            <div class="flex flex-wrap gap-2">
              <button mat-flat-button type="button" [disabled]="busy() || !canWrite()" (click)="createPage()">Créer la page</button>
            </div>
          </div>
        }
      } @else if (detail.error()) {
        <p role="alert">Cette page est introuvable ou vous n’avez pas accès à la boutique.</p>
        <button mat-button type="button" (click)="detail.reload()">Réessayer</button>
      } @else if (detail.hasValue()) {
        @let d = detail.value();
        @let s = d.summary;
        @if (s.is_terms_page) {
          <header class="space-y-2">
            <h1 id="cms-editor-title" class="text-2xl font-semibold">Conditions générales de vente</h1>
            <p>Les conditions de vente se modifient dans un texte brut, avec un libellé de version.</p>
            <a mat-flat-button routerLink="/content/terms">Ouvrir la page Conditions générales de vente</a>
          </header>
          <div class="grid gap-1 rounded-lg border border-line bg-surface p-4">
            <label class="text-sm" for="cms-slug">Adresse de la page</label>
            <div class="flex flex-wrap items-center gap-2">
              <input id="cms-slug" class="min-h-11 min-w-64 rounded-md border border-control bg-surface px-3" [value]="slug()" (input)="slug.set($any($event.target).value)" [disabled]="!canWrite()" autocomplete="off" />
              @if (canWrite()) {
                <button mat-stroked-button type="button" [disabled]="busy()" (click)="saveSettings()">Enregistrer l’adresse et l’indexation</button>
              }
            </div>
            <label class="mt-3 flex items-center gap-2 text-sm">
              <input type="checkbox" [checked]="noindex()" [disabled]="!canWrite()" (change)="noindex.set($any($event.target).checked)" />
              Marquer cette page comme non indexable (noindex)
            </label>
            <p class="text-xs text-text-muted">Un changement d’adresse crée automatiquement une redirection 301 depuis l’ancienne adresse.</p>
            @if (message()) { <p role="status" class="text-done-ink" data-testid="cms-editor-message">{{ message() }}</p> }
            @if (error()) { <p role="alert" class="text-danger-ink">{{ error() }}</p> }
          </div>
        } @else {
          <header class="space-y-1">
            <h1 id="cms-editor-title" class="text-2xl font-semibold">{{ s.display_title }}</h1>
            <p class="text-sm text-text-muted">
              {{ s.slug ? '/' + s.slug : 'Sans adresse' }}
              @if (s.is_system) { · Page système · bloc généré conservé }
            </p>
          </header>

          @if (s.is_system) {
            <section class="rounded-lg border border-line bg-panel p-4" aria-labelledby="generated-block-title" data-testid="generated-block">
              <h2 id="generated-block-title" class="font-semibold">Bloc généré par Gelyan (lecture seule)</h2>
              <p class="mt-1 text-sm text-text-muted">
                Ce bloc est rendu automatiquement avant le texte marchand et ne peut être ni modifié ni supprimé :
                {{ generatedBlockLabel(s.page_key) }}.
              </p>
            </section>
          }

          <div class="grid gap-1 rounded-lg border border-line bg-surface p-4">
            <label class="text-sm" for="cms-slug">Adresse de la page</label>
            <div class="flex flex-wrap items-center gap-2">
              <input id="cms-slug" class="min-h-11 min-w-64 rounded-md border border-control bg-surface px-3" [value]="slug()" (input)="slug.set($any($event.target).value)" [disabled]="!canWrite()" autocomplete="off" />
              @if (canWrite()) {
                <button mat-stroked-button type="button" [disabled]="busy()" (click)="saveSettings()">Enregistrer l’adresse et l’indexation</button>
              }
            </div>
            <label class="mt-3 flex items-center gap-2 text-sm">
              <input type="checkbox" [checked]="noindex()" [disabled]="!canWrite()" (change)="noindex.set($any($event.target).checked)" />
              Marquer cette page comme non indexable (noindex)
            </label>
            <p class="text-xs text-text-muted">Un changement d’adresse crée automatiquement une redirection 301 depuis l’ancienne adresse.</p>
          </div>

          @if (canWrite()) {
            <div class="grid gap-4 rounded-lg border border-line bg-surface p-4">
              <label class="grid gap-1">
                <span class="text-sm">Titre de la page</span>
                <input class="min-h-11 rounded-md border border-control bg-surface px-3" [value]="title()" (input)="title.set($any($event.target).value)" autocomplete="off" />
              </label>
              <label class="grid gap-1">
                <span class="text-sm">Titre de référencement (facultatif)</span>
                <input class="min-h-11 rounded-md border border-control bg-surface px-3" [value]="metaTitle()" (input)="metaTitle.set($any($event.target).value)" autocomplete="off" />
              </label>
              <label class="grid gap-1">
                <span class="text-sm">Description de référencement (facultatif)</span>
                <textarea class="min-h-20 rounded-md border border-control bg-surface p-3" rows="2" [value]="metaDescription()" (input)="metaDescription.set($any($event.target).value)"></textarea>
              </label>
              @if (s.page_key === 'legal_guarantees') {
                <p class="text-sm text-text-muted">La notice de garantie légale est affichée telle quelle : cette page n’a pas de texte marchand.</p>
              } @else {
                <div class="grid gap-1">
                  <span class="text-sm">Texte marchand (rich text nettoyé à l’enregistrement)</span>
                  <gelyan-rich-text-editor [(value)]="bodyHtml" />
                </div>
                @if (previewHtml(); as html) {
                  <section class="cms-preview rounded-lg border border-line bg-panel p-4" aria-label="Aperçu du texte marchand" [innerHTML]="html"></section>
                }
                @if (error()) { <p role="alert" class="text-danger-ink">{{ error() }}</p> }
                @if (conflict()) { <p role="alert" class="text-danger-ink">{{ conflict() }}</p> }
                <div class="flex flex-wrap gap-2">
                  <button mat-stroked-button type="button" [disabled]="busy()" (click)="saveDraft()">Enregistrer le brouillon</button>
                  <button mat-flat-button type="button" [disabled]="busy()" (click)="publish()">Publier</button>
                </div>
              }
              @if (error() && s.page_key === 'legal_guarantees') { <p role="alert" class="text-danger-ink">{{ error() }}</p> }
              @if (message()) { <p role="status" class="text-done-ink" data-testid="cms-editor-message">{{ message() }}</p> }
            </div>
          } @else {
            <p class="text-sm text-text-muted">Votre rôle permet de consulter cette page, pas de la modifier.</p>
          }

          <section class="space-y-3" aria-labelledby="cms-history-title">
            <h2 id="cms-history-title" class="text-lg font-semibold">Historique des versions</h2>
            @if (d.versions.length) {
              <ul class="divide-y divide-line rounded-lg border border-line bg-surface">
                @for (v of d.versions; track v.id) {
                  <li class="flex flex-wrap items-start gap-3 p-4" data-testid="cms-version-row">
                    <div class="min-w-0 flex-1 space-y-1">
                      <p class="font-semibold">
                        Version {{ v.version_number }} · {{ v.title }}
                        @if (v.is_current) { <span class="ml-2 text-xs text-done-ink">Courante</span> }
                        @if (!v.published_at) { <span class="ml-2 text-xs text-todo-ink">Brouillon</span> }
                      </p>
                      <p class="text-xs text-text-muted">
                        Créée le {{ dateTime(v.created_at) }}
                        @if (v.created_by_name) { · {{ v.created_by_name }} }
                        @if (v.published_at) { · Publiée le {{ dateTime(v.published_at) }} }
                      </p>
                      @if (v.body_html) {
                        <div class="cms-preview max-h-40 overflow-hidden rounded border border-line bg-panel p-2 text-xs" [innerHTML]="v.body_html"></div>
                      }
                    </div>
                    @if (canWrite()) {
                      <button mat-stroked-button type="button" [disabled]="busy()" (click)="copyVersion(v.id)">Copier en brouillon</button>
                    }
                  </li>
                }
              </ul>
            } @else {
              <p role="status">Aucune version enregistrée : la page affiche le bloc généré seul.</p>
            }
          </section>
          <p class="text-xs text-text-muted">Dernière modification : {{ date(s.last_modified_at) }}</p>
        }
      } @else {
        <p role="status">Chargement de la page…</p>
      }
    </section>
  `,
  styles: [`
    .cms-preview :is(h2) { font-size: 1.25rem; font-weight: 600; margin: 0.5rem 0; }
    .cms-preview :is(h3) { font-size: 1.1rem; font-weight: 600; margin: 0.5rem 0; }
    .cms-preview :is(p) { margin: 0.5rem 0; }
    .cms-preview :is(ul) { list-style: disc; padding-left: 1.5rem; }
    .cms-preview :is(ol) { list-style: decimal; padding-left: 1.5rem; }
    .cms-preview :is(blockquote) { border-left: 3px solid #cbd5e1; padding-left: 0.75rem; }
    .cms-preview :is(table) { border-collapse: collapse; width: 100%; }
    .cms-preview :is(td, th) { border: 1px solid #cbd5e1; padding: 0.25rem 0.5rem; }
    .cms-preview :is(a) { text-decoration: underline; }
  `],
})
export class ContentPageEditPageComponent {
  readonly id = input<string | undefined>();
  private readonly api = inject(GelyanAPIService);
  private readonly router = inject(Router);
  private readonly scope = inject(AdminScopeService);
  private readonly auth = inject(AdminAuthService);
  private readonly confirm = inject(ConfirmActionService);
  protected readonly canWrite = this.auth.canManageCms;
  protected readonly store = this.scope.activeStore;
  protected readonly isNew = computed(() => !this.id() || this.id() === 'new');
  private readonly pageId = computed(() => (this.isNew() ? undefined : this.id()));
  protected readonly detail = getAdminCmsPageResource(this.pageId);
  protected readonly title = signal('');
  protected readonly metaTitle = signal('');
  protected readonly metaDescription = signal('');
  protected readonly bodyHtml = signal('');
  protected readonly slug = signal('');
  protected readonly noindex = signal(false);
  protected readonly busy = signal(false);
  protected readonly message = signal('');
  protected readonly error = signal('');
  protected readonly conflict = signal('');
  protected readonly date = formatAdminDate;
  protected readonly dateTime = formatAdminDateTime;
  protected readonly previewHtml = computed(() => this.bodyHtml().trim() || null);
  private loadedKey = '';
  private loadedDraftId: string | null = null;
  private loadedSnapshot = '';

  constructor() {
    effect(() => {
      if (!this.detail.hasValue()) return;
      const d = this.detail.value();
      const key = `${d.summary.id}:${d.versions.map((v) => v.id).join(',')}`;
      if (key === this.loadedKey) return;
      this.loadedKey = key;
      this.populate(d);
    });
  }

  private populate(d: CmsPageDetailDto): void {
    this.slug.set(d.summary.slug ?? '');
    this.noindex.set(d.summary.noindex);
    const draft = d.versions.find((v) => !v.published_at);
    const current = d.versions.find((v) => v.is_current) ?? d.versions[0];
    const source = draft ?? current;
    this.title.set(source?.title ?? d.summary.display_title);
    this.metaTitle.set(source?.meta_title ?? '');
    this.metaDescription.set(source?.meta_description ?? '');
    this.bodyHtml.set(source?.body_html ?? '');
    this.loadedDraftId = draft?.id ?? null;
    this.loadedSnapshot = this.contentSnapshot();
  }

  private contentSnapshot(): string {
    return JSON.stringify([
      this.title().trim(),
      this.metaTitle().trim(),
      this.metaDescription().trim(),
      this.bodyHtml(),
    ]);
  }

  protected generatedBlockLabel(key: string | null | undefined): string {
    return key ? (GENERATED_BLOCKS[key] ?? 'bloc généré par Gelyan') : 'bloc généré par Gelyan';
  }

  private clearMessages(): void {
    this.message.set('');
    this.error.set('');
    this.conflict.set('');
  }

  private problem(error: unknown): { status: number; type: string } {
    if (error instanceof HttpErrorResponse) {
      return { status: error.status, type: String((error.error as { type?: string } | null)?.type ?? '') };
    }
    return { status: 0, type: '' };
  }

  private validateContent(): boolean {
    if (!this.title().trim()) {
      this.error.set('Le titre est obligatoire.');
      return false;
    }
    if (!this.bodyHtml().trim()) {
      this.error.set('Le texte de la page est obligatoire.');
      return false;
    }
    return true;
  }

  protected async createPage(): Promise<void> {
    const store = this.store();
    if (!store || this.busy()) return;
    this.clearMessages();
    if (!this.slug().trim()) {
      this.error.set('L’adresse de la page est obligatoire.');
      return;
    }
    if (!this.validateContent()) return;
    this.busy.set(true);
    try {
      const created = await firstValueFrom(this.api.createAdminCmsPage({
        store_id: store.id,
        slug: this.slug().trim(),
        title: this.title().trim(),
        body_html: this.bodyHtml(),
        meta_title: this.metaTitle().trim() || null,
        meta_description: this.metaDescription().trim() || null,
      }));
      await this.router.navigate(['/content/pages', created.summary.id]);
    } catch (error) {
      const p = this.problem(error);
      this.error.set(p.status === 409
        ? 'Cette adresse est déjà utilisée par une autre page ou route.'
        : p.status === 422
          ? 'Vérifiez l’adresse (segments en minuscules) et le contenu saisi.'
          : 'La page n’a pas pu être créée. Réessayez dans un instant.');
    } finally {
      this.busy.set(false);
    }
  }

  protected async saveDraft(): Promise<void> {
    const id = this.pageId();
    if (!id || this.busy()) return;
    this.clearMessages();
    if (!this.validateContent()) return;
    this.busy.set(true);
    const submitted = {
      title: this.title().trim(),
      body_html: this.bodyHtml(),
      meta_title: this.metaTitle().trim() || null,
      meta_description: this.metaDescription().trim() || null,
    };
    const submittedSnapshot = JSON.stringify([
      submitted.title,
      submitted.meta_title ?? '',
      submitted.meta_description ?? '',
      submitted.body_html,
    ]);
    try {
      const created = await firstValueFrom(this.api.createAdminCmsDraft(id, submitted));
      this.loadedDraftId = created.id;
      this.loadedSnapshot = submittedSnapshot;
      this.message.set('Brouillon enregistré. La version publiée reste affichée en boutique jusqu’à publication.');
      this.loadedKey = '';
      this.detail.reload();
    } catch (error) {
      this.error.set(this.problem(error).status === 422
        ? 'Le contenu est vide ou dépasse les longueurs autorisées.'
        : 'Le brouillon n’a pas pu être enregistré. Réessayez.');
    } finally {
      this.busy.set(false);
    }
  }

  protected async publish(): Promise<void> {
    const id = this.pageId();
    const d = this.detail.hasValue() ? this.detail.value() : null;
    if (!id || !d || this.busy()) return;
    this.clearMessages();
    if (!this.validateContent()) return;
    const confirmed = await this.confirm.confirm({
      title: 'Publier cette version ?',
      message: 'Le texte saisi devient la version courante visible en boutique. L’historique reste conservé ; la publication remplace la version précédente.',
      confirmLabel: 'Publier',
    });
    if (!confirmed) return;
    this.busy.set(true);
    try {
      const versionId =
        this.loadedDraftId && this.loadedSnapshot === this.contentSnapshot()
          ? this.loadedDraftId
          : (await firstValueFrom(this.api.createAdminCmsDraft(id, {
              title: this.title().trim(),
              body_html: this.bodyHtml(),
              meta_title: this.metaTitle().trim() || null,
              meta_description: this.metaDescription().trim() || null,
            }))).id;
      await firstValueFrom(this.api.publishAdminCmsVersion(id, versionId, {
        expected_current_version_id: d.summary.current_version_id ?? null,
      }));
      this.message.set('Version publiée. Le texte est visible en boutique dès la requête suivante.');
      this.loadedKey = '';
      this.detail.reload();
    } catch (error) {
      const p = this.problem(error);
      if (p.status === 409 && p.type.endsWith('cms_publish_conflict')) {
        this.conflict.set('La page a été publiée ou modifiée dans une autre session. Rechargez la page avant de publier.');
      } else if (p.status === 409) {
        this.conflict.set('La publication a été refusée : cette version a déjà été publiée ou la page a changé.');
      } else {
        this.error.set('La publication a échoué. Réessayez dans un instant.');
      }
    } finally {
      this.busy.set(false);
    }
  }

  protected async copyVersion(versionId: string): Promise<void> {
    const id = this.pageId();
    if (!id || this.busy()) return;
    this.clearMessages();
    this.busy.set(true);
    try {
      await firstValueFrom(this.api.copyAdminCmsVersion(id, versionId));
      this.message.set('Version copiée dans un nouveau brouillon.');
      this.loadedKey = '';
      this.detail.reload();
    } catch {
      this.error.set('La version n’a pas pu être copiée.');
    } finally {
      this.busy.set(false);
    }
  }

  protected async saveSettings(): Promise<void> {
    const id = this.pageId();
    if (!id || this.busy()) return;
    this.clearMessages();
    if (!this.slug().trim()) {
      this.error.set('L’adresse de la page est obligatoire.');
      return;
    }
    this.busy.set(true);
    try {
      await firstValueFrom(this.api.updateAdminCmsPage(id, {
        slug: this.slug().trim(),
        noindex: this.noindex(),
      }));
      this.message.set('Adresse et indexation enregistrées. Une redirection 301 est créée si l’adresse a changé.');
      this.loadedKey = '';
      this.detail.reload();
    } catch (error) {
      const p = this.problem(error);
      this.error.set(p.status === 409
        ? 'Cette adresse est déjà utilisée par une autre page ou route.'
        : 'L’adresse n’a pas pu être enregistrée.');
    } finally {
      this.busy.set(false);
    }
  }
}

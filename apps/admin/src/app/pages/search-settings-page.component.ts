import { Component, DestroyRef, computed, effect, inject, signal, untracked } from '@angular/core';
import { FormField, disabled, form, required } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatProgressBarModule } from '@angular/material/progress-bar';
import { MatRadioModule } from '@angular/material/radio';
import { MatSnackBar } from '@angular/material/snack-bar';
import { RouterLink } from '@angular/router';
import {
  type AdminSearchSynonymDto,
  GelyanAPIService,
  getAdminStoreSearchVocabularyResource,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { AdminAuthService } from '../core/admin-auth.service';
import { formatAdminDateTime } from '../core/admin-dates';
import { translateAdminApiError } from '../core/admin-error';
import { AdminScopeService } from '../core/admin-scope.service';
import { searchReindexStatusLabel } from '../core/admin-status-labels';
import { ConfirmActionService } from '../core/confirm-action.service';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminIconComponent } from '../ui/admin-icon.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';

/** Same limits as the API (`search_vocabulary.rs`). */
export const MAX_TERM_CHARS = 64;
export const MAX_SYNONYM_TERMS = 20;

/** The API counts Unicode code points, not UTF-16 units. */
export function codePointLength(value: string): number {
  return Array.from(value).length;
}

/** Terms typed in one field, comma-separated: trimmed, lower-cased, whitespace collapsed, unique. */
export function splitTerms(raw: string): string[] {
  const terms = raw
    .split(',')
    .map((term) => term.trim().replace(/\s+/g, ' ').toLowerCase())
    .filter((term) => term.length > 0);
  return [...new Set(terms)];
}

/**
 * One term typed in a single-term field (searched word, stop word): trimmed, lower-cased,
 * whitespace collapsed, never split (a comma there is refused, not silently cut).
 */
export function singleTerm(raw: string): string {
  return raw.trim().replace(/\s+/g, ' ').toLowerCase();
}

/** French message when a single-term field holds a list. */
export const SINGLE_TERM_COMMA = 'Un seul mot dans ce champ : retirez la virgule.';

/** French validation message for a synonym draft, or `null` when the API will accept it. */
export function synonymDraftProblem(kind: 'group' | 'one_way', source: string, termsRaw: string): string | null {
  const terms = splitTerms(termsRaw);
  const src = singleTerm(source);
  if (kind === 'one_way' && !src) {
    return 'Indiquez le mot recherché.';
  }
  if (kind === 'one_way' && src.includes(',')) {
    return SINGLE_TERM_COMMA;
  }
  const targets = kind === 'one_way' ? terms.filter((t) => t !== src) : terms;
  if (kind === 'group' && targets.length < 2) {
    return 'Un groupe de synonymes compte au moins deux termes, séparés par des virgules.';
  }
  if (kind === 'one_way' && targets.length < 1) {
    return 'Indiquez au moins un terme équivalent, différent du mot recherché.';
  }
  if (targets.length > MAX_SYNONYM_TERMS) {
    return `${MAX_SYNONYM_TERMS} termes au plus par synonyme.`;
  }
  const tooLong = [src, ...targets].find((term) => codePointLength(term) > MAX_TERM_CHARS);
  if (tooLong) {
    return `« ${Array.from(tooLong).slice(0, 20).join('')}… » dépasse ${MAX_TERM_CHARS} caractères.`;
  }
  return null;
}

const EMPTY_SYNONYM = { kind: 'group' as 'group' | 'one_way', source: '', terms: '' };

/**
 * Catalogue › Recherche (P1.4f): per working store, synonym groups, one-way synonyms and stop
 * words, plus the state of the search reindex those changes trigger. Everyone can read it;
 * `super_admin` and `admin` edit it (`ensure_can_write_catalog_schema`).
 */
@Component({
  selector: 'gelyan-admin-search-settings-page',
  imports: [
    AdminAlertComponent, AdminIconComponent, AdminStatusBadgeComponent, FormField, MatButtonModule, MatFormFieldModule,
    MatInputModule, MatProgressBarModule, MatRadioModule, RouterLink,
  ],
  templateUrl: './search-settings-page.component.html',
})
export class SearchSettingsPageComponent {
  private readonly api = inject(GelyanAPIService);
  private readonly auth = inject(AdminAuthService);
  private readonly scope = inject(AdminScopeService);
  private readonly confirm = inject(ConfirmActionService);
  private readonly snack = inject(MatSnackBar);

  protected readonly canEdit = this.auth.canWriteCatalogSchema;
  protected readonly store = this.scope.workingStore;
  private readonly storeId = computed(() => this.store()?.id);
  protected readonly vocabulary = getAdminStoreSearchVocabularyResource(this.storeId);
  protected readonly data = computed(() => (this.vocabulary.hasValue() ? this.vocabulary.value() : null));
  protected readonly synonyms = computed(() => this.data()?.synonyms ?? []);
  protected readonly stopWords = computed(() => this.data()?.stop_words ?? []);
  protected readonly reindexLabel = computed(() => searchReindexStatusLabel(this.data()?.reindex.state ?? 'idle'));
  protected readonly reindexAt = computed(() => {
    const at = this.data()?.reindex.updated_at;
    return at ? formatAdminDateTime(at) : null;
  });
  protected readonly reindexActive = computed(() => {
    const state = this.data()?.reindex.state;
    return state === 'pending' || state === 'running';
  });

  protected readonly busy = signal(false);
  protected readonly error = signal('');
  protected readonly synonymError = signal('');
  protected readonly stopWordError = signal('');
  protected readonly announcement = signal('');
  /** Synonym being edited (`null`: the form adds a new one). */
  protected readonly editing = signal<AdminSearchSynonymDto | null>(null);

  protected readonly synonymModel = signal({ ...EMPTY_SYNONYM });
  protected readonly synonymForm = form(this.synonymModel, (path) => {
    required(path.terms);
    disabled(path.kind, () => !this.canEdit() || this.busy());
    disabled(path.source, () => !this.canEdit() || this.busy() || this.synonymModel().kind !== 'one_way');
    disabled(path.terms, () => !this.canEdit() || this.busy());
  });
  protected readonly stopWordModel = signal({ word: '' });
  protected readonly stopWordForm = form(this.stopWordModel, (path) => {
    required(path.word);
    disabled(path.word, () => !this.canEdit() || this.busy());
  });

  constructor() {
    // While a reindex is queued or running, refresh its state every 5 s.
    effect((onCleanup) => {
      if (!this.reindexActive()) return;
      const timer = setInterval(() => this.vocabulary.reload(), 5000);
      onCleanup(() => clearInterval(timer));
    });
    inject(DestroyRef).onDestroy(() => this.snack.dismiss());
    // The shell's store switch keeps this page: a draft, an edit or a message of the previous
    // store must never be applied to the new one.
    let previousStore = untracked(this.storeId);
    effect(() => {
      const id = this.storeId();
      if (id === previousStore) return;
      previousStore = id;
      untracked(() => this.resetForStore());
    });
  }

  private resetForStore(): void {
    this.editing.set(null);
    this.error.set('');
    this.synonymError.set('');
    this.stopWordError.set('');
    this.synonymForm().reset({ ...EMPTY_SYNONYM });
    this.stopWordForm().reset({ word: '' });
  }

  protected synonymText(synonym: AdminSearchSynonymDto): string {
    if (synonym.one_way_source) {
      const targets = synonym.terms.filter((term) => term !== synonym.one_way_source);
      return `${synonym.one_way_source} → ${targets.join(', ')}`;
    }
    return synonym.terms.join(' ↔ ');
  }

  protected reload(): void {
    this.error.set('');
    this.vocabulary.reload();
  }

  protected editSynonym(synonym: AdminSearchSynonymDto): void {
    this.editing.set(synonym);
    this.synonymError.set('');
    const source = synonym.one_way_source ?? '';
    this.synonymForm().reset({
      kind: synonym.one_way_source ? 'one_way' : 'group',
      source,
      terms: synonym.terms.filter((term) => term !== source).join(', '),
    });
  }

  protected cancelEdit(): void {
    this.editing.set(null);
    this.synonymError.set('');
    this.synonymForm().reset({ ...EMPTY_SYNONYM });
  }

  protected async saveSynonym(event: Event): Promise<void> {
    event.preventDefault();
    const storeId = this.storeId();
    if (!storeId || !this.canEdit() || this.busy()) return;
    const draft = this.synonymModel();
    const problem = synonymDraftProblem(draft.kind, draft.source, draft.terms);
    if (problem) {
      this.synonymError.set(problem);
      return;
    }
    const source = draft.kind === 'one_way' ? singleTerm(draft.source) : null;
    // A one-way synonym sends its targets only (the API stores the source apart).
    const body = { one_way_source: source, terms: splitTerms(draft.terms).filter((t) => t !== source) };
    const editing = this.editing();
    const success = editing
      ? 'Synonyme modifié. La recherche sera mise à jour dans quelques instants.'
      : 'Synonyme ajouté. La recherche sera mise à jour dans quelques instants.';
    await this.run(
      this.synonymError,
      "Impossible d'enregistrer ce synonyme. Réessayez.",
      async () => {
        if (editing) {
          await firstValueFrom(this.api.updateAdminSearchSynonym(storeId, editing.id, body));
        } else {
          await firstValueFrom(this.api.createAdminSearchSynonym(storeId, body));
        }
      },
      () => {
        this.cancelEdit();
        this.done(success);
      },
    );
  }

  protected async deleteSynonym(synonym: AdminSearchSynonymDto): Promise<void> {
    const storeId = this.storeId();
    if (!storeId || !this.canEdit() || this.busy()) return;
    const ok = await this.confirm.confirm({
      title: 'Supprimer ce synonyme ?',
      message: `« ${this.synonymText(synonym)} » ne sera plus utilisé par la recherche de la boutique.`,
      confirmLabel: 'Supprimer',
      destructive: true,
    });
    if (!ok) return;
    await this.run(
      this.error,
      'Impossible de supprimer ce synonyme. Réessayez.',
      async () => {
        await firstValueFrom(this.api.deleteAdminSearchSynonym(storeId, synonym.id));
      },
      () => {
        if (this.editing()?.id === synonym.id) this.cancelEdit();
        this.done('Synonyme supprimé.');
      },
    );
  }

  protected async addStopWord(event: Event): Promise<void> {
    event.preventDefault();
    const storeId = this.storeId();
    if (!storeId || !this.canEdit() || this.busy()) return;
    const word = singleTerm(this.stopWordModel().word);
    if (word.includes(',')) {
      this.stopWordError.set(SINGLE_TERM_COMMA);
      return;
    }
    if (!word) {
      this.stopWordError.set('Indiquez un mot.');
      return;
    }
    if (codePointLength(word) > MAX_TERM_CHARS) {
      this.stopWordError.set(`${MAX_TERM_CHARS} caractères au plus.`);
      return;
    }
    await this.run(
      this.stopWordError,
      "Impossible d'ajouter ce mot vide. Réessayez.",
      async () => {
        await firstValueFrom(this.api.createAdminSearchStopWord(storeId, { word }));
      },
      () => {
        this.stopWordForm().reset({ word: '' });
        this.done(`« ${word} » est ignoré par la recherche.`);
      },
    );
  }

  protected async deleteStopWord(word: string): Promise<void> {
    const storeId = this.storeId();
    if (!storeId || !this.canEdit() || this.busy()) return;
    const ok = await this.confirm.confirm({
      title: 'Supprimer ce mot vide ?',
      message: `« ${word} » sera de nouveau pris en compte par la recherche.`,
      confirmLabel: 'Supprimer',
      destructive: true,
    });
    if (!ok) return;
    await this.run(
      this.error,
      'Impossible de supprimer ce mot vide. Réessayez.',
      async () => {
        // The SDK interpolates the path segment as is: encode it (spaces, `/`, `?`, accents).
        await firstValueFrom(this.api.deleteAdminSearchStopWord(storeId, encodeURIComponent(word)));
      },
      () => {
        this.done(`« ${word} » est de nouveau pris en compte.`);
      },
    );
  }

  protected async reindex(): Promise<void> {
    const storeId = this.storeId();
    if (!storeId || !this.canEdit() || this.busy()) return;
    await this.run(
      this.error,
      'Impossible de lancer la réindexation. Réessayez.',
      async () => {
        await firstValueFrom(this.api.requestAdminStoreSearchReindex(storeId));
      },
      () => {
        this.done('Réindexation demandée.');
      },
    );
  }

  private done(message: string): void {
    this.announcement.set(message);
    this.snack.open(message, undefined, { duration: 4500 });
    this.vocabulary.reload();
  }

  private async run(
    target: ReturnType<typeof signal<string>>,
    fallback: string,
    action: () => Promise<void>,
    onSuccess?: () => void,
  ): Promise<void> {
    this.busy.set(true);
    this.error.set('');
    target.set('');
    const storeAtStart = this.storeId();
    try {
      await action();
      // A success message about the previous store must never appear on the new one. The
      // mutation itself is kept; only its feedback and vocabulary reload are store-scoped.
      if (this.storeId() === storeAtStart) onSuccess?.();
    } catch (err) {
      // An answer about the previous store is never shown on the new one.
      if (this.storeId() === storeAtStart) target.set(translateAdminApiError(err, fallback));
    } finally {
      this.busy.set(false);
    }
  }
}

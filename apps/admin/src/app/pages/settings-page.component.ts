import { HttpErrorResponse } from '@angular/common/http';
import { Component, computed, effect, inject, input, signal } from '@angular/core';
import {
  applyEach,
  disabled,
  FormField,
  FormRoot,
  form,
  validate,
} from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatCardModule } from '@angular/material/card';
import { MatChipsModule } from '@angular/material/chips';
import { MatDividerModule } from '@angular/material/divider';
import {
  type ConfigFieldSchema,
  type ConfigFieldType,
  type ConfigSectionSchema,
  type ConfigValueSourceDto,
  type ConfigValueUpdateDto,
  GelyanAPIService,
  getAdminConfigSchemaResource,
  getAdminConfigValuesResource,
  type ResolvedConfigEntryDto,
  type ScopeLevel,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { AdminAuthService } from '../core/admin-auth.service';
import { AdminScopeService } from '../core/admin-scope.service';
import type { HasUnsavedChanges } from '../core/unsaved-changes.guard';
import { StoreRootSettingsComponent } from './store-root-settings.component';

export interface DeclarativeFieldModel {
  key: string;
  moduleId: string;
  sectionId: string;
  path: string;
  label: string;
  description: string;
  fieldType: ConfigFieldType;
  textValue: string;
  boolValue: boolean;
  multiValue: string[];
  inherit: boolean;
  required: boolean;
  isSecret: boolean;
  secretConfigured: boolean;
  source: ConfigValueSourceDto;
  scopeEditable: boolean;
  min: number | null;
  max: number | null;
  /** Hydration snapshot: only fields that differ from it are sent on save. */
  initialInherit: boolean;
  initialPayload: string;
}

interface DeclarativeSettingsFormModel {
  entries: DeclarativeFieldModel[];
}

interface RenderedSectionGroup {
  readonly section: ConfigSectionSchema;
  readonly editableAtCurrentScope: boolean;
  readonly fieldIndexes: readonly number[];
}

/** Page titles per `ConfigSectionSchema.category` (README §4.1 « Configuration » group). */
const CATEGORY_TITLES: Readonly<Record<string, string>> = {
  store: 'Boutiques & canaux',
  payments: 'Paiements',
  shipping: 'Livraison',
  tax: 'Réglages de fiscalité',
  search: 'Recherche',
  extensions: 'Extensions',
};

const DECIMAL_PATTERN = /^-?\d+(?:\.\d+)?$/;
const INTEGER_PATTERN = /^-?\d+$/;

function scopeAllowsEdit(sectionLevel: ScopeLevel, selectedLevel: ScopeLevel): boolean {
  if (sectionLevel === 'global') {
    return selectedLevel === 'global';
  }
  if (sectionLevel === 'channel') {
    return selectedLevel === 'global' || selectedLevel === 'channel';
  }
  return true;
}

function serializeNonSecretToText(fieldType: ConfigFieldType, value: unknown): string {
  if (value === null || value === undefined) {
    return '';
  }
  if (fieldType === 'json_table') {
    return JSON.stringify(value, null, 2);
  }
  if (typeof value === 'string') {
    return value;
  }
  if (typeof value === 'number' || typeof value === 'boolean') {
    return String(value);
  }
  return JSON.stringify(value);
}

@Component({
  selector: 'gelyan-admin-settings-page',
  imports: [FormRoot, FormField, MatButtonModule, MatCardModule, MatChipsModule, MatDividerModule, StoreRootSettingsComponent],
  template: `
    <section aria-labelledby="settings-heading" class="space-y-6">
      <div class="flex flex-wrap items-center justify-between gap-4">
        <div>
          @if (category() === 'tax') {
            <h2 id="settings-heading" class="text-lg font-semibold tracking-tight">{{ title() }}</h2>
          } @else {
            <h1 id="settings-heading" class="text-lg font-semibold tracking-tight">{{ title() }}</h1>
          }
          <p class="mt-1 text-text-muted">
            Un champ non personnalisé reprend la valeur de « Tous les canaux ».
          </p>
          <label class="mt-3 flex flex-wrap items-center gap-2" for="settings-scope">
            <span class="font-medium">Réglages pour :</span>
            <select
              id="settings-scope"
              class="rounded-md border border-control bg-surface px-3 py-1.5"
              [value]="scopeService.selectedScope().key"
              (change)="onScopeChange($event)"
            >
              @for (opt of scopeService.options(); track opt.key) {
                <option [value]="opt.key">{{ opt.label }}</option>
              }
            </select>
          </label>
        </div>

        <button mat-stroked-button type="button" (click)="reloadAll()" [disabled]="saving()">
          Actualiser
        </button>
      </div>

      @if (category() === 'store') {
        <gelyan-store-root-settings />
      }

      @if (saveMessage()) {
        <div
          role="status"
          aria-live="polite"
          class="rounded-lg border border-emerald-200 bg-emerald-50 p-4 text-sm text-emerald-900"
        >
          {{ saveMessage() }}
        </div>
      }
      @if (saveError()) {
        <div
          role="alert"
          class="rounded-lg border border-red-200 bg-red-50 p-4 text-sm text-red-900"
        >
          {{ saveError() }}
        </div>
      }
      @if (!canWriteConfig()) {
        <p
          role="note"
          data-testid="settings-read-only"
          class="rounded-lg border border-amber-200 bg-amber-50 p-4 text-sm text-amber-900"
        >
          Lecture seule : votre rôle ({{ auth.admin()?.role_code }}) ne permet pas de modifier la
          configuration.
        </p>
      }

      @if (schemaResource.isLoading() || valuesResource.isLoading()) {
        <p role="status" class="text-sm text-slate-500">
          Chargement des schémas et valeurs de configuration…
        </p>
      } @else if (schemaResource.error() || valuesResource.error()) {
        <p role="alert" class="rounded-lg border border-red-200 bg-red-50 p-4 text-sm text-red-900">
          Impossible de charger la configuration des modules.
        </p>
      } @else if (sectionGroups().length === 0) {
        <mat-card appearance="outlined">
          <mat-card-content class="p-6 text-sm text-slate-600">
            Aucun module avec section de configuration déclarative n'est enregistré.
          </mat-card-content>
        </mat-card>
      } @else {
        <form [formRoot]="settingsForm" class="space-y-6">
          @for (group of sectionGroups(); track group.section.module_id + ':' + group.section.section_id) {
            <mat-card appearance="outlined">
              <mat-card-header class="flex flex-wrap items-start justify-between gap-3">
                <div>
                  <mat-card-title>{{ group.section.label }}</mat-card-title>
                  <mat-card-subtitle>
                    Module <code class="font-mono">{{ group.section.module_id }}</code> · Portée
                    maximale : <span class="font-medium">{{ group.section.scope_level }}</span>
                    @if (group.section.description) {
                      — {{ group.section.description }}
                    }
                  </mat-card-subtitle>
                </div>

                @if (!group.editableAtCurrentScope) {
                  <mat-chip>
                    Lecture seule sur le scope {{ scopeService.selectedScope().scopeType }}
                  </mat-chip>
                }
              </mat-card-header>

              <mat-card-content class="mt-4 space-y-5">
                @if (!group.editableAtCurrentScope) {
                  <p class="rounded border border-amber-200 bg-amber-50 px-3 py-2 text-xs text-amber-900">
                    Cette section se configure jusqu'au niveau
                    <strong>{{ group.section.scope_level }}</strong>. Sélectionnez un scope parent
                    dans la barre supérieure pour modifier ces paramètres.
                  </p>
                }

                @for (idx of group.fieldIndexes; track idx) {
                  @let entry = settingsModel().entries[idx];
                  @let entryField = settingsForm.entries[idx];
                  @let schemaField = fieldSchemaMap().get(entry.key);

                  <div class="rounded-lg border border-slate-200 p-4 space-y-2">
                    <div class="flex flex-wrap items-center justify-between gap-2">
                      <label
                        [attr.for]="'cfg-' + entry.key"
                        class="text-sm font-semibold text-slate-900"
                      >
                        {{ entry.label }}
                        @if (entry.required) {
                          <span class="text-red-600">*</span>
                        }
                      </label>

                      <div class="flex flex-wrap items-center gap-2">
                        <span
                          class="rounded-full bg-slate-100 px-2.5 py-0.5 text-xs font-medium text-slate-700"
                          [attr.data-testid]="'source-' + entry.moduleId + '-' + entry.path"
                        >
                          {{ sourceLabel(entry.source, entry.inherit) }}
                        </span>

                        @if (entry.isSecret) {
                          <span
                            class="rounded-full px-2.5 py-0.5 text-xs font-medium"
                            [class.bg-emerald-100]="entry.secretConfigured"
                            [class.text-emerald-900]="entry.secretConfigured"
                            [class.bg-slate-100]="!entry.secretConfigured"
                            [class.text-slate-600]="!entry.secretConfigured"
                            [attr.data-testid]="'secret-badge-' + entry.moduleId + '-' + entry.path"
                          >
                            {{ entry.secretConfigured ? 'Secret configuré' : 'Secret non configuré' }}
                          </span>
                        }

                        @if (
                          group.editableAtCurrentScope &&
                          scopeService.selectedScope().scopeType !== 'global'
                        ) {
                          <label class="inline-flex items-center gap-1.5 text-xs text-slate-700">
                            <input
                              type="checkbox"
                              [formField]="entryField.inherit"
                              [attr.data-testid]="'inherit-' + entry.moduleId + '-' + entry.path"
                            />
                            Hériter du parent
                          </label>
                        }
                      </div>
                    </div>

                    @if (entry.description) {
                      <p class="text-xs text-slate-500">{{ entry.description }}</p>
                    }

                    @let fieldDisabled = !canWriteConfig() || !group.editableAtCurrentScope || entry.inherit;

                    @switch (entry.fieldType) {
                      @case ('boolean') {
                        <label class="inline-flex items-center gap-2 text-sm text-slate-800">
                          <input
                            [id]="'cfg-' + entry.key"
                            type="checkbox"
                            [formField]="entryField.boolValue"
                          />
                          Activé
                        </label>
                      }
                      @case ('textarea') {
                        <textarea
                          [id]="'cfg-' + entry.key"
                          rows="3"
                          [formField]="entryField.textValue"
                          class="w-full rounded border border-slate-300 px-3 py-2 text-sm disabled:bg-slate-100"
                        ></textarea>
                      }
                      @case ('json_table') {
                        <textarea
                          [id]="'cfg-' + entry.key"
                          rows="4"
                          [formField]="entryField.textValue"
                          placeholder='[{"key": "value"}]'
                          class="w-full rounded border border-slate-300 px-3 py-2 font-mono text-xs disabled:bg-slate-100"
                        ></textarea>
                      }
                      @case ('secret') {
                        <input
                          [id]="'cfg-' + entry.key"
                          type="password"
                          autocomplete="new-password"
                          [formField]="entryField.textValue"
                          [placeholder]="
                            entry.secretConfigured
                              ? '•••••••• (laisser vide pour conserver le secret actuel)'
                              : 'Saisir un secret (chiffré AES-256-GCM)'
                          "
                          class="w-full rounded border border-slate-300 px-3 py-2 font-mono text-sm disabled:bg-slate-100"
                        />
                      }
                      @case ('select') {
                        <select
                          [id]="'cfg-' + entry.key"
                          [formField]="entryField.textValue"
                          class="w-full rounded border border-slate-300 bg-white px-3 py-2 text-sm disabled:bg-slate-100"
                        >
                          <option value="">— Sélectionner —</option>
                          @for (opt of schemaField?.options ?? []; track opt.value) {
                            <option [value]="opt.value">{{ opt.label }}</option>
                          }
                        </select>
                      }
                      @case ('multi_select') {
                        <div class="flex flex-wrap gap-3">
                          @for (opt of schemaField?.options ?? []; track opt.value) {
                            <label class="inline-flex items-center gap-1.5 text-sm text-slate-800">
                              <input
                                type="checkbox"
                                [checked]="entry.multiValue.includes(opt.value)"
                                [disabled]="fieldDisabled"
                                (change)="toggleMultiOption(idx, opt.value, $any($event.target).checked)"
                              />
                              {{ opt.label }}
                            </label>
                          }
                        </div>
                      }
                      @case ('integer') {
                        <input
                          [id]="'cfg-' + entry.key"
                          type="text"
                          inputmode="numeric"
                          [formField]="entryField.textValue"
                          class="w-full max-w-xs rounded border border-slate-300 px-3 py-2 font-mono text-sm disabled:bg-slate-100"
                        />
                        @if (entry.min !== null || entry.max !== null) {
                          <p class="text-xs text-slate-500">
                            Bornes autorisées : {{ entry.min ?? '−∞' }} .. {{ entry.max ?? '+∞' }}
                          </p>
                        }
                      }
                      @case ('decimal') {
                        <input
                          [id]="'cfg-' + entry.key"
                          type="text"
                          inputmode="decimal"
                          [formField]="entryField.textValue"
                          placeholder="ex. 49.99"
                          class="w-full max-w-xs rounded border border-slate-300 px-3 py-2 font-mono text-sm disabled:bg-slate-100"
                        />
                      }
                      @default {
                        <input
                          [id]="'cfg-' + entry.key"
                          type="text"
                          [formField]="entryField.textValue"
                          class="w-full rounded border border-slate-300 px-3 py-2 text-sm disabled:bg-slate-100"
                        />
                      }
                    }

                    @if (entryField.textValue().invalid() && entryField.textValue().touched()) {
                      <p role="alert" class="text-xs text-red-700">
                        {{ entryField.textValue().errors()[0]?.message ?? 'Valeur invalide.' }}
                      </p>
                    }
                  </div>
                }
              </mat-card-content>
            </mat-card>
          }

          <mat-divider />

          <div class="flex items-center justify-end gap-3">
            <button
              mat-flat-button
              color="primary"
              type="submit"
              [disabled]="
                !canWriteConfig() || saving() || settingsForm().invalid() || !hasEditableSections()
              "
            >
              @if (saving()) {
                Enregistrement…
              } @else {
                Enregistrer les paramètres ({{ scopeService.selectedScope().scopeType }})
              }
            </button>
          </div>
        </form>
      }
    </section>
  `,
})
export class SettingsPageComponent implements HasUnsavedChanges {
  /** Restricts the page to one `ConfigSectionSchema.category` (route data, README §4.1). */
  readonly category = input<string | undefined>(undefined);

  private readonly api = inject(GelyanAPIService);
  protected readonly auth = inject(AdminAuthService);
  protected readonly scopeService = inject(AdminScopeService);

  /** Mirrors `gelyan_core::CONFIG_WRITE_ROLES`: `operator` is read-only on configuration. */
  protected readonly canWriteConfig = computed(() =>
    ['super_admin', 'admin'].includes(this.auth.admin()?.role_code ?? ''),
  );

  protected readonly schemaResource = getAdminConfigSchemaResource();
  protected readonly valuesResource = getAdminConfigValuesResource(
    this.scopeService.configQueryParams,
  );

  protected readonly saving = signal(false);
  protected readonly saveMessage = signal<string | null>(null);
  protected readonly saveError = signal<string | null>(null);

  protected readonly settingsModel = signal<DeclarativeSettingsFormModel>({ entries: [] });

  protected readonly settingsForm = form(
    this.settingsModel,
    (schemaPath) => {
      applyEach(schemaPath.entries, (entry) => {
        disabled(entry.textValue, {
          when: ({ valueOf }) =>
            !this.canWriteConfig() || !valueOf(entry.scopeEditable) || valueOf(entry.inherit),
        });
        disabled(entry.boolValue, {
          when: ({ valueOf }) =>
            !this.canWriteConfig() || !valueOf(entry.scopeEditable) || valueOf(entry.inherit),
        });
        disabled(entry.inherit, { when: () => !this.canWriteConfig() });

        validate(entry.textValue, ({ value, valueOf }) => {
          const scopeEditable = valueOf(entry.scopeEditable);
          const inherit = valueOf(entry.inherit);
          if (!scopeEditable || inherit) {
            return null;
          }
          const fieldType = valueOf(entry.fieldType);
          const raw = value().trim();

          if (fieldType === 'boolean' || fieldType === 'multi_select') {
            return null;
          }

          if (fieldType === 'secret') {
            return null;
          }

          if (valueOf(entry.required) && raw.length === 0) {
            return { kind: 'required', message: 'Ce champ est obligatoire.' };
          }
          if (raw.length === 0) {
            return null;
          }

          if (fieldType === 'integer') {
            if (!INTEGER_PATTERN.test(raw)) {
              return { kind: 'integer', message: 'Doit être un nombre entier valide.' };
            }
            const parsed = Number.parseInt(raw, 10);
            const min = valueOf(entry.min);
            const max = valueOf(entry.max);
            if (min !== null && parsed < min) {
              return { kind: 'min', message: `La valeur doit être supérieure ou égale à ${min}.` };
            }
            if (max !== null && parsed > max) {
              return { kind: 'max', message: `La valeur doit être inférieure ou égale à ${max}.` };
            }
          }

          if (fieldType === 'decimal' && !DECIMAL_PATTERN.test(raw)) {
            return {
              kind: 'decimal',
              message: 'Doit être un nombre décimal base 10 (ex. 49.99).',
            };
          }

          if (fieldType === 'json_table') {
            try {
              const parsed: unknown = JSON.parse(raw);
              if (
                !Array.isArray(parsed) ||
                !parsed.every((item) => item !== null && typeof item === 'object' && !Array.isArray(item))
              ) {
                return {
                  kind: 'json_table',
                  message: "Doit être un tableau JSON d'objets.",
                };
              }
            } catch {
              return { kind: 'json_table', message: 'JSON invalide.' };
            }
          }

          return null;
        });
      });
    },
    {
      submission: {
        action: async () => {
          await this.saveSettings();
        },
      },
    },
  );

  protected readonly fieldSchemaMap = computed<ReadonlyMap<string, ConfigFieldSchema>>(() => {
    const map = new Map<string, ConfigFieldSchema>();
    const sections = this.schemaResource.value()?.sections ?? [];
    for (const section of sections) {
      for (const field of section.fields) {
        map.set(`${section.module_id}::${field.path}`, field);
      }
    }
    return map;
  });

  protected readonly sectionGroups = computed<readonly RenderedSectionGroup[]>(() => {
    const sections = this.schemaResource.value()?.sections ?? [];
    const entries = this.settingsModel().entries;
    const selectedLevel = this.scopeService.selectedScope().scopeType;

    const indexByKey = new Map<string, number>();
    entries.forEach((e, i) => indexByKey.set(e.key, i));

    const category = this.category();
    return sections
      .filter((section) => !category || section.category === category)
      .map((section) => {
      const fieldIndexes: number[] = [];
      for (const field of section.fields) {
        const idx = indexByKey.get(`${section.module_id}::${field.path}`);
        if (idx !== undefined) {
          fieldIndexes.push(idx);
        }
      }
      return {
        section,
        editableAtCurrentScope: scopeAllowsEdit(section.scope_level, selectedLevel),
        fieldIndexes,
      };
    });
  });

  protected readonly title = computed(
    () => CATEGORY_TITLES[this.category() ?? ''] ?? 'Paramètres des modules',
  );

  /** Edits not saved yet (README §2.5): drives the `CanDeactivate` guard. */
  private readonly unsavedCount = computed(
    () =>
      this.settingsModel().entries.filter(
        (entry) =>
          entry.scopeEditable &&
          (entry.inherit !== entry.initialInherit ||
            (entry.isSecret
              ? entry.textValue.length > 0
              : !entry.inherit && this.payloadFingerprint(entry) !== entry.initialPayload)),
      ).length,
  );

  unsavedChangesCount(): number {
    return this.unsavedCount();
  }

  protected onScopeChange(event: Event): void {
    this.scopeService.selectScopeKey((event.target as HTMLSelectElement).value);
  }

  protected readonly hasEditableSections = computed(() =>
    this.sectionGroups().some((g) => g.editableAtCurrentScope),
  );

  constructor() {
    // Hydrate the Signal Form model whenever schema, resolved values, or active scope changes.
    effect(() => {
      const schema = this.schemaResource.value();
      const values = this.valuesResource.value();
      const selectedScope = this.scopeService.selectedScope();
      if (!schema || !values) {
        return;
      }

      const resolvedMap = new Map<string, ResolvedConfigEntryDto>();
      for (const entry of values.values) {
        resolvedMap.set(`${entry.module_id}::${entry.path}`, entry);
      }

      const entries: DeclarativeFieldModel[] = [];
      for (const section of schema.sections) {
        const editable = scopeAllowsEdit(section.scope_level, selectedScope.scopeType);
        for (const field of section.fields) {
          const key = `${section.module_id}::${field.path}`;
          const resolved = resolvedMap.get(key);
          const isSecret = field.field_type === 'secret';
          const effectiveVal = resolved?.value ?? field.default_value;

          const inherit =
            selectedScope.scopeType === 'global' ? false : (resolved?.is_inherited ?? true);
          const entry: DeclarativeFieldModel = {
            key,
            moduleId: section.module_id,
            sectionId: section.section_id,
            path: field.path,
            label: field.label,
            description: field.description ?? '',
            fieldType: field.field_type,
            textValue: isSecret ? '' : serializeNonSecretToText(field.field_type, effectiveVal),
            boolValue: typeof effectiveVal === 'boolean' ? effectiveVal : false,
            multiValue: Array.isArray(effectiveVal)
              ? effectiveVal.filter((x): x is string => typeof x === 'string')
              : [],
            inherit,
            required: field.required ?? false,
            isSecret,
            secretConfigured: resolved?.secret_configured ?? false,
            source: resolved?.source ?? 'unset',
            scopeEditable: editable,
            min: field.min ?? null,
            max: field.max ?? null,
            initialInherit: inherit,
            initialPayload: '',
          };
          entry.initialPayload = isSecret ? '' : this.payloadFingerprint(entry);
          entries.push(entry);
        }
      }

      this.settingsModel.set({ entries });
    });

    // Clear feedback banners only when switching to another Channel/Store scope (not after save reload).
    effect(() => {
      this.scopeService.selectedScope();
      this.saveMessage.set(null);
      this.saveError.set(null);
    });
  }

  protected reloadAll(): void {
    this.schemaResource.reload();
    this.valuesResource.reload();
  }

  protected toggleMultiOption(entryIndex: number, optionValue: string, checked: boolean): void {
    this.settingsModel.update((model) => {
      const nextEntries = model.entries.map((item, i) => {
        if (i !== entryIndex) {
          return item;
        }
        const set = new Set(item.multiValue);
        if (checked) {
          set.add(optionValue);
        } else {
          set.delete(optionValue);
        }
        return { ...item, multiValue: [...set] };
      });
      return { entries: nextEntries };
    });
  }

  protected sourceLabel(source: ConfigValueSourceDto, inherit: boolean): string {
    if (inherit) {
      switch (source) {
        case 'global':
          return 'Hérité de Global';
        case 'channel':
          return 'Hérité du canal';
        case 'default':
          return 'Valeur par défaut';
        default:
          return 'Hérité';
      }
    }
    switch (source) {
      case 'store':
        return 'Surchargé (Boutique)';
      case 'channel':
        return 'Surchargé (Canal)';
      case 'global':
        return 'Défini (Global)';
      case 'default':
        return 'Valeur par défaut';
      case 'unset':
        return 'Non défini';
    }
  }

  private async saveSettings(): Promise<void> {
    const scope = this.scopeService.selectedScope();
    const updates: ConfigValueUpdateDto[] = [];

    for (const entry of this.settingsModel().entries) {
      if (!entry.scopeEditable) {
        continue;
      }
      if (entry.inherit) {
        // Only reset overrides that actually exist at this scope.
        if (!entry.initialInherit) {
          updates.push({ module_id: entry.moduleId, path: entry.path, inherit: true });
        }
        continue;
      }

      if (entry.isSecret) {
        // Leave masked secrets unchanged when input is empty.
        if (entry.textValue.length === 0) {
          continue;
        }
        updates.push({
          module_id: entry.moduleId,
          path: entry.path,
          value: entry.textValue,
          inherit: false,
        });
        continue;
      }

      // Never persist untouched values: an unchanged default or inherited value must keep
      // following its source (startup config, parent scope) instead of being frozen here.
      if (!entry.initialInherit && this.payloadFingerprint(entry) === entry.initialPayload) {
        continue;
      }
      updates.push({
        module_id: entry.moduleId,
        path: entry.path,
        value: this.extractPayloadValue(entry),
        inherit: false,
      });
    }

    if (updates.length === 0) {
      this.saveError.set(null);
      this.saveMessage.set(`Aucune modification à enregistrer pour le scope ${scope.label}.`);
      return;
    }

    this.saving.set(true);
    this.saveError.set(null);
    this.saveMessage.set(null);

    try {
      await firstValueFrom(
        this.api.updateAdminConfigValues({
          scope_type: scope.scopeType,
          scope_id: scope.scopeId ?? undefined,
          updates,
        }),
      );
      this.saveMessage.set(
        `Paramètres enregistrés pour le scope ${scope.label}. Les secrets saisis ont été chiffrés (AES-256-GCM).`,
      );
      this.valuesResource.reload();
    } catch (err) {
      if (err instanceof HttpErrorResponse && err.error?.detail) {
        this.saveError.set(String(err.error.detail));
      } else {
        this.saveError.set("Échec de l'enregistrement des paramètres.");
      }
    } finally {
      this.saving.set(false);
    }
  }

  private payloadFingerprint(entry: DeclarativeFieldModel): string {
    try {
      return JSON.stringify(this.extractPayloadValue(entry)) ?? '';
    } catch {
      // Invalid JSON table text: always treated as a change (validation blocks submission).
      return `invalid:${entry.textValue}`;
    }
  }

  private extractPayloadValue(entry: DeclarativeFieldModel): unknown {
    switch (entry.fieldType) {
      case 'boolean':
        return entry.boolValue;
      case 'multi_select':
        return entry.multiValue;
      case 'integer': {
        const trimmed = entry.textValue.trim();
        return trimmed.length === 0 ? null : Number.parseInt(trimmed, 10);
      }
      case 'decimal': {
        const trimmed = entry.textValue.trim();
        // Always send decimal as base-10 string (never JS float)
        return trimmed.length === 0 ? null : trimmed;
      }
      case 'json_table': {
        const trimmed = entry.textValue.trim();
        return trimmed.length === 0 ? null : JSON.parse(trimmed);
      }
      default: {
        const trimmed = entry.textValue;
        return trimmed.length === 0 && !entry.required ? null : trimmed;
      }
    }
  }
}

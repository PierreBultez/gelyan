import { NgTemplateOutlet } from '@angular/common';
import { HttpErrorResponse } from '@angular/common/http';
import { Component, computed, inject, input, linkedSignal, signal, viewChild, viewChildren } from '@angular/core';
import { applyEach, disabled, form, validate } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { RouterLink } from '@angular/router';
import { ADMIN_NAV_ROUTES, type AdminNavRouteExtension, flattenAdminExtensions } from '@gelyan/admin-sdk';
import { type ConfigSectionSchema, type ConfigValueUpdateDto, GelyanAPIService, getAdminConfigSchemaResource, getAdminConfigValuesResource } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';
import { AdminAuthService } from '../core/admin-auth.service';
import { AdminScopeService } from '../core/admin-scope.service';
import type { HasUnsavedChanges } from '../core/unsaved-changes.guard';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminIconComponent, type AdminIconName } from '../ui/admin-icon.component';
import { AdminSaveBarComponent } from '../ui/admin-save-bar.component';
import { adminProblemCode, translateAdminApiError } from '../core/admin-error';
import { KulamailSettingsComponent } from './settings/kulamail-settings.component';
import { SettingsFieldComponent } from './settings/settings-field.component';
import { SettingsHeaderComponent } from './settings/settings-header.component';
import { frenchCopy, hydrateEntry, type SettingsEntry, settingsChanged, settingsPayload, SCOPE_NAMES } from './settings/settings-model';
import { SettingsScopeComponent } from './settings/settings-scope.component';
import { SettingsLabelStatusComponent } from './settings/settings-label-status.component';
import { SettingsPickupStatusComponent } from './settings/settings-pickup-status.component';
import { SettingsServiceStatusComponent } from './settings/settings-service-status.component';
import { StoreRootSettingsComponent } from './store-root-settings.component';

const PAGES: Readonly<Record<string, { title: string; description: string; icon: AdminIconName }>> = {
  store: { title: 'Boutiques & canaux', description: 'Consultez vos boutiques et choisissez leur catégorie racine.', icon: 'stores' },
  payments: { title: 'Paiements', description: 'Configurez les moyens de paiement proposés à vos clients.', icon: 'payments' },
  shipping: { title: 'Livraison', description: 'Définissez les modes de livraison et les tarifs proposés à vos clients.', icon: 'shipping' },
  search: { title: 'Recherche', description: 'Configurez la recherche en boutique et suivez son indexation.', icon: 'search' },
  mail: { title: 'E-mails', description: 'Réglez l’expéditeur de vos e-mails transactionnels et choisissez comment ils partent. En mode démo, aucun envoi externe n’est possible.', icon: 'mail' },
  extensions: { title: 'Extensions', description: 'Gérez les modules installés et ouvrez leurs pages de gestion.', icon: 'extensions' },
};

function entryKey(entry: SettingsEntry): string {
  return `${entry.moduleId}.${entry.schema.path}`;
}

@Component({
  selector: 'gelyan-admin-settings-page',
  imports: [AdminAlertComponent, AdminIconComponent, AdminSaveBarComponent, KulamailSettingsComponent, MatButtonModule, NgTemplateOutlet, RouterLink,
    SettingsFieldComponent, SettingsHeaderComponent, SettingsLabelStatusComponent, SettingsPickupStatusComponent, SettingsScopeComponent, SettingsServiceStatusComponent, StoreRootSettingsComponent],
  templateUrl: './settings-page.component.html',
})
export class SettingsPageComponent implements HasUnsavedChanges {
  readonly category = input('payments');
  private readonly api = inject(GelyanAPIService);
  protected readonly scope = inject(AdminScopeService);
  protected readonly canWrite = inject(AdminAuthService).canWriteConfig;
  protected readonly page = computed(() => PAGES[this.category()] ?? PAGES['extensions']);
  protected readonly selected = computed(() => this.scope.selectedScope());
  protected readonly schema = getAdminConfigSchemaResource();
  private readonly kulamail = viewChild(KulamailSettingsComponent);
  private readonly pickupStatuses = viewChildren(SettingsPickupStatusComponent);
  private readonly labelStatuses = viewChildren(SettingsLabelStatusComponent);
  protected readonly values = getAdminConfigValuesResource(computed(() => {
    const selected = this.selected();
    return { scope_type: selected.scopeType, scope_id: selected.scopeId ?? undefined };
  }));
  protected readonly saving = signal(false);
  protected readonly message = signal('');
  protected readonly error = signal('');
  private readonly serverErrors = signal<ReadonlySet<string>>(new Set());
  protected readonly frenchCopy = frenchCopy;
  protected readonly scopeNames = SCOPE_NAMES;
  protected readonly extensionRoutes = flattenAdminExtensions(inject(ADMIN_NAV_ROUTES, { optional: true }) as
    readonly (readonly AdminNavRouteExtension[])[] | null).slice().sort((a, b) => (a.order ?? 0) - (b.order ?? 0));
  private readonly roots = viewChildren(StoreRootSettingsComponent);

  private readonly sections = computed(() => (this.schema.hasValue() ? this.schema.value().sections : [])
    .filter((section) => (section.category ?? 'extensions') === this.category())
    .sort((a, b) => (a.order ?? 0) - (b.order ?? 0)));
  protected readonly hasStoreSections = computed(() => this.sections().length > 0);
  protected readonly initial = computed(() => {
    if (!this.values.hasValue()) return [];
    const values = new Map(this.values.value().values.map((entry) => [`${entry.module_id}.${entry.path}`, entry]));
    return this.sections().flatMap((section) => section.fields.map((field) =>
      hydrateEntry(section, field, values.get(`${section.module_id}.${field.path}`), this.selected().scopeType)));
  });
  private readonly model = linkedSignal(() => ({ entries: this.initial() }));
  protected readonly fields = form(this.model, (path) => {
    applyEach(path.entries, (entry) => {
      disabled(entry, ({ value }) => !this.canWrite() || this.saving() || !value().editable || value().reset);
      validate(entry, ({ value, index }) => {
        const field = value();
        const initial = this.initial()[index()];
        if (!initial || !settingsChanged(field, initial) || field.reset || settingsPayload(field) !== undefined) return null;
        return {
          kind: 'config-value',
          message: field.schema.field_type === 'json_table'
            ? 'Vérifiez les lignes du tableau et renseignez les valeurs obligatoires.'
            : 'Renseignez une valeur valide pour ce réglage.',
        };
      });
    });
  });
  private readonly changed = computed(() => this.model().entries.filter((entry, index) => settingsChanged(entry, this.initial()[index])));
  protected readonly changeCount = computed(() => this.changed().length);
  protected readonly invalidReason = computed(() => this.fields().invalid() ? 'Corrigez les champs signalés avant d’enregistrer.' : '');
  protected readonly modules = computed(() => {
    const groups = new Map<string, { section: ConfigSectionSchema; standard: number[]; advanced: number[]; enabled?: number }>();
    const indexes = new Map(this.initial().map((entry, index) => [entryKey(entry), index]));
    for (const section of this.sections()) {
      const group = groups.get(section.module_id) ?? { section, standard: [], advanced: [] };
      groups.set(section.module_id, group);
      for (const field of section.fields) {
        const index = indexes.get(`${section.module_id}.${field.path}`);
        if (index === undefined) continue;
        if (field.path === 'enabled' && field.field_type === 'boolean') group.enabled = index;
        else (field.advanced ? group.advanced : group.standard).push(index);
      }
    }
    return [...groups.values()];
  });

  protected extensionPath(path: string): string {
    return `/${path.replace(/^\//, '')}`;
  }

  unsavedChangesCount(): number {
    return this.changeCount() + this.roots().filter((root) => root.unsavedChanges()).length;
  }

  protected fieldError(index: number): boolean {
    const entry = this.initial()[index];
    return this.serverErrors().has(entryKey(entry)) || this.serverErrors().has(entry.schema.path)
      || this.fieldErrorRows(index).length > 0;
  }

  /** Table rows (1-based) named by the last refusal, e.g. `weight_bands[1].price` (P14C-015). */
  protected fieldErrorRows(index: number): number[] {
    const entry = this.initial()[index];
    const rows = new Set<number>();
    for (const key of this.serverErrors()) {
      for (const prefix of [`${entryKey(entry)}[`, `${entry.schema.path}[`]) {
        const match = key.startsWith(prefix) ? /^(\d+)\]/.exec(key.slice(prefix.length)) : null;
        if (match) rows.add(Number(match[1]) + 1);
      }
    }
    return [...rows].sort((a, b) => a - b);
  }

  protected advancedInvalid(indexes: readonly number[]): boolean {
    return indexes.some((index) => this.fieldError(index) || this.fields.entries[index]?.().invalid());
  }

  protected discard(): void {
    this.fields().reset({ entries: this.initial() });
    this.error.set('');
    this.message.set('');
    this.serverErrors.set(new Set());
  }

  protected async save(): Promise<void> {
    if (!this.canWrite() || this.saving() || this.invalidReason() || !this.changeCount()) return;
    const selected = this.selected();
    const updates: ConfigValueUpdateDto[] = this.changed().map((entry) => ({
      module_id: entry.moduleId, path: entry.schema.path, inherit: entry.reset,
      ...(entry.reset ? {} : { value: settingsPayload(entry) }),
    }));
    this.saving.set(true);
    this.error.set('');
    this.message.set('');
    this.serverErrors.set(new Set());
    try {
      const result = await firstValueFrom(this.api.updateAdminConfigValues({
        scope_type: selected.scopeType, scope_id: selected.scopeId ?? undefined, updates,
      }));
      this.values.set(result);
      this.kulamail()?.refresh();
      for (const panel of this.pickupStatuses()) panel.refresh();
      for (const panel of this.labelStatuses()) panel.refresh();
      this.message.set(`Réglages enregistrés · ${selected.label}`);
    } catch (error) {
      if (error instanceof HttpErrorResponse && error.status === 422) {
        const fields = error.error?.errors;
        if (fields && typeof fields === 'object') this.serverErrors.set(new Set(Object.keys(fields)));
        const shops = adminProblemCode(error) === 'kulamail_not_ready' ? Object.values(fields ?? {}).flat().join(', ') : '';
        this.error.set((shops ? `Boutiques concernées : ${shops}. ` : '') + translateAdminApiError(error, 'Certains réglages ont été refusés. Vérifiez les valeurs saisies, notamment les bornes, les pays et les méthodes de livraison.'));
      } else {
        this.error.set('Impossible d’enregistrer les réglages. Réessayez.');
      }
    } finally {
      this.saving.set(false);
    }
  }
}

import { Component, computed, inject, input, linkedSignal, signal } from '@angular/core';
import { disabled, FormField, form, required } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatSnackBar } from '@angular/material/snack-bar';
import { type AdminCategoryTreeNodeDto, type AdminScopeStoreDto, GelyanAPIService, getAdminCategoryTreeResource } from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { AdminAuthService } from '../core/admin-auth.service';
import { AdminScopeService } from '../core/admin-scope.service';
import { ConfirmActionService } from '../core/confirm-action.service';
import { AdminAlertComponent } from '../ui/admin-alert.component';

function categoryChoices(nodes: readonly AdminCategoryTreeNodeDto[], prefix = ''): { id: string; label: string }[] {
  return nodes.flatMap(({ id, name, children }) => {
    const label = prefix ? `${prefix} / ${name}` : name;
    return [{ id, label }, ...categoryChoices(children, label)];
  });
}

@Component({
  selector: 'gelyan-store-root-settings',
  imports: [AdminAlertComponent, FormField, MatButtonModule, MatFormFieldModule, MatInputModule],
  template: `
    @if (store(); as current) {
      <section class="rounded-lg border border-line bg-surface p-4" [attr.aria-labelledby]="'root-category-' + current.id">
        <h4 [id]="'root-category-' + current.id" class="font-semibold">Catégorie racine</h4>
        <p class="mb-3 text-sm text-text-muted">{{ current.name }} · Point de départ de l’arborescence de la boutique.</p>
        @if (error() || tree.error()) {
          <gelyan-admin-alert family="danger" class="mb-3">{{ error() || 'Impossible de charger les catégories.' }}</gelyan-admin-alert>
        }
        @if (!canEdit()) {
          <p class="mb-2 text-sm text-text-muted">Votre rôle permet uniquement de consulter ce réglage.</p>
        }
        <form class="flex flex-wrap items-start gap-3" (submit)="save($event)">
          <mat-form-field appearance="outline" class="min-w-0 grow sm:max-w-96">
            <mat-label>Racine de la boutique</mat-label>
            <select matNativeControl [formField]="fields.id">
              <option value="">Choisissez une catégorie</option>
              @for (option of choices(); track option.id) { <option [value]="option.id">{{ option.label }}</option> }
            </select>
          </mat-form-field>
          @if (canEdit()) {
            <button matButton="outlined" type="submit" [disabled]="saving() || !model().id || model().id === current.root_category_id">Enregistrer la racine</button>
          }
        </form>
      </section>
    }
  `,
})
export class StoreRootSettingsComponent {
  private readonly scope = inject(AdminScopeService);
  private readonly api = inject(GelyanAPIService);
  private readonly confirm = inject(ConfirmActionService);
  private readonly snack = inject(MatSnackBar);
  protected readonly canEdit = inject(AdminAuthService).canWriteConfig;
  readonly store = input.required<AdminScopeStoreDto>();
  protected readonly saving = signal(false);
  protected readonly error = signal('');
  private readonly rootId = computed(() => this.store().root_category_id ?? '');
  protected readonly model = linkedSignal(() => ({ id: this.rootId() }));
  protected readonly fields = form(this.model, (path) => {
    required(path.id);
    disabled(path.id, () => !this.canEdit() || this.saving());
  });
  private readonly storeId = computed(() => this.store()?.id);
  protected readonly tree = getAdminCategoryTreeResource(computed(() => {
    const storeId = this.storeId();
    return storeId ? { store_id: storeId, include_all: true } : undefined;
  }));
  protected readonly choices = computed(() => categoryChoices(this.tree.hasValue() ? this.tree.value().roots : []));

  unsavedChanges(): boolean {
    return this.canEdit() && !!this.model().id && this.model().id !== this.store().root_category_id;
  }

  protected async save(event: Event): Promise<void> {
    event.preventDefault();
    const store = this.store();
    const option = this.choices().find(({ id }) => id === this.model().id);
    if (!store || !option || option.id === store.root_category_id || this.saving() || !this.canEdit()) return;
    if (!await this.confirm.confirm({
      title: `Définir « ${option.label} » comme racine ?`,
      message: 'Cette opération modifie l’arborescence et certaines adresses publiques de la boutique.',
      confirmLabel: 'Définir comme racine',
    })) return;
    this.saving.set(true);
    this.error.set('');
    try {
      await firstValueFrom(this.api.setAdminStoreRootCategory(store.id, { root_category_id: option.id }));
      await this.scope.loadScopes(true);
      this.snack.open('Catégorie racine enregistrée.', undefined, { duration: 4500 });
    } catch {
      this.error.set("Impossible d’enregistrer la catégorie racine.");
    } finally {
      this.saving.set(false);
    }
  }
}

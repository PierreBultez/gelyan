import { CdkDrag, CdkDragHandle, CdkDropList, type CdkDragDrop, moveItemInArray } from '@angular/cdk/drag-drop';
import { Component, computed, effect, inject, input, linkedSignal, output, signal, untracked } from '@angular/core';
import { FormField, form } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatDialog } from '@angular/material/dialog';
import { MatDividerModule } from '@angular/material/divider';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatMenuModule } from '@angular/material/menu';
import { MatSnackBar } from '@angular/material/snack-bar';
import { RouterLink } from '@angular/router';
import {
  type AdminAttributeDefinitionDto,
  type AdminProductDetailDto,
  type AdminProductVariantSummaryDto,
  type AdminVariantAxisDto,
  GelyanAPIService,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { translateAdminApiError } from '../../core/admin-error';
import {
  frenchCatalogLabel,
  productStatusLabel,
  swatchDisplayModeLabel,
} from '../../core/admin-status-labels';
import { ConfirmActionService } from '../../core/confirm-action.service';
import { AdminAlertComponent } from '../../ui/admin-alert.component';
import { AdminIconComponent } from '../../ui/admin-icon.component';
import { AdminStatusBadgeComponent } from '../../ui/admin-status-badge.component';
import { AttachVariantDialogComponent, type AttachVariantDialogData } from './attach-variant-dialog.component';

const PAGE_SIZE = 10;

@Component({
  selector: 'gelyan-product-variants-section',
  imports: [
    AdminAlertComponent, AdminIconComponent, AdminStatusBadgeComponent,
    CdkDrag, CdkDragHandle, CdkDropList, FormField,
    MatButtonModule, MatDividerModule, MatFormFieldModule, MatInputModule, MatMenuModule, RouterLink,
  ],
  template: `
    <div class="space-y-4">
      <div class="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h2 id="variants-title" class="m-0! text-base font-semibold">Variantes ({{ variants().length }})</h2>
          @if (axes().length) {
            <p class="mt-1 text-sm text-text-muted">
              Axes : {{ axesSummary() }}
              @if (axes().length > 1) {
                · <button type="button" class="text-link underline" (click)="toggleAxisOrder()">
                  {{ editingAxes() ? "Fermer l'ordre des axes" : "Modifier l'ordre" }}
                </button>
              }
            </p>
          }
        </div>
        <div class="flex flex-wrap gap-2">
          <button matButton="outlined" type="button" [disabled]="busy() || !axes().length" (click)="openAttachDialog()">
            <gelyan-admin-icon name="link" [size]="16" class="mr-1" />
            Associer un produit existant
          </button>
          <a matButton="filled" [routerLink]="['/products', product().id, 'variants', 'wizard']">
            <gelyan-admin-icon name="plus" [size]="16" class="mr-1" />
            {{ variants().length ? 'Ajouter des variantes' : 'Créer des variantes' }}
          </a>
        </div>
      </div>

      @if (error(); as message) {
        <gelyan-admin-alert family="danger">{{ message }}</gelyan-admin-alert>
      }

      @if (editingAxes() && axes().length > 1) {
        <div class="space-y-3 rounded-lg border border-line bg-surface-2 p-3">
          <p class="text-sm font-semibold">Ordre d'affichage des axes en boutique</p>
          <p aria-live="polite" class="sr-only">{{ axisAnnouncement() }}</p>
          <ul cdkDropList [cdkDropListData]="axisOrder()" (cdkDropListDropped)="dropAxis($event)" class="grid gap-2">
            @for (axis of axisOrder(); track axis.attribute_id; let idx = $index) {
              <li cdkDrag [cdkDragDisabled]="busy()" class="flex items-center justify-between gap-2 rounded-md border border-line bg-surface px-3 py-2">
                <div class="flex items-center gap-2">
                  <span cdkDragHandle class="cursor-grab text-text-muted" aria-hidden="true">⋮⋮</span>
                  <span class="rounded-full bg-neutral-surface px-2 py-0.5 text-xs font-medium text-neutral-ink">{{ idx + 1 }}</span>
                  <span class="font-medium">{{ axisName(axis) }}</span>
                  <span class="text-xs text-text-muted">({{ displayModeLabel(axis.display_mode) }})</span>
                </div>
                <div class="flex gap-1">
                  <button matIconButton type="button" [disabled]="busy() || idx === 0"
                    [attr.aria-label]="'Monter ' + axisName(axis)" (click)="moveAxis(idx, idx - 1)">
                    <gelyan-admin-icon name="arrow-up" [size]="16" />
                  </button>
                  <button matIconButton type="button" [disabled]="busy() || idx === axisOrder().length - 1"
                    [attr.aria-label]="'Descendre ' + axisName(axis)" (click)="moveAxis(idx, idx + 1)">
                    <gelyan-admin-icon name="arrow-down" [size]="16" />
                  </button>
                </div>
              </li>
            }
          </ul>
          <div class="flex justify-end gap-2">
            <button matButton type="button" [disabled]="busy()" (click)="cancelAxisOrder()">Annuler</button>
            <button matButton="filled" type="button" [disabled]="busy()" (click)="saveAxisOrder()">Enregistrer l'ordre</button>
          </div>
        </div>
      }

      @if (!variants().length) {
        <div class="rounded-lg border border-dashed border-control bg-surface-2 p-6 text-center">
          <p class="font-semibold">Aucune variante associée à ce produit</p>
          <p class="mt-1 text-sm text-text-muted">
            Créez des variantes en quelques étapes (axes, valeurs, prix et stock) ou associez un produit simple/virtuel existant.
          </p>
          <div class="mt-4 flex flex-wrap justify-center gap-2">
            <a matButton="filled" [routerLink]="['/products', product().id, 'variants', 'wizard']">Créer des variantes</a>
            @if (axes().length) {
              <button matButton="outlined" type="button" (click)="openAttachDialog()">Associer un produit existant</button>
            }
          </div>
        </div>
      } @else {
        <div class="flex flex-wrap items-center gap-2">
          <mat-form-field appearance="outline" subscriptSizing="dynamic" class="min-w-44 grow sm:max-w-64">
            <mat-label>Rechercher un SKU</mat-label>
            <gelyan-admin-icon name="search" matPrefix class="ml-3" />
            <input matInput type="search" [formField]="filterForm.q" placeholder="SKU ou nom" />
          </mat-form-field>

          @for (axis of axes(); track axis.attribute_id) {
            <mat-form-field appearance="outline" subscriptSizing="dynamic" class="w-40">
              <mat-label>{{ axisName(axis) }}</mat-label>
              <select matNativeControl [value]="axisFilter(axis.attribute_code)"
                (change)="setAxisFilter(axis.attribute_code, $any($event.target).value)">
                <option value="">Toutes</option>
                @for (opt of axisOptionsInVariants(axis.attribute_code); track opt.code) {
                  <option [value]="opt.code">{{ opt.label }}</option>
                }
              </select>
            </mat-form-field>
          }

          <mat-form-field appearance="outline" subscriptSizing="dynamic" class="w-40">
            <mat-label>Stock</mat-label>
            <select matNativeControl [formField]="filterForm.stock">
              <option value="all">Tout le stock</option>
              <option value="in">En stock</option>
              <option value="out">En rupture ({{ outOfStockCount() }})</option>
            </select>
          </mat-form-field>
        </div>

        <div class="overflow-x-auto rounded-lg border border-line" tabindex="0" role="region" aria-label="Tableau des variantes">
          <table class="w-full min-w-[40rem] text-left text-sm" aria-label="Variantes du produit">
            <thead class="border-b border-line bg-surface-2">
              <tr>
                <th scope="col" class="px-3 py-2.5 font-semibold">Variante</th>
                <th scope="col" class="px-3 py-2.5 font-semibold">Combinaison</th>
                <th scope="col" class="px-3 py-2.5 text-right font-semibold">Prix</th>
                <th scope="col" class="px-3 py-2.5 text-right font-semibold">Stock</th>
                <th scope="col" class="px-3 py-2.5 font-semibold">Statut</th>
                <th scope="col" class="px-3 py-2.5"><span class="sr-only">Actions</span></th>
              </tr>
            </thead>
            <tbody class="divide-y divide-line">
              @for (variant of pagedVariants(); track variant.id) {
                <tr>
                  <td class="px-3 py-2.5">
                    <div class="flex items-center gap-2.5">
                      @if (variant.thumbnail_url) {
                        <img [src]="variant.thumbnail_url" alt="" width="36" height="36" class="size-9 shrink-0 rounded border border-line object-cover" />
                      } @else {
                        <span class="grid size-9 shrink-0 place-items-center rounded bg-surface-2 text-text-muted">
                          <gelyan-admin-icon name="products" [size]="16" />
                        </span>
                      }
                      <div class="min-w-0">
                        <a [routerLink]="['/products', variant.id]" class="font-mono text-xs font-semibold text-link hover:underline">
                          {{ variant.sku }}
                        </a>
                        <p class="truncate text-xs text-text-muted">{{ variant.name }}</p>
                      </div>
                    </div>
                  </td>
                  <td class="px-3 py-2.5">
                    <div class="flex flex-wrap items-center gap-1.5">
                      @for (axis of axes(); track axis.attribute_id) {
                        @let chip = optionDisplay(axis.attribute_code, variant.option_values[axis.attribute_code]);
                        @if (chip) {
                          <span class="inline-flex items-center gap-1 rounded bg-surface-2 px-2 py-0.5 text-xs">
                            @if (chip.imageUrl) {
                              <img [src]="chip.imageUrl" alt="" class="size-4 rounded border border-control object-cover" />
                            } @else if (chip.color) {
                              <span class="size-4 rounded border border-control" [style.background-color]="chip.color" aria-hidden="true"></span>
                            }
                            <span>{{ chip.label }}</span>
                          </span>
                        }
                      }
                    </div>
                  </td>
                  <td class="px-3 py-2.5 text-right whitespace-nowrap tabular-nums">
                    @if (variant.price_display) {
                      <span class="font-semibold">{{ variant.price_display }}</span>
                      @if (variant.is_on_sale) {
                        <span class="ml-1"><gelyan-admin-status-badge family="info" label="Promo" /></span>
                      }
                    } @else {
                      <span class="text-text-muted">—</span>
                    }
                  </td>
                  <td class="px-3 py-2.5 text-right whitespace-nowrap tabular-nums">
                    @if (!variant.manage_stock) {
                      <span class="text-text-muted">Non suivi</span>
                    } @else if (!variant.in_stock) {
                      <gelyan-admin-status-badge family="danger" label="Rupture" />
                    } @else {
                      <span>{{ variant.available_qty ?? '0' }} disponible(s)</span>
                    }
                  </td>
                  <td class="px-3 py-2.5">
                    @let st = statusLabel(variant.status);
                    <gelyan-admin-status-badge [family]="st.family" [label]="st.label" />
                  </td>
                  <td class="px-3 py-2.5 text-right">
                    <button matIconButton type="button" [disabled]="busy()"
                      [attr.aria-label]="'Actions pour ' + variant.sku" [matMenuTriggerFor]="variantMenu">⋯</button>
                    <mat-menu #variantMenu="matMenu">
                      <a mat-menu-item [routerLink]="['/products', variant.id]">Modifier la variante</a>
                      <button mat-menu-item type="button" (click)="dissociate(variant)">Dissocier…</button>
                      <mat-divider />
                      @if (variant.status === 'draft') {
                        <button mat-menu-item type="button" class="text-danger-ink!" (click)="deleteDraft(variant)">Supprimer le brouillon…</button>
                      } @else if (variant.status !== 'archived') {
                        <button mat-menu-item type="button" class="text-danger-ink!" (click)="archiveVariant(variant)">Archiver…</button>
                      }
                    </mat-menu>
                  </td>
                </tr>
              } @empty {
                <tr>
                  <td colspan="6" class="px-3 py-6 text-center text-text-muted">
                    Aucune variante ne correspond aux filtres sélectionnés.
                  </td>
                </tr>
              }
            </tbody>
          </table>
        </div>

        <div class="flex flex-wrap items-center justify-between gap-2 text-xs text-text-muted">
          <span>
            Variantes {{ pageStart() }} à {{ pageEnd() }} sur {{ filteredVariants().length }}
            · {{ activeCount() }} en ligne, {{ draftCount() }} brouillon(s), {{ outOfStockCount() }} en rupture
          </span>
          @if (totalPages() > 1) {
            <div class="flex gap-2">
              <button matButton="outlined" type="button" [disabled]="currentPage() === 0" (click)="page.set(currentPage() - 1)">Précédent</button>
              <button matButton="outlined" type="button" [disabled]="currentPage() >= totalPages() - 1" (click)="page.set(currentPage() + 1)">Suivant</button>
            </div>
          }
        </div>
      }
    </div>
  `,
})
export class ProductVariantsSectionComponent {
  readonly product = input.required<AdminProductDetailDto>();
  readonly allAttributes = input.required<readonly AdminAttributeDefinitionDto[]>();
  readonly attributeSetName = input('');
  readonly changed = output<void>();

  private readonly api = inject(GelyanAPIService);
  private readonly dialog = inject(MatDialog);
  private readonly confirm = inject(ConfirmActionService);
  private readonly snack = inject(MatSnackBar);

  protected readonly statusLabel = productStatusLabel;
  protected readonly displayModeLabel = swatchDisplayModeLabel;
  protected readonly busy = signal(false);
  protected readonly error = signal('');
  protected readonly editingAxes = signal(false);
  protected readonly axisAnnouncement = signal('');
  protected readonly page = signal(0);

  protected readonly filterModel = signal({ q: '', stock: 'all' as 'all' | 'in' | 'out' });
  protected readonly filterForm = form(this.filterModel);
  private readonly axisFilters = signal<Readonly<Record<string, string>>>({});

  protected readonly axes = computed(() =>
    [...(this.product().variant_axes ?? [])].sort((a, b) => a.position - b.position),
  );
  protected readonly axisOrder = linkedSignal(() => [...this.axes()]);
  protected readonly variants = computed(() => this.product().variants ?? []);

  private readonly attributesByCode = computed(() =>
    new Map(this.allAttributes().map((attr) => [attr.code, attr])),
  );

  protected readonly axesSummary = computed(() =>
    this.axes()
      .map((axis) => `${this.axisName(axis)} (${this.displayModeLabel(axis.display_mode).toLowerCase()})`)
      .join(' puis '),
  );

  protected readonly activeCount = computed(() => this.variants().filter((v) => v.status === 'active').length);
  protected readonly draftCount = computed(() => this.variants().filter((v) => v.status === 'draft').length);
  protected readonly outOfStockCount = computed(() => this.variants().filter((v) => v.manage_stock && !v.in_stock).length);

  protected readonly filteredVariants = computed(() => {
    const q = this.filterModel().q.trim().toLowerCase();
    const stock = this.filterModel().stock;
    const perAxis = this.axisFilters();
    return this.variants().filter((variant) => {
      if (q && !variant.sku.toLowerCase().includes(q) && !variant.name.toLowerCase().includes(q)) return false;
      if (stock === 'in' && !variant.in_stock) return false;
      if (stock === 'out' && (!variant.manage_stock || variant.in_stock)) return false;
      for (const [axisCode, optionCode] of Object.entries(perAxis)) {
        if (optionCode && variant.option_values[axisCode] !== optionCode) return false;
      }
      return true;
    });
  });

  protected readonly totalPages = computed(() => Math.max(1, Math.ceil(this.filteredVariants().length / PAGE_SIZE)));
  protected readonly currentPage = computed(() => Math.min(this.page(), this.totalPages() - 1));
  protected readonly pagedVariants = computed(() => {
    const start = this.currentPage() * PAGE_SIZE;
    return this.filteredVariants().slice(start, start + PAGE_SIZE);
  });
  protected readonly pageStart = computed(() =>
    this.filteredVariants().length ? this.currentPage() * PAGE_SIZE + 1 : 0,
  );
  protected readonly pageEnd = computed(() =>
    Math.min((this.currentPage() + 1) * PAGE_SIZE, this.filteredVariants().length),
  );

  constructor() {
    effect(() => {
      this.filterModel();
      untracked(() => this.page.set(0));
    });
  }

  protected axisName(axis: AdminVariantAxisDto): string {
    return frenchCatalogLabel(axis.label_i18n, axis.attribute_code);
  }

  protected axisFilter(code: string): string {
    return this.axisFilters()[code] ?? '';
  }

  protected setAxisFilter(code: string, value: string): void {
    this.page.set(0);
    this.axisFilters.update((current) => ({ ...current, [code]: value }));
  }

  protected axisOptionsInVariants(axisCode: string): { code: string; label: string }[] {
    const codes = new Set<string>();
    for (const variant of this.variants()) {
      const value = variant.option_values[axisCode];
      if (value) codes.add(value);
    }
    const attr = this.attributesByCode().get(axisCode);
    const ordered = (attr?.options ?? [])
      .filter((opt) => codes.has(opt.code))
      .map((opt) => ({ code: opt.code, label: frenchCatalogLabel(opt.label_i18n, opt.code) }));
    const seen = new Set(ordered.map((o) => o.code));
    for (const code of codes) {
      if (!seen.has(code)) ordered.push({ code, label: code });
    }
    return ordered;
  }

  protected optionDisplay(
    attributeCode: string,
    optionCode: string | undefined,
  ): { label: string; color: string | null; imageUrl: string | null } | null {
    if (!optionCode) return null;
    const attr = this.attributesByCode().get(attributeCode);
    const option = attr?.options.find((opt) => opt.code === optionCode);
    if (!option) return { label: optionCode, color: null, imageUrl: null };
    return {
      label: frenchCatalogLabel(option.label_i18n, option.code),
      color: option.swatch_type === 'color' && /^#[\da-f]{6}$/i.test(option.swatch_value ?? '')
        ? option.swatch_value ?? null
        : null,
      imageUrl: option.swatch_type === 'image' ? option.swatch_image_url ?? null : null,
    };
  }

  protected toggleAxisOrder(): void {
    this.axisOrder.set([...this.axes()]);
    this.editingAxes.update((open) => !open);
  }

  protected cancelAxisOrder(): void {
    this.axisOrder.set([...this.axes()]);
    this.editingAxes.set(false);
  }

  protected dropAxis(event: CdkDragDrop<AdminVariantAxisDto[]>): void {
    this.moveAxis(event.previousIndex, event.currentIndex);
  }

  protected moveAxis(from: number, to: number): void {
    const list = [...this.axisOrder()];
    if (from === to || to < 0 || to >= list.length) return;
    moveItemInArray(list, from, to);
    this.axisOrder.set(list);
    this.axisAnnouncement.set(`Axe « ${this.axisName(list[to])} » déplacé en position ${to + 1} sur ${list.length}.`);
  }

  protected async saveAxisOrder(): Promise<void> {
    if (this.busy()) return;
    this.busy.set(true);
    this.error.set('');
    try {
      await firstValueFrom(
        this.api.setAdminProductVariantAxes(this.product().id, {
          axes: this.axisOrder().map((axis, index) => ({
            attribute_id: axis.attribute_id,
            position: index,
          })),
        }),
      );
      this.editingAxes.set(false);
      this.snack.open('Ordre des axes enregistré.', undefined, { duration: 4000 });
      this.changed.emit();
    } catch (err) {
      this.error.set(translateAdminApiError(err, "Impossible d'enregistrer l'ordre des axes."));
    } finally {
      this.busy.set(false);
    }
  }

  protected openAttachDialog(): void {
    const ref = this.dialog.open<AttachVariantDialogComponent, AttachVariantDialogData, boolean>(
      AttachVariantDialogComponent,
      {
        width: 'min(95vw, 45rem)',
        data: {
          productId: this.product().id,
          productName: this.product().translations[0]?.name ?? this.product().sku,
          attributeSetName: this.attributeSetName() || 'actuel',
          axes: this.axes(),
          allAttributes: this.allAttributes(),
        },
      },
    );
    ref.afterClosed().subscribe((attached) => {
      if (attached) {
        this.snack.open('Variantes associées au produit.', undefined, { duration: 4000 });
        this.changed.emit();
      }
    });
  }

  protected async dissociate(variant: AdminProductVariantSummaryDto): Promise<void> {
    if (this.busy()) return;
    const confirmed = await this.confirm.confirm({
      title: `Dissocier « ${variant.sku} » ?`,
      message: `La variante restera enregistrée comme produit ${variant.product_type === 'virtual' ? 'virtuel' : 'simple'} indépendant et son historique de commandes sera conservé.`,
      confirmLabel: 'Dissocier',
    });
    if (!confirmed) return;
    this.busy.set(true);
    this.error.set('');
    try {
      await firstValueFrom(this.api.detachAdminProductVariant(this.product().id, variant.id));
      this.snack.open(`Variante « ${variant.sku} » dissociée.`, undefined, { duration: 4000 });
      this.changed.emit();
    } catch (err) {
      this.error.set(translateAdminApiError(err, 'Impossible de dissocier cette variante.'));
    } finally {
      this.busy.set(false);
    }
  }

  protected async archiveVariant(variant: AdminProductVariantSummaryDto): Promise<void> {
    if (this.busy()) return;
    const confirmed = await this.confirm.confirm({
      title: `Archiver « ${variant.sku} » ?`,
      message: 'La variante disparaît de la boutique tout en conservant son historique de commandes.',
      confirmLabel: 'Archiver',
    });
    if (!confirmed) return;
    this.busy.set(true);
    this.error.set('');
    try {
      await firstValueFrom(this.api.archiveAdminProduct(variant.id));
      this.snack.open(`Variante « ${variant.sku} » archivée.`, undefined, { duration: 4000 });
      this.changed.emit();
    } catch (err) {
      this.error.set(translateAdminApiError(err, "Impossible d'archiver cette variante."));
    } finally {
      this.busy.set(false);
    }
  }

  protected async deleteDraft(variant: AdminProductVariantSummaryDto): Promise<void> {
    if (this.busy()) return;
    const confirmed = await this.confirm.confirm({
      title: `Supprimer le brouillon « ${variant.sku} » ?`,
      message: 'Le brouillon, ses prix et son stock seront supprimés définitivement (le SKU sera libéré).',
      confirmLabel: 'Supprimer définitivement',
      destructive: true,
    });
    if (!confirmed) return;
    this.busy.set(true);
    this.error.set('');
    try {
      await firstValueFrom(this.api.deleteAdminDraftProduct(variant.id));
      this.snack.open(`Brouillon « ${variant.sku} » supprimé.`, undefined, { duration: 4000 });
      this.changed.emit();
    } catch (err) {
      this.error.set(translateAdminApiError(err, 'Impossible de supprimer ce brouillon.'));
    } finally {
      this.busy.set(false);
    }
  }
}

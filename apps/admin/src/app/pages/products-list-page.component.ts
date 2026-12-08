import { NgOptimizedImage } from '@angular/common';
import { SelectionModel } from '@angular/cdk/collections';
import { Component, computed, effect, inject, linkedSignal, signal, untracked } from '@angular/core';
import { takeUntilDestroyed, toObservable, toSignal } from '@angular/core/rxjs-interop';
import { FormField, form, maxLength } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatCheckboxModule } from '@angular/material/checkbox';
import { MatChipsModule } from '@angular/material/chips';
import { MatDividerModule } from '@angular/material/divider';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatMenuModule } from '@angular/material/menu';
import { MatPaginatorIntl, MatPaginatorModule, type PageEvent } from '@angular/material/paginator';
import { MatSlideToggleModule } from '@angular/material/slide-toggle';
import { MatTableModule } from '@angular/material/table';
import { MatTabsModule } from '@angular/material/tabs';
import { ActivatedRoute, type Params, Router, RouterLink } from '@angular/router';
import { type AdminTableColumnExtension, flattenAdminExtensions, TABLE_EXTRA_COLUMNS } from '@gelyan/admin-sdk';
import {
  type AdminCategoryTreeNodeDto,
  type AdminProductStockStateDto,
  type AdminProductSummaryDto,
  type AdminProductViewDto,
  type ProductCompletenessIssueDto,
  type ProductTypeDto,
  GelyanAPIService,
  type GetAdminProductViewCountsParams,
  getAdminCategoryTreeResource,
  getAdminProductViewCountsResource,
  listAdminProductsResource,
} from '@gelyan/sdk-angular';
import { debounceTime, firstValueFrom } from 'rxjs';

import { formatAdminDate } from '../core/admin-dates';
import { AdminScopeService } from '../core/admin-scope.service';
import {
  COMPLETENESS_LABELS,
  PRODUCT_TYPE_LABELS,
  productStatusLabel,
  productTypeLabel,
  STOCK_STATE_LABELS,
} from '../core/admin-status-labels';
import { ConfirmActionService } from '../core/confirm-action.service';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminIconComponent } from '../ui/admin-icon.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';

const VIEWS = [
  { id: 'all', label: 'Tous' },
  { id: 'active', label: 'En ligne' },
  { id: 'draft', label: 'Brouillons' },
  { id: 'archived', label: 'Archivés' },
  { id: 'needs_completion', label: 'À compléter' },
] as const;

const STOCK_OPTIONS = Object.entries(STOCK_STATE_LABELS) as [AdminProductStockStateDto, (typeof STOCK_STATE_LABELS)[AdminProductStockStateDto]][];
const TYPE_OPTIONS = Object.entries(PRODUCT_TYPE_LABELS) as [ProductTypeDto, (typeof PRODUCT_TYPE_LABELS)[ProductTypeDto]][];
const PAGE_SIZES = [25, 50, 100];
const CLEARED_FILTERS = {
  q: null, category_id: null, stock_state: null, on_sale: null, product_type: null, include_variants: null,
};

function productPaginator(): MatPaginatorIntl {
  const intl = new MatPaginatorIntl();
  intl.itemsPerPageLabel = 'Produits par page';
  intl.previousPageLabel = 'Précédent';
  intl.nextPageLabel = 'Suivant';
  intl.getRangeLabel = (page, size, total) =>
    total && size ? `${page * size + 1}–${Math.min((page + 1) * size, total)} sur ${total}` : `0 sur ${total}`;
  return intl;
}

function categoryOptions(nodes: readonly AdminCategoryTreeNodeDto[], path = ''): { id: string; label: string }[] {
  return nodes.flatMap((node) => {
    const label = path ? `${path} / ${node.name}` : node.name;
    return [{ id: node.id, label }, ...categoryOptions(node.children, label)];
  });
}

@Component({
  selector: 'gelyan-admin-products-list',
  imports: [NgOptimizedImage,
    AdminAlertComponent, AdminIconComponent, AdminStatusBadgeComponent, FormField, MatButtonModule,
    MatCheckboxModule, MatChipsModule, MatDividerModule, MatFormFieldModule, MatInputModule,
    MatMenuModule, MatPaginatorModule, MatSlideToggleModule, MatTableModule, MatTabsModule, RouterLink,
  ],
  providers: [{ provide: MatPaginatorIntl, useFactory: productPaginator }],
  templateUrl: './products-list-page.component.html',
  styles: `
    table { min-width: 53rem; }
    .mat-mdc-header-row { background: var(--color-surface-2); }
    .mat-mdc-header-cell, .mat-mdc-cell { border-bottom-color: var(--color-line); padding-inline: .75rem; }
    .mat-mdc-paginator { background: transparent; }
  `,
})
export class ProductsListPageComponent {
  private readonly api = inject(GelyanAPIService);
  private readonly confirmAction = inject(ConfirmActionService);
  private readonly route = inject(ActivatedRoute);
  private readonly router = inject(Router);
  private readonly scope = inject(AdminScopeService);
  private readonly query = toSignal(this.route.queryParamMap, { initialValue: this.route.snapshot.queryParamMap });

  protected readonly views = VIEWS;
  protected readonly pageSizes = PAGE_SIZES;
  protected readonly stockOptions = STOCK_OPTIONS;
  protected readonly stockLabels = STOCK_STATE_LABELS;
  protected readonly typeOptions = TYPE_OPTIONS;
  protected readonly typeLabels = PRODUCT_TYPE_LABELS;
  protected readonly typeLabel = productTypeLabel;
  protected completenessLabel(issue: ProductCompletenessIssueDto): string {
    return COMPLETENESS_LABELS[issue];
  }
  protected readonly statusLabel = productStatusLabel;
  protected readonly displayDate = formatAdminDate;

  protected readonly view = computed(() => VIEWS.find(({ id }) => id === this.query().get('view'))?.id ?? 'all');
  protected readonly includeVariants = computed(() => this.query().get('include_variants') !== 'false');
  protected readonly filters = computed<GetAdminProductViewCountsParams>(() => {
    const query = this.query();
    const q = query.get('q')?.trim().slice(0, 100);
    const categoryId = query.get('category_id');
    const stockState = STOCK_OPTIONS.find(([key]) => key === query.get('stock_state'))?.[0];
    const productType = TYPE_OPTIONS.find(([key]) => key === query.get('product_type'))?.[0];
    return {
      ...(q && { q }),
      ...(categoryId && { category_id: categoryId }),
      ...(stockState && { stock_state: stockState }),
      ...(productType && { product_type: productType }),
      ...(query.get('include_variants') === 'false' && { include_variants: false }),
      ...(query.get('on_sale') === 'true' && { on_sale: true }),
    };
  }, { equal: (a, b) => JSON.stringify(a) === JSON.stringify(b) });
  protected readonly hasFilters = computed(() => Object.keys(this.filters()).length > 0);
  protected readonly limit = computed(() => PAGE_SIZES.find((size) => size === Number(this.query().get('limit'))) ?? 25);
  protected readonly pageIndex = computed(() => {
    const offset = Number(this.query().get('offset'));
    return Number.isSafeInteger(offset) && offset > 0 ? Math.floor(offset / this.limit()) : 0;
  });
  private readonly listParams = computed(() => ({
    ...this.filters(),
    view: this.view(),
    limit: this.limit(),
    offset: this.pageIndex() * this.limit(),
  }));
  protected readonly productsResource = listAdminProductsResource(this.listParams);
  private readonly countsResource = getAdminProductViewCountsResource(this.filters);
  protected readonly rows = computed(() => this.productsResource.hasValue() ? this.productsResource.value().items : []);
  protected readonly total = computed(() => this.productsResource.hasValue() ? this.productsResource.value().total : 0);
  protected readonly counts = computed(() => this.countsResource.hasValue() ? this.countsResource.value() : null);
  private readonly categoryParams = computed(() => {
    const store = this.scope.workingStore();
    return store ? { store_id: store.id } : undefined;
  });
  private readonly categoryTree = getAdminCategoryTreeResource(this.categoryParams);
  protected readonly categories = computed(() => categoryOptions(this.categoryTree.hasValue() ? this.categoryTree.value().roots : []));
  protected readonly categoryLabel = computed(() => this.categories().find(({ id }) => id === this.filters().category_id)?.label ?? 'Catégorie sélectionnée');
  private readonly querySearch = computed(() => this.filters().q ?? '');
  private readonly searchModel = linkedSignal(() => ({ q: this.querySearch() }));
  protected readonly searchForm = form(this.searchModel, (path) => maxLength(path.q, 100));
  protected readonly busy = signal(false);
  protected readonly statusMessage = signal<string | null>(null);
  protected readonly errorMessage = signal<string | null>(null);

  protected readonly extraColumns = flattenAdminExtensions(
    inject(TABLE_EXTRA_COLUMNS, { optional: true }) as readonly (readonly AdminTableColumnExtension[])[] | null,
  ).filter((column) => column.table === 'products');
  protected readonly displayedColumns = [
    'selection', 'product', 'status', 'category', 'price', 'stock',
    ...this.extraColumns.map(({ columnId }) => columnId), 'actions',
  ];

  protected readonly selection = new SelectionModel<string>(true);
  private readonly selectionChange = toSignal(this.selection.changed);
  protected readonly selectedIds = computed(() => {
    this.selectionChange();
    return new Set(this.selection.selected);
  });
  protected readonly allSelected = computed(() => this.rows().length > 0 && this.rows().every(({ id }) => this.selectedIds().has(id)));

  constructor() {
    toObservable(this.searchModel).pipe(debounceTime(300), takeUntilDestroyed()).subscribe(({ q }) => {
      const term = q.trim();
      if (term !== this.querySearch()) this.changeFilter({ q: term || null });
    });
    effect(() => {
      this.listParams();
      untracked(() => this.selection.clear());
    });
    effect(() => {
      if (this.productsResource.status() !== 'resolved' || this.pageIndex() === 0) return;
      const lastPage = Math.max(0, Math.ceil(this.total() / this.limit()) - 1);
      if (this.pageIndex() > lastPage) {
        this.updateQuery({ offset: lastPage * this.limit() || null }, true);
      }
    });
  }

  protected selectPage(): void {
    const ids = this.rows().map(({ id }) => id);
    if (this.allSelected()) this.selection.deselect(...ids);
    else this.selection.select(...ids);
  }

  protected changeFilter(params: Params): void {
    this.updateQuery({ ...params, offset: null });
  }

  protected clearFilters(): void {
    this.searchModel.set({ q: '' });
    this.changeFilter(CLEARED_FILTERS);
  }

  protected viewParams(view: AdminProductViewDto): Params {
    return { view, offset: null };
  }

  protected changePage(event: PageEvent): void {
    this.updateQuery({ limit: event.pageSize, offset: event.pageIndex * event.pageSize || null });
  }

  protected storeLink(product: AdminProductSummaryDto): string | null {
    const base = this.scope.workingStore()?.base_url;
    return base && product.slug && product.status === 'active'
      ? `${base.replace(/\/$/, '')}/p/${encodeURIComponent(product.slug)}`
      : null;
  }

  protected extensionCell(column: AdminTableColumnExtension, product: AdminProductSummaryDto): string {
    return column.cell(product as unknown as Record<string, unknown>);
  }

  protected refresh(): void {
    this.selection.clear();
    this.productsResource.reload();
    this.countsResource.reload();
  }

  private updateQuery(params: Params, replaceUrl = false): void {
    void this.router.navigate([], { relativeTo: this.route, queryParams: params, queryParamsHandling: 'merge', replaceUrl });
  }

  protected async archiveProduct(product: AdminProductSummaryDto): Promise<void> {
    const confirmed = await this.confirmAction.confirm({
      title: `Archiver « ${product.sku} » ?`,
      message:
        "Le produit disparaît de la boutique et de la recherche. Son historique de prix et de commandes est conservé ; il pourra être réactivé.",
      confirmLabel: 'Archiver',
    });
    if (!confirmed) return;
    this.busy.set(true);
    this.errorMessage.set(null);
    this.statusMessage.set(null);
    try {
      await firstValueFrom(this.api.archiveAdminProduct(product.id));
      this.statusMessage.set(`Produit « ${product.sku} » archivé.`);
      this.refresh();
    } catch {
      this.errorMessage.set("Impossible d'archiver le produit.");
    } finally {
      this.busy.set(false);
    }
  }

  protected async deleteDraft(product: AdminProductSummaryDto): Promise<void> {
    const confirmed = await this.confirmAction.confirm({
      title: `Supprimer le brouillon « ${product.sku} » ?`,
      message:
        'Le brouillon, ses prix, son stock et ses images seront supprimés définitivement (le SKU sera libéré).',
      confirmLabel: 'Supprimer définitivement',
      destructive: true,
    });
    if (!confirmed) return;
    this.busy.set(true);
    this.errorMessage.set(null);
    this.statusMessage.set(null);
    try {
      await firstValueFrom(this.api.deleteAdminDraftProduct(product.id));
      this.statusMessage.set(`Brouillon « ${product.sku} » supprimé (SKU libéré).`);
      this.refresh();
    } catch {
      this.errorMessage.set('Impossible de supprimer ce produit.');
    } finally {
      this.busy.set(false);
    }
  }
}

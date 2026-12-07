import { Component, computed, inject, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { MatCardModule } from '@angular/material/card';
import { MatChipsModule } from '@angular/material/chips';
import { MatTableModule } from '@angular/material/table';
import { RouterLink } from '@angular/router';
import {
  type AdminProductSummaryDto,
  GelyanAPIService,
  type ListAdminProductsParams,
  listAdminProductsResource,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { formatAdminApiError } from '../core/admin-error';
import { ConfirmActionService } from '../core/confirm-action.service';

@Component({
  selector: 'gelyan-admin-products-list',
  imports: [MatButtonModule, MatCardModule, MatChipsModule, MatTableModule, RouterLink],
  template: `
    <section aria-labelledby="products-heading" class="space-y-6">
      <div class="flex flex-wrap items-center justify-between gap-4">
        <div>
          <h1 id="products-heading" class="text-2xl font-bold text-slate-950">Produits</h1>
          <p class="mt-1 text-sm text-slate-600">
            Catalogue simple : suppression d'un brouillon (libération du SKU) ou archivage doux des
            produits actifs / vendus.
          </p>
        </div>
        <div class="flex flex-wrap items-center gap-2">
          <button mat-stroked-button type="button" (click)="productsResource.reload()">
            Actualiser
          </button>
          <a mat-flat-button routerLink="/products/new">Nouveau produit</a>
        </div>
      </div>

      <mat-card appearance="outlined">
        <mat-card-content class="flex flex-wrap items-end gap-4 pt-4!">
          <div class="min-w-60 flex-1">
            <label for="products-search" class="block text-xs font-medium text-slate-700">
              Recherche (nom, SKU ou slug)
            </label>
            <input
              id="products-search"
              type="search"
              [value]="searchQuery()"
              (input)="searchQuery.set($any($event.target).value)"
              placeholder="ex: KPG-HOODIE-001 ou chaussure…"
              class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
            />
          </div>
          <div>
            <label for="products-status" class="block text-xs font-medium text-slate-700">
              Statut
            </label>
            <select
              id="products-status"
              [value]="statusFilter()"
              (change)="statusFilter.set($any($event.target).value)"
              class="mt-1 rounded border border-slate-300 bg-white px-3 py-1.5 text-sm"
            >
              <option value="">Tous</option>
              <option value="active">Actif</option>
              <option value="draft">Brouillon</option>
              <option value="archived">Archivé</option>
            </select>
          </div>
        </mat-card-content>
      </mat-card>

      @if (statusMessage()) {
        <div
          role="status"
          aria-live="polite"
          class="rounded-lg border border-emerald-200 bg-emerald-50 px-4 py-3 text-sm text-emerald-950"
        >
          {{ statusMessage() }}
        </div>
      }

      @if (errorMessage()) {
        <div
          role="alert"
          class="rounded-lg border border-red-200 bg-red-50 px-4 py-3 text-sm text-red-900"
        >
          {{ errorMessage() }}
        </div>
      }

      <mat-card appearance="outlined">
        <mat-card-content class="p-0">
          @if (productsResource.isLoading()) {
            <p role="status" class="p-6 text-sm text-slate-500">Chargement des produits…</p>
          } @else if (productsResource.error()) {
            <p role="alert" class="p-6 text-sm text-red-700">
              Impossible de charger les produits.
            </p>
          } @else {
            @let data = productsResource.value();
            @if (!data || data.items.length === 0) {
              <p class="p-6 text-sm text-slate-600">Aucun produit trouvé.</p>
            } @else {
              <div class="overflow-x-auto">
                <table mat-table [dataSource]="data.items" class="w-full">
                  <ng-container matColumnDef="sku">
                    <th mat-header-cell *matHeaderCellDef>SKU</th>
                    <td
                      mat-cell
                      *matCellDef="let p"
                      class="whitespace-nowrap font-mono text-xs font-semibold"
                    >
                      {{ p.sku }}
                    </td>
                  </ng-container>

                  <ng-container matColumnDef="name">
                    <th mat-header-cell *matHeaderCellDef>Produit</th>
                    <td mat-cell *matCellDef="let p">
                      <a
                        [routerLink]="['/products', p.id]"
                        class="font-medium text-slate-950 hover:underline"
                      >
                        {{ p.name }}
                      </a>
                      @if (p.slug) {
                        <div class="text-xs text-slate-500">/p/{{ p.slug }}</div>
                      }
                    </td>
                  </ng-container>

                  <ng-container matColumnDef="status">
                    <th mat-header-cell *matHeaderCellDef>Statut</th>
                    <td mat-cell *matCellDef="let p">
                      <mat-chip [highlighted]="p.status === 'active'">{{ p.status }}</mat-chip>
                    </td>
                  </ng-container>

                  <ng-container matColumnDef="price">
                    <th mat-header-cell *matHeaderCellDef>Prix</th>
                    <td mat-cell *matCellDef="let p" class="font-semibold">
                      @if (p.price_display) {
                        {{ p.price_display }}{{ p.price_tax_included === false ? ' HT' : '' }}
                        @if (p.active_promotion?.compliance_warning; as warning) {
                          <p class="text-xs font-normal">{{ warning }}</p>
                        } @else if (p.is_on_sale) {
                          <span
                            class="ml-1 rounded bg-emerald-100 px-1.5 py-0.5 text-[11px] font-semibold text-emerald-900"
                          >
                            PROMO
                          </span>
                        }
                      } @else {
                        <span class="text-xs font-normal text-slate-400">Non tarifé</span>
                      }
                    </td>
                  </ng-container>

                  <ng-container matColumnDef="stock">
                    <th mat-header-cell *matHeaderCellDef>Stock disp.</th>
                    <td mat-cell *matCellDef="let p">
                      @if (!p.manage_stock) {
                        <span class="text-xs text-slate-500">Illimité</span>
                      } @else {
                        <span>{{ p.available_qty ?? '0' }}</span>
                      }
                    </td>
                  </ng-container>

                  <ng-container matColumnDef="actions">
                    <th mat-header-cell *matHeaderCellDef>Actions</th>
                    <td mat-cell *matCellDef="let p" class="py-2!">
                      <div class="flex flex-wrap gap-2">
                        <a mat-stroked-button [routerLink]="['/products', p.id]">Éditer</a>
                        @if (p.can_delete) {
                          <button
                            mat-stroked-button
                            type="button"
                            [disabled]="busy()"
                            (click)="deleteDraft(p)"
                          >
                            Supprimer brouillon
                          </button>
                        } @else if (p.status !== 'archived') {
                          <button
                            mat-stroked-button
                            type="button"
                            [disabled]="busy()"
                            (click)="archiveProduct(p)"
                          >
                            Archiver
                          </button>
                        }
                      </div>
                    </td>
                  </ng-container>

                  <tr mat-header-row *matHeaderRowDef="displayedColumns"></tr>
                  <tr mat-row *matRowDef="let row; columns: displayedColumns"></tr>
                </table>
              </div>
              <p class="border-t border-slate-100 px-6 py-3 text-xs text-slate-500">
                {{ data.total }} produit(s) au total.
              </p>
            }
          }
        </mat-card-content>
      </mat-card>
    </section>
  `,
})
export class ProductsListPageComponent {
  private readonly api = inject(GelyanAPIService);
  private readonly confirmAction = inject(ConfirmActionService);

  protected readonly displayedColumns = ['sku', 'name', 'status', 'price', 'stock', 'actions'];
  protected readonly searchQuery = signal('');
  protected readonly statusFilter = signal('');
  protected readonly busy = signal(false);
  protected readonly statusMessage = signal<string | null>(null);
  protected readonly errorMessage = signal<string | null>(null);

  protected readonly queryParams = computed<ListAdminProductsParams>(() => {
    const q = this.searchQuery().trim();
    const status = this.statusFilter().trim();
    return {
      ...(q ? { q } : {}),
      ...(status ? { status } : {}),
      limit: 100,
    };
  });

  protected readonly productsResource = listAdminProductsResource(this.queryParams);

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
      this.productsResource.reload();
    } catch (err) {
      this.errorMessage.set(formatAdminApiError(err, "Impossible d'archiver le produit."));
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
      this.productsResource.reload();
    } catch (err) {
      this.errorMessage.set(formatAdminApiError(err, 'Impossible de supprimer ce produit.'));
    } finally {
      this.busy.set(false);
    }
  }
}

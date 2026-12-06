import { CdkDrag, type CdkDragDrop, CdkDropList, moveItemInArray } from '@angular/cdk/drag-drop';
import { type HttpEvent, HttpEventType } from '@angular/common/http';
import { Component, computed, effect, inject, input, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { MatCardModule } from '@angular/material/card';
import { MatDividerModule } from '@angular/material/divider';
import { MatTabsModule } from '@angular/material/tabs';
import { Router, RouterLink } from '@angular/router';
import {
  type AdminAttributeDefinitionDto,
  type AdminAttributeSetDto,
  type AdminCategoryTreeNodeDto,
  type AdminProductPriceDto,
  type AdminProductDetailDto,
  type AdminTaxClassDto,
  GelyanAPIService,
  type ProductMediaDto,
  type UpdateAdminProductRequestDto,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { formatAdminApiError } from '../core/admin-error';
import { AdminScopeService } from '../core/admin-scope.service';
import { ConfirmActionService } from '../core/confirm-action.service';

const UNIT_MEASURES = ['', 'kg', 'g', 'l', 'ml', 'm', 'piece'] as const;
// Must match the `product_media.role` CHECK constraint (no 'swatch').
const MEDIA_ROLES = ['main', 'gallery', 'thumbnail'] as const;
const MEDIA_ROLE_LABELS: Record<string, string> = {
  main: 'Image principale',
  gallery: 'Galerie',
  thumbnail: 'Vignette',
};
/** Mirrors the API cap (`MAX_MEDIA_UPLOAD_BYTES`, 10 MiB) to fail fast without uploading. */
const MAX_MEDIA_UPLOAD_BYTES = 10 * 1024 * 1024;

interface MediaUploadTask {
  id: number;
  fileName: string;
  previewUrl: string;
  progress: number;
  phase: 'uploading' | 'processing' | 'error';
  error: string | null;
  file: File;
}

interface ProductFormSnapshot {
  status: string;
  visibility: string;
  attributeSetId: string;
  taxClassId: string;
  weightGrams: string;
  unitMeasure: string;
  unitQuantity: string;
  isWithdrawalExcluded: boolean;
  withdrawalExclusionReason: string;
  gpsrMfrName: string;
  gpsrMfrAddress: string;
  gpsrMfrEmail: string;
  gpsrEuName: string;
  gpsrEuAddress: string;
  gpsrEuEmail: string;
  gpsrWarningFr: string;
  name: string;
  slug: string;
  shortDescription: string;
  description: string;
  metaTitle: string;
  metaDescription: string;
  attributesJson: string;
  attributesI18nJson: string;
  categoryIdsJson: string;
  channelIdsJson: string;
  inventoryQty: string;
  manageStock: boolean;
  allowBackorder: boolean;
  lowStockThreshold: string;
}

function flattenCategories(
  nodes: readonly AdminCategoryTreeNodeDto[],
  out: AdminCategoryTreeNodeDto[] = [],
): AdminCategoryTreeNodeDto[] {
  for (const n of nodes) {
    out.push(n);
    if (n.children.length > 0) flattenCategories(n.children, out);
  }
  return out;
}

function stableJson(obj: unknown): string {
  if (Array.isArray(obj)) {
    return JSON.stringify([...obj].sort());
  }
  if (obj && typeof obj === 'object') {
    const sorted: Record<string, unknown> = {};
    for (const key of Object.keys(obj as Record<string, unknown>).sort()) {
      const val = (obj as Record<string, unknown>)[key];
      if (val !== undefined && val !== '') {
        sorted[key] = val;
      }
    }
    return JSON.stringify(sorted);
  }
  return JSON.stringify(obj ?? {});
}

@Component({
  selector: 'gelyan-admin-product-edit',
  imports: [
    CdkDrag,
    CdkDropList,
    MatButtonModule,
    MatCardModule,
    MatDividerModule,
    MatTabsModule,
    RouterLink,
  ],
  template: `
    <section aria-labelledby="product-edit-heading" class="space-y-6">
      <div class="flex flex-wrap items-center justify-between gap-4">
        <div>
          <a routerLink="/products" class="text-xs font-medium text-slate-600 hover:underline">
            ← Retour aux produits
          </a>
          <h1 id="product-edit-heading" class="mt-1 text-2xl font-bold text-slate-950">
            @if (isCreateMode()) {
              Nouveau produit simple
            } @else {
              {{ name() || product()?.sku || 'Édition produit' }}
            }
          </h1>
          @if (product(); as p) {
            <p class="mt-0.5 font-mono text-xs text-slate-500">
              SKU {{ p.sku }} · statut {{ p.status }}
              @if (slug()) {
                · /p/{{ slug() }}
              }
            </p>
          }
        </div>

        <div class="flex flex-wrap items-center gap-2">
          @if (!isCreateMode() && product(); as p) {
            @if (p.can_delete) {
              <button mat-stroked-button type="button" [disabled]="busy()" (click)="deleteDraft()">
                Supprimer brouillon
              </button>
            } @else if (p.status !== 'archived') {
              <button mat-stroked-button type="button" [disabled]="busy()" (click)="archiveProduct()">
                Archiver
              </button>
            }
          }
          <button
            mat-flat-button
            type="button"
            [disabled]="busy() || (!isCreateMode() && !isDirty())"
            (click)="saveProduct()"
          >
            {{ isCreateMode() ? 'Créer le produit' : 'Enregistrer les modifications' }}
          </button>
        </div>
      </div>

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

      @if (loading()) {
        <p role="status" class="text-sm text-slate-500">Chargement de la fiche produit…</p>
      } @else {
        <mat-tab-group>
          <!-- TAB 1: General & Hybrid Attributes -->
          <mat-tab label="Général & Attributs">
            <div class="mt-6 grid gap-6 lg:grid-cols-12">
              <div class="space-y-6 lg:col-span-8">
                <mat-card appearance="outlined">
                  <mat-card-header>
                    <mat-card-title>Identité &amp; Contenu ({{ activeStoreLocale() }})</mat-card-title>
                  </mat-card-header>
                  <mat-card-content class="mt-4 space-y-4">
                    <div class="grid gap-4 sm:grid-cols-2">
                      <div>
                        <label for="prod-sku" class="block text-xs font-medium text-slate-700">
                          SKU
                        </label>
                        <input
                          id="prod-sku"
                          type="text"
                          [disabled]="!isCreateMode()"
                          [value]="sku()"
                          (input)="sku.set($any($event.target).value)"
                          placeholder="ex: KPG-VESTE-005"
                          class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 font-mono text-sm disabled:bg-slate-100"
                        />
                      </div>
                      <div>
                        <label for="prod-slug" class="block text-xs font-medium text-slate-700">
                          Slug URL (renommage → redirection 301 auto)
                        </label>
                        <input
                          id="prod-slug"
                          type="text"
                          [value]="slug()"
                          (input)="slug.set($any($event.target).value)"
                          placeholder="ex: veste-coton-bio"
                          class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
                        />
                      </div>
                    </div>

                    <div>
                      <label for="prod-name" class="block text-xs font-medium text-slate-700">
                        Nom du produit
                      </label>
                      <input
                        id="prod-name"
                        type="text"
                        [value]="name()"
                        (input)="name.set($any($event.target).value)"
                        class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
                      />
                    </div>

                    <div>
                      <label for="prod-short-desc" class="block text-xs font-medium text-slate-700">
                        Description courte
                      </label>
                      <input
                        id="prod-short-desc"
                        type="text"
                        [value]="shortDescription()"
                        (input)="shortDescription.set($any($event.target).value)"
                        class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
                      />
                    </div>

                    <div>
                      <label for="prod-desc" class="block text-xs font-medium text-slate-700">
                        Description complète
                      </label>
                      <textarea
                        id="prod-desc"
                        rows="4"
                        [value]="description()"
                        (input)="description.set($any($event.target).value)"
                        class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
                      ></textarea>
                    </div>
                  </mat-card-content>
                </mat-card>

                <mat-card appearance="outlined">
                  <mat-card-header>
                    <mat-card-title>Attributs typés du jeu d'attributs</mat-card-title>
                  </mat-card-header>
                  <mat-card-content class="mt-4 space-y-4">
                    @if (activeSetAttributes().length === 0) {
                      <p class="text-sm text-slate-600">
                        Aucun attribut rattaché au jeu sélectionné.
                      </p>
                    } @else {
                      <div class="grid gap-4 sm:grid-cols-2">
                        @for (attr of activeSetAttributes(); track attr.id) {
                          <div class="rounded-lg border border-slate-200 p-3">
                            <label
                              [for]="'attr-input-' + attr.code"
                              class="flex items-center justify-between gap-2 text-xs font-semibold text-slate-800"
                            >
                              <span>
                                {{ attrLabelFr(attr) }}
                                @if (attr.is_required) {
                                  <span class="text-red-600">*</span>
                                }
                              </span>
                              <span class="font-normal text-slate-500">
                                {{ attr.data_type }}{{ attr.is_translatable ? ' · i18n' : '' }}
                              </span>
                            </label>

                            @if (attr.data_type === 'select') {
                              <select
                                [id]="'attr-input-' + attr.code"
                                [value]="stringAttrValue(attr)"
                                (change)="setAttrValue(attr, $any($event.target).value || null)"
                                class="mt-1.5 w-full rounded border border-slate-300 bg-white px-2.5 py-1.5 text-sm"
                              >
                                <option value="" [selected]="stringAttrValue(attr) === ''">
                                  — Non défini —
                                </option>
                                @for (opt of attr.options; track opt.id) {
                                  <option
                                    [value]="opt.code"
                                    [selected]="stringAttrValue(attr) === opt.code"
                                  >
                                    {{ optionLabelFr(opt.label_i18n, opt.code) }}
                                  </option>
                                }
                              </select>
                            } @else if (attr.data_type === 'multiselect') {
                              <div class="mt-2 flex flex-wrap gap-2">
                                @for (opt of attr.options; track opt.id) {
                                  <label
                                    class="inline-flex items-center gap-1.5 rounded-full border border-slate-200 bg-slate-50 px-2.5 py-1 text-xs"
                                  >
                                    <input
                                      type="checkbox"
                                      [checked]="isMultiSelected(attr, opt.code)"
                                      (change)="
                                        toggleMultiValue(
                                          attr,
                                          opt.code,
                                          $any($event.target).checked
                                        )
                                      "
                                    />
                                    @if (opt.swatch_value) {
                                      <span
                                        class="inline-block h-2.5 w-2.5 rounded-full border border-slate-300"
                                        [style.background-color]="opt.swatch_value"
                                      ></span>
                                    }
                                    <span>{{ optionLabelFr(opt.label_i18n, opt.code) }}</span>
                                  </label>
                                }
                              </div>
                            } @else if (attr.data_type === 'boolean') {
                              <label class="mt-2 flex items-center gap-2 text-sm text-slate-700">
                                <input
                                  [id]="'attr-input-' + attr.code"
                                  type="checkbox"
                                  [checked]="boolAttrValue(attr)"
                                  (change)="setAttrValue(attr, $any($event.target).checked)"
                                />
                                Oui
                              </label>
                            } @else if (attr.data_type === 'textarea') {
                              <textarea
                                [id]="'attr-input-' + attr.code"
                                rows="2"
                                [value]="stringAttrValue(attr)"
                                (input)="setAttrValue(attr, $any($event.target).value)"
                                class="mt-1.5 w-full rounded border border-slate-300 px-2.5 py-1.5 text-sm"
                              ></textarea>
                            } @else if (attr.data_type === 'int') {
                              <input
                                [id]="'attr-input-' + attr.code"
                                type="number"
                                step="1"
                                [value]="stringAttrValue(attr)"
                                (input)="setIntAttrValue(attr, $any($event.target).value)"
                                class="mt-1.5 w-full rounded border border-slate-300 px-2.5 py-1.5 text-sm"
                              />
                            } @else if (attr.data_type === 'date') {
                              <input
                                [id]="'attr-input-' + attr.code"
                                type="date"
                                [value]="stringAttrValue(attr)"
                                (input)="setAttrValue(attr, $any($event.target).value)"
                                class="mt-1.5 w-full rounded border border-slate-300 px-2.5 py-1.5 text-sm"
                              />
                            } @else {
                              <input
                                [id]="'attr-input-' + attr.code"
                                type="text"
                                [value]="stringAttrValue(attr)"
                                (input)="setAttrValue(attr, $any($event.target).value)"
                                class="mt-1.5 w-full rounded border border-slate-300 px-2.5 py-1.5 text-sm"
                              />
                            }
                          </div>
                        }
                      </div>
                    }
                  </mat-card-content>
                </mat-card>
              </div>

              <div class="space-y-6 lg:col-span-4">
                <mat-card appearance="outlined">
                  <mat-card-header>
                    <mat-card-title>Publication &amp; Classification</mat-card-title>
                  </mat-card-header>
                  <mat-card-content class="mt-4 space-y-3">
                    <div>
                      <label for="prod-status" class="block text-xs font-medium text-slate-700">
                        Statut
                      </label>
                      <select
                        id="prod-status"
                        [value]="status()"
                        (change)="status.set($any($event.target).value)"
                        class="mt-1 w-full rounded border border-slate-300 bg-white px-3 py-1.5 text-sm"
                      >
                        <option value="draft">Brouillon (draft)</option>
                        <option value="active">Actif (active)</option>
                        <option value="archived">Archivé (archived)</option>
                      </select>
                    </div>

                    <div>
                      <label for="prod-visibility" class="block text-xs font-medium text-slate-700">
                        Visibilité
                      </label>
                      <select
                        id="prod-visibility"
                        [value]="visibility()"
                        (change)="visibility.set($any($event.target).value)"
                        class="mt-1 w-full rounded border border-slate-300 bg-white px-3 py-1.5 text-sm"
                      >
                        <option value="catalog_search" [selected]="visibility() === 'catalog_search'">
                          Catalogue &amp; Recherche
                        </option>
                        <option value="catalog" [selected]="visibility() === 'catalog'">
                          Catalogue uniquement
                        </option>
                        <option value="search" [selected]="visibility() === 'search'">
                          Recherche uniquement
                        </option>
                        <option value="not_visible" [selected]="visibility() === 'not_visible'">
                          Non visible
                        </option>
                      </select>
                    </div>

                    <div>
                      <label for="prod-tax-class" class="block text-xs font-medium text-slate-700">
                        Classe de TVA
                      </label>
                      <select
                        id="prod-tax-class"
                        [value]="taxClassId()"
                        (change)="taxClassId.set($any($event.target).value)"
                        class="mt-1 w-full rounded border border-slate-300 bg-white px-3 py-1.5 text-sm"
                      >
                        @for (tc of taxClasses(); track tc.id) {
                          <option [value]="tc.id" [selected]="taxClassId() === tc.id">
                            {{ tc.name }} ({{ tc.code }})
                          </option>
                        }
                      </select>
                    </div>

                    <div>
                      <label for="prod-attr-set" class="block text-xs font-medium text-slate-700">
                        Jeu d'attributs
                      </label>
                      <select
                        id="prod-attr-set"
                        [value]="attributeSetId()"
                        (change)="attributeSetId.set($any($event.target).value)"
                        class="mt-1 w-full rounded border border-slate-300 bg-white px-3 py-1.5 text-sm"
                      >
                        @for (set of attributeSets(); track set.id) {
                          <option [value]="set.id" [selected]="attributeSetId() === set.id">
                            {{ set.name }} ({{ set.code }})
                          </option>
                        }
                      </select>
                    </div>

                    <div>
                      <label for="prod-weight" class="block text-xs font-medium text-slate-700">
                        Poids (grammes)
                      </label>
                      <input
                        id="prod-weight"
                        type="number"
                        min="0"
                        [value]="weightGrams()"
                        (input)="weightGrams.set($any($event.target).value)"
                        class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
                      />
                    </div>
                  </mat-card-content>
                </mat-card>

                <mat-card appearance="outlined">
                  <mat-card-header>
                    <mat-card-title>Catégories</mat-card-title>
                  </mat-card-header>
                  <mat-card-content class="mt-3 max-h-56 space-y-1.5 overflow-y-auto">
                    @for (cat of flatCategories(); track cat.id) {
                      <label class="flex items-center gap-2 text-sm text-slate-700">
                        <input
                          type="checkbox"
                          [checked]="selectedCategoryIds().has(cat.id)"
                          (change)="toggleCategory(cat.id, $any($event.target).checked)"
                        />
                        <span>{{ '— '.repeat(cat.depth) }}{{ cat.name }}</span>
                      </label>
                    }
                  </mat-card-content>
                </mat-card>

                <mat-card appearance="outlined">
                  <mat-card-header>
                    <mat-card-title>Canaux de vente</mat-card-title>
                  </mat-card-header>
                  <mat-card-content class="mt-3 space-y-1.5">
                    @for (ch of scopeService.channels(); track ch.id) {
                      <label class="flex items-center gap-2 text-sm text-slate-700">
                        <input
                          type="checkbox"
                          [checked]="selectedChannelIds().has(ch.id)"
                          (change)="toggleChannel(ch.id, $any($event.target).checked)"
                        />
                        <span>{{ ch.name }} ({{ ch.code }})</span>
                      </label>
                    }
                  </mat-card-content>
                </mat-card>
              </div>
            </div>
          </mat-tab>

          <!-- TAB 2: Pricing, Promotions & Omnibus -->
          <mat-tab label="Prix, Promos & Omnibus">
            <div class="mt-6 space-y-6">
              @if (!isCreateMode() && product()?.omnibus; as omni) {
                <mat-card appearance="outlined">
                  <mat-card-header>
                    <mat-card-title>Aperçu Directive Omnibus (30 jours glissants)</mat-card-title>
                  </mat-card-header>
                  <mat-card-content class="mt-3 space-y-2 text-sm">
                    <div class="flex flex-wrap items-baseline gap-3">
                      <span class="text-xl font-bold text-slate-950">
                        Prix actuel : {{ omni.current_price_display }}
                      </span>
                      @if (omni.reference_price_display) {
                        <span class="text-slate-600">
                          Prix antérieur le plus bas (30 j.) :
                          <strong>{{ omni.reference_price_display }}</strong>
                        </span>
                      }
                      @if (omni.show_discount_badge && omni.discount_percent) {
                        <span
                          class="rounded bg-emerald-100 px-2 py-0.5 text-xs font-semibold text-emerald-900"
                        >
                          Badge affiché : -{{ omni.discount_percent }}%
                        </span>
                      }
                    </div>
                    @if (omni.is_on_sale && !omni.show_discount_badge) {
                      <div
                        role="alert"
                        class="rounded-lg border border-amber-300 bg-amber-50 p-3 text-xs text-amber-950"
                      >
                        Conformité Art. L112-1-1 (Omnibus) :
                        {{
                          omni.compliance_warning ||
                            "le prix barré et le badge de remise sont automatiquement masqués car le prix promotionnel n'est pas inférieur au prix le plus bas des 30 derniers jours."
                        }}
                      </div>
                    }
                  </mat-card-content>
                </mat-card>
              }

              <mat-card appearance="outlined">
                <mat-card-header>
                  <mat-card-title>Prix à l'unité de mesure (Art. L112-1)</mat-card-title>
                </mat-card-header>
                <mat-card-content class="mt-4 grid gap-4 sm:grid-cols-3">
                  <div>
                    <label for="unit-measure" class="block text-xs font-medium text-slate-700">
                      Unité
                    </label>
                    <select
                      id="unit-measure"
                      [value]="unitMeasure()"
                      (change)="unitMeasure.set($any($event.target).value)"
                      class="mt-1 w-full rounded border border-slate-300 bg-white px-3 py-1.5 text-sm"
                    >
                      @for (u of unitMeasures; track u) {
                        <option [value]="u" [selected]="unitMeasure() === u">
                          {{ u || '— Aucune —' }}
                        </option>
                      }
                    </select>
                  </div>
                  <div>
                    <label for="unit-qty" class="block text-xs font-medium text-slate-700">
                      Contenance (ex: 0.500 pour 500 ml en L)
                    </label>
                    <input
                      id="unit-qty"
                      type="text"
                      [value]="unitQuantity()"
                      (input)="unitQuantity.set($any($event.target).value)"
                      placeholder="0.500"
                      class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
                    />
                  </div>
                  <div class="flex items-end">
                    @if (product()?.unit_price; as up) {
                      <p class="rounded bg-slate-100 px-3 py-2 text-sm font-medium text-slate-800">
                        Affichage storefront : {{ up.unit_price_display }}
                      </p>
                    }
                  </div>
                </mat-card-content>
              </mat-card>

              @if (isCreateMode()) {
                <mat-card appearance="outlined">
                  <mat-card-header>
                    <mat-card-title>Prix initial (EUR TTC)</mat-card-title>
                  </mat-card-header>
                  <mat-card-content class="mt-4 max-w-xs">
                    <label for="init-price" class="block text-xs font-medium text-slate-700">
                      Montant (chaîne décimale, ex: 49.90)
                    </label>
                    <input
                      id="init-price"
                      type="text"
                      [value]="initialPrice()"
                      (input)="initialPrice.set($any($event.target).value)"
                      placeholder="49.90"
                      class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
                    />
                  </mat-card-content>
                </mat-card>
              } @else {
                <div class="grid gap-6 lg:grid-cols-2">
                  <mat-card appearance="outlined" data-testid="base-prices-card">
                    <mat-card-header>
                      <mat-card-title>Prix de base</mat-card-title>
                    </mat-card-header>
                    <mat-card-content class="mt-4 space-y-4">
                      <div class="space-y-2">
                        @for (pr of basePrices(); track pr.id) {
                          <div
                            class="flex items-center justify-between gap-2 rounded border border-slate-200 px-3 py-2 text-xs"
                          >
                            <div>
                              <span class="text-sm font-bold text-slate-950">
                                {{ pr.price_display }}
                              </span>
                              <span class="ml-2 text-slate-600">
                                {{ pr.tax_included ? 'TTC' : 'HT' }}
                              </span>
                              <div class="text-slate-500">
                                Du {{ pr.valid_from }} au {{ pr.valid_to ?? 'ouvert (NULL)' }}
                              </div>
                            </div>
                            @let prAction = priceRemovalLabel(pr);
                            @if (isRunningPublicBasePrice(pr)) {
                              <span
                                class="max-w-48 text-right text-slate-600"
                                [attr.data-testid]="'price-in-force-' + pr.id"
                              >
                                Prix en vigueur — saisissez un nouveau prix ci-dessous pour le
                                remplacer
                              </span>
                            } @else if (prAction) {
                              <button
                                mat-stroked-button
                                type="button"
                                [disabled]="busy()"
                                (click)="deletePrice(pr.id)"
                              >
                                {{ prAction }}
                              </button>
                            } @else {
                              <span
                                class="text-slate-500"
                                [attr.data-testid]="'period-locked-' + pr.id"
                              >
                                Conservé (preuve Omnibus)
                              </span>
                            }
                          </div>
                        }
                        @if (basePrices().length === 0) {
                          <p class="text-xs text-slate-500">Aucun prix de base.</p>
                        }
                      </div>

                      <mat-divider />
                      <form (submit)="addPrice($event)" class="space-y-3">
                        <p class="text-xs font-semibold text-slate-700">Nouveau prix (EUR TTC)</p>
                        <p class="text-[11px] text-slate-500">
                          S'applique immédiatement et remplace le prix en vigueur, qui reste
                          conservé dans l'historique (preuve Omnibus).
                        </p>
                        <input
                          type="text"
                          required
                          aria-label="Nouveau prix de base (EUR)"
                          placeholder="Prix (ex: 79.90)"
                          [value]="newPriceAmount()"
                          (input)="newPriceAmount.set($any($event.target).value)"
                          class="w-full rounded border border-slate-300 px-2.5 py-1.5 text-sm"
                        />
                        <button
                          mat-stroked-button
                          type="submit"
                          [disabled]="busy() || !newPriceAmount().trim()"
                        >
                          Appliquer ce prix
                        </button>
                      </form>
                    </mat-card-content>
                  </mat-card>

                  <mat-card appearance="outlined" data-testid="tier-prices-card">
                    <mat-card-header>
                      <mat-card-title>Tarifs dégressifs (prix par quantité)</mat-card-title>
                    </mat-card-header>
                    <mat-card-content class="mt-4 space-y-4">
                      <p class="text-[11px] text-slate-500">
                        À partir de la quantité indiquée, le client paie ce prix unitaire (affiché
                        sur la fiche produit et appliqué au panier). Une promotion moins chère
                        reste prioritaire.
                      </p>
                      <div class="space-y-2">
                        @for (pr of tierPrices(); track pr.id) {
                          <div
                            class="flex items-center justify-between gap-2 rounded border border-slate-200 px-3 py-2 text-xs"
                          >
                            <div>
                              <span class="text-sm font-bold text-slate-950">
                                Dès {{ pr.min_qty }} unités : {{ pr.price_display }}
                              </span>
                              <span class="ml-1 text-slate-600">
                                / unité {{ pr.tax_included ? 'TTC' : 'HT' }}
                              </span>
                              <div class="text-slate-500">
                                Du {{ pr.valid_from }} au {{ pr.valid_to ?? 'ouvert (NULL)' }}
                              </div>
                              @if (isIneffectiveTier(pr)) {
                                <div
                                  class="mt-0.5 font-medium text-amber-800"
                                  [attr.data-testid]="'tier-ineffective-' + pr.id"
                                >
                                  Sans effet : pas moins cher que le prix en vigueur
                                </div>
                              }
                            </div>
                            @let prAction = priceRemovalLabel(pr);
                            @if (isRunningPublicBasePrice(pr)) {
                              <span
                                class="max-w-48 text-right text-slate-600"
                                [attr.data-testid]="'price-in-force-' + pr.id"
                              >
                                Prix en vigueur — saisissez un nouveau prix ci-dessous pour le
                                remplacer
                              </span>
                            } @else if (prAction) {
                              <button
                                mat-stroked-button
                                type="button"
                                [disabled]="busy()"
                                (click)="deletePrice(pr.id)"
                              >
                                {{ prAction }}
                              </button>
                            } @else {
                              <span
                                class="text-slate-500"
                                [attr.data-testid]="'period-locked-' + pr.id"
                              >
                                Conservé (preuve Omnibus)
                              </span>
                            }
                          </div>
                        }
                        @if (tierPrices().length === 0) {
                          <p class="text-xs text-slate-500">Aucun palier de quantité.</p>
                        }
                      </div>

                      <mat-divider />
                      <form (submit)="addTierPrice($event)" class="space-y-3">
                        <p class="text-xs font-semibold text-slate-700">Nouveau palier</p>
                        <div class="grid gap-2 sm:grid-cols-2">
                          <div>
                            <label for="tier-min-qty" class="block text-[11px] text-slate-600">
                              À partir de (quantité ≥ 2)
                            </label>
                            <input
                              id="tier-min-qty"
                              type="number"
                              min="2"
                              step="1"
                              required
                              [value]="newTierMinQty()"
                              (input)="newTierMinQty.set($any($event.target).value)"
                              class="mt-0.5 w-full rounded border border-slate-300 px-2.5 py-1.5 text-sm"
                            />
                          </div>
                          <div>
                            <label for="tier-price" class="block text-[11px] text-slate-600">
                              Prix unitaire (EUR TTC)
                            </label>
                            <input
                              id="tier-price"
                              type="text"
                              required
                              placeholder="ex: 69.90"
                              [value]="newTierPrice()"
                              (input)="newTierPrice.set($any($event.target).value)"
                              class="mt-0.5 w-full rounded border border-slate-300 px-2.5 py-1.5 text-sm"
                            />
                          </div>
                        </div>
                        @if (newTierMinQty().trim() && !isValidTierQty(newTierMinQty())) {
                          <p class="text-[11px] text-red-700" role="alert">
                            La quantité doit être un nombre entier supérieur ou égal à 2.
                          </p>
                        }
                        <p class="text-[11px] text-slate-500">
                          Un palier existant pour la même quantité est remplacé (l'ancien reste dans
                          l'historique).
                        </p>
                        <button
                          mat-stroked-button
                          type="submit"
                          [disabled]="
                            busy() || !newTierPrice().trim() || !isValidTierQty(newTierMinQty())
                          "
                        >
                          Ajouter ce palier
                        </button>
                      </form>
                    </mat-card-content>
                  </mat-card>

                  <mat-card appearance="outlined">
                    <mat-card-header>
                      <mat-card-title>
                        Promotions datées (<code>WITHOUT OVERLAPS</code>)
                      </mat-card-title>
                    </mat-card-header>
                    <mat-card-content class="mt-4 space-y-4">
                      <div class="space-y-2">
                        @for (promo of product()?.promotions ?? []; track promo.id) {
                          <div
                            class="flex items-center justify-between gap-2 rounded border border-slate-200 px-3 py-2 text-xs"
                          >
                            <div>
                              <span class="text-sm font-bold text-emerald-900">
                                {{ promo.promotional_price_display }}
                              </span>
                              <div class="text-slate-500">
                                Du {{ promo.valid_from }} au {{ promo.valid_to ?? 'ouvert (NULL)' }}
                              </div>
                            </div>
                            @let promoAction = periodRemovalLabel(promo.valid_from, promo.valid_to);
                            @if (promoAction) {
                              <button
                                mat-stroked-button
                                type="button"
                                [disabled]="busy()"
                                (click)="deletePromotion(promo.id)"
                              >
                                {{ promoAction }}
                              </button>
                            } @else {
                              <span
                                class="text-slate-500"
                                [attr.data-testid]="'period-locked-' + promo.id"
                              >
                                Conservé (preuve Omnibus)
                              </span>
                            }
                          </div>
                        }
                        @if ((product()?.promotions?.length ?? 0) === 0) {
                          <p class="text-xs text-slate-500">Aucune promotion programmée.</p>
                        }
                      </div>

                      <mat-divider />
                      <form (submit)="addPromotion($event)" class="space-y-3">
                        <p class="text-xs font-semibold text-slate-700">Nouvelle promotion (EUR)</p>
                        <input
                          type="text"
                          required
                          aria-label="Prix promotionnel (EUR)"
                          placeholder="Prix promo (ex: 59.90)"
                          [value]="newPromoPrice()"
                          (input)="newPromoPrice.set($any($event.target).value)"
                          class="w-full rounded border border-slate-300 px-2.5 py-1.5 text-sm"
                        />
                        <div class="grid gap-2 sm:grid-cols-2">
                          <div>
                            <label for="promo-from" class="block text-[11px] text-slate-600">
                              Début (RFC 3339, vide = maintenant)
                            </label>
                            <input
                              id="promo-from"
                              type="text"
                              placeholder="maintenant"
                              [value]="newPromoFrom()"
                              (input)="newPromoFrom.set($any($event.target).value)"
                              class="mt-0.5 w-full rounded border border-slate-300 px-2.5 py-1.5 text-xs"
                            />
                          </div>
                          <div>
                            <label for="promo-to" class="block text-[11px] text-slate-600">
                              Fin (opt., vide = NULL)
                            </label>
                            <input
                              id="promo-to"
                              type="text"
                              [value]="newPromoTo()"
                              (input)="newPromoTo.set($any($event.target).value)"
                              class="mt-0.5 w-full rounded border border-slate-300 px-2.5 py-1.5 text-xs"
                            />
                          </div>
                        </div>
                        <button
                          mat-stroked-button
                          type="submit"
                          [disabled]="busy() || !newPromoPrice().trim()"
                        >
                          Ajouter cette promotion
                        </button>
                      </form>
                    </mat-card-content>
                  </mat-card>
                </div>

                @if ((product()?.price_history?.length ?? 0) > 0) {
                  <mat-card appearance="outlined">
                    <mat-card-header>
                      <mat-card-title>
                        Historique des prix (<code>price_history</code>, enregistré une fois actif)
                      </mat-card-title>
                    </mat-card-header>
                    <mat-card-content class="mt-3 space-y-1 text-xs text-slate-700">
                      @for (h of product()?.price_history ?? []; track h.id) {
                        <div class="flex flex-wrap justify-between gap-2 border-b border-slate-100 py-1.5">
                          <span>
                            <strong>{{ h.effective_price_display }}</strong>
                            ({{ h.tax_included ? 'TTC' : 'HT' }})
                          </span>
                          <span class="text-slate-500">
                            Enregistré le {{ h.recorded_at }}
                          </span>
                        </div>
                      }
                    </mat-card-content>
                  </mat-card>
                }
              }
            </div>
          </mat-tab>

          <!-- TAB 3: GPSR, Withdrawal & Inventory -->
          <mat-tab label="GPSR, L221-28 & Stock">
            <div class="mt-6 grid gap-6 lg:grid-cols-2">
              <mat-card appearance="outlined">
                <mat-card-header>
                  <mat-card-title>Sécurité produit (GPSR — Règl. UE 2023/988)</mat-card-title>
                </mat-card-header>
                <mat-card-content class="mt-4 space-y-3">
                  <p class="text-xs font-semibold text-slate-700">Fabricant</p>
                  <input
                    type="text"
                    placeholder="Raison sociale fabricant"
                    [value]="gpsrMfrName()"
                    (input)="gpsrMfrName.set($any($event.target).value)"
                    class="w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
                  />
                  <input
                    type="text"
                    placeholder="Adresse postale complète"
                    [value]="gpsrMfrAddress()"
                    (input)="gpsrMfrAddress.set($any($event.target).value)"
                    class="w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
                  />
                  <input
                    type="email"
                    placeholder="Email contact sécurité"
                    [value]="gpsrMfrEmail()"
                    (input)="gpsrMfrEmail.set($any($event.target).value)"
                    class="w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
                  />

                  <mat-divider class="my-3!" />
                  <p class="text-xs font-semibold text-slate-700">
                    Personne responsable UE (si fabricant hors UE)
                  </p>
                  <input
                    type="text"
                    placeholder="Nom représentant UE (opt.)"
                    [value]="gpsrEuName()"
                    (input)="gpsrEuName.set($any($event.target).value)"
                    class="w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
                  />
                  <input
                    type="text"
                    placeholder="Adresse UE (opt.)"
                    [value]="gpsrEuAddress()"
                    (input)="gpsrEuAddress.set($any($event.target).value)"
                    class="w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
                  />
                  <input
                    type="email"
                    placeholder="Email UE (opt.)"
                    [value]="gpsrEuEmail()"
                    (input)="gpsrEuEmail.set($any($event.target).value)"
                    class="w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
                  />

                  <mat-divider class="my-3!" />
                  <div>
                    <label for="gpsr-warn-fr" class="block text-xs font-medium text-slate-700">
                      Consignes de sécurité (FR)
                    </label>
                    <textarea
                      id="gpsr-warn-fr"
                      rows="2"
                      [value]="gpsrWarningFr()"
                      (input)="gpsrWarningFr.set($any($event.target).value)"
                      class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
                    ></textarea>
                  </div>
                </mat-card-content>
              </mat-card>

              <div class="space-y-6">
                <mat-card appearance="outlined">
                  <mat-card-header>
                    <mat-card-title>Exception au droit de rétractation (Art. L221-28)</mat-card-title>
                  </mat-card-header>
                  <mat-card-content class="mt-4 space-y-3">
                    <label class="flex items-center gap-2 text-sm text-slate-800">
                      <input
                        type="checkbox"
                        [checked]="isWithdrawalExcluded()"
                        (change)="isWithdrawalExcluded.set($any($event.target).checked)"
                      />
                      Exclure ce produit du droit de rétractation 14 jours
                    </label>
                    <div>
                      <label for="withdrawal-reason" class="block text-xs font-medium text-slate-700">
                        Motif légal (obligatoire si exclu)
                      </label>
                      <input
                        id="withdrawal-reason"
                        type="text"
                        [disabled]="!isWithdrawalExcluded()"
                        [value]="withdrawalExclusionReason()"
                        (input)="withdrawalExclusionReason.set($any($event.target).value)"
                        placeholder="ex: Bien descellé ne pouvant être renvoyé pour raisons d'hygiène (L221-28 5°)"
                        class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 text-sm disabled:bg-slate-100"
                      />
                    </div>
                  </mat-card-content>
                </mat-card>

                <mat-card appearance="outlined">
                  <mat-card-header>
                    <mat-card-title>Stock (<code>inventory_items</code>)</mat-card-title>
                  </mat-card-header>
                  <mat-card-content class="mt-4 space-y-3">
                    <div class="grid gap-4 sm:grid-cols-2">
                      <div>
                        <label for="inv-qty" class="block text-xs font-medium text-slate-700">
                          Quantité physique
                        </label>
                        <input
                          id="inv-qty"
                          type="text"
                          [value]="inventoryQty()"
                          (input)="inventoryQty.set($any($event.target).value)"
                          class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
                        />
                      </div>
                      <div>
                        <label for="inv-low" class="block text-xs font-medium text-slate-700">
                          Seuil stock bas (opt.)
                        </label>
                        <input
                          id="inv-low"
                          type="text"
                          [value]="lowStockThreshold()"
                          (input)="lowStockThreshold.set($any($event.target).value)"
                          class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
                        />
                      </div>
                    </div>
                    @if (product()?.inventory; as inv) {
                      <p class="text-xs text-slate-600">
                        Réservé : <strong>{{ inv.reserved_qty }}</strong> · Disponible :
                        <strong>{{ inv.available_qty }}</strong>
                      </p>
                    }
                    <div class="flex flex-wrap gap-6 text-sm text-slate-700">
                      <label class="flex items-center gap-2">
                        <input
                          type="checkbox"
                          [checked]="manageStock()"
                          (change)="manageStock.set($any($event.target).checked)"
                        />
                        Gérer le stock
                      </label>
                      <label class="flex items-center gap-2">
                        <input
                          type="checkbox"
                          [checked]="allowBackorder()"
                          (change)="allowBackorder.set($any($event.target).checked)"
                        />
                        Autoriser précommandes (backorder)
                      </label>
                    </div>
                  </mat-card-content>
                </mat-card>
              </div>
            </div>
          </mat-tab>

          <!-- TAB 4: Media (Lossy WebP + Drag & Drop Reorder) -->
          <mat-tab label="Médias (WebP)" [disabled]="isCreateMode()">
            <div class="mt-6 space-y-6">
              <mat-card appearance="outlined">
                <mat-card-header>
                  <mat-card-title>Ajouter des images</mat-card-title>
                </mat-card-header>
                <mat-card-content class="mt-4 space-y-4">
                  <div class="flex flex-wrap gap-3">
                    <div>
                      <label for="media-role" class="block text-xs font-medium text-slate-700">
                        Rôle des prochaines images
                      </label>
                      <select
                        id="media-role"
                        [value]="uploadRole()"
                        (change)="uploadRole.set($any($event.target).value)"
                        class="mt-1 rounded border border-slate-300 bg-white px-2.5 py-1.5 text-sm"
                      >
                        @for (r of mediaRoles; track r) {
                          <option [value]="r">{{ mediaRoleLabel(r) }}</option>
                        }
                      </select>
                    </div>
                    <div class="min-w-48 flex-1">
                      <label for="media-alt-fr" class="block text-xs font-medium text-slate-700">
                        Texte alternatif (FR, accessibilité)
                      </label>
                      <input
                        id="media-alt-fr"
                        type="text"
                        [value]="uploadAltFr()"
                        (input)="uploadAltFr.set($any($event.target).value)"
                        placeholder="ex: Vue de face du produit"
                        class="mt-1 w-full rounded border border-slate-300 px-3 py-1.5 text-sm"
                      />
                    </div>
                  </div>

                  <label
                    for="media-file"
                    data-testid="media-dropzone"
                    class="flex cursor-pointer flex-col items-center justify-center gap-2 rounded-xl border-2 border-dashed px-6 py-10 text-center transition-colors focus-within:outline-2 focus-within:outline-offset-2 focus-within:outline-slate-900"
                    [class.border-slate-300]="!dropzoneActive()"
                    [class.bg-slate-50]="!dropzoneActive()"
                    [class.border-slate-900]="dropzoneActive()"
                    [class.bg-slate-100]="dropzoneActive()"
                    (dragover)="onDropzoneDragOver($event)"
                    (dragleave)="dropzoneActive.set(false)"
                    (drop)="onDropzoneDrop($event)"
                  >
                    <span aria-hidden="true" class="text-3xl text-slate-500">⇪</span>
                    <span class="text-sm font-semibold text-slate-900">
                      Glissez vos images ici ou cliquez pour les choisir
                    </span>
                    <span class="text-xs text-slate-600">
                      JPEG, PNG, WebP ou GIF — 10 Mo max par image. L'envoi démarre tout de suite ;
                      chaque image est convertie en WebP optimisé.
                    </span>
                    <input
                      id="media-file"
                      type="file"
                      accept="image/jpeg,image/png,image/webp,image/gif"
                      multiple
                      class="sr-only"
                      (change)="onFilesChosen($event)"
                    />
                  </label>
                </mat-card-content>
              </mat-card>

              <mat-card appearance="outlined">
                <mat-card-header>
                  <mat-card-title>
                    Galerie (glisser-déposer pour réordonner)
                  </mat-card-title>
                </mat-card-header>
                <mat-card-content class="mt-4 space-y-3">
                  <p class="sr-only" role="status" aria-live="polite">{{ uploadAnnouncement() }}</p>
                  @for (task of uploads(); track task.id) {
                    <div
                      class="flex flex-wrap items-center gap-4 rounded-lg border p-3"
                      [class.border-slate-200]="task.phase !== 'error'"
                      [class.border-red-300]="task.phase === 'error'"
                      [class.bg-red-50]="task.phase === 'error'"
                      [attr.data-testid]="'upload-' + task.phase"
                    >
                      <img
                        [src]="task.previewUrl"
                        alt=""
                        class="h-16 w-16 rounded border border-slate-200 object-cover"
                        [class.opacity-50]="task.phase !== 'error'"
                      />
                      <div class="min-w-48 flex-1 text-xs">
                        <p class="truncate font-semibold text-slate-900">{{ task.fileName }}</p>
                        @switch (task.phase) {
                          @case ('uploading') {
                            <p class="text-slate-600">Envoi… {{ task.progress }} %</p>
                          }
                          @case ('processing') {
                            <p class="text-slate-600">Conversion en WebP…</p>
                          }
                          @case ('error') {
                            <p class="text-red-800">{{ task.error }}</p>
                          }
                        }
                        @if (task.phase !== 'error') {
                          <div
                            role="progressbar"
                            [attr.aria-label]="'Envoi de ' + task.fileName"
                            aria-valuemin="0"
                            aria-valuemax="100"
                            [attr.aria-valuenow]="task.progress"
                            class="mt-1.5 h-1.5 w-full overflow-hidden rounded bg-slate-200"
                          >
                            <div
                              class="h-full bg-slate-900 transition-[width]"
                              [class.animate-pulse]="task.phase === 'processing'"
                              [style.width.%]="task.progress"
                            ></div>
                          </div>
                        }
                      </div>
                      @if (task.phase === 'error') {
                        <button mat-stroked-button type="button" (click)="dismissUpload(task.id)">
                          Retirer
                        </button>
                      }
                    </div>
                  }
                  @if (mediaItems().length === 0 && uploads().length === 0) {
                    <p class="text-sm text-slate-600">Aucun média pour ce produit.</p>
                  } @else if (mediaItems().length > 0) {
                    <div
                      cdkDropList
                      (cdkDropListDropped)="onDropMedia($event)"
                      class="space-y-3"
                    >
                      @for (item of mediaItems(); track item.id) {
                        <div
                          cdkDrag
                          class="flex flex-wrap items-center justify-between gap-4 rounded-lg border border-slate-200 bg-white p-3"
                        >
                          <div class="flex items-center gap-3">
                            <span class="cursor-grab text-slate-400" aria-hidden="true">⋮⋮</span>
                            <img
                              [src]="item.url"
                              [alt]="mediaAltFr(item.alt_i18n)"
                              class="h-16 w-16 rounded border border-slate-200 object-cover"
                            />
                            <div class="text-xs">
                              <p class="font-semibold text-slate-900">
                                {{ mediaRoleLabel(item.role) }} · {{ item.mime_type }}
                              </p>
                              <p class="text-slate-500">
                                Position {{ item.position }} · <code>{{ item.storage_key }}</code>
                              </p>
                              <p class="text-slate-600">
                                Alt FR : {{ mediaAltFr(item.alt_i18n) || '(vide)' }}
                              </p>
                            </div>
                          </div>
                          <button
                            mat-stroked-button
                            type="button"
                            [disabled]="busy()"
                            (click)="deleteMedia(item.id)"
                          >
                            Supprimer
                          </button>
                        </div>
                      }
                    </div>
                  }
                </mat-card-content>
              </mat-card>
            </div>
          </mat-tab>
        </mat-tab-group>
      }
    </section>
  `,
})
export class ProductEditPageComponent {
  readonly id = input<string | undefined>(undefined);

  private readonly api = inject(GelyanAPIService);
  private readonly router = inject(Router);
  private readonly confirmAction = inject(ConfirmActionService);
  protected readonly scopeService = inject(AdminScopeService);

  protected readonly unitMeasures = UNIT_MEASURES;
  protected readonly mediaRoles = MEDIA_ROLES;

  protected readonly isCreateMode = computed(() => !this.id());
  protected readonly activeStoreLocale = computed(
    () => this.scopeService.activeStore()?.locale ?? 'fr-FR',
  );

  protected readonly loading = signal(true);
  protected readonly busy = signal(false);
  protected readonly statusMessage = signal<string | null>(null);
  protected readonly errorMessage = signal<string | null>(null);

  protected readonly product = signal<AdminProductDetailDto | null>(null);
  /** Public single-unit prices (`min_qty = 1`, no customer group): the « Prix de base » card. */
  protected readonly basePrices = computed(() =>
    (this.product()?.prices ?? []).filter(
      (p) => p.customer_group_id == null && Number(p.min_qty) === 1,
    ),
  );
  /** Quantity breaks (`min_qty > 1`): the « Tarifs dégressifs » card, ascending quantity. */
  protected readonly tierPrices = computed(() =>
    (this.product()?.prices ?? [])
      .filter((p) => p.customer_group_id == null && Number(p.min_qty) > 1)
      .sort((a, b) => Number(a.min_qty) - Number(b.min_qty) || b.valid_from.localeCompare(a.valid_from)),
  );
  protected readonly taxClasses = signal<readonly AdminTaxClassDto[]>([]);
  protected readonly allAttributes = signal<readonly AdminAttributeDefinitionDto[]>([]);
  protected readonly attributeSets = signal<readonly AdminAttributeSetDto[]>([]);
  protected readonly flatCategories = signal<readonly AdminCategoryTreeNodeDto[]>([]);
  protected readonly mediaItems = signal<readonly ProductMediaDto[]>([]);

  // Form fields
  protected readonly sku = signal('');
  protected readonly status = signal('draft');
  protected readonly visibility = signal('catalog_search');
  protected readonly attributeSetId = signal('');
  protected readonly taxClassId = signal('');
  protected readonly weightGrams = signal('');
  protected readonly unitMeasure = signal('');
  protected readonly unitQuantity = signal('');
  protected readonly isWithdrawalExcluded = signal(false);
  protected readonly withdrawalExclusionReason = signal('');
  protected readonly gpsrMfrName = signal('');
  protected readonly gpsrMfrAddress = signal('');
  protected readonly gpsrMfrEmail = signal('');
  protected readonly gpsrEuName = signal('');
  protected readonly gpsrEuAddress = signal('');
  protected readonly gpsrEuEmail = signal('');
  protected readonly gpsrWarningFr = signal('');

  protected readonly name = signal('');
  protected readonly slug = signal('');
  protected readonly shortDescription = signal('');
  protected readonly description = signal('');
  protected readonly metaTitle = signal('');
  protected readonly metaDescription = signal('');

  protected readonly globalAttributes = signal<Record<string, unknown>>({});
  protected readonly i18nAttributes = signal<Record<string, unknown>>({});
  protected readonly selectedCategoryIds = signal<ReadonlySet<string>>(new Set());
  protected readonly selectedChannelIds = signal<ReadonlySet<string>>(new Set());

  protected readonly inventoryQty = signal('0');
  protected readonly manageStock = signal(true);
  protected readonly allowBackorder = signal(false);
  protected readonly lowStockThreshold = signal('');

  // Create-only initial price
  protected readonly initialPrice = signal('');

  // Price & promo forms
  protected readonly newPriceAmount = signal('');
  protected readonly newTierMinQty = signal('');
  protected readonly newTierPrice = signal('');
  protected readonly newPromoPrice = signal('');
  /** Empty = the promotion starts now (server clock); a past start is refused on published products. */
  protected readonly newPromoFrom = signal('');
  protected readonly newPromoTo = signal('');

  // Media upload
  protected readonly uploadRole = signal('gallery');
  protected readonly uploadAltFr = signal('');
  protected readonly dropzoneActive = signal(false);
  protected readonly uploads = signal<readonly MediaUploadTask[]>([]);
  protected readonly uploadAnnouncement = signal('');
  private uploadSeq = 0;

  private readonly snapshot = signal<ProductFormSnapshot | null>(null);

  protected readonly activeSetAttributes = computed(() => {
    const set = this.attributeSets().find((s) => s.id === this.attributeSetId());
    if (!set) return [];
    const byId = new Map(this.allAttributes().map((a) => [a.id, a]));
    return set.items
      .map((item) => byId.get(item.attribute_id))
      .filter((a): a is AdminAttributeDefinitionDto => Boolean(a));
  });

  protected readonly isDirty = computed(() => {
    const snap = this.snapshot();
    if (!snap) return true;
    return this.currentSnapshotKey() !== JSON.stringify(snap);
  });

  constructor() {
    effect(() => {
      const productId = this.id();
      const store = this.scopeService.activeStore();
      if (store) {
        void this.loadPageData(productId, store.id);
      }
    });
  }

  private currentSnapshot(): ProductFormSnapshot {
    return {
      status: this.status(),
      visibility: this.visibility(),
      attributeSetId: this.attributeSetId(),
      taxClassId: this.taxClassId(),
      weightGrams: this.weightGrams(),
      unitMeasure: this.unitMeasure(),
      unitQuantity: this.unitQuantity(),
      isWithdrawalExcluded: this.isWithdrawalExcluded(),
      withdrawalExclusionReason: this.withdrawalExclusionReason(),
      gpsrMfrName: this.gpsrMfrName(),
      gpsrMfrAddress: this.gpsrMfrAddress(),
      gpsrMfrEmail: this.gpsrMfrEmail(),
      gpsrEuName: this.gpsrEuName(),
      gpsrEuAddress: this.gpsrEuAddress(),
      gpsrEuEmail: this.gpsrEuEmail(),
      gpsrWarningFr: this.gpsrWarningFr(),
      name: this.name(),
      slug: this.slug(),
      shortDescription: this.shortDescription(),
      description: this.description(),
      metaTitle: this.metaTitle(),
      metaDescription: this.metaDescription(),
      attributesJson: stableJson(this.globalAttributes()),
      attributesI18nJson: stableJson(this.i18nAttributes()),
      categoryIdsJson: stableJson(Array.from(this.selectedCategoryIds())),
      channelIdsJson: stableJson(Array.from(this.selectedChannelIds())),
      inventoryQty: this.inventoryQty(),
      manageStock: this.manageStock(),
      allowBackorder: this.allowBackorder(),
      lowStockThreshold: this.lowStockThreshold(),
    };
  }

  private currentSnapshotKey(): string {
    return JSON.stringify(this.currentSnapshot());
  }

  private async loadPageData(productId: string | undefined, storeId: string): Promise<void> {
    this.loading.set(true);
    this.errorMessage.set(null);
    try {
      const [tcRes, attrRes, setRes, treeRes] = await Promise.all([
        firstValueFrom(this.api.listAdminTaxClasses({ class_type: 'product' })),
        firstValueFrom(this.api.listAdminAttributes()),
        firstValueFrom(this.api.listAdminAttributeSets()),
        firstValueFrom(this.api.getAdminCategoryTree({ store_id: storeId })),
      ]);
      this.taxClasses.set(tcRes.items);
      this.allAttributes.set(attrRes.items);
      this.attributeSets.set(setRes.items);
      this.flatCategories.set(flattenCategories(treeRes.roots));

      if (productId) {
        const detail = await firstValueFrom(this.api.getAdminProduct(productId));
        this.hydrateFromProduct(detail);
      } else {
        this.product.set(null);
        this.mediaItems.set([]);
        if (!this.taxClassId() && tcRes.items[0]) this.taxClassId.set(tcRes.items[0].id);
        if (!this.attributeSetId() && setRes.items[0]) {
          this.attributeSetId.set(setRes.items[0].id);
        }
        const ch = this.scopeService.activeChannel();
        if (ch && this.selectedChannelIds().size === 0) {
          this.selectedChannelIds.set(new Set([ch.id]));
        }
        this.snapshot.set(null);
      }
    } catch (err) {
      this.errorMessage.set(formatAdminApiError(err, 'Impossible de charger les données produit.'));
    } finally {
      this.loading.set(false);
    }
  }

  private hydrateFromProduct(detail: AdminProductDetailDto): void {
    this.product.set(detail);
    this.mediaItems.set([...detail.media]);
    this.sku.set(detail.sku);
    this.status.set(detail.status);
    this.visibility.set(detail.visibility);
    this.attributeSetId.set(detail.attribute_set_id);
    this.taxClassId.set(detail.tax_class_id);
    this.weightGrams.set(detail.weight_grams != null ? String(detail.weight_grams) : '');
    this.unitMeasure.set(detail.unit_measure ?? '');
    this.unitQuantity.set(detail.unit_quantity ?? '');
    this.isWithdrawalExcluded.set(detail.is_withdrawal_excluded);
    this.withdrawalExclusionReason.set(detail.withdrawal_exclusion_reason ?? '');

    const mfr = (detail.gpsr_manufacturer ?? {}) as Record<string, unknown>;
    this.gpsrMfrName.set(typeof mfr['name'] === 'string' ? mfr['name'] : '');
    this.gpsrMfrAddress.set(typeof mfr['address'] === 'string' ? mfr['address'] : '');
    this.gpsrMfrEmail.set(typeof mfr['email'] === 'string' ? mfr['email'] : '');

    const eu = (detail.gpsr_eu_responsible ?? {}) as Record<string, unknown>;
    this.gpsrEuName.set(typeof eu['name'] === 'string' ? eu['name'] : '');
    this.gpsrEuAddress.set(typeof eu['address'] === 'string' ? eu['address'] : '');
    this.gpsrEuEmail.set(typeof eu['email'] === 'string' ? eu['email'] : '');

    const warn = (detail.gpsr_safety_warnings_i18n ?? {}) as Record<string, unknown>;
    this.gpsrWarningFr.set(typeof warn['fr'] === 'string' ? warn['fr'] : '');

    const storeId = this.scopeService.activeStore()?.id;
    const tr =
      detail.translations.find((t) => t.store_id === storeId) ?? detail.translations[0] ?? null;
    this.name.set(tr?.name ?? '');
    this.slug.set(tr?.slug ?? '');
    this.shortDescription.set(tr?.short_description ?? '');
    this.description.set(tr?.description ?? '');
    this.metaTitle.set(tr?.meta_title ?? '');
    this.metaDescription.set(tr?.meta_description ?? '');

    this.globalAttributes.set({ ...(detail.attributes as Record<string, unknown>) });
    this.i18nAttributes.set({
      ...((tr?.attributes_i18n ?? {}) as Record<string, unknown>),
    });
    this.selectedCategoryIds.set(new Set(detail.categories.map((c) => c.category_id)));
    // The API lists EVERY channel with its `is_enabled` flag: only enabled ones are checked.
    this.selectedChannelIds.set(
      new Set(detail.channels.filter((c) => c.is_enabled).map((c) => c.channel_id)),
    );

    this.inventoryQty.set(detail.inventory.quantity);
    this.manageStock.set(detail.inventory.manage_stock);
    this.allowBackorder.set(detail.inventory.allow_backorder);
    this.lowStockThreshold.set(detail.inventory.low_stock_threshold ?? '');

    this.snapshot.set(this.currentSnapshot());
  }

  protected attrLabelFr(attr: AdminAttributeDefinitionDto): string {
    const obj = attr.label_i18n as Record<string, unknown>;
    return (typeof obj['fr'] === 'string' && obj['fr']) || attr.code;
  }

  protected optionLabelFr(i18n: unknown, fallback: string): string {
    if (i18n && typeof i18n === 'object') {
      const obj = i18n as Record<string, unknown>;
      if (typeof obj['fr'] === 'string' && obj['fr']) return obj['fr'];
    }
    return fallback;
  }

  protected mediaAltFr(altI18n: unknown): string {
    if (altI18n && typeof altI18n === 'object') {
      const obj = altI18n as Record<string, unknown>;
      if (typeof obj['fr'] === 'string') return obj['fr'];
    }
    return '';
  }

  protected stringAttrValue(attr: AdminAttributeDefinitionDto): string {
    const bag = attr.is_translatable ? this.i18nAttributes() : this.globalAttributes();
    const val = bag[attr.code];
    return val == null ? '' : String(val);
  }

  protected boolAttrValue(attr: AdminAttributeDefinitionDto): boolean {
    const bag = attr.is_translatable ? this.i18nAttributes() : this.globalAttributes();
    return bag[attr.code] === true;
  }

  protected isMultiSelected(attr: AdminAttributeDefinitionDto, optCode: string): boolean {
    const bag = attr.is_translatable ? this.i18nAttributes() : this.globalAttributes();
    const val = bag[attr.code];
    return Array.isArray(val) && val.includes(optCode);
  }

  protected setAttrValue(attr: AdminAttributeDefinitionDto, value: unknown): void {
    const target = attr.is_translatable ? this.i18nAttributes : this.globalAttributes;
    const next = { ...target() };
    if (value === null || value === '') {
      delete next[attr.code];
    } else {
      next[attr.code] = value;
    }
    target.set(next);
  }

  protected setIntAttrValue(attr: AdminAttributeDefinitionDto, raw: string): void {
    if (!raw.trim()) {
      this.setAttrValue(attr, null);
      return;
    }
    const parsed = Number.parseInt(raw, 10);
    if (Number.isFinite(parsed)) {
      this.setAttrValue(attr, parsed);
    }
  }

  protected toggleMultiValue(
    attr: AdminAttributeDefinitionDto,
    optCode: string,
    checked: boolean,
  ): void {
    const bag = attr.is_translatable ? this.i18nAttributes() : this.globalAttributes();
    const current = Array.isArray(bag[attr.code]) ? [...(bag[attr.code] as string[])] : [];
    const next = checked
      ? Array.from(new Set([...current, optCode]))
      : current.filter((c) => c !== optCode);
    this.setAttrValue(attr, next.length > 0 ? next : null);
  }

  protected toggleCategory(catId: string, checked: boolean): void {
    const next = new Set(this.selectedCategoryIds());
    if (checked) next.add(catId);
    else next.delete(catId);
    this.selectedCategoryIds.set(next);
  }

  /**
   * Explicit state for EVERY known channel: unchecked channels are sent with
   * `is_enabled: false` (the API upserts the given rows and never infers removals).
   */
  private channelAssignments(): { channel_id: string; is_enabled: boolean }[] {
    const selected = this.selectedChannelIds();
    const known = new Set<string>([
      ...this.scopeService.channels().map((c) => c.id),
      ...(this.product()?.channels ?? []).map((c) => c.channel_id),
      ...selected,
    ]);
    return Array.from(known).map((channel_id) => ({
      channel_id,
      is_enabled: selected.has(channel_id),
    }));
  }

  protected toggleChannel(chId: string, checked: boolean): void {
    const next = new Set(this.selectedChannelIds());
    if (checked) next.add(chId);
    else next.delete(chId);
    this.selectedChannelIds.set(next);
  }

  private buildGpsrObject(
    name: string,
    address: string,
    email: string,
  ): Record<string, string> | null {
    if (!name.trim() && !address.trim() && !email.trim()) return null;
    const obj: Record<string, string> = {};
    if (name.trim()) obj['name'] = name.trim();
    if (address.trim()) obj['address'] = address.trim();
    if (email.trim()) obj['email'] = email.trim();
    return obj;
  }

  protected async saveProduct(): Promise<void> {
    const store = this.scopeService.activeStore();
    const channel = this.scopeService.activeChannel();
    if (!store) return;

    this.busy.set(true);
    this.errorMessage.set(null);
    this.statusMessage.set(null);

    try {
      if (this.isCreateMode()) {
        const gpsrMfr = this.buildGpsrObject(
          this.gpsrMfrName(),
          this.gpsrMfrAddress(),
          this.gpsrMfrEmail(),
        );
        const gpsrEu = this.buildGpsrObject(
          this.gpsrEuName(),
          this.gpsrEuAddress(),
          this.gpsrEuEmail(),
        );
        const created = await firstValueFrom(
          this.api.createAdminProduct({
            sku: this.sku().trim(),
            attribute_set_id: this.attributeSetId(),
            tax_class_id: this.taxClassId(),
            status: this.status(),
            visibility: this.visibility(),
            weight_grams: this.weightGrams().trim()
              ? Number.parseInt(this.weightGrams(), 10)
              : null,
            unit_measure: this.unitMeasure() || null,
            unit_quantity: this.unitQuantity().trim() || null,
            is_withdrawal_excluded: this.isWithdrawalExcluded(),
            withdrawal_exclusion_reason: this.isWithdrawalExcluded()
              ? this.withdrawalExclusionReason().trim() || null
              : null,
            gpsr_manufacturer: gpsrMfr,
            gpsr_eu_responsible: gpsrEu,
            gpsr_safety_warnings_i18n: this.gpsrWarningFr().trim()
              ? { fr: this.gpsrWarningFr().trim() }
              : null,
            attributes: this.globalAttributes(),
            channels: this.channelAssignments(),
            category_ids: Array.from(this.selectedCategoryIds()),
            translations: [
              {
                store_id: store.id,
                name: this.name().trim(),
                slug: this.slug().trim(),
                short_description: this.shortDescription().trim() || null,
                description: this.description().trim() || null,
                meta_title: this.metaTitle().trim() || null,
                meta_description: this.metaDescription().trim() || null,
                attributes_i18n: this.i18nAttributes(),
              },
            ],
            inventory: {
              quantity: this.inventoryQty().trim() || '0',
              manage_stock: this.manageStock(),
              allow_backorder: this.allowBackorder(),
              low_stock_threshold: this.lowStockThreshold().trim() || null,
            },
            initial_price:
              this.initialPrice().trim() && channel
                ? {
                    channel_id: channel.id,
                    currency_code: 'EUR',
                    price: this.initialPrice().trim(),
                    min_qty: '1',
                    tax_included: true,
                    close_overlapping_open: true,
                  }
                : null,
          }),
        );
        this.statusMessage.set(`Produit « ${created.sku} » créé.`);
        await this.router.navigate(['/products', created.id]);
        return;
      }

      const snap = this.snapshot();
      const prod = this.product();
      if (!snap || !prod || !this.isDirty()) return;

      const cur = this.currentSnapshot();
      const patch: UpdateAdminProductRequestDto = {};

      if (cur.status !== snap.status) patch.status = cur.status;
      if (cur.visibility !== snap.visibility) patch.visibility = cur.visibility;
      if (cur.attributeSetId !== snap.attributeSetId) patch.attribute_set_id = cur.attributeSetId;
      if (cur.taxClassId !== snap.taxClassId) patch.tax_class_id = cur.taxClassId;
      if (cur.weightGrams !== snap.weightGrams) {
        if (!cur.weightGrams.trim()) patch.clear_weight_grams = true;
        else patch.weight_grams = Number.parseInt(cur.weightGrams, 10);
      }
      if (cur.unitMeasure !== snap.unitMeasure || cur.unitQuantity !== snap.unitQuantity) {
        if (!cur.unitMeasure && !cur.unitQuantity.trim()) {
          patch.clear_unit_pricing = true;
        } else {
          patch.unit_measure = cur.unitMeasure || null;
          patch.unit_quantity = cur.unitQuantity.trim() || null;
        }
      }
      if (cur.isWithdrawalExcluded !== snap.isWithdrawalExcluded) {
        patch.is_withdrawal_excluded = cur.isWithdrawalExcluded;
      }
      if (cur.withdrawalExclusionReason !== snap.withdrawalExclusionReason) {
        if (!cur.withdrawalExclusionReason.trim()) {
          patch.clear_withdrawal_exclusion_reason = true;
        } else {
          patch.withdrawal_exclusion_reason = cur.withdrawalExclusionReason.trim();
        }
      }
      if (
        cur.gpsrMfrName !== snap.gpsrMfrName ||
        cur.gpsrMfrAddress !== snap.gpsrMfrAddress ||
        cur.gpsrMfrEmail !== snap.gpsrMfrEmail
      ) {
        const obj = this.buildGpsrObject(cur.gpsrMfrName, cur.gpsrMfrAddress, cur.gpsrMfrEmail);
        if (obj) patch.gpsr_manufacturer = obj;
        else patch.clear_gpsr_manufacturer = true;
      }
      if (
        cur.gpsrEuName !== snap.gpsrEuName ||
        cur.gpsrEuAddress !== snap.gpsrEuAddress ||
        cur.gpsrEuEmail !== snap.gpsrEuEmail
      ) {
        const obj = this.buildGpsrObject(cur.gpsrEuName, cur.gpsrEuAddress, cur.gpsrEuEmail);
        if (obj) patch.gpsr_eu_responsible = obj;
        else patch.clear_gpsr_eu_responsible = true;
      }
      if (cur.gpsrWarningFr !== snap.gpsrWarningFr) {
        if (!cur.gpsrWarningFr.trim()) patch.clear_gpsr_safety_warnings_i18n = true;
        else patch.gpsr_safety_warnings_i18n = { fr: cur.gpsrWarningFr.trim() };
      }
      if (cur.attributesJson !== snap.attributesJson) {
        patch.attributes = this.globalAttributes();
      }
      if (
        cur.name !== snap.name ||
        cur.slug !== snap.slug ||
        cur.shortDescription !== snap.shortDescription ||
        cur.description !== snap.description ||
        cur.metaTitle !== snap.metaTitle ||
        cur.metaDescription !== snap.metaDescription ||
        cur.attributesI18nJson !== snap.attributesI18nJson
      ) {
        patch.translations = [
          {
            store_id: store.id,
            name: cur.name.trim(),
            slug: cur.slug.trim(),
            short_description: cur.shortDescription.trim() || null,
            description: cur.description.trim() || null,
            meta_title: cur.metaTitle.trim() || null,
            meta_description: cur.metaDescription.trim() || null,
            attributes_i18n: this.i18nAttributes(),
          },
        ];
      }
      if (cur.categoryIdsJson !== snap.categoryIdsJson) {
        patch.category_ids = Array.from(this.selectedCategoryIds());
      }
      if (cur.channelIdsJson !== snap.channelIdsJson) {
        patch.channels = this.channelAssignments();
      }
      if (
        cur.inventoryQty !== snap.inventoryQty ||
        cur.manageStock !== snap.manageStock ||
        cur.allowBackorder !== snap.allowBackorder ||
        cur.lowStockThreshold !== snap.lowStockThreshold
      ) {
        patch.inventory = {
          quantity: cur.inventoryQty.trim() || '0',
          manage_stock: cur.manageStock,
          allow_backorder: cur.allowBackorder,
          low_stock_threshold: cur.lowStockThreshold.trim() || null,
        };
      }

      const updated = await firstValueFrom(this.api.updateAdminProduct(prod.id, patch));
      this.hydrateFromProduct(updated);
      this.statusMessage.set('Produit enregistré (seuls les champs modifiés ont été envoyés).');
    } catch (err) {
      this.errorMessage.set(formatAdminApiError(err, "Impossible d'enregistrer le produit."));
    } finally {
      this.busy.set(false);
    }
  }

  protected isValidTierQty(raw: string): boolean {
    const n = Number(raw.trim());
    return Number.isInteger(n) && n >= 2;
  }

  /**
   * A running break that is not cheaper than the base price currently charged never applies
   * (the cart charges the lowest price among the reached breaks).
   */
  protected isIneffectiveTier(pr: AdminProductPriceDto): boolean {
    const now = Date.now();
    const running = (p: AdminProductPriceDto) =>
      Date.parse(p.valid_from) <= now && (p.valid_to == null || Date.parse(p.valid_to) > now);
    const base = this.basePrices().find(running);
    return !!base && running(pr) && Number(pr.price.amount) >= Number(base.price.amount);
  }

  protected async addTierPrice(event: Event): Promise<void> {
    event.preventDefault();
    const prod = this.product();
    const channel = this.scopeService.activeChannel();
    if (!prod || !channel || !this.isValidTierQty(this.newTierMinQty())) return;
    this.busy.set(true);
    this.errorMessage.set(null);
    try {
      await firstValueFrom(
        this.api.createAdminProductPrice(prod.id, {
          channel_id: channel.id,
          currency_code: 'EUR',
          price: this.newTierPrice().trim(),
          min_qty: String(Number(this.newTierMinQty().trim())),
          tax_included: true,
          close_overlapping_open: true,
        }),
      );
      this.statusMessage.set(`Palier « dès ${this.newTierMinQty().trim()} unités » enregistré.`);
      this.newTierMinQty.set('');
      this.newTierPrice.set('');
      await this.refreshPricing(prod.id);
    } catch (err) {
      this.errorMessage.set(formatAdminApiError(err, "Impossible d'ajouter le palier."));
    } finally {
      this.busy.set(false);
    }
  }

  /**
   * Reload prices, promotions, history and Omnibus only — never re-hydrate the form fields
   * (that would silently drop unsaved edits made in other tabs).
   */
  private async refreshPricing(productId: string): Promise<void> {
    const fresh = await firstValueFrom(this.api.getAdminProduct(productId));
    this.product.update((current) =>
      current
        ? {
            ...current,
            prices: fresh.prices,
            promotions: fresh.promotions,
            price_history: fresh.price_history,
            omnibus: fresh.omnibus,
            unit_price: fresh.unit_price,
            can_delete: fresh.can_delete,
          }
        : fresh,
    );
  }

  protected async addPrice(event: Event): Promise<void> {
    event.preventDefault();
    const prod = this.product();
    const channel = this.scopeService.activeChannel();
    if (!prod || !channel) return;
    this.busy.set(true);
    this.errorMessage.set(null);
    try {
      await firstValueFrom(
        this.api.createAdminProductPrice(prod.id, {
          channel_id: channel.id,
          currency_code: 'EUR',
          price: this.newPriceAmount().trim(),
          min_qty: '1',
          tax_included: true,
          close_overlapping_open: true,
        }),
      );
      this.newPriceAmount.set('');
      this.statusMessage.set('Nouveau prix appliqué (l\'ancien est conservé dans l\'historique).');
      await this.refreshPricing(prod.id);
    } catch (err) {
      this.errorMessage.set(formatAdminApiError(err, "Impossible d'ajouter le tarif."));
    } finally {
      this.busy.set(false);
    }
  }

  /**
   * Mirrors the backend Omnibus evidence guard: never-started periods (or any period of a draft
   * product) can be deleted, running periods are ended now, and past periods of a published
   * product are kept (`409 *_period_locked`).
   */
  protected periodRemovalLabel(validFrom: string, validTo: string | null | undefined): string | null {
    const now = Date.now();
    if (this.product()?.status === 'draft' || Date.parse(validFrom) > now) {
      return 'Supprimer';
    }
    if (validTo == null || Date.parse(validTo) > now) {
      return 'Terminer maintenant';
    }
    return null;
  }

  /**
   * The public base price (`min_qty = 1`, no customer group) currently charged on a published
   * product: it can only be REPLACED (adding a new price closes it automatically), never ended on
   * its own — the product would lose its price. Mirrors `409 running_base_price_required`.
   */
  protected isRunningPublicBasePrice(pr: AdminProductPriceDto): boolean {
    const now = Date.now();
    return (
      this.product()?.status === 'active' &&
      pr.customer_group_id == null &&
      Number(pr.min_qty) === 1 &&
      Date.parse(pr.valid_from) <= now &&
      (pr.valid_to == null || Date.parse(pr.valid_to) > now)
    );
  }

  protected priceRemovalLabel(pr: AdminProductPriceDto): string | null {
    return this.isRunningPublicBasePrice(pr)
      ? null
      : this.periodRemovalLabel(pr.valid_from, pr.valid_to);
  }

  protected async deletePrice(priceId: string): Promise<void> {
    const prod = this.product();
    if (!prod) return;
    const pr = prod.prices.find((p) => p.id === priceId);
    const label = pr ? this.priceRemovalLabel(pr) : null;
    const confirmed = await this.confirmAction.confirm({
      title:
        pr && Number(pr.min_qty) > 1
          ? label === 'Terminer maintenant'
            ? `Terminer le palier « dès ${pr.min_qty} unités » maintenant ?`
            : `Supprimer le palier « dès ${pr.min_qty} unités » ?`
          : label === 'Terminer maintenant'
            ? 'Terminer ce tarif maintenant ?'
            : 'Supprimer ce tarif ?',
      message:
        label === 'Terminer maintenant'
          ? "Le tarif s'arrête immédiatement et reste conservé comme preuve Omnibus. Cette action est irréversible."
          : 'Le tarif sera supprimé définitivement.',
      confirmLabel: label ?? 'Supprimer',
      destructive: true,
    });
    if (!confirmed) return;
    this.busy.set(true);
    this.errorMessage.set(null);
    try {
      await firstValueFrom(this.api.deleteAdminProductPrice(prod.id, priceId));
      await this.refreshPricing(prod.id);
      this.statusMessage.set('Tarif supprimé ou terminé.');
    } catch (err) {
      this.errorMessage.set(formatAdminApiError(err, 'Impossible de supprimer le tarif.'));
    } finally {
      this.busy.set(false);
    }
  }

  protected async addPromotion(event: Event): Promise<void> {
    event.preventDefault();
    const prod = this.product();
    const channel = this.scopeService.activeChannel();
    if (!prod || !channel) return;
    this.busy.set(true);
    this.errorMessage.set(null);
    try {
      await firstValueFrom(
        this.api.createAdminProductPromotion(prod.id, {
          channel_id: channel.id,
          currency_code: 'EUR',
          tax_included: true,
          promotional_price: this.newPromoPrice().trim(),
          valid_from: this.newPromoFrom().trim() || undefined,
          valid_to: this.newPromoTo().trim() || null,
        }),
      );
      this.newPromoPrice.set('');
      this.newPromoFrom.set('');
      this.newPromoTo.set('');
      await this.refreshPricing(prod.id);
      this.statusMessage.set('Promotion ajoutée (Omnibus recalculé).');
    } catch (err) {
      this.errorMessage.set(formatAdminApiError(err, "Impossible d'ajouter la promotion."));
    } finally {
      this.busy.set(false);
    }
  }

  protected async deletePromotion(promoId: string): Promise<void> {
    const prod = this.product();
    if (!prod) return;
    const promo = prod.promotions.find((p) => p.id === promoId);
    const label = promo ? this.periodRemovalLabel(promo.valid_from, promo.valid_to) : null;
    const confirmed = await this.confirmAction.confirm({
      title:
        label === 'Terminer maintenant'
          ? 'Terminer cette promotion maintenant ?'
          : 'Supprimer cette promotion ?',
      message:
        label === 'Terminer maintenant'
          ? "La promotion s'arrête immédiatement et reste conservée comme preuve Omnibus. Cette action est irréversible."
          : 'La promotion sera supprimée définitivement.',
      confirmLabel: label ?? 'Supprimer',
      destructive: true,
    });
    if (!confirmed) return;
    this.busy.set(true);
    this.errorMessage.set(null);
    try {
      await firstValueFrom(this.api.deleteAdminProductPromotion(prod.id, promoId));
      await this.refreshPricing(prod.id);
      this.statusMessage.set('Promotion supprimée ou terminée.');
    } catch (err) {
      this.errorMessage.set(formatAdminApiError(err, 'Impossible de supprimer la promotion.'));
    } finally {
      this.busy.set(false);
    }
  }

  protected mediaRoleLabel(role: string): string {
    return MEDIA_ROLE_LABELS[role] ?? role;
  }

  protected onDropzoneDragOver(event: DragEvent): void {
    event.preventDefault();
    this.dropzoneActive.set(true);
  }

  protected onDropzoneDrop(event: DragEvent): void {
    event.preventDefault();
    this.dropzoneActive.set(false);
    void this.uploadFiles(Array.from(event.dataTransfer?.files ?? []));
  }

  protected onFilesChosen(event: Event): void {
    const input = event.target as HTMLInputElement;
    const files = Array.from(input.files ?? []);
    // Reset so choosing the same file again re-triggers `change`.
    input.value = '';
    void this.uploadFiles(files);
  }

  protected dismissUpload(taskId: number): void {
    const task = this.uploads().find((t) => t.id === taskId);
    if (task) URL.revokeObjectURL(task.previewUrl);
    this.uploads.update((list) => list.filter((t) => t.id !== taskId));
  }

  /** Uploads start immediately on selection/drop, one after the other, with live progress. */
  private async uploadFiles(files: File[]): Promise<void> {
    const prod = this.product();
    const images = files.filter((f) => f.type.startsWith('image/'));
    if (!prod || images.length === 0) return;
    const role = this.uploadRole();
    const altFr = this.uploadAltFr().trim() || undefined;
    this.uploadAltFr.set('');

    const tasks: MediaUploadTask[] = images.map((file) => ({
      id: ++this.uploadSeq,
      fileName: file.name,
      previewUrl: URL.createObjectURL(file),
      progress: 0,
      phase: 'uploading',
      error: null,
      file,
    }));
    this.uploads.update((list) => [...list, ...tasks]);
    this.uploadAnnouncement.set(
      tasks.length > 1 ? `Envoi de ${tasks.length} images…` : `Envoi de ${tasks[0]!.fileName}…`,
    );

    for (const task of tasks) {
      if (task.file.size > MAX_MEDIA_UPLOAD_BYTES) {
        this.patchUpload(task.id, {
          phase: 'error',
          error: 'Image trop lourde : 10 Mo maximum.',
        });
        continue;
      }
      try {
        const created = await new Promise<ProductMediaDto>((resolve, reject) => {
          this.api
            .uploadAdminProductMedia(
              prod.id,
              { file: task.file, role, alt_fr: altFr },
              { observe: 'events', reportProgress: true },
            )
            .subscribe({
              next: (event: HttpEvent<ProductMediaDto>) => {
                if (event.type === HttpEventType.UploadProgress) {
                  const pct = event.total ? Math.round((event.loaded * 100) / event.total) : 0;
                  this.patchUpload(task.id, {
                    progress: Math.min(pct, 100),
                    phase: pct >= 100 ? 'processing' : 'uploading',
                  });
                } else if (event.type === HttpEventType.Response && event.body) {
                  resolve(event.body);
                }
              },
              error: reject,
            });
        });
        URL.revokeObjectURL(task.previewUrl);
        this.uploads.update((list) => list.filter((t) => t.id !== task.id));
        // A new 'main' image demotes the previous one: re-read roles from the server order.
        this.mediaItems.update((items) =>
          [
            ...items.map((m) =>
              created.role === 'main' && m.role === 'main' ? { ...m, role: 'gallery' } : m,
            ),
            created,
          ].sort((x, y) => x.position - y.position),
        );
        this.uploadAnnouncement.set(`${task.fileName} ajoutée à la galerie.`);
      } catch (err) {
        this.patchUpload(task.id, {
          phase: 'error',
          error: formatAdminApiError(err, "Impossible de téléverser l'image."),
        });
        this.uploadAnnouncement.set(`Échec de l'envoi de ${task.fileName}.`);
      }
    }
  }

  private patchUpload(taskId: number, patch: Partial<MediaUploadTask>): void {
    this.uploads.update((list) => list.map((t) => (t.id === taskId ? { ...t, ...patch } : t)));
  }

  protected async onDropMedia(event: CdkDragDrop<ProductMediaDto[]>): Promise<void> {
    const prod = this.product();
    if (!prod || event.previousIndex === event.currentIndex) return;
    const copy = [...this.mediaItems()];
    moveItemInArray(copy, event.previousIndex, event.currentIndex);
    this.mediaItems.set(copy);
    this.busy.set(true);
    this.errorMessage.set(null);
    try {
      const res = await firstValueFrom(
        this.api.reorderAdminProductMedia(prod.id, {
          media_ids: copy.map((m) => m.id),
        }),
      );
      this.mediaItems.set([...res.items]);
      this.statusMessage.set('Ordre de la galerie mis à jour.');
    } catch (err) {
      this.errorMessage.set(formatAdminApiError(err, 'Impossible de réordonner les médias.'));
    } finally {
      this.busy.set(false);
    }
  }

  protected async deleteMedia(mediaId: string): Promise<void> {
    const prod = this.product();
    if (!prod) return;
    const confirmed = await this.confirmAction.confirm({
      title: 'Supprimer cette image ?',
      message: "L'image et son fichier WebP seront supprimés définitivement.",
      confirmLabel: 'Supprimer définitivement',
      destructive: true,
    });
    if (!confirmed) return;
    this.busy.set(true);
    this.errorMessage.set(null);
    try {
      await firstValueFrom(this.api.deleteAdminProductMedia(prod.id, mediaId));
      // Only the gallery changes: never re-hydrate the whole form (it would drop unsaved edits).
      this.mediaItems.update((items) => items.filter((m) => m.id !== mediaId));
      this.statusMessage.set('Média supprimé.');
    } catch (err) {
      this.errorMessage.set(formatAdminApiError(err, 'Impossible de supprimer le média.'));
    } finally {
      this.busy.set(false);
    }
  }

  protected async archiveProduct(): Promise<void> {
    const prod = this.product();
    if (!prod) return;
    const confirmed = await this.confirmAction.confirm({
      title: `Archiver « ${prod.sku} » ?`,
      message:
        "Le produit disparaît de la boutique et de la recherche. Son historique de prix et de commandes est conservé ; il pourra être réactivé.",
      confirmLabel: 'Archiver',
    });
    if (!confirmed) return;
    this.busy.set(true);
    this.errorMessage.set(null);
    try {
      const archived = await firstValueFrom(this.api.archiveAdminProduct(prod.id));
      this.hydrateFromProduct(archived);
      this.statusMessage.set('Produit archivé.');
    } catch (err) {
      this.errorMessage.set(formatAdminApiError(err, "Impossible d'archiver le produit."));
    } finally {
      this.busy.set(false);
    }
  }

  protected async deleteDraft(): Promise<void> {
    const prod = this.product();
    if (!prod) return;
    const confirmed = await this.confirmAction.confirm({
      title: `Supprimer le brouillon « ${prod.sku} » ?`,
      message:
        'Le brouillon, ses prix, son stock et ses images seront supprimés définitivement (le SKU sera libéré).',
      confirmLabel: 'Supprimer définitivement',
      destructive: true,
    });
    if (!confirmed) return;
    this.busy.set(true);
    this.errorMessage.set(null);
    try {
      await firstValueFrom(this.api.deleteAdminDraftProduct(prod.id));
      await this.router.navigate(['/products']);
    } catch (err) {
      this.errorMessage.set(formatAdminApiError(err, 'Impossible de supprimer le brouillon.'));
    } finally {
      this.busy.set(false);
    }
  }
}

import { NgComponentOutlet, NgOptimizedImage } from '@angular/common';
import { Component, computed, DOCUMENT, effect, inject, input, signal, untracked, viewChild, viewChildren, type ElementRef } from '@angular/core';
import { applyEach, FormField, form, disabled, email, maxLength, pattern, required, validate } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatCheckboxModule } from '@angular/material/checkbox';
import { MatChipsModule } from '@angular/material/chips';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatMenuModule } from '@angular/material/menu';
import { MatSlideToggleModule } from '@angular/material/slide-toggle';
import { ActivatedRoute, Router, RouterLink } from '@angular/router';
import { type AdminDetailTabExtension, flattenAdminExtensions, PRODUCT_DETAIL_TABS } from '@gelyan/admin-sdk';
import {
  type AdminAttributeDefinitionDto, type AdminAttributeSetDto, type AdminCategoryTreeNodeDto,
  type AdminProductDetailDto, type AdminScopeStoreDto, type AdminTaxClassDto, type ProductMediaDto,
  type ProductStatusDto, type ProductTypeDto, type ProductVisibilityDto,
  type UpdateAdminProductRequestDto, GelyanAPIService, listAdminTaxRulesResource,
  listAdminWithdrawalExclusionReasonsResource,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { normalizeAdminDecimal } from '../core/admin-decimal';
import { adminProblemCode } from '../core/admin-error';
import { AdminScopeService } from '../core/admin-scope.service';
import {
  COMPLETENESS_LABELS, frenchCatalogLabel, PRODUCT_STATUS_LABELS, PRODUCT_VISIBILITY_LABELS,
  productStatusLabel, productTaxClassLabel, productTypeFullLabel,
} from '../core/admin-status-labels';
import { ConfirmActionService } from '../core/confirm-action.service';
import { AdminAlertComponent } from '../ui/admin-alert.component';
import { AdminIconComponent, type AdminIconName } from '../ui/admin-icon.component';
import { AdminSaveBarComponent } from '../ui/admin-save-bar.component';
import { AdminStatusBadgeComponent } from '../ui/admin-status-badge.component';
import { ProductCharacteristicsComponent } from './product/product-characteristics.component';
import { ProductLinksComponent } from './product/product-links.component';
import { ProductMediaComponent } from './product/product-media.component';
import { ProductPricingComponent, priceIsRunning } from './product/product-pricing.component';
import { ProductVariantsSectionComponent } from './product/product-variants-section.component';

function decimalValue(raw: string): string | null {
  return normalizeAdminDecimal(raw, { maxFractionDigits: 4 });
}

const EMPTY_PRODUCT = {
  productType: 'simple' as ProductTypeDto,
  sku: '',
  status: 'draft' as const,
  visibility: 'catalog_search' as const,
  attributeSetId: '',
  taxClassId: '',
  weightGrams: '',
  unitMeasure: '',
  unitQuantity: '',
  rapidlyPerishable: false,
  isWithdrawalExcluded: false,
  withdrawalExclusionReason: '',
  gpsrMfrName: '',
  gpsrMfrAddress: '',
  gpsrMfrEmail: '',
  gpsrEuName: '',
  gpsrEuAddress: '',
  gpsrEuEmail: '',
  gpsrWarningFr: '',
  name: '',
  slug: '',
  shortDescription: '',
  description: '',
  metaTitle: '',
  metaDescription: '',
  inventoryQty: '0',
  manageStock: true,
  allowBackorder: false,
  lowStockThreshold: '',
  initialPrice: '',
};
type ProductForm = Omit<typeof EMPTY_PRODUCT, 'status' | 'visibility' | 'productType'> & {
  productType: ProductTypeDto;
  status: ProductStatusDto;
  visibility: ProductVisibilityDto;
};

const PRODUCT_TYPE_CARDS: readonly {
  type: ProductTypeDto;
  title: string;
  description: string;
  example: string;
  icon: AdminIconName;
}[] = [
  {
    type: 'simple',
    title: 'Produit simple',
    description: 'Un article physique avec son prix, son stock et son poids.',
    example: 'ex. Bonnet Torv en mérinos',
    icon: 'products',
  },
  {
    type: 'configurable',
    title: 'Produit configurable',
    description: 'Un produit décliné en variantes (couleur, taille…). Prix et stock se gèrent sur chaque variante.',
    example: 'ex. Hoodie Essentiel Kopang',
    icon: 'layers',
  },
  {
    type: 'virtual',
    title: 'Produit virtuel',
    description: 'Un article sans livraison : atelier, service, carte. Ni poids, ni adresse de livraison.',
    example: 'ex. Carte atelier entretien cuir',
    icon: 'mail',
  },
];
type ProductFormSnapshot = ProductForm & {
  attributesJson: string;
  attributesI18nJson: string;
  categoryIdsJson: string;
  channelIdsJson: string;
};

const SECTIONS = [
  { id: 'general', label: 'Général', fields: ['name', 'shortDescription', 'description', 'sku'] },
  { id: 'media', label: 'Médias', fields: [] },
  { id: 'pricing', label: 'Prix', fields: ['unitMeasure', 'unitQuantity', 'initialPrice'] },
  { id: 'stock', label: 'Stock', fields: ['inventoryQty', 'lowStockThreshold', 'manageStock', 'allowBackorder'] },
  { id: 'characteristics', label: 'Caractéristiques', fields: ['attributesJson', 'attributesI18nJson'] },
  { id: 'compliance', label: 'Conformité', fields: ['gpsrMfrName', 'gpsrMfrAddress', 'gpsrMfrEmail', 'gpsrEuName', 'gpsrEuAddress', 'gpsrEuEmail', 'gpsrWarningFr', 'rapidlyPerishable', 'isWithdrawalExcluded', 'withdrawalExclusionReason'] },
  { id: 'seo', label: 'Référencement', fields: ['slug', 'metaTitle', 'metaDescription'] },
] as const;

const SAVE_SECTIONS = [...SECTIONS, { label: 'Publication', fields: ['status', 'visibility', 'channelIdsJson'] }, {
  label: 'Organisation', fields: ['attributeSetId', 'taxClassId', 'weightGrams', 'categoryIdsJson'],
}] as const;

const COMPLETENESS_SECTIONS = {
  missing_image: 'media',
  missing_gpsr_manufacturer: 'compliance',
  missing_category: 'organisation',
  missing_required_attribute: 'characteristics',
  missing_active_variants: 'variants',
} as const;

const UNIT_MEASURES = [
  { id: '', label: 'Aucune' }, { id: 'kg', label: 'Kilogramme (kg)' }, { id: 'g', label: 'Gramme (g)' },
  { id: 'l', label: 'Litre (l)' }, { id: 'ml', label: 'Millilitre (ml)' }, { id: 'm', label: 'Mètre (m)' },
  { id: 'piece', label: 'Pièce' }, { id: 'pair', label: 'Paire' },
];

function productSaveError(error: unknown): string {
  switch (adminProblemCode(error)) {
    case 'product_sku_already_exists': return 'Ce SKU est déjà utilisé par un autre produit.';
    case 'product_sku_locked': return 'Le SKU est verrouillé dès la première publication.';
    case 'product_slug_already_exists': return 'Cette adresse est déjà utilisée par un autre produit.';
    case 'invalid_product_attributes': return 'Renseignez les caractéristiques obligatoires de chaque boutique où le produit est en ligne.';
    case 'attribute_set_locked_by_variants': return "Le jeu d'attributs ne peut pas être modifié tant que le produit possède des axes ou des variantes.";
    case 'configurable_has_variants': return 'Dissociez ou supprimez d’abord les variantes avant de supprimer ce brouillon configurable.';
    case 'configurable_managed_by_variants': return 'Le prix et le stock d’un produit configurable sont gérés directement sur ses variantes.';
    default: return "Impossible d'enregistrer le produit. Vérifiez les champs et réessayez.";
  }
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
    AdminAlertComponent, AdminIconComponent, AdminSaveBarComponent, AdminStatusBadgeComponent,
    FormField, MatButtonModule, MatCheckboxModule, MatChipsModule, MatFormFieldModule, MatInputModule,
    MatMenuModule, MatSlideToggleModule, NgComponentOutlet, NgOptimizedImage, ProductCharacteristicsComponent,
    ProductLinksComponent, ProductMediaComponent, ProductPricingComponent, ProductVariantsSectionComponent, RouterLink,
  ],
  templateUrl: './product-edit-page.component.html',
  styleUrl: './product-edit-page.component.css',
})
export class ProductEditPageComponent {
  readonly id = input<string | undefined>();
  private readonly api = inject(GelyanAPIService);
  private readonly router = inject(Router);
  private readonly route = inject(ActivatedRoute);
  private readonly confirmAction = inject(ConfirmActionService);
  private readonly document = inject(DOCUMENT);
  protected readonly scopeService = inject(AdminScopeService);
  protected readonly loadedStore = signal<AdminScopeStoreDto | null>(null);
  protected readonly loadedContext = signal<{ id: string | undefined; storeId: string } | null>(null);
  protected readonly channel = computed(() => this.scopeService.channels().find(({ id }) => id === this.loadedStore()?.channel_id));
  protected readonly loading = signal(true);
  protected readonly busy = signal(false);
  protected readonly errorMessage = signal<string | null>(null);
  protected readonly statusMessage = signal<string | null>(null);
  protected readonly product = signal<AdminProductDetailDto | null>(null);
  protected readonly contextReady = computed(() => {
    const ctx = this.loadedContext();
    const storeId = this.scopeService.workingStore()?.id;
    return !!ctx && !this.loading() && ctx.id === this.id() && ctx.storeId === storeId
      && (ctx.id === undefined || this.product()?.id === ctx.id);
  });
  /** Effective product type (locked after creation). */
  protected readonly currentProductType = computed<ProductTypeDto>(() =>
    this.product()?.product_type ?? this.model().productType,
  );
  protected readonly isConfigurable = computed(() => this.currentProductType() === 'configurable');
  protected readonly isVirtual = computed(() => this.currentProductType() === 'virtual');
  protected readonly isAttachedVariant = computed(() => !!this.product()?.parent_id);
  protected readonly attributeSetLocked = computed(() => {
    const detail = this.product();
    if (!detail) return false;
    return !!detail.parent_id
      || (detail.variant_axes?.length ?? 0) > 0
      || (detail.variants?.length ?? 0) > 0;
  });
  protected readonly attributeSetName = computed(() =>
    this.attributeSets().find(({ id }) => id === this.model().attributeSetId)?.name ?? '',
  );
  protected readonly productTypeCards = PRODUCT_TYPE_CARDS;
  protected readonly typeFullLabel = productTypeFullLabel;
  /** Weight is mandatory for an active physical (non virtual / configurable) product. */
  protected readonly weightRequired = computed(() =>
    this.model().status === 'active' && this.currentProductType() === 'simple',
  );
  protected readonly overrideGpsrMfr = signal(false);
  protected readonly overrideGpsrEu = signal(false);
  protected readonly overrideGpsrWarning = signal(false);
  protected readonly inheritedMfrText = computed(() => this.formatGpsrPreview(this.product()?.inherited_gpsr?.gpsr_manufacturer));
  protected readonly inheritedEuText = computed(() => this.formatGpsrPreview(this.product()?.inherited_gpsr?.gpsr_eu_responsible));
  protected readonly inheritedWarningText = computed(() => {
    const warn = this.product()?.inherited_gpsr?.gpsr_safety_warnings_i18n;
    return warn ? frenchCatalogLabel(warn, '') : '';
  });
  protected readonly hasOwnGpsrMfr = computed(() =>
    !!(this.model().gpsrMfrName.trim() || this.model().gpsrMfrAddress.trim() || this.model().gpsrMfrEmail.trim()),
  );
  protected readonly hasOwnGpsrEu = computed(() =>
    !!(this.model().gpsrEuName.trim() || this.model().gpsrEuAddress.trim() || this.model().gpsrEuEmail.trim()),
  );
  protected readonly hasOwnGpsrWarning = computed(() => !!this.model().gpsrWarningFr.trim());
  protected readonly parentWithdrawalExcluded = computed(() => !!this.product()?.inherited_gpsr?.is_withdrawal_excluded);
  protected readonly parentWithdrawalReason = computed(() => {
    const raw = this.product()?.inherited_gpsr?.withdrawal_exclusion_reason?.trim() ?? '';
    if (!raw) return '';
    return this.withdrawalReasons().find((r) => String(r.article_paragraph) === raw || r.label === raw)?.label ?? raw;
  });
  protected readonly attachedVariantAxes = computed(() => {
    const detail = this.product();
    if (!detail?.parent_id || !detail.variant_axes?.length) return [];
    const attrs = new Map(this.allAttributes().map((a) => [a.code, a]));
    const values = detail.attributes as Record<string, unknown>;
    return [...detail.variant_axes]
      .sort((a, b) => a.position - b.position)
      .map((axis) => {
        const raw = values[axis.attribute_code];
        const code = typeof raw === 'string' ? raw : '';
        const attr = attrs.get(axis.attribute_code);
        const opt = attr?.options.find((o) => o.code === code);
        return {
          attributeId: axis.attribute_id,
          attributeCode: axis.attribute_code,
          axisLabel: frenchCatalogLabel(axis.label_i18n, axis.attribute_code),
          optionLabel: opt ? frenchCatalogLabel(opt.label_i18n, opt.code) : code || '—',
          color: opt?.swatch_type === 'color' && /^#[\da-f]{6}$/i.test(opt.swatch_value ?? '') ? opt.swatch_value ?? null : null,
          imageUrl: opt?.swatch_type === 'image' ? opt.swatch_image_url ?? null : null,
        };
      });
  });
  protected readonly readonlyCharacteristicCodes = computed<ReadonlySet<string>>(() =>
    new Set(this.attachedVariantAxes().map((axis) => axis.attributeCode)),
  );
  protected readonly isCreateMode = computed(() => !this.id());
  protected readonly taxClasses = signal<readonly AdminTaxClassDto[]>([]);
  protected readonly allAttributes = signal<readonly AdminAttributeDefinitionDto[]>([]);
  protected readonly attributeSets = signal<readonly AdminAttributeSetDto[]>([]);
  protected readonly flatCategories = signal<readonly AdminCategoryTreeNodeDto[]>([]);
  protected readonly globalAttributes = signal<Record<string, unknown>>({});
  protected readonly i18nAttributes = signal<Record<string, unknown>>({});
  protected readonly selectedCategoryIds = signal<ReadonlySet<string>>(new Set());
  private readonly channelDraft = signal<{ id: string; selected: boolean }[]>([]);
  protected readonly channelFields = form(this.channelDraft, (path) => applyEach(path, (field) => {
    disabled(field.selected, () => this.busy());
  }));
  protected readonly channelOptions = computed(() => this.scopeService.channels().flatMap((channel) => {
    const index = this.channelDraft().findIndex((option) => option.id === channel.id);
    return index < 0 ? [] : [{ ...channel, index }];
  }));
  private readonly selectedChannelIds = computed(() => new Set(this.channelDraft().filter((option) => option.selected).map((option) => option.id)));
  protected readonly model = signal<ProductForm>(EMPTY_PRODUCT);
  private readonly baseline = signal<ProductForm>(EMPTY_PRODUCT);
  private readonly snapshot = signal<ProductFormSnapshot | null>(null);
  private readonly reasons = listAdminWithdrawalExclusionReasonsResource();
  protected readonly withdrawalReasons = computed(() => this.reasons.hasValue() ? this.reasons.value() : []);
  protected readonly legacyReason = computed(() => {
    const reason = this.baseline().withdrawalExclusionReason;
    return reason && !this.withdrawalReasons().some(({ label }) => label === reason) ? reason : '';
  });
  private readonly country = computed(() => this.channel()?.default_country || 'FR');
  private readonly taxRules = listAdminTaxRulesResource(computed(() => ({
    country_code: this.country(), active_only: true,
  })));
  protected readonly taxOptions = computed(() => this.taxClasses().map((entry) => {
    const rules = this.taxRules.hasValue() ? this.taxRules.value().items : [];
    const matching = rules.filter((rule) => rule.product_tax_class_id === entry.id && !rule.region_code && !rule.postcode_pattern);
    const rates = new Set(matching.map((rule) => rule.rate_display));
    const name = productTaxClassLabel(entry.code, entry.name);
    return { id: entry.id, label: rates.size === 1 ? `${name} — ${[...rates][0]}` : name };
  }));

  protected readonly skuLocked = computed(() => !!this.product() && !this.product()?.can_delete);
  protected readonly fields = form(this.model, (path) => {
    required(path.name);
    required(path.sku);
    pattern(path.sku, /^[A-Za-z0-9._-]{1,64}$/);
    disabled(path.sku, () => this.skuLocked());
    required(path.slug);
    pattern(path.slug, /^[a-z0-9]+(?:-[a-z0-9]+)*$/);
    required(path.taxClassId);
    required(path.attributeSetId);
    disabled(path.attributeSetId, () => this.attributeSetLocked());
    maxLength(path.metaTitle, 60);
    email(path.gpsrMfrEmail);
    email(path.gpsrEuEmail);
    required(path.withdrawalExclusionReason, { when: () => this.model().isWithdrawalExcluded });
    disabled(path.withdrawalExclusionReason, () => !this.model().isWithdrawalExcluded);
    pattern(path.weightGrams, /^\d+$/);
    // An active physical product must weigh > 0 g, otherwise it falls into the cheapest shipping band.
    validate(path.weightGrams, ({ value }) => this.weightRequired() && !(Number.parseInt(value().trim() || '0', 10) > 0)
      ? { kind: 'required', message: 'Renseignez un poids supérieur à 0 g pour un produit physique en ligne.' } : null);
    for (const field of [path.inventoryQty, path.lowStockThreshold, path.unitQuantity, path.initialPrice]) {
      validate(field, ({ value }) => value().trim() && decimalValue(value()) === null
        ? { kind: 'decimal', message: 'Saisissez un nombre décimal valide.' } : null);
    }
  });

  protected readonly sections = computed(() => {
    const type = this.currentProductType();
    if (type === 'configurable') {
      const variantCount = this.product()?.variants?.length ?? 0;
      return [
        { id: 'general', label: 'Général' },
        { id: 'media', label: 'Médias' },
        ...(!this.isCreateMode() ? [{ id: 'variants', label: `Variantes (${variantCount})` }] : []),
        { id: 'characteristics', label: 'Caractéristiques' },
        { id: 'compliance', label: 'Conformité' },
        ...(!this.isCreateMode() ? [{ id: 'links', label: 'À porter avec' }] : []),
        { id: 'seo', label: 'Référencement' },
      ];
    }
    return [
      { id: 'general', label: 'Général' },
      ...(this.attachedVariantAxes().length ? [{ id: 'combination', label: 'Combinaison' }] : []),
      { id: 'media', label: 'Médias' },
      { id: 'pricing', label: 'Prix' },
      { id: 'stock', label: type === 'virtual' ? 'Disponibilité' : 'Stock' },
      { id: 'characteristics', label: 'Caractéristiques' },
      { id: 'compliance', label: 'Conformité' },
      ...(!this.isCreateMode() && !this.isAttachedVariant() ? [{ id: 'links', label: 'À porter avec' }] : []),
      { id: 'seo', label: 'Référencement' },
    ];
  });
  protected readonly unitMeasures = UNIT_MEASURES;
  protected readonly unitSuffix = computed(() => {
    const unit = this.model().unitMeasure;
    return unit === 'piece' ? 'pièce' : unit === 'pair' ? 'paire' : unit;
  });
  protected readonly statusLabel = productStatusLabel;
  protected readonly statusOptions = computed(() => Object.entries(PRODUCT_STATUS_LABELS)
    .filter(([state]) => state !== 'draft' || this.isCreateMode() || this.product()?.can_delete));
  protected readonly visibilityOptions = Object.entries(PRODUCT_VISIBILITY_LABELS);
  protected readonly completenessLabels = COMPLETENESS_LABELS;
  protected readonly activeSection = signal<string>('general');
  private readonly characteristicFields = viewChild(ProductCharacteristicsComponent);
  private readonly attributeValues = computed(() => this.characteristicFields()?.values() ?? {
    global: this.globalAttributes(), translated: this.i18nAttributes(),
  });
  private readonly sectionElements = viewChildren<ElementRef<HTMLElement>>('productSection');
  protected readonly sectionWarnings = computed(() => new Set<string>((this.product()?.completeness_issues ?? []).map((issue) => COMPLETENESS_SECTIONS[issue])));
  protected readonly extensionPanels = flattenAdminExtensions(
    inject(PRODUCT_DETAIL_TABS, { optional: true }) as readonly (readonly AdminDetailTabExtension[])[] | null,
  );
  protected readonly storePrefix = computed(() => `${(this.loadedStore()?.base_url ?? '').replace(/\/$/, '')}/p/`);
  protected readonly storefrontUrl = computed(() => {
    const detail = this.product();
    const store = this.loadedStore();
    const slug = detail?.translations.find(({ store_id }) => store_id === store?.id)?.slug;
    return detail?.status === 'active' && slug ? this.storePrefix() + encodeURIComponent(slug) : null;
  });
  protected readonly slugBefore = computed(() => this.baseline().slug);
  protected readonly thumbnail = computed(() => this.product()?.media.find(({ role }) => role === 'main') ?? this.product()?.media[0]);
  protected readonly selectedCategories = computed(() => this.flatCategories().filter(({ id }) => this.selectedCategoryIds().has(id)));
  protected readonly availableCategories = computed(() => this.flatCategories().filter(({ id }) => !this.selectedCategoryIds().has(id)));
  protected readonly activeSetAttributes = computed(() => {
    const set = this.attributeSets().find(({ id }) => id === this.model().attributeSetId);
    const definitions = new Map(this.allAttributes().map((definition) => [definition.id, definition]));
    return (set?.items ?? []).flatMap(({ attribute_id }) => {
      const definition = definitions.get(attribute_id);
      return definition ? [definition] : [];
    });
  });
  protected readonly previewTiers = computed(() => (this.product()?.prices ?? []).filter((price) =>
    price.channel_id === this.channel()?.id && price.currency_code === this.channel()?.base_currency &&
    !price.customer_group_id && Number(price.min_qty) > 1 && priceIsRunning(price)));
  protected readonly stockLabel = computed(() => {
    const stock = this.product()?.inventory;
    if (!stock?.manage_stock) return 'Stock non suivi';
    return Number(stock.available_qty) > 0 ? 'En stock' : stock.allow_backorder ? 'Disponible en précommande' : 'Rupture';
  });
  protected readonly invalidReason = computed(() => this.formError(this.model().status === 'active'));
  protected readonly draftError = computed(() => this.formError(false));

  private formError(publishing: boolean): string {
    const values = this.model();
    if (!values.name.trim()) return 'Renseignez le nom du produit.';
    if (!values.slug.trim()) return "Renseignez l'adresse de page.";
    if (this.characteristicFields()?.invalid()) return 'Vérifiez les caractéristiques saisies.';
    if (!!values.unitMeasure !== !!values.unitQuantity.trim() || (values.unitQuantity.trim() && !/[1-9]/.test(decimalValue(values.unitQuantity) ?? ''))) {
      return 'Choisissez une unité et renseignez une contenance supérieure à zéro.';
    }
    if (this.fields.weightGrams().invalid()) return 'Renseignez un poids supérieur à 0 g pour un produit physique en ligne.';
    if (publishing) {
      const axisIds = new Set((this.product()?.variant_axes ?? []).map((axis) => axis.attribute_id));
      const missing = this.activeSetAttributes().find((attribute) => {
        if (!attribute.is_required) return false;
        if (this.isConfigurable() && axisIds.has(attribute.id)) return false;
        const state = attribute.is_translatable ? this.attributeValues().translated : this.attributeValues().global;
        const value = state[attribute.code];
        return value == null || (typeof value === 'string' && !value.trim()) || (Array.isArray(value) && !value.length);
      });
      if (missing) return `Renseignez « ${frenchCatalogLabel(missing.label_i18n, missing.code)} » pour publier.`;
    }
    if (this.fields().invalid()) return 'Corrigez les champs du formulaire avant d’enregistrer.';
    return '';
  }

  private readonly changedFields = computed(() => {
    const current = this.currentSnapshot();
    const original = this.snapshot();
    if (!original) return [];
    return (Object.keys(current) as (keyof ProductFormSnapshot)[]).filter((key) => original[key] !== current[key]);
  });
  protected readonly modifiedSections = computed(() => SAVE_SECTIONS
    .filter(({ fields }) => this.changedFields().some((key) => (fields as readonly string[]).includes(key)))
    .map(({ label }) => label).join(', '));
  private loadSequence = 0;

  constructor() {
    effect(() => {
      const id = this.id();
      const store = this.scopeService.workingStore();
      if (store) untracked(() => void this.openStore(id, store));
    });
    effect((onCleanup) => {
      const sections = this.sectionElements().map(({ nativeElement }) => nativeElement);
      if (!sections.length) return;
      const Observer = this.document.defaultView?.IntersectionObserver;
      if (Observer) {
        const observer = new Observer((entries) => {
          const visible = entries.find((entry) => entry.isIntersecting);
          if (visible) this.activeSection.set(visible.target.id);
        }, { rootMargin: '-12% 0px -65% 0px' });
        sections.forEach((section) => observer.observe(section));
        onCleanup(() => observer.disconnect());
      }
      const fragment = this.route.snapshot.fragment;
      if (fragment && sections.some((section) => section.id === fragment)) {
        const frame = this.document.defaultView?.requestAnimationFrame(() => this.jumpTo(fragment));
        onCleanup(() => { if (frame !== undefined) this.document.defaultView?.cancelAnimationFrame(frame); });
      }
    });
  }

  unsavedChangesCount(): number {
    return this.changedFields().length;
  }

  protected selectProductType(type: ProductTypeDto): void {
    if (!this.isCreateMode() || this.busy()) return;
    this.fields.productType().value.set(type);
    if (type === 'virtual') {
      this.fields.weightGrams().value.set('');
      this.fields.manageStock().value.set(false);
    } else if (type === 'configurable') {
      this.fields.weightGrams().value.set('');
      this.fields.initialPrice().value.set('');
      this.fields.unitMeasure().value.set('');
      this.fields.unitQuantity().value.set('');
      this.fields.inventoryQty().value.set('0');
      this.fields.lowStockThreshold().value.set('');
    } else if (!this.model().manageStock) {
      this.fields.manageStock().value.set(true);
    }
  }

  protected startGpsrOverride(section: 'mfr' | 'eu' | 'warning', inputId: string): void {
    if (section === 'mfr') this.overrideGpsrMfr.set(true);
    else if (section === 'eu') this.overrideGpsrEu.set(true);
    else this.overrideGpsrWarning.set(true);
    this.document.defaultView?.requestAnimationFrame(() => {
      this.document.getElementById(inputId)?.focus();
    });
  }

  protected revertGpsrOverride(section: 'mfr' | 'eu' | 'warning'): void {
    if (section === 'mfr') {
      this.fields.gpsrMfrName().value.set('');
      this.fields.gpsrMfrAddress().value.set('');
      this.fields.gpsrMfrEmail().value.set('');
      this.overrideGpsrMfr.set(false);
    } else if (section === 'eu') {
      this.fields.gpsrEuName().value.set('');
      this.fields.gpsrEuAddress().value.set('');
      this.fields.gpsrEuEmail().value.set('');
      this.overrideGpsrEu.set(false);
    } else {
      this.fields.gpsrWarningFr().value.set('');
      this.overrideGpsrWarning.set(false);
    }
  }

  /**
   * Merge only server-side variant/axis updates without touching editable form state or the dirty
   * snapshot (preserves README §2.5 two-save model).
   */
  protected async reloadCurrentProduct(): Promise<void> {
    const ctx = this.loadedContext();
    const seq = this.loadSequence;
    if (!ctx?.id || !this.contextReady()) return;
    try {
      const fresh = await firstValueFrom(this.api.getAdminProduct(ctx.id, { store_id: ctx.storeId }));
      if (!this.isCurrentContext(seq, ctx.id, ctx.storeId)) return;
      this.product.update((current) => current && current.id === ctx.id ? {
        ...current,
        variants: fresh.variants,
        variant_axes: fresh.variant_axes,
        completeness_issues: fresh.completeness_issues,
        can_delete: fresh.can_delete,
      } : current);
    } catch {
      if (this.isCurrentContext(seq, ctx.id, ctx.storeId)) {
        this.errorMessage.set('Impossible d’actualiser les variantes. Rechargez la fiche.');
      }
    }
  }

  private formatGpsrPreview(obj: unknown): string {
    if (!obj || typeof obj !== 'object') return '';
    const record = obj as Record<string, unknown>;
    return [record['name'], record['address'], record['email']]
      .filter((v): v is string => typeof v === 'string' && v.trim().length > 0)
      .join(' · ');
  }

  protected jumpTo(id: string): void {
    this.activeSection.set(id);
    this.document.getElementById(id)?.scrollIntoView?.({ block: 'start' });
  }

  protected discard(): void {
    const detail = this.product();
    if (detail) this.hydrateFromProduct(detail);
    else {
      this.fields().reset(this.baseline());
      this.globalAttributes.set({});
      this.i18nAttributes.set({});
      const channel = this.channel();
      this.setChannels(channel ? [channel.id] : []);
      this.selectedCategoryIds.set(new Set());
    }
  }

  protected syncMedia(media: readonly ProductMediaDto[]): void {
    if (!this.contextReady()) return;
    this.product.update((current) => current ? {
      ...current, media: [...media],
      completeness_issues: media.length ? current.completeness_issues.filter((issue) => issue !== 'missing_image')
        : [...new Set([...current.completeness_issues, 'missing_image' as const])],
    } : current);
  }

  protected async refreshPricing(): Promise<void> {
    const ctx = this.loadedContext();
    const seq = this.loadSequence;
    if (!ctx?.id || !this.contextReady()) return;
    try {
      const fresh = await firstValueFrom(this.api.getAdminProduct(ctx.id, { store_id: ctx.storeId }));
      if (!this.isCurrentContext(seq, ctx.id, ctx.storeId)) return;
      this.product.update((current) => current && current.id === ctx.id ? {
        ...current, prices: fresh.prices, promotions: fresh.promotions, price_history: fresh.price_history,
        omnibus: fresh.omnibus, lowest_price_30d_display: fresh.lowest_price_30d_display,
        unit_price: fresh.unit_price, can_delete: fresh.can_delete,
      } : current);
    } catch {
      if (this.isCurrentContext(seq, ctx.id, ctx.storeId)) {
        this.errorMessage.set("Impossible d'actualiser les prix. Rechargez la fiche.");
      }
    }
  }

  private isCurrentContext(seq: number, expectedId: string | undefined, expectedStoreId: string): boolean {
    return seq === this.loadSequence
      && expectedId === this.id()
      && expectedStoreId === this.scopeService.workingStore()?.id;
  }

  private clearLoadedState(): void {
    this.loadedContext.set(null);
    this.product.set(null);
    this.snapshot.set(null);
    this.baseline.set(EMPTY_PRODUCT);
    this.fields().reset(EMPTY_PRODUCT);
    this.globalAttributes.set({});
    this.i18nAttributes.set({});
    this.selectedCategoryIds.set(new Set());
    this.setChannels([]);
  }

  private async openStore(id: string | undefined, store: AdminScopeStoreDto): Promise<void> {
    const previous = this.loadedStore();
    const previousCtx = this.loadedContext();
    if (previous && previousCtx && previousCtx.id === id && previous.id !== store.id && this.unsavedChangesCount()) {
      const count = this.unsavedChangesCount();
      if (!await this.confirmAction.confirm({
        title: 'Quitter sans enregistrer ?',
        message: count === 1 ? 'Votre modification sera perdue.' : `Vos ${count} modifications seront perdues.`,
        confirmLabel: 'Quitter sans enregistrer', cancelLabel: 'Rester sur la page', destructive: true,
      })) {
        if (store.id === this.scopeService.workingStore()?.id) this.scopeService.selectWorkingStore(previous.id);
        return;
      }
    }
    if (store.id !== this.scopeService.workingStore()?.id || id !== this.id()) return;
    this.loadedStore.set(store);
    this.clearLoadedState();
    const seq = ++this.loadSequence;
    this.loading.set(true);
    this.errorMessage.set(null);
    this.statusMessage.set(null);
    try {
      const [taxes, attributes, sets, tree, product] = await Promise.all([
        firstValueFrom(this.api.listAdminTaxClasses({ class_type: 'product' })),
        firstValueFrom(this.api.listAdminAttributes()),
        firstValueFrom(this.api.listAdminAttributeSets()),
        firstValueFrom(this.api.getAdminCategoryTree({ store_id: store.id })),
        id ? firstValueFrom(this.api.getAdminProduct(id, { store_id: store.id })) : null,
      ]);
      if (!this.isCurrentContext(seq, id, store.id)) return;
      this.taxClasses.set(taxes.items);
      this.allAttributes.set(attributes.items);
      this.attributeSets.set(sets.items);
      this.flatCategories.set(flattenCategories(tree.roots));
      if (product) this.hydrateFromProduct(product);
      else {
        this.product.set(null);
        this.baseline.set({ ...EMPTY_PRODUCT, taxClassId: taxes.items[0]?.id ?? '', attributeSetId: sets.items[0]?.id ?? '' });
        this.discard();
        this.snapshot.set(this.currentSnapshot(true));
      }
      this.loadedContext.set({ id, storeId: store.id });
    } catch {
      if (seq === this.loadSequence) {
        this.clearLoadedState();
        this.errorMessage.set('Impossible de charger la fiche produit.');
      }
    } finally {
      if (seq === this.loadSequence) this.loading.set(false);
    }
  }

  private currentSnapshot(useSavedAttributes = false): ProductFormSnapshot {
    const values = this.model();
    return {
      ...values,
      attributesJson: stableJson(useSavedAttributes ? this.globalAttributes() : this.attributeValues().global),
      attributesI18nJson: stableJson(useSavedAttributes ? this.i18nAttributes() : this.attributeValues().translated),
      categoryIdsJson: stableJson(Array.from(this.selectedCategoryIds())),
      channelIdsJson: stableJson(Array.from(this.selectedChannelIds())),
    };
  }

  private hydrateFromProduct(detail: AdminProductDetailDto): void {
    this.product.set(detail);
    this.fields.productType().value.set(detail.product_type);
    this.fields.sku().value.set(detail.sku);
    this.overrideGpsrMfr.set(false);
    this.overrideGpsrEu.set(false);
    this.overrideGpsrWarning.set(false);
    this.fields.status().value.set(detail.status);
    this.fields.visibility().value.set(detail.visibility);
    this.fields.attributeSetId().value.set(detail.attribute_set_id);
    this.fields.taxClassId().value.set(detail.tax_class_id);
    this.fields.weightGrams().value.set(detail.weight_grams != null ? String(detail.weight_grams) : '');
    this.fields.unitMeasure().value.set(detail.unit_measure ?? '');
    this.fields.unitQuantity().value.set(detail.unit_quantity ?? '');
    this.fields.rapidlyPerishable().value.set(detail.rapidly_perishable ?? false);
    this.fields.isWithdrawalExcluded().value.set(detail.is_withdrawal_excluded);
    this.fields.withdrawalExclusionReason().value.set(detail.withdrawal_exclusion_reason ?? '');

    const mfr = (detail.gpsr_manufacturer ?? {}) as Record<string, unknown>;
    this.fields.gpsrMfrName().value.set(typeof mfr['name'] === 'string' ? mfr['name'] : '');
    this.fields.gpsrMfrAddress().value.set(typeof mfr['address'] === 'string' ? mfr['address'] : '');
    this.fields.gpsrMfrEmail().value.set(typeof mfr['email'] === 'string' ? mfr['email'] : '');

    const eu = (detail.gpsr_eu_responsible ?? {}) as Record<string, unknown>;
    this.fields.gpsrEuName().value.set(typeof eu['name'] === 'string' ? eu['name'] : '');
    this.fields.gpsrEuAddress().value.set(typeof eu['address'] === 'string' ? eu['address'] : '');
    this.fields.gpsrEuEmail().value.set(typeof eu['email'] === 'string' ? eu['email'] : '');

    const warn = (detail.gpsr_safety_warnings_i18n ?? {}) as Record<string, unknown>;
    this.fields.gpsrWarningFr().value.set(frenchCatalogLabel(warn, ''));

    const storeId = this.loadedStore()?.id;
    const tr =
      detail.translations.find((t) => t.store_id === storeId) ?? null;
    this.fields.name().value.set(tr?.name ?? '');
    this.fields.slug().value.set(tr?.slug ?? '');
    this.fields.shortDescription().value.set(tr?.short_description ?? '');
    this.fields.description().value.set(tr?.description ?? '');
    this.fields.metaTitle().value.set(tr?.meta_title ?? '');
    this.fields.metaDescription().value.set(tr?.meta_description ?? '');

    this.globalAttributes.set({ ...(detail.attributes as Record<string, unknown>) });
    this.i18nAttributes.set({
      ...((tr?.attributes_i18n ?? {}) as Record<string, unknown>),
    });
    this.selectedCategoryIds.set(new Set(detail.categories.map((c) => c.category_id)));
    // The API lists EVERY channel with its `is_enabled` flag: only enabled ones are checked.
    this.setChannels(detail.channels.filter((channel) => channel.is_enabled).map((channel) => channel.channel_id));

    this.fields.inventoryQty().value.set(detail.inventory.quantity);
    this.fields.manageStock().value.set(detail.inventory.manage_stock);
    this.fields.allowBackorder().value.set(detail.inventory.allow_backorder);
    this.fields.lowStockThreshold().value.set(detail.inventory.low_stock_threshold ?? '');

    this.snapshot.set(this.currentSnapshot(true));
    this.baseline.set(this.model());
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

  private setChannels(selected: readonly string[]): void {
    const ids = new Set([...this.scopeService.channels().map((channel) => channel.id), ...selected]);
    this.channelFields().reset([...ids].map((id) => ({ id, selected: selected.includes(id) })));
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

  protected async saveProduct(media = false): Promise<void> {
    const ctx = this.loadedContext();
    const store = this.loadedStore();
    const channel = this.channel();
    const seq = this.loadSequence;
    if (!ctx || !store || !this.contextReady() || this.busy() || (media ? this.draftError() : this.invalidReason())) return;

    this.busy.set(true);
    this.errorMessage.set(null);
    this.statusMessage.set(null);

    try {
      if (this.isCreateMode()) {
        const gpsrMfr = this.buildGpsrObject(
          this.model().gpsrMfrName,
          this.model().gpsrMfrAddress,
          this.model().gpsrMfrEmail,
        );
        const gpsrEu = this.buildGpsrObject(
          this.model().gpsrEuName,
          this.model().gpsrEuAddress,
          this.model().gpsrEuEmail,
        );
        const productType = this.model().productType;
        const created = await firstValueFrom(
          this.api.createAdminProduct({
            product_type: productType,
            sku: this.model().sku.trim(),
            attribute_set_id: this.model().attributeSetId,
            tax_class_id: this.model().taxClassId,
            status: media ? 'draft' : this.model().status,
            visibility: this.model().visibility,
            weight_grams: productType === 'simple' && this.model().weightGrams.trim()
              ? Number.parseInt(this.model().weightGrams, 10)
              : null,
            unit_measure: productType !== 'configurable' ? (this.model().unitMeasure || null) : null,
            unit_quantity: productType !== 'configurable' ? (decimalValue(this.model().unitQuantity) || null) : null,
            rapidly_perishable: this.model().rapidlyPerishable,
            is_withdrawal_excluded: this.model().isWithdrawalExcluded,
            withdrawal_exclusion_reason: this.model().isWithdrawalExcluded
              ? this.model().withdrawalExclusionReason.trim() || null
              : null,
            gpsr_manufacturer: gpsrMfr,
            gpsr_eu_responsible: gpsrEu,
            gpsr_safety_warnings_i18n: this.model().gpsrWarningFr.trim()
              ? { fr: this.model().gpsrWarningFr.trim() }
              : null,
            attributes: this.attributeValues().global,
            channels: this.channelAssignments(),
            category_ids: Array.from(this.selectedCategoryIds()),
            translations: [
              {
                store_id: store.id,
                name: this.model().name.trim(),
                slug: this.model().slug.trim(),
                short_description: this.model().shortDescription.trim() || null,
                description: this.model().description.trim() || null,
                meta_title: this.model().metaTitle.trim() || null,
                meta_description: this.model().metaDescription.trim() || null,
                attributes_i18n: this.attributeValues().translated,
              },
            ],
            inventory: productType === 'configurable'
              ? null
              : {
                  quantity: decimalValue(this.model().inventoryQty) || '0',
                  manage_stock: this.model().manageStock,
                  allow_backorder: this.model().allowBackorder,
                  low_stock_threshold: decimalValue(this.model().lowStockThreshold) || null,
                },
            initial_price:
              productType !== 'configurable' && decimalValue(this.model().initialPrice) && channel
                ? {
                    channel_id: channel.id,
                    currency_code: channel.base_currency,
                    price: decimalValue(this.model().initialPrice) ?? '',
                    min_qty: '1',
                    tax_included: true,
                    close_overlapping_open: true,
                  }
                : null,
          }),
        );
        if (!this.isCurrentContext(seq, ctx.id, ctx.storeId)) return;
        this.baseline.set(this.model());
        this.snapshot.set(this.currentSnapshot(true));
        await this.router.navigate(['/products', created.id], { fragment: media ? 'media' : undefined });
        return;
      }

      const snap = this.snapshot();
      const prod = this.product();
      if (!snap || !prod || prod.id !== ctx.id || !this.unsavedChangesCount()) return;

      const cur = this.currentSnapshot();
      const patch: UpdateAdminProductRequestDto = {};
      if (cur.sku !== snap.sku && prod.can_delete) patch.sku = cur.sku.trim();

      if (cur.status !== snap.status) patch.status = cur.status;
      if (cur.visibility !== snap.visibility) patch.visibility = cur.visibility;
      if (cur.attributeSetId !== snap.attributeSetId) patch.attribute_set_id = cur.attributeSetId;
      if (cur.taxClassId !== snap.taxClassId) patch.tax_class_id = cur.taxClassId;
      if (cur.weightGrams !== snap.weightGrams && prod.product_type === 'simple') {
        if (!cur.weightGrams.trim()) patch.clear_weight_grams = true;
        else patch.weight_grams = Number.parseInt(cur.weightGrams, 10);
      }
      if (cur.unitMeasure !== snap.unitMeasure || cur.unitQuantity !== snap.unitQuantity) {
        if (!cur.unitMeasure && !decimalValue(cur.unitQuantity)) {
          patch.clear_unit_pricing = true;
        } else {
          patch.unit_measure = cur.unitMeasure || null;
          patch.unit_quantity = decimalValue(cur.unitQuantity) || null;
        }
      }
      if (cur.rapidlyPerishable !== snap.rapidlyPerishable) patch.rapidly_perishable = cur.rapidlyPerishable;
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
        patch.attributes = this.attributeValues().global;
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
            attributes_i18n: this.attributeValues().translated,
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
        prod.product_type !== 'configurable' && (
          cur.inventoryQty !== snap.inventoryQty ||
          cur.manageStock !== snap.manageStock ||
          cur.allowBackorder !== snap.allowBackorder ||
          cur.lowStockThreshold !== snap.lowStockThreshold
        )
      ) {
        patch.inventory = {
          quantity: decimalValue(cur.inventoryQty) || '0',
          manage_stock: cur.manageStock,
          allow_backorder: cur.allowBackorder,
          low_stock_threshold: decimalValue(cur.lowStockThreshold) || null,
        };
      }

      const updated = await firstValueFrom(this.api.updateAdminProduct(prod.id, patch));
      if (!this.isCurrentContext(seq, ctx.id, ctx.storeId)) return;
      this.hydrateFromProduct({ ...updated, omnibus: null, lowest_price_30d_display: null, unit_price: null });
      await this.refreshPricing();
      if (!this.isCurrentContext(seq, ctx.id, ctx.storeId)) return;
      this.statusMessage.set('Produit enregistré.');
    } catch (err) {
      if (this.isCurrentContext(seq, ctx.id, ctx.storeId)) {
        this.errorMessage.set(productSaveError(err));
      }
    } finally {
      this.busy.set(false);
    }
  }

  protected async archiveProduct(): Promise<void> {
    const ctx = this.loadedContext();
    const prod = this.product();
    const seq = this.loadSequence;
    if (!ctx || !prod || prod.id !== ctx.id || !this.contextReady() || this.busy()) return;
    const confirmed = await this.confirmAction.confirm({
      title: `Archiver « ${prod.sku} » ?`,
      message:
        "Le produit disparaît de la boutique et de la recherche. Son historique de prix et de commandes est conservé ; il pourra être réactivé.",
      confirmLabel: 'Archiver',
    });
    if (!confirmed || !this.isCurrentContext(seq, ctx.id, ctx.storeId)) return;
    this.busy.set(true);
    this.errorMessage.set(null);
    try {
      const archived = await firstValueFrom(this.api.archiveAdminProduct(prod.id));
      if (!this.isCurrentContext(seq, ctx.id, ctx.storeId)) return;
      this.product.update((current) => current && current.id === prod.id ? { ...current, status: archived.status, can_delete: archived.can_delete } : current);
      this.fields.status().value.set(archived.status);
      this.baseline.update((baseline) => ({ ...baseline, status: archived.status }));
      this.snapshot.update((baseline) => baseline ? { ...baseline, status: archived.status } : baseline);
      await this.refreshPricing();
      if (!this.isCurrentContext(seq, ctx.id, ctx.storeId)) return;
      this.statusMessage.set('Produit archivé.');
    } catch (err) {
      if (this.isCurrentContext(seq, ctx.id, ctx.storeId)) {
        this.errorMessage.set(productSaveError(err));
      }
    } finally {
      this.busy.set(false);
    }
  }

  protected async deleteDraft(): Promise<void> {
    const ctx = this.loadedContext();
    const prod = this.product();
    const seq = this.loadSequence;
    if (!ctx || !prod || prod.id !== ctx.id || !this.contextReady() || this.busy()) return;
    const confirmed = await this.confirmAction.confirm({
      title: `Supprimer le brouillon « ${prod.sku} » ?`,
      message:
        'Le brouillon, ses prix, son stock et ses images seront supprimés définitivement (le SKU sera libéré).',
      confirmLabel: 'Supprimer définitivement',
      destructive: true,
    });
    if (!confirmed || !this.isCurrentContext(seq, ctx.id, ctx.storeId)) return;
    this.busy.set(true);
    this.errorMessage.set(null);
    try {
      await firstValueFrom(this.api.deleteAdminDraftProduct(prod.id));
      if (!this.isCurrentContext(seq, ctx.id, ctx.storeId)) return;
      this.baseline.set(this.model());
      this.snapshot.set(this.currentSnapshot(true));
      await this.router.navigate(['/products']);
    } catch (err) {
      if (this.isCurrentContext(seq, ctx.id, ctx.storeId)) {
        this.errorMessage.set(productSaveError(err));
      }
    } finally {
      this.busy.set(false);
    }
  }
}

import { DOCUMENT } from '@angular/common';
import { HttpErrorResponse } from '@angular/common/http';
import {
  Component,
  DestroyRef,
  ElementRef,
  computed,
  effect,
  inject,
  signal,
  viewChild,
} from '@angular/core';
import { FormField, FormRoot, form, required, validate } from '@angular/forms/signals';
import { MatButtonModule } from '@angular/material/button';
import { MatCheckboxModule } from '@angular/material/checkbox';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatInputModule } from '@angular/material/input';
import { MatPaginatorModule, type PageEvent } from '@angular/material/paginator';
import { MatSelectModule } from '@angular/material/select';
import { MatTabsModule } from '@angular/material/tabs';
import { ActivatedRoute, Router, RouterLink } from '@angular/router';
import {
  type AdminAttributeOptionConditionDto,
  type AdminCategoryTreeNodeDto,
  type AdminCouponBatchDto,
  type AdminFreeShippingMethodDto,
  type AdminPublicationPreviewDto,
  type AdminUnverifiedProductDto,
  type AdminSalesRuleDetailDto,
  type AdminSimulationResultDto,
  type CartCouponStatusDto,
  GelyanAPIService,
  type UpsertAdminSalesRuleRequestDto,
  getAdminCategoryTreeResource,
  getAdminSalesRuleResource,
  listAdminCustomerGroupsResource,
  listAdminProductsResource,
  listAdminSalesRuleCouponBatchesResource,
  listAdminSalesRuleCouponsResource,
} from '@gelyan/sdk-angular';
import { firstValueFrom } from 'rxjs';

import { AdminAuthService } from '../../core/admin-auth.service';
import { ADMIN_TIME_ZONE, formatAdminDateTime } from '../../core/admin-dates';
import { normalizeAdminDecimal } from '../../core/admin-decimal';
import { adminFieldError, adminProblemCode, translateAdminApiError } from '../../core/admin-error';
import { adminCountryName } from '../../core/admin-countries';
import { AdminScopeService } from '../../core/admin-scope.service';
import {
  COUPON_FORMAT_LABELS,
  COUPON_MODE_LABELS,
  RULE_ACTION_LABELS,
  RULE_ANNOUNCEMENT_LABELS,
  PERSONAL_REASON_LABELS,
  type AdminPersonalReason,
  type AdminCouponFormat,
  type AdminCouponMode,
  type AdminRuleActionType,
  type AdminRuleAnnouncement,
  couponBatchStatusLabel,
  couponFormatLabel,
  customerGroupLabel,
  salesRuleStatusLabel,
  offerBlockLabel,
  publicationStatusLabel,
  reviewReasonLabel,
  ruleClassificationLabel,
} from '../../core/admin-status-labels';
import { ConfirmActionService } from '../../core/confirm-action.service';
import type { HasUnsavedChanges } from '../../core/unsaved-changes.guard';
import { AdminAlertComponent } from '../../ui/admin-alert.component';
import { AdminIconComponent } from '../../ui/admin-icon.component';
import { AdminStatusBadgeComponent } from '../../ui/admin-status-badge.component';
import { SalesRuleReferencesComponent } from './sales-rule-references.component';

interface FlatCategoryOption {
  readonly id: string;
  readonly label: string;
}

export interface SalesRuleFormModel {
  channelId: string;
  name: string;
  labelFr: string;
  isActive: boolean;
  validFromLocal: string;
  validToLocal: string;
  customerGroupIds: string[];
  couponMode: AdminCouponMode;
  announcement: AdminRuleAnnouncement;
  /** Why a personal offer is individual (decision 3); empty for a public offer. */
  personalReason: '' | AdminPersonalReason;
  individualDistributionConfirmed: boolean;
  progressiveSteps: ProgressiveStepDraft[];
  priority: string;
  stopFurtherRules: boolean;
  actionType: AdminRuleActionType;
  actionValue: string;
  maxDiscountedUnits: string;
  appliesToShipping: boolean;
  freeShippingMethodsText: string;
  minSubtotal: string;
  minQty: string;
  destinationCountriesText: string;
  includeCategoryIds: string[];
  excludeCategoryIds: string[];
  includeSkusText: string;
  excludeSkusText: string;
  includeAttrOptionsText: string;
  excludeAttrOptionsText: string;
  excludeOnSale: boolean;
  usesPerCustomer: string;
  usesPerGuestEmail: string;
  singleCouponCode: string;
  singleCouponUsageLimit: string;
}

/** One declared step of a progressive reduction, in the channel's local time. */
export interface ProgressiveStepDraft {
  startsLocal: string;
  endsLocal: string;
  value: string;
}

interface BatchGenerateModel {
  quantity: string;
  codeLength: string;
  format: AdminCouponFormat;
  prefix: string;
  suffix: string;
  dashEvery: string;
  usageLimit: string;
}

interface SimLineDraft {
  productId: string;
  /** Label kept for a product chosen from an earlier search page (review P14E-018). */
  productLabel?: string;
  qty: string;
}

/**
 * "Now" as a `datetime-local` value in the channel's legal-entity time zone: the zone the server
 * converts the period from (review CR-11), not a hard-coded one.
 */
export function defaultStartLocal(timeZone: string = ADMIN_TIME_ZONE, now: Date = new Date()): string {
  const fmt = new Intl.DateTimeFormat('sv-SE', {
    timeZone,
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
  });
  return fmt.format(now).replace(' ', 'T');
}

/** `true` when a normalised decimal string (`12.50`) is above zero, without float arithmetic. */
/**
 * Whether a normalised decimal string is above one minor unit of the currency (`0.01` for EUR),
 * by string arithmetic only. More decimals than the currency allows is refused by the server, so it
 * never counts as a restrictive threshold here.
 */
export function exceedsOneMinorUnit(dec: string, minorUnits: number): boolean {
  if (dec.startsWith('-')) return false;
  const [whole, fraction = ''] = dec.split('.');
  const trimmed = fraction.replace(/0+$/, '');
  if (trimmed.length > minorUnits) return false;
  return BigInt(whole + trimmed.padEnd(minorUnits, '0')) > 1n;
}

export function isPositiveDecimal(dec: string): boolean {
  return !dec.startsWith('-') && /[1-9]/.test(dec);
}

/** `true` when a normalised non-negative decimal string is at most 100, without float arithmetic. */
export function isAtMostHundred(dec: string): boolean {
  const [whole, fraction = ''] = dec.split('.');
  const integer = whole.replace(/^0+(?=\d)/, '');
  if (integer.length < 3) return true;
  return integer === '100' && !/[1-9]/.test(fraction);
}

function defaultFormModel(channelId = ''): SalesRuleFormModel {
  return {
    channelId,
    name: '',
    labelFr: '',
    isActive: true,
    validFromLocal: defaultStartLocal(),
    validToLocal: '',
    customerGroupIds: [],
    couponMode: 'single_code',
    announcement: 'public',
    personalReason: '',
    individualDistributionConfirmed: false,
    progressiveSteps: [],
    priority: '10',
    stopFurtherRules: false,
    actionType: 'percent',
    actionValue: '10',
    maxDiscountedUnits: '',
    appliesToShipping: false,
    freeShippingMethodsText: '',
    minSubtotal: '',
    minQty: '',
    destinationCountriesText: '',
    includeCategoryIds: [],
    excludeCategoryIds: [],
    includeSkusText: '',
    excludeSkusText: '',
    includeAttrOptionsText: '',
    excludeAttrOptionsText: '',
    excludeOnSale: false,
    usesPerCustomer: '',
    usesPerGuestEmail: '',
    singleCouponCode: '',
    singleCouponUsageLimit: '',
  };
}

function flattenCategories(
  nodes: readonly AdminCategoryTreeNodeDto[],
  depth = 0,
): FlatCategoryOption[] {
  const out: FlatCategoryOption[] = [];
  for (const node of nodes) {
    const prefix = depth > 0 ? `${'— '.repeat(depth)}` : '';
    out.push({ id: node.id, label: `${prefix}${node.name || node.slug || node.id}` });
    if (node.children?.length) {
      out.push(...flattenCategories(node.children, depth + 1));
    }
  }
  return out;
}

function parseList(raw: string): string[] {
  return raw
    .split(/[\n,;]+/)
    .map((s) => s.trim())
    .filter(Boolean);
}

/**
 * Whole-string integer parsing (review P14E-023): `undefined` for an empty field, `null` for any
 * value that is not entirely a whole number within `[min, max]` (« 2.5 », « 1e2 », « 3 x »).
 */
export function parseStrictInt(
  raw: string | number | null | undefined,
  min = 0,
  max = 2_147_483_647,
): number | null | undefined {
  const trimmed = String(raw ?? '').trim();
  if (!trimmed) return undefined;
  if (!/^\d+$/.test(trimmed)) return null;
  const n = Number(trimmed);
  return Number.isSafeInteger(n) && n >= min && n <= max ? n : null;
}

function parseOptionalInt(raw: string | number | null | undefined): number | undefined {
  return parseStrictInt(raw) ?? undefined;
}

/**
 * Minimum subtotal check (review P14E-008): an empty field means "no minimum", anything else must
 * be a valid non-negative amount, never silently dropped from the payload.
 */
export function minSubtotalError(raw: string): string | null {
  if (!String(raw ?? '').trim()) return null;
  const dec = normalizeAdminDecimal(raw, { maxFractionDigits: 4 });
  if (dec === null || dec.startsWith('-')) {
    return 'Saisissez un montant valide (ex. 150 ou 150,00), sans symbole €.';
  }
  return null;
}

/** Form field fed by each server `422` field key (review P14E-024). */
export const SERVER_FIELD_TO_MODEL: Readonly<Record<string, keyof SalesRuleFormModel>> = {
  name: 'name',
  label_i18n: 'labelFr',
  valid_from: 'validFromLocal',
  valid_to: 'validToLocal',
  priority: 'priority',
  action_value: 'actionValue',
  max_discounted_units: 'maxDiscountedUnits',
  free_shipping_methods: 'freeShippingMethodsText',
  'conditions.min_subtotal': 'minSubtotal',
  'conditions.min_qty': 'minQty',
  'conditions.destination_countries': 'destinationCountriesText',
  'conditions.include_skus': 'includeSkusText',
  'conditions.exclude_skus': 'excludeSkusText',
  'conditions.include_attribute_options': 'includeAttrOptionsText',
  'conditions.exclude_attribute_options': 'excludeAttrOptionsText',
  uses_per_customer: 'usesPerCustomer',
  uses_per_guest_email: 'usesPerGuestEmail',
  single_coupon_code: 'singleCouponCode',
  single_coupon_usage_limit: 'singleCouponUsageLimit',
};

/** A server field message shown as is when written in French, else a French fallback. */
export function frenchServerFieldMessage(message: string): string {
  // Accents are not enough: « Indiquez pourquoi cette offre est personnelle. » has none.
  return /[àâçéèêëîïôûùü’]/i.test(message) || /\b(cette|chaque|une|des|les|est|sont|pour)\b/i.test(message)
    ? message
    : 'Valeur refusée par le serveur : vérifiez ce champ.';
}

/** Server field errors of a `422` response, keyed by form field. */
export function mapServerFieldErrors(
  errors: unknown,
): Partial<Record<keyof SalesRuleFormModel, string>> {
  const out: Partial<Record<keyof SalesRuleFormModel, string>> = {};
  if (!errors || typeof errors !== 'object') return out;
  for (const [key, messages] of Object.entries(errors as Record<string, unknown>)) {
    const field = SERVER_FIELD_TO_MODEL[key];
    if (!field || out[field] || !Array.isArray(messages) || typeof messages[0] !== 'string') continue;
    out[field] = frenchServerFieldMessage(messages[0]);
  }
  return out;
}

/** Server refusals of the offer's scope, which are not plain form fields. */
const SCOPE_ERROR_FIELDS = [
  'announcement',
  'personal_reason',
  'individual_distribution_confirmed',
  'progressive_steps',
] as const;

/** First French refusal of the announcement, personal reason or steps, if any. */
export function firstScopeError(errors: unknown): string | null {
  if (!errors || typeof errors !== 'object') return null;
  const byKey = errors as Record<string, unknown>;
  for (const key of Object.keys(byKey)) {
    const root = key.split(/[.[]/)[0];
    if (!(SCOPE_ERROR_FIELDS as readonly string[]).includes(root)) continue;
    const messages = byKey[key];
    if (Array.isArray(messages) && typeof messages[0] === 'string') {
      return frenchServerFieldMessage(messages[0]);
    }
  }
  return null;
}

/**
 * Return the first malformed non-empty line in an `attribute=opt1,opt2` textarea, or `null` when
 * every line is valid (prevents silently dropping typos and broadening a rule's scope).
 */
export function findInvalidAttributeOptionLine(raw: string): string | null {
  for (const line of raw.split('\n')) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    const sep = trimmed.indexOf('=');
    if (sep <= 0) return trimmed;
    const attribute_code = trimmed.slice(0, sep).trim();
    const option_codes = trimmed
      .slice(sep + 1)
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    if (!attribute_code || option_codes.length === 0) {
      return trimmed;
    }
  }
  return null;
}

function parseAttributeOptionLines(raw: string): AdminAttributeOptionConditionDto[] {
  const out: AdminAttributeOptionConditionDto[] = [];
  for (const line of raw.split('\n')) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    const sep = trimmed.indexOf('=');
    if (sep <= 0) continue;
    const attribute_code = trimmed.slice(0, sep).trim();
    const option_codes = trimmed
      .slice(sep + 1)
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    if (attribute_code && option_codes.length > 0) {
      out.push({ attribute_code, option_codes });
    }
  }
  return out;
}

function formatAttributeOptionLines(list: readonly AdminAttributeOptionConditionDto[]): string {
  return list.map((item) => `${item.attribute_code}=${item.option_codes.join(',')}`).join('\n');
}

/**
 * Return the first malformed token in a `carrier:method` shipping restriction field, or `null`
 * when every token is valid (prevents a typo from silently becoming "all shipping methods free").
 */
export function findInvalidFreeShippingMethodToken(raw: string): string | null {
  for (const token of parseList(raw)) {
    const idx = token.indexOf(':');
    if (idx <= 0 || idx === token.length - 1) return token;
    const carrier = token.slice(0, idx).trim();
    const method = token.slice(idx + 1).trim();
    if (!carrier || !method || method.includes(':')) return token;
  }
  return null;
}

function parseFreeShippingMethods(raw: string): AdminFreeShippingMethodDto[] {
  const out: AdminFreeShippingMethodDto[] = [];
  for (const token of parseList(raw)) {
    const idx = token.indexOf(':');
    if (idx <= 0) continue;
    const carrier_code = token.slice(0, idx).trim();
    const method_code = token.slice(idx + 1).trim();
    if (carrier_code && method_code) {
      out.push({ carrier_code, method_code });
    }
  }
  return out;
}

function formatFreeShippingMethods(list: readonly AdminFreeShippingMethodDto[]): string {
  return list.map((m) => `${m.carrier_code}:${m.method_code}`).join('\n');
}

/**
 * What publishing an announced reduction does (`docs/specs/cart-announced-reductions.md`
 * decisions 1, 2 and 24). Product decision of Gelyan, not a legal certification.
 */
export const ANNOUNCED_REDUCTION_EXPLANATION =
  'Réduction annoncée : chaque produit concerné reçoit un prix de référence figé, le prix le plus bas proposé au public pendant les 30 jours précédant le lancement, par groupe de clients et zone de livraison. La remise s’applique sur ce prix de référence et il reste figé pendant toute la campagne. Un produit sans 30 jours complets d’historique attend (« Historique incomplet ») et le client voit alors son prix courant.';

/** What publishing such a rule does, asked before the first publication (decision 24). */
export const ANNOUNCED_SCOPE_CONFIRMATION =
  'Les produits concernés recevront un prix de référence figé, le plus bas des 30 derniers jours, affiché dans le panier, avant le paiement et sur la commande. Les produits sans historique complet attendront. Vous pourrez consulter les prix de référence produit par produit dans l’onglet « Prix de référence ».';

/** Why a product is left out of an announced reduction, in merchant words. */
const EXCLUSION_REASON_LABELS: Record<string, string> = {
  perishable: 'denrée périssable, toujours vendue à son prix courant',
  coverage: 'moins de 30 jours d’historique de prix',
  unavailable: 'indisponible à la commande pour l’instant',
};

/** Why a reached product has no verified reference price yet, and when it is checked again. */
function unverifiedText(product: AdminUnverifiedProductDto): string {
  const who = product.partial ? 'pour une partie des clients, ' : '';
  return product.next_check_at
    ? `${product.sku} (${who}vérifiable à partir du ${formatAdminDateTime(product.next_check_at)})`
    : `${product.sku} (${who}date encore inconnue)`;
}

/**
 * What the offer does now for the products it reaches (review P14I-062): those whose reference
 * price is verified are reduced, the others stay at their current price until it is.
 */
export function announcedReferenceText(
  scope: Pick<AdminPublicationPreviewDto, 'affected_count' | 'verified_count' | 'unverified'>,
): string {
  const { affected_count: affected, verified_count: verified } = scope;
  if (affected === 0) return '';
  if (verified === undefined || verified === null) {
    return 'Les prix de référence seront vérifiés au lancement de l’offre.';
  }
  const waiting = affected - verified;
  if (waiting <= 0) return 'Prix de référence vérifié pour tous les produits concernés.';
  const listed = scope.unverified.map(unverifiedText).join(', ');
  const more = waiting - scope.unverified.length;
  return (
    `Prix de référence vérifié pour ${frenchCount(verified, 'produit', 'produits')} sur ${new Intl.NumberFormat('fr-FR').format(affected)}. ` +
    `Sans prix de référence vérifié, un produit reste vendu à son prix courant : ` +
    `${listed}${more > 0 ? ` et ${frenchCount(more, 'autre', 'autres')}` : ''}.`
  );
}

function frenchCount(count: number, one: string, many: string): string {
  return `${new Intl.NumberFormat('fr-FR').format(count)} ${count > 1 ? many : one}`;
}

/**
 * Confirmation text built from the scope the server computed for the current draft (reviews
 * P14I-008, P14I-015): how many products receive a frozen reference, which ones are left out and
 * why, how many the change adds to a running campaign, and which customer groups and destination
 * countries it adds, each told apart (review P14I-042). `groupName` names a customer group.
 */
export function announcedScopeConfirmation(
  preview: AdminPublicationPreviewDto,
  isNew: boolean,
  groupName: (id: string) => string = () => 'groupe inconnu',
): string {
  const parts = [ANNOUNCED_SCOPE_CONFIRMATION];
  parts.push(
    `Portée : ${frenchCount(preview.affected_count, 'produit concerné', 'produits concernés')}` +
      (preview.excluded_count > 0
        ? `, ${frenchCount(preview.excluded_count, 'produit exclu', 'produits exclus')}.`
        : '.'),
  );
  const references = announcedReferenceText(preview);
  if (references) parts.push(references);
  if (!isNew && preview.new_count > 0) {
    parts.push(
      `Cette modification étend la campagne à ${frenchCount(preview.new_count, 'nouveau produit', 'nouveaux produits')}.`,
    );
  }
  const groups = preview.added_customer_group_ids ?? [];
  if (!isNew && groups.length > 0) {
    parts.push(
      `Nouveaux groupes de clients : ${groups.map(groupName).join(', ')}. La réduction leur est annoncée avec leur propre prix de référence.`,
    );
  }
  const countries = preview.added_destination_countries ?? [];
  if (!isNew && preview.opens_all_destination_countries) {
    parts.push(
      'Nouvelles destinations : la limite par pays de livraison est levée, la réduction est annoncée pour tous les autres pays.',
    );
  } else if (!isNew && countries.length > 0) {
    parts.push(
      `Nouvelles destinations : ${countries.map(adminCountryName).join(', ')}.`,
    );
  }
  if (preview.excluded.length > 0) {
    const listed = preview.excluded
      .map((product) => `${product.sku} (${EXCLUSION_REASON_LABELS[product.reason] ?? 'exclu'})`)
      .join(', ');
    const more = preview.excluded_count - preview.excluded.length;
    parts.push(`Exclus : ${listed}${more > 0 ? ` et ${frenchCount(more, 'autre', 'autres')}` : ''}.`);
  }
  return parts.join('\n\n');
}

/** Most scope checks of one save while the draft keeps changing (review P14I-043). */
const MAX_SCOPE_CHECKS = 3;

/** Shown when the draft changed during every scope check of one save. */
export const DRAFT_KEPT_CHANGING =
  'La règle a été modifiée pendant la vérification de sa portée. Relisez-la puis enregistrez à nouveau : rien n’a été publié.';

/** Shown when what the rule would publish kept changing on the server during one save. */
export const PUBLICATION_KEPT_CHANGING =
  'Ce que cette règle publierait a changé pendant l’enregistrement (prix ou catalogue modifiés entre-temps). Relisez-la puis enregistrez à nouveau : rien n’a été publié.';

/** Shown when what new codes would start kept changing on the server. */
export const BATCH_KEPT_CHANGING =
  'Ce que ces codes lanceraient a changé entre-temps (prix ou catalogue modifiés). Réessayez : aucun code n’a été généré.';

/** Shown when a field became invalid while the scope was being checked or confirmed. */
export const FIELDS_TO_FIX = 'Corrigez les champs signalés avant d’enregistrer.';

/** Shown while a minimum subtotal leaves the classification to the server. */
export const THRESHOLD_CLASSIFICATION_PENDING =
  'Sous-total minimum : si un seul article atteint ce minimum, l’offre devient une réduction annoncée calculée sur le prix de référence des 30 derniers jours. Gelyan vérifie les produits concernés et vous demandera de confirmer la portée avant d’enregistrer.';

/**
 * Pure classification preview matching the server's rule (decisions 1–3 of
 * `docs/specs/cart-announced-reductions.md`).
 */
export function evaluateAnnouncedNotice(input: {
  announcement: AdminRuleAnnouncement;
  actionType: AdminRuleActionType;
  minSubtotal: string;
  minQty: string;
  /** An automatic rule is always public (review P14E-059). */
  couponMode?: AdminCouponMode;
  /** Minor units of the channel currency (2 when unknown). */
  minorUnits?: number;
}): { isAnnounced: boolean; explanation: string } {
  if (input.announcement !== 'public' && input.couponMode !== 'automatic') {
    return {
      isAnnounced: false,
      explanation:
        'Offre personnelle : réservée aux codes générés à usage unique, remis un par un à des clients choisis. Elle est calculée sur le prix courant. Envoyer des codes uniques en masse reste une offre publique, et Gelyan ne peut pas vérifier une distribution faite hors de la boutique.',
    };
  }
  if (input.actionType !== 'percent' && input.actionType !== 'fixed_per_item') {
    return {
      isAnnounced: false,
      explanation:
        'Cette action (remise globale panier ou livraison offerte) ne compte pas comme une réduction annoncée par article.',
    };
  }
  // Same test as the server (reviews P14E-004, P14E-058): only a threshold that excludes some carts
  // makes the offer conditional; a minimum of one item, or of one minor unit (0,01 €), does not.
  const minSub = normalizeAdminDecimal(input.minSubtotal, { maxFractionDigits: 4 });
  const minQty = parseStrictInt(input.minQty);
  const restrictiveSubtotal = minSub !== null && exceedsOneMinorUnit(minSub, input.minorUnits ?? 2);
  const restrictiveQty = typeof minQty === 'number' && minQty > 1;
  if (restrictiveQty) {
    return {
      isAnnounced: false,
      explanation:
        'Offre conditionnelle (quantité minimum) : elle ne relève pas du prix de référence sur 30 jours et s’applique sur le prix courant.',
    };
  }
  if (restrictiveSubtotal) {
    // Only the server knows whether one unit reaches the minimum (review P14I-008).
    return { isAnnounced: false, explanation: THRESHOLD_CLASSIFICATION_PENDING };
  }
  return {
    isAnnounced: true,
    explanation: ANNOUNCED_REDUCTION_EXPLANATION,
  };
}

@Component({
  selector: 'gelyan-sales-rule-edit-page',
  imports: [
    RouterLink,
    FormField,
    FormRoot,
    MatButtonModule,
    MatCheckboxModule,
    MatFormFieldModule,
    MatInputModule,
    MatPaginatorModule,
    MatSelectModule,
    MatTabsModule,
    AdminAlertComponent,
    AdminIconComponent,
    AdminStatusBadgeComponent,
    SalesRuleReferencesComponent,
  ],
  templateUrl: './sales-rule-edit-page.component.html',
})
export class SalesRuleEditPageComponent implements HasUnsavedChanges {
  protected readonly auth = inject(AdminAuthService);
  protected readonly scope = inject(AdminScopeService);
  private readonly route = inject(ActivatedRoute);
  private readonly router = inject(Router);
  private readonly api = inject(GelyanAPIService);
  private readonly confirm = inject(ConfirmActionService);
  private readonly doc = inject(DOCUMENT);
  private readonly destroyRef = inject(DestroyRef);

  private readonly priorityInput = viewChild<ElementRef<HTMLInputElement>>('priorityInput');

  protected readonly ruleId = signal<string | null>(
    this.route.snapshot.paramMap.get('id'),
  );
  protected readonly isNew = computed(() => !this.ruleId());
  private readonly detailRevision = signal(0);

  protected readonly ruleResource = getAdminSalesRuleResource(
    computed(() => {
      this.detailRevision();
      return this.ruleId() ?? undefined;
    }),
  );
  protected readonly groupsResource = listAdminCustomerGroupsResource();
  protected readonly categoriesResource = getAdminCategoryTreeResource(
    computed(() => {
      const storeId = this.scope.workingStore()?.id;
      return storeId ? { store_id: storeId } : undefined;
    }),
  );
  /** Remote product search for the simulation (review P14E-018). */
  protected readonly simProductQuery = signal('');
  protected readonly productsResource = listAdminProductsResource(
    computed(() => ({
      q: this.simProductQuery().trim() || undefined,
      status: 'active',
      include_variants: true,
      limit: 50,
    })),
  );

  protected readonly customerGroups = computed(() =>
    this.groupsResource.hasValue() ? this.groupsResource.value().items : [],
  );
  protected readonly categories = computed(() =>
    this.categoriesResource.hasValue()
      ? flattenCategories(this.categoriesResource.value().roots)
      : [],
  );
  protected readonly catalogProducts = computed(() =>
    this.productsResource.hasValue()
      ? (this.productsResource.value()?.items ?? []).filter(
          (p) => p.status === 'active' && p.product_type !== 'configurable' && !!p.price_display,
        )
      : [],
  );

  protected readonly couponModeOptions: readonly { value: AdminCouponMode; label: string }[] = [
    { value: 'automatic', label: COUPON_MODE_LABELS.automatic },
    { value: 'single_code', label: COUPON_MODE_LABELS.single_code },
    { value: 'generated', label: COUPON_MODE_LABELS.generated },
  ];
  protected readonly announcementOptions: readonly { value: AdminRuleAnnouncement; label: string }[] = [
    { value: 'public', label: RULE_ANNOUNCEMENT_LABELS.public },
    { value: 'personal', label: RULE_ANNOUNCEMENT_LABELS.personal },
  ];
  protected readonly personalReasonOptions: readonly { value: AdminPersonalReason; label: string }[] = [
    { value: 'birthday', label: PERSONAL_REASON_LABELS.birthday },
    { value: 'after_purchase', label: PERSONAL_REASON_LABELS.after_purchase },
    { value: 'individual_goodwill', label: PERSONAL_REASON_LABELS.individual_goodwill },
  ];
  protected readonly publicationBadge = publicationStatusLabel;
  protected readonly classificationBadge = ruleClassificationLabel;
  protected readonly blockLabel = offerBlockLabel;
  protected readonly referenceText = announcedReferenceText;
  protected readonly reviewLabel = reviewReasonLabel;
  protected readonly actionOptions: readonly { value: AdminRuleActionType; label: string }[] = [
    { value: 'percent', label: RULE_ACTION_LABELS.percent },
    { value: 'fixed_per_item', label: RULE_ACTION_LABELS.fixed_per_item },
    { value: 'fixed_cart', label: RULE_ACTION_LABELS.fixed_cart },
    { value: 'free_shipping', label: RULE_ACTION_LABELS.free_shipping },
  ];
  protected readonly formatOptions: readonly { value: AdminCouponFormat; label: string }[] = [
    { value: 'alphanumeric', label: COUPON_FORMAT_LABELS.alphanumeric },
    { value: 'letters', label: COUPON_FORMAT_LABELS.letters },
    { value: 'digits', label: COUPON_FORMAT_LABELS.digits },
  ];

  protected readonly model = signal<SalesRuleFormModel>(defaultFormModel());
  private readonly savedSnapshot = signal<string>(JSON.stringify(defaultFormModel()));
  private readonly expectedUpdatedAt = signal<string | null>(null);
  protected readonly saving = signal(false);
  protected readonly saveError = signal<string | null>(null);
  protected readonly saveSuccess = signal<string | null>(null);
  protected readonly priorityConflictError = signal<string | null>(null);
  protected readonly editConflict = signal(false);
  /**
   * Server `422` field messages, each shown until its field is edited (review P14E-024). A refusal
   * that only applies to announced reductions (incomplete history) also goes once the draft is no
   * longer announced.
   */
  private readonly serverFieldErrors = signal<
    Partial<Record<keyof SalesRuleFormModel, { message: string; value: string; announcedOnly: boolean }>>
  >({});

  protected readonly ruleForm = form(
    this.model,
    (path) => {
      required(path.channelId, { message: 'Choisissez un canal.' });
      required(path.name, { message: 'Saisissez un nom interne.' });
      required(path.labelFr, { message: 'Saisissez le libellé affiché aux clients.' });
      required(path.validFromLocal, { message: 'Indiquez la date et l’heure de début.' });
      validate(path.priority, ({ value }) => {
        const conflict = this.priorityConflictError();
        if (conflict) {
          return { kind: 'priority_conflict', message: conflict };
        }
        const server = this.serverErrorFor('priority', value());
        if (server) return server;
        const parsed = parseStrictInt(value());
        return typeof parsed === 'number'
          ? null
          : { kind: 'priority', message: 'Saisissez un entier positif ou nul.' };
      });
      validate(path.minSubtotal, ({ value }) => {
        const msg = minSubtotalError(value());
        return msg ? { kind: 'min_subtotal', message: msg } : this.serverErrorFor('minSubtotal', value());
      });
      const wholeNumber = (
        field: 'minQty' | 'maxDiscountedUnits' | 'usesPerCustomer' | 'usesPerGuestEmail' | 'singleCouponUsageLimit',
        applies: () => boolean,
      ) =>
        validate(path[field], ({ value }) => {
          if (!applies()) return null;
          if (parseStrictInt(value(), 1) === null) {
            return { kind: field, message: 'Saisissez un nombre entier supérieur ou égal à 1, ou laissez vide.' };
          }
          return this.serverErrorFor(field, value());
        });
      wholeNumber('minQty', () => true);
      wholeNumber('maxDiscountedUnits', () => this.model().actionType === 'fixed_per_item');
      wholeNumber('usesPerCustomer', () => true);
      wholeNumber('usesPerGuestEmail', () => this.model().couponMode !== 'automatic');
      wholeNumber('singleCouponUsageLimit', () => this.model().couponMode === 'single_code');
      for (const field of [
        'name',
        'labelFr',
        'validFromLocal',
        'validToLocal',
        'destinationCountriesText',
        'includeSkusText',
        'excludeSkusText',
      ] as const) {
        validate(path[field], ({ value }) => this.serverErrorFor(field, value()));
      }
      validate(path.actionValue, ({ value }) => {
        const actionType = this.model().actionType;
        if (actionType === 'free_shipping') return null;
        const dec = normalizeAdminDecimal(value(), { maxFractionDigits: 4 });
        if (!dec || !isPositiveDecimal(dec)) {
          return { kind: 'action_value', message: 'Saisissez une valeur strictement positive.' };
        }
        if (actionType === 'percent' && !isAtMostHundred(dec)) {
          return { kind: 'action_value', message: 'Le pourcentage doit être compris entre 0 et 100.' };
        }
        return this.serverErrorFor('actionValue', value());
      });
      validate(path.singleCouponCode, ({ value }) => {
        if (this.model().couponMode !== 'single_code') return null;
        const normalized = value().trim().toUpperCase();
        return /^[A-Z0-9-]{4,32}$/.test(normalized)
          ? this.serverErrorFor('singleCouponCode', value())
          : {
              kind: 'coupon_code',
              message: 'Le code doit contenir entre 4 et 32 caractères (A–Z, 0–9 et tiret -).',
            };
      });
      validate(path.freeShippingMethodsText, ({ value }) => {
        if (this.model().actionType !== 'free_shipping') return null;
        const bad = findInvalidFreeShippingMethodToken(value());
        return bad
          ? {
              kind: 'free_shipping_methods',
              message: `Format invalide (« ${bad} ») : utilisez transporteur:methode (ex. standard:flat_rate).`,
            }
          : this.serverErrorFor('freeShippingMethodsText', value());
      });
      validate(path.includeAttrOptionsText, ({ value }) => {
        const bad = findInvalidAttributeOptionLine(value());
        return bad
          ? {
              kind: 'include_attr_options',
              message: `Format invalide (« ${bad} ») : utilisez attribut=opt1,opt2 (une ligne par attribut).`,
            }
          : this.serverErrorFor('includeAttrOptionsText', value());
      });
      validate(path.excludeAttrOptionsText, ({ value }) => {
        const bad = findInvalidAttributeOptionLine(value());
        return bad
          ? {
              kind: 'exclude_attr_options',
              message: `Format invalide (« ${bad} ») : utilisez attribut=opt1,opt2 (une ligne par attribut).`,
            }
          : this.serverErrorFor('excludeAttrOptionsText', value());
      });
    },
    {
      submission: {
        action: () => this.save(),
        onInvalid: () => this.resubmitAfterServerRefusal(),
      },
    },
  );

  /**
   * A refusal from the server stays on its field until the field changes, yet the server may accept
   * the same value later (the 30-day history completes, a conflicting rule is deactivated). When it
   * is the only thing blocking, a new submission asks the server again instead of doing nothing.
   */
  private resubmitAfterServerRefusal(): void {
    const refused = this.serverFieldErrors();
    if (Object.keys(refused).length === 0) return;
    this.serverFieldErrors.set({});
    if (this.ruleForm().valid()) {
      void this.save();
    } else {
      this.serverFieldErrors.set(refused);
    }
  }

  private serverErrorFor(
    field: keyof SalesRuleFormModel,
    value: unknown,
  ): { kind: string; message: string } | null {
    const entry = this.serverFieldErrors()[field];
    if (!entry || entry.value !== String(value ?? '')) return null;
    if (entry.announcedOnly && !this.announcedNotice().isAnnounced) return null;
    return { kind: 'server', message: entry.message };
  }

  /** VAT basis hint of the selected channel; neutral while it is unknown (review P14E-026). */
  protected readonly taxBasisLabel = computed(() => {
    const included = this.ruleDetail()?.channel_tax_included ?? this.selectedChannel()?.default_tax_included;
    return included === undefined ? 'HT ou TTC selon le canal' : included ? 'TTC' : 'HT';
  });

  /** Minor units of the rule's currency: from the saved rule, else from the channel's ISO code. */
  protected readonly currencyMinorUnits = computed(() => {
    const saved = this.ruleDetail()?.currency_minor_units;
    if (typeof saved === 'number') return saved;
    const currency = this.selectedChannel()?.base_currency;
    if (!currency) return 2;
    try {
      return new Intl.NumberFormat('fr-FR', { style: 'currency', currency }).resolvedOptions()
        .maximumFractionDigits ?? 2;
    } catch {
      return 2;
    }
  });

  protected readonly selectedChannel = computed(() =>
    this.scope.channels().find((c) => c.id === this.model().channelId) ?? null,
  );
  protected readonly announcedNotice = computed(() =>
    evaluateAnnouncedNotice({
      announcement: this.model().announcement,
      actionType: this.model().actionType,
      minSubtotal: this.model().minSubtotal,
      minQty: this.model().minQty,
      couponMode: this.model().couponMode,
      minorUnits: this.currencyMinorUnits(),
    }),
  );
  protected readonly showGuestEmailWarning = computed(() => {
    if (this.model().couponMode === 'automatic') return false;
    const val = parseOptionalInt(this.model().usesPerGuestEmail);
    return val !== undefined && val > 0;
  });
  protected readonly ruleDetail = computed<AdminSalesRuleDetailDto | null>(() =>
    this.ruleResource.hasValue() ? this.ruleResource.value() : null,
  );
  /** Moves on with the publication: the references tab reads its page again (P14I-016). */
  protected readonly publicationRevision = computed(() => {
    const publication = this.ruleDetail()?.publication;
    return publication
      ? [
          publication.status,
          publication.ready_count,
          publication.affected_count,
          publication.next_check_at ?? '',
          publication.reasons.join(','),
        ].join('|')
      : '';
  });
  protected readonly isDirty = computed(
    () => JSON.stringify(this.model()) !== this.savedSnapshot(),
  );

  // Codes tab state
  protected readonly couponSearch = signal('');
  protected readonly couponPage = signal(1);
  protected readonly couponPerPage = signal(25);
  private readonly couponsRevision = signal(0);
  protected readonly batchModel = signal<BatchGenerateModel>({
    quantity: '50',
    codeLength: '12',
    format: 'alphanumeric',
    prefix: '',
    suffix: '',
    dashEvery: '4',
    usageLimit: '1',
  });
  protected readonly batchForm = form(
    this.batchModel,
    (path) => {
      validate(path.quantity, ({ value }) =>
        typeof parseStrictInt(value(), 1, 100_000) === 'number'
          ? null
          : { kind: 'quantity', message: 'Indiquez un nombre entier entre 1 et 100 000.' },
      );
      validate(path.codeLength, ({ value }) =>
        typeof parseStrictInt(value(), 4, 32) === 'number'
          ? null
          : { kind: 'codeLength', message: 'Longueur entière comprise entre 4 et 32 caractères.' },
      );
      validate(path.dashEvery, ({ value }) =>
        parseStrictInt(value(), 1, 16) === null
          ? { kind: 'dashEvery', message: 'Indiquez un nombre entier entre 1 et 16, ou laissez vide.' }
          : null,
      );
      validate(path.usageLimit, ({ value }) =>
        parseStrictInt(value(), 1) === null
          ? { kind: 'usageLimit', message: 'Indiquez un nombre entier supérieur ou égal à 1.' }
          : null,
      );
    },
    { submission: { action: () => this.generateBatch() } },
  );
  protected readonly generatingBatch = signal(false);
  protected readonly batchError = signal<string | null>(null);
  protected readonly batchFeedback = signal<string | null>(null);
  protected readonly exportingBatchId = signal<string | null>(null);

  protected readonly couponsResource = listAdminSalesRuleCouponsResource(
    computed(() => {
      this.couponsRevision();
      const d = this.ruleDetail();
      return d && d.coupon_mode !== 'automatic' ? d.id : undefined;
    }),
    computed(() => ({
      q: this.couponSearch().trim() || undefined,
      page: this.couponPage(),
      per_page: this.couponPerPage(),
    })),
  );
  protected readonly batchPage = signal(1);
  protected readonly batchPerPage = signal(20);
  protected readonly batchesResource = listAdminSalesRuleCouponBatchesResource(
    computed(() => {
      this.couponsRevision();
      const d = this.ruleDetail();
      return d && d.coupon_mode === 'generated' ? d.id : undefined;
    }),
    computed(() => ({ page: this.batchPage(), per_page: this.batchPerPage() })),
  );

  /** Any batch still queued or running, on any page (review P14E-020). */
  protected readonly hasRunningBatch = computed(() =>
    this.batchesResource.hasValue() ? (this.batchesResource.value()?.has_pending ?? false) : false,
  );

  // Simulation panel state
  protected readonly simLines = signal<SimLineDraft[]>([{ productId: '', qty: '1' }]);
  protected readonly simCustomerGroupId = signal('');
  protected readonly simDestinationCountry = signal('FR');
  protected readonly simCouponCode = signal('');
  protected readonly simShippingCarrier = signal('');
  protected readonly simShippingMethod = signal('');
  protected readonly simShippingAmount = signal('');
  protected readonly simIncludeDraft = signal(true);
  protected readonly simLoading = signal(false);
  protected readonly simError = signal<string | null>(null);
  protected readonly simResult = signal<AdminSimulationResultDto | null>(null);

  protected readonly statusBadge = salesRuleStatusLabel;
  protected readonly batchStatusBadge = couponBatchStatusLabel;
  protected readonly formatDate = formatAdminDateTime;
  protected readonly formatCouponFormat = couponFormatLabel;
  protected readonly groupLabel = customerGroupLabel;

  private initializedNewDefaults = false;
  private hydratedDetailVersion = '';

  constructor() {
    const navState = (this.router.currentNavigation()?.extras?.state ??
      (typeof history !== 'undefined' ? history.state : null)) as { saveSuccess?: string } | null;
    if (typeof navState?.saveSuccess === 'string' && navState.saveSuccess.length > 0) {
      this.saveSuccess.set(navState.saveSuccess);
    }

    // Hydrate defaults for new rule once channels & customer groups load without clobbering user input.
    effect(() => {
      if (!this.isNew() || this.initializedNewDefaults) return;
      const channels = this.scope.channels();
      const groups = this.customerGroups();
      if (channels.length === 0 || groups.length === 0) return;
      this.initializedNewDefaults = true;
      const workingChannel = this.scope.workingStore()?.channel_id ?? channels[0].id;
      const allGroupIds = groups.map((g) => g.id);
      const channelTimeZone = channels.find((c) => c.id === workingChannel)?.timezone;
      this.model.update((curr) => ({
        ...curr,
        channelId: curr.channelId || workingChannel,
        validFromLocal: channelTimeZone ? defaultStartLocal(channelTimeZone) : curr.validFromLocal,
        customerGroupIds: curr.customerGroupIds.length > 0 ? curr.customerGroupIds : allGroupIds,
      }));
      this.savedSnapshot.set(JSON.stringify(this.model()));
      const guestGroup = groups.find((g) => g.code === 'guest') ?? groups[0];
      if (guestGroup && !this.simCustomerGroupId()) this.simCustomerGroupId.set(guestGroup.id);
    });

    // Hydrate edit form when rule detail loads or reloads.
    effect(() => {
      const detail = this.ruleDetail();
      if (!detail) return;
      const versionKey = `${detail.id}:${detail.updated_at}:${this.detailRevision()}`;
      if (versionKey === this.hydratedDetailVersion) return;
      this.hydratedDetailVersion = versionKey;
      const next = this.detailToModel(detail);
      this.model.set(next);
      this.savedSnapshot.set(JSON.stringify(next));
      this.expectedUpdatedAt.set(detail.updated_at);
      this.editConflict.set(false);
      if (detail.single_coupon_code && !this.simCouponCode()) {
        this.simCouponCode.set(detail.single_coupon_code);
      }
    });

    // Default first simulation product & group when available.
    effect(() => {
      const products = this.catalogProducts();
      const lines = this.simLines();
      if (products.length > 0 && lines.length === 1 && !lines[0].productId) {
        this.simLines.set([
          { productId: products[0].id, productLabel: `${products[0].name} (${products[0].sku})`, qty: '1' },
        ]);
      }
    });
    effect(() => {
      const groups = this.customerGroups();
      if (groups.length > 0 && !this.simCustomerGroupId()) {
        const guest = groups.find((g) => g.code === 'guest') ?? groups[0];
        this.simCustomerGroupId.set(guest.id);
      }
    });

    // Poll batch progress every 2 seconds while a generation job is queued or running.
    let pollTimer: ReturnType<typeof setInterval> | null = null;
    effect(() => {
      const active = this.hasRunningBatch();
      if (active && !pollTimer) {
        pollTimer = setInterval(() => {
          this.batchesResource.reload();
          this.couponsResource.reload();
        }, 2000);
      } else if (!active && pollTimer) {
        clearInterval(pollTimer);
        pollTimer = null;
        // The new codes may have started the campaign: show its publication again.
        this.ruleResource.reload();
      }
    });
    this.destroyRef.onDestroy(() => {
      if (pollTimer) clearInterval(pollTimer);
    });

    // Refresh the publication every 3 seconds while its references are being prepared. The form
    // is hydrated only when `updated_at` changes, so a reload never overwrites the merchant's edits.
    let publicationTimer: ReturnType<typeof setInterval> | null = null;
    effect(() => {
      const warming = this.ruleDetail()?.publication.status === 'warming';
      if (warming && !publicationTimer) {
        publicationTimer = setInterval(() => this.ruleResource.reload(), 3000);
      } else if (!warming && publicationTimer) {
        clearInterval(publicationTimer);
        publicationTimer = null;
      }
    });
    this.destroyRef.onDestroy(() => {
      if (publicationTimer) clearInterval(publicationTimer);
    });
  }

  unsavedChangesCount(): number {
    return this.isDirty() ? 1 : 0;
  }

  protected onCouponModeChange(mode: AdminCouponMode): void {
    // Decision 3: the scope is an explicit choice, public by default, and only generated codes
    // can be personal.
    this.model.update((m) => ({
      ...m,
      couponMode: mode,
      announcement: mode === 'generated' ? m.announcement : 'public',
    }));
  }

  /** Client-side reminder of the server's personal-offer checks (decision 3). */
  protected readonly personalProblem = computed<string | null>(() => {
    const m = this.model();
    if (m.announcement !== 'personal') return null;
    if (m.couponMode !== 'generated') {
      return 'Une offre personnelle exige des codes générés, chacun à usage unique.';
    }
    if (!m.personalReason) return 'Indiquez pourquoi cette offre est personnelle.';
    if (!m.individualDistributionConfirmed) {
      return 'Confirmez que chaque code est remis individuellement à un client choisi.';
    }
    return null;
  });

  /**
   * Whether the draft may publish an announced reduction: then the server decides, from the
   * products it really reaches, whether the scope must be confirmed (reviews P14I-008, P14I-015).
   */
  protected readonly mayAnnounce = computed(() => {
    const m = this.model();
    return (
      m.isActive &&
      (m.actionType === 'percent' || m.actionType === 'fixed_per_item') &&
      (m.announcement === 'public' || m.couponMode === 'automatic')
    );
  });

  protected addProgressiveStep(): void {
    this.model.update((m) => {
      const last = m.progressiveSteps.at(-1);
      const startsLocal = last?.endsLocal ?? m.validFromLocal;
      return {
        ...m,
        progressiveSteps: [
          ...m.progressiveSteps,
          { startsLocal, endsLocal: m.progressiveSteps.length === 0 ? '' : m.validToLocal, value: '' },
        ],
      };
    });
  }

  protected updateProgressiveStep(index: number, patch: Partial<ProgressiveStepDraft>): void {
    this.model.update((m) => ({
      ...m,
      progressiveSteps: m.progressiveSteps.map((step, i) => (i === index ? { ...step, ...patch } : step)),
    }));
  }

  protected removeProgressiveStep(index: number): void {
    this.model.update((m) => ({
      ...m,
      progressiveSteps: m.progressiveSteps.filter((_, i) => i !== index),
    }));
  }

  protected onPriorityInput(): void {
    if (this.priorityConflictError()) {
      this.priorityConflictError.set(null);
    }
  }

  protected reloadAfterConflict(): void {
    this.hydratedDetailVersion = '';
    this.editConflict.set(false);
    this.saveError.set(null);
    this.detailRevision.update((n) => n + 1);
    this.ruleResource.reload();
  }

  protected async save(): Promise<void> {
    if (!this.auth.canManageMarketingRules() || this.saving()) return;
    if (!this.draftIsValid()) return;
    // The draft as it stands now: the preview, the confirmation and the write all use this one
    // snapshot (review P14I-043).
    let draft = this.buildPayload(null);
    let serverChanged = false;
    for (let attempt = 0; ; attempt++) {
      if (attempt === MAX_SCOPE_CHECKS) {
        this.saveError.set(serverChanged ? PUBLICATION_KEPT_CHANGING : DRAFT_KEPT_CHANGING);
        return;
      }
      // The preview the merchant saw, which the server checks again under its guard (P14I-050).
      let token: string | undefined;
      if (this.mayAnnounce()) {
        // Nothing is written before the merchant confirmed the scope the server computed for this
        // exact draft. A draft edited while it was being checked or confirmed is checked again,
        // and every field is validated again after each wait (review P14I-051).
        this.saving.set(true);
        this.saveError.set(null);
        let preview: AdminPublicationPreviewDto;
        try {
          preview = await firstValueFrom(
            this.api.previewAdminSalesRulePublication({
              sales_rule_id: this.ruleId() ?? undefined,
              rule: draft,
            }),
          );
        } catch (err) {
          this.saveError.set(
            translateAdminApiError(err, 'La portée de la réduction n’a pas pu être vérifiée. Réessayez.'),
          );
          this.saving.set(false);
          return;
        }
        this.saving.set(false);
        if (!this.draftIsValid()) return;
        if (!this.isSameDraft(draft)) {
          draft = this.buildPayload(null);
          serverChanged = false;
          continue;
        }
        if (preview.needs_confirmation) {
          const confirmed = await this.confirm.confirm({
            title: 'Publier une réduction annoncée ?',
            message: announcedScopeConfirmation(preview, this.isNew(), (id) =>
              this.customerGroupName(id),
            ),
            confirmLabel: 'Publier la réduction',
          });
          if (!confirmed) return;
          if (!this.draftIsValid()) return;
          if (!this.isSameDraft(draft)) {
            draft = this.buildPayload(null);
            serverChanged = false;
            continue;
          }
        }
        token = preview.confirmation_token;
      }
      if ((await this.write(draft, token)) !== 'publication_changed') return;
      // What the rule would publish changed on the server since the preview: preview and confirm
      // again what the form holds now.
      if (!this.draftIsValid()) return;
      draft = this.buildPayload(null);
      serverChanged = true;
    }
  }

  /**
   * Every check of the form before a draft is previewed or written: a field made invalid while a
   * response or the confirmation was awaited stops the save, with the field signalled.
   */
  private draftIsValid(): boolean {
    if (this.ruleForm().invalid()) {
      this.saveError.set(FIELDS_TO_FIX);
      this.markInvalidFields();
      return false;
    }
    if (this.model().customerGroupIds.length === 0) {
      this.saveError.set('Sélectionnez au moins un groupe de clients.');
      return false;
    }
    const personalProblem = this.personalProblem();
    if (personalProblem) {
      this.saveError.set(personalProblem);
      return false;
    }
    return true;
  }

  private markInvalidFields(): void {
    const fields = this.ruleForm as unknown as Record<
      string,
      (() => { invalid(): boolean; markAsTouched(): void }) | undefined
    >;
    for (const key of Object.keys(this.model())) {
      const field = fields[key];
      if (typeof field === 'function' && field().invalid()) field().markAsTouched();
    }
    setTimeout(() =>
      this.doc
        .querySelector<HTMLElement>('.mat-form-field-invalid input, .mat-form-field-invalid textarea')
        ?.focus(),
    );
  }

  /** Create or update the rule with `draft`; `'publication_changed'` asks for a new preview. */
  private async write(
    draft: UpsertAdminSalesRuleRequestDto,
    token: string | undefined,
  ): Promise<'done' | 'publication_changed'> {
    this.saving.set(true);
    this.saveError.set(null);
    this.saveSuccess.set(null);
    this.priorityConflictError.set(null);
    this.editConflict.set(false);
    this.serverFieldErrors.set({});

    try {
      const payload: UpsertAdminSalesRuleRequestDto = {
        ...draft,
        expected_updated_at: this.expectedUpdatedAt() ?? undefined,
        publication_token: token,
      };
      if (this.isNew()) {
        const created = await firstValueFrom(this.api.createAdminSalesRule(payload));
        this.ruleId.set(created.id);
        const hydrated = this.detailToModel(created);
        this.model.set(hydrated);
        this.savedSnapshot.set(JSON.stringify(hydrated));
        this.expectedUpdatedAt.set(created.updated_at);
        this.hydratedDetailVersion = `${created.id}:${created.updated_at}:${this.detailRevision()}`;
        this.saveSuccess.set('Règle panier créée.');
        await this.router.navigate(['/marketing/sales-rules', created.id], {
          replaceUrl: true,
          state: { saveSuccess: 'Règle panier créée.' },
        });
      } else {
        const id = this.ruleId()!;
        const updated = await firstValueFrom(this.api.updateAdminSalesRule(id, payload));
        const hydrated = this.detailToModel(updated);
        this.model.set(hydrated);
        this.savedSnapshot.set(JSON.stringify(hydrated));
        this.expectedUpdatedAt.set(updated.updated_at);
        this.hydratedDetailVersion = `${updated.id}:${updated.updated_at}:${this.detailRevision()}`;
        // The detail, its mode, status and Codes tab follow the saved rule (review P14E-017).
        this.ruleResource.set(updated);
        this.couponsRevision.update((n) => n + 1);
        this.saveSuccess.set('Modifications enregistrées.');
      }
    } catch (err) {
      const code = adminProblemCode(err);
      if (code === 'sales_rule_priority_conflict') {
        const msg = translateAdminApiError(
          err,
          'Une autre règle active de ce canal utilise déjà cette priorité.',
        );
        this.priorityConflictError.set(msg);
        this.ruleForm.priority().markAsTouched();
        this.saveError.set(msg);
        this.priorityInput()?.nativeElement.focus();
      } else if (code === 'sales_rule_changed') {
        this.editConflict.set(true);
        this.saveError.set(translateAdminApiError(err, 'Conflit d’édition détecté.'));
      } else if (code === 'sales_rule_publication_changed') {
        return 'publication_changed';
      } else {
        const serverErrors = err instanceof HttpErrorResponse ? err.error?.errors : null;
        const byField = mapServerFieldErrors(serverErrors);
        const fields = Object.keys(byField) as (keyof SalesRuleFormModel)[];
        // The announcement scope is a select, not a validated field: its refusal (announced
        // reduction, automatic rule declared personal) is shown as the save error.
        const scopeError = firstScopeError(serverErrors);
        if (fields.length === 0 && scopeError) {
          this.saveError.set(scopeError);
        } else if (fields.length > 0) {
          const current = this.model();
          this.serverFieldErrors.set(
            Object.fromEntries(
              fields.map((f) => [
                f,
                {
                  message: byField[f]!,
                  value: String(current[f] ?? ''),
                  announcedOnly: byField[f]!.startsWith('Historique incomplet'),
                },
              ]),
            ),
          );
          for (const f of fields) {
            const field = (this.ruleForm as unknown as Record<string, () => { markAsTouched(): void }>)[f];
            field?.().markAsTouched();
          }
          this.saveError.set(FIELDS_TO_FIX);
          setTimeout(() =>
            this.doc
              .querySelector<HTMLElement>('.mat-form-field-invalid input, .mat-form-field-invalid textarea')
              ?.focus(),
          );
        } else {
          this.saveError.set(
            translateAdminApiError(err, 'Impossible d’enregistrer la règle panier. Vérifiez les champs.'),
          );
        }
      }
    } finally {
      this.saving.set(false);
    }
    return 'done';
  }

  protected async deactivateRule(): Promise<void> {
    const detail = this.ruleDetail();
    if (!detail) return;
    const ok = await this.confirm.confirm({
      title: `Désactiver « ${detail.name} » ?`,
      message:
        'La règle cessera immédiatement de s’appliquer aux nouveaux paniers. Les commandes déjà enregistrées ne changent pas.',
      confirmLabel: 'Désactiver',
      destructive: false,
    });
    if (!ok) return;

    this.saving.set(true);
    this.saveError.set(null);
    this.saveSuccess.set(null);
    try {
      await firstValueFrom(this.api.deactivateAdminSalesRule(detail.id));
      this.hydratedDetailVersion = '';
      this.detailRevision.update((n) => n + 1);
      this.ruleResource.reload();
      this.saveSuccess.set('Règle désactivée.');
    } catch (err) {
      this.saveError.set(translateAdminApiError(err, 'Impossible de désactiver la règle.'));
    } finally {
      this.saving.set(false);
    }
  }

  protected async deleteRule(): Promise<void> {
    const detail = this.ruleDetail();
    if (!detail || detail.has_orders) return;
    const ok = await this.confirm.confirm({
      title: `Supprimer « ${detail.name} » ?`,
      message:
        'Cette règle n’a encore jamais été utilisée par une commande. Elle sera supprimée définitivement.',
      confirmLabel: 'Supprimer définitivement',
      destructive: true,
    });
    if (!ok) return;

    this.saving.set(true);
    this.saveError.set(null);
    try {
      await firstValueFrom(this.api.deleteAdminSalesRule(detail.id));
      this.savedSnapshot.set(JSON.stringify(this.model()));
      await this.router.navigate(['/marketing/sales-rules']);
    } catch (err) {
      this.saveError.set(translateAdminApiError(err, 'Impossible de supprimer la règle.'));
    } finally {
      this.saving.set(false);
    }
  }

  protected onCouponSearch(event: Event): void {
    this.couponSearch.set((event.target as HTMLInputElement).value);
    this.couponPage.set(1);
  }

  protected onBatchPage(event: PageEvent): void {
    this.batchPage.set(event.pageIndex + 1);
    this.batchPerPage.set(event.pageSize);
  }

  protected onSimProductSearch(event: Event): void {
    this.simProductQuery.set((event.target as HTMLInputElement).value);
  }

  /** Products offered for one simulation line: the search page plus the line's own choice. */
  protected simProductOptions(line: SimLineDraft): { id: string; label: string }[] {
    const options = this.catalogProducts().map((p) => ({ id: p.id, label: `${p.name} (${p.sku})` }));
    if (line.productId && !options.some((o) => o.id === line.productId)) {
      options.unshift({ id: line.productId, label: line.productLabel ?? 'Produit choisi précédemment' });
    }
    return options;
  }

  protected onCouponPage(event: PageEvent): void {
    this.couponPage.set(event.pageIndex + 1);
    this.couponPerPage.set(event.pageSize);
  }

  protected async generateBatch(): Promise<void> {
    const detail = this.ruleDetail();
    if (!detail || detail.coupon_mode !== 'generated' || this.generatingBatch()) return;
    if (this.batchForm().invalid()) {
      this.batchError.set('Vérifiez les paramètres du lot à générer.');
      return;
    }

    const m = this.batchModel();
    this.generatingBatch.set(true);
    this.batchError.set(null);
    this.batchFeedback.set(null);
    try {
      for (let attempt = 0; attempt < MAX_SCOPE_CHECKS; attempt++) {
        // The first codes of a campaign, or those that follow its last use, launch it from the
        // reference prices of that day: the merchant confirms them first (review P14I-090).
        const preview = await firstValueFrom(this.api.previewAdminSalesRuleCoupons(detail.id));
        if (preview.needs_confirmation) {
          const confirmed = await this.confirm.confirm({
            title: 'Lancer la réduction annoncée ?',
            message: `Ces codes lancent la campagne.\n\n${announcedScopeConfirmation(preview, true)}`,
            confirmLabel: 'Générer et lancer',
          });
          if (!confirmed) return;
        }
        try {
          await firstValueFrom(
            this.api.generateAdminSalesRuleCoupons(detail.id, {
              quantity: parseStrictInt(m.quantity, 1, 100_000) ?? 1,
              code_length: parseOptionalInt(m.codeLength) ?? 12,
              format: m.format,
              prefix: m.prefix.trim() || undefined,
              suffix: m.suffix.trim() || undefined,
              dash_every: parseOptionalInt(m.dashEvery),
              usage_limit: parseOptionalInt(m.usageLimit) ?? 1,
              publication_token: preview.confirmation_token,
            }),
          );
        } catch (err) {
          // What these codes start changed on the server since the preview: ask again.
          if (adminProblemCode(err) === 'sales_rule_publication_changed') continue;
          throw err;
        }
        this.batchFeedback.set('Génération du lot lancée en arrière-plan.');
        this.batchPage.set(1);
        this.couponsRevision.update((n) => n + 1);
        this.batchesResource.reload();
        this.couponsResource.reload();
        return;
      }
      this.batchError.set(BATCH_KEPT_CHANGING);
    } catch (err) {
      // A guessable keyspace is refused with a French explanation on `code_length` (review CR-08),
      // a progressive reduction that cannot start again on `progressive_steps`, a launch without
      // 30 days of recorded prices on `valid_from` (review P14I-094).
      this.batchError.set(
        adminFieldError(err, 'code_length') ??
          adminFieldError(err, 'progressive_steps') ??
          adminFieldError(err, 'valid_from') ??
          translateAdminApiError(err, 'Impossible de lancer la génération de codes.'),
      );
    } finally {
      this.generatingBatch.set(false);
    }
  }

  protected async exportBatchCsv(batch: AdminCouponBatchDto): Promise<void> {
    const detail = this.ruleDetail();
    if (!detail || this.exportingBatchId()) return;
    this.exportingBatchId.set(batch.id);
    this.batchError.set(null);
    try {
      const blob = await firstValueFrom(
        this.api.exportAdminSalesRuleCouponBatchCsv(detail.id, batch.id),
      );
      const url = URL.createObjectURL(blob);
      const a = this.doc.createElement('a');
      a.href = url;
      a.download = `coupons-${batch.id}.csv`;
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    } catch (err) {
      this.batchError.set(
        translateAdminApiError(err, 'Impossible de télécharger le fichier CSV.'),
      );
    } finally {
      this.exportingBatchId.set(null);
    }
  }

  protected addSimLine(): void {
    const defaultProd = this.catalogProducts()[0]?.id ?? '';
    this.simLines.update((lines) => [...lines, { productId: defaultProd, qty: '1' }]);
  }

  protected removeSimLine(index: number): void {
    this.simLines.update((lines) => lines.filter((_, i) => i !== index));
  }

  protected updateSimLineProduct(index: number, productId: string): void {
    const product = this.catalogProducts().find((p) => p.id === productId);
    const productLabel = product ? `${product.name} (${product.sku})` : undefined;
    this.simLines.update((lines) =>
      lines.map((line, i) =>
        i === index ? { ...line, productId, productLabel: productLabel ?? line.productLabel } : line,
      ),
    );
  }

  protected updateSimLineQty(index: number, qty: string): void {
    this.simLines.update((lines) =>
      lines.map((line, i) => (i === index ? { ...line, qty } : line)),
    );
  }

  protected simCouponStatusText(status: CartCouponStatusDto | null | undefined): string | null {
    if (!status) return null;
    if (status.status === 'applied') return `Code ${status.code} appliqué.`;
    if (status.status === 'invalid') return `Code ${status.code} invalide ou inactif pour ce panier.`;
    const reason = status.reason;
    if (!reason) return `Code ${status.code} non applicable.`;
    switch (reason.code) {
      case 'minimum_subtotal':
        return `Code ${status.code} non applicable : il manque ${reason.missing_amount_display}.`;
      case 'minimum_quantity':
        return `Code ${status.code} non applicable : minimum ${reason.min_qty} articles requis (${reason.current_qty} actuellement).`;
      case 'no_eligible_items':
        return `Code ${status.code} non applicable : aucun article éligible.`;
      case 'destination':
        return `Code ${status.code} non applicable pour cette destination.`;
      case 'pending_destination':
        return `Code ${status.code} en attente du pays de livraison.`;
      case 'reference_pending':
        return `Code ${status.code} en attente : son prix de référence sur 30 jours n’est pas encore établi.`;
      case 'not_combinable':
        return `Code ${status.code} non applicable : une règle prioritaire arrête les règles suivantes.`;
      default:
        return `Code ${status.code} non applicable.`;
    }
  }

  protected async runSimulation(): Promise<void> {
    const channelId = this.model().channelId || this.scope.channels()[0]?.id;
    const validItems = this.simLines()
      .filter((l) => l.productId && l.qty.trim())
      .map((l) => ({ product_id: l.productId, qty: l.qty.trim() }));

    if (!channelId || validItems.length === 0) {
      this.simError.set('Sélectionnez un canal et au moins un article avec une quantité.');
      return;
    }

    if (this.simIncludeDraft() && this.ruleForm().invalid()) {
      this.simError.set(
        'Complétez les champs obligatoires du brouillon dans l’onglet Configuration (ou décochez « Inclure le brouillon courant ») avant de simuler.',
      );
      return;
    }

    this.simLoading.set(true);
    this.simError.set(null);
    try {
      const draftRule = this.simIncludeDraft() ? this.buildPayload(null) : undefined;
      const result = await firstValueFrom(
        this.api.simulateAdminSalesRules({
          channel_id: channelId,
          customer_group_id: this.simCustomerGroupId() || undefined,
          destination_country: this.simDestinationCountry().trim().toUpperCase() || undefined,
          coupon_code: this.simCouponCode().trim() || undefined,
          shipping_carrier_code: this.simShippingCarrier().trim() || undefined,
          shipping_method_code: this.simShippingMethod().trim() || undefined,
          shipping_amount: normalizeAdminDecimal(this.simShippingAmount(), { maxFractionDigits: 4 }) ?? undefined,
          items: validItems,
          draft_sales_rule_id: draftRule ? (this.ruleId() ?? undefined) : undefined,
          draft_rule: draftRule,
        }),
      );
      this.simResult.set(result);
    } catch (err) {
      this.simError.set(
        translateAdminApiError(err, 'La simulation n’a pas pu aboutir. Vérifiez le panier d’exemple et le brouillon.'),
      );
    } finally {
      this.simLoading.set(false);
    }
  }

  /** The form still holds exactly `draft`. */
  private isSameDraft(draft: UpsertAdminSalesRuleRequestDto): boolean {
    return JSON.stringify(this.buildPayload(null)) === JSON.stringify(draft);
  }

  private customerGroupName(id: string): string {
    const group = this.customerGroups().find((candidate) => candidate.id === id);
    return group ? this.groupLabel(group.code, group.name) : 'groupe inconnu';
  }

  private buildPayload(expectedUpdatedAt: string | null): UpsertAdminSalesRuleRequestDto {
    const m = this.model();
    const minSub = normalizeAdminDecimal(m.minSubtotal, { maxFractionDigits: 4 }) ?? undefined;
    const actionVal =
      m.actionType === 'free_shipping'
        ? '0'
        : (normalizeAdminDecimal(m.actionValue, { maxFractionDigits: 4 }) ?? m.actionValue.trim());

    return {
      channel_id: m.channelId,
      name: m.name.trim(),
      label_i18n: { ...(this.ruleDetail()?.label_i18n ?? {}), 'fr-FR': m.labelFr.trim() },
      is_active: m.isActive,
      valid_from_local: m.validFromLocal.trim(),
      valid_to_local: m.validToLocal.trim() || undefined,
      customer_group_ids: m.customerGroupIds,
      coupon_mode: m.couponMode,
      announcement: m.announcement,
      personal_reason: m.announcement === 'personal' && m.personalReason ? m.personalReason : undefined,
      individual_distribution_confirmed:
        m.announcement === 'personal' && m.individualDistributionConfirmed,
      progressive_steps: m.progressiveSteps.map((step) => ({
        starts_at: step.startsLocal.trim(),
        ends_at: step.endsLocal.trim(),
        action_value:
          normalizeAdminDecimal(step.value, { maxFractionDigits: 4 }) ?? step.value.trim(),
      })),
      priority: parseStrictInt(m.priority) ?? 0,
      stop_further_rules: m.stopFurtherRules,
      action_type: m.actionType,
      action_value: actionVal,
      max_discounted_units:
        m.actionType === 'fixed_per_item' ? parseOptionalInt(m.maxDiscountedUnits) : undefined,
      applies_to_shipping: m.actionType === 'percent' ? m.appliesToShipping : false,
      free_shipping_methods:
        m.actionType === 'free_shipping'
          ? parseFreeShippingMethods(m.freeShippingMethodsText)
          : [],
      conditions: {
        min_subtotal: minSub,
        min_qty: parseOptionalInt(m.minQty),
        destination_countries: parseList(m.destinationCountriesText).map((c) => c.toUpperCase()),
        include_category_ids: m.includeCategoryIds,
        exclude_category_ids: m.excludeCategoryIds,
        include_skus: parseList(m.includeSkusText),
        exclude_skus: parseList(m.excludeSkusText),
        include_attribute_options: parseAttributeOptionLines(m.includeAttrOptionsText),
        exclude_attribute_options: parseAttributeOptionLines(m.excludeAttrOptionsText),
        exclude_on_sale: m.excludeOnSale,
      },
      uses_per_customer: parseOptionalInt(m.usesPerCustomer),
      uses_per_guest_email:
        m.couponMode === 'automatic' ? undefined : parseOptionalInt(m.usesPerGuestEmail),
      single_coupon_code:
        m.couponMode === 'single_code' ? m.singleCouponCode.trim() || undefined : undefined,
      single_coupon_usage_limit:
        m.couponMode === 'single_code' ? parseOptionalInt(m.singleCouponUsageLimit) : undefined,
      expected_updated_at: expectedUpdatedAt ?? undefined,
    };
  }

  private detailToModel(d: AdminSalesRuleDetailDto): SalesRuleFormModel {
    const labelFr = d.label_i18n['fr-FR'] ?? d.label_i18n['fr'] ?? Object.values(d.label_i18n)[0] ?? d.name;
    return {
      channelId: d.channel_id,
      name: d.name,
      labelFr,
      isActive: d.is_active,
      validFromLocal: d.valid_from_local,
      validToLocal: d.valid_to_local ?? '',
      customerGroupIds: [...d.customer_group_ids],
      couponMode: d.coupon_mode as AdminCouponMode,
      announcement: d.announcement as AdminRuleAnnouncement,
      personalReason: (d.personal_reason ?? '') as '' | AdminPersonalReason,
      individualDistributionConfirmed: d.individual_distribution_confirmed,
      progressiveSteps: d.progressive_steps.map((step) => ({
        startsLocal: step.starts_at_local,
        endsLocal: step.ends_at_local,
        value: step.action_value,
      })),
      priority: String(d.priority),
      stopFurtherRules: d.stop_further_rules,
      actionType: d.action_type as AdminRuleActionType,
      actionValue: d.action_value,
      maxDiscountedUnits: d.max_discounted_units != null ? String(d.max_discounted_units) : '',
      appliesToShipping: d.applies_to_shipping,
      freeShippingMethodsText: formatFreeShippingMethods(d.free_shipping_methods ?? []),
      minSubtotal: d.conditions.min_subtotal ?? '',
      minQty: d.conditions.min_qty != null ? String(d.conditions.min_qty) : '',
      destinationCountriesText: (d.conditions.destination_countries ?? []).join(', '),
      includeCategoryIds: [...(d.conditions.include_category_ids ?? [])],
      excludeCategoryIds: [...(d.conditions.exclude_category_ids ?? [])],
      includeSkusText: (d.conditions.include_skus ?? []).join(', '),
      excludeSkusText: (d.conditions.exclude_skus ?? []).join(', '),
      includeAttrOptionsText: formatAttributeOptionLines(d.conditions.include_attribute_options ?? []),
      excludeAttrOptionsText: formatAttributeOptionLines(d.conditions.exclude_attribute_options ?? []),
      excludeOnSale: d.conditions.exclude_on_sale ?? false,
      usesPerCustomer: d.uses_per_customer != null ? String(d.uses_per_customer) : '',
      usesPerGuestEmail: d.uses_per_guest_email != null ? String(d.uses_per_guest_email) : '',
      singleCouponCode: d.single_coupon_code ?? '',
      singleCouponUsageLimit:
        d.single_coupon_usage_limit != null ? String(d.single_coupon_usage_limit) : '',
    };
  }
}

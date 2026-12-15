import type { ConfigFieldSchema, ConfigSectionSchema, ConfigValueSourceDto, ResolvedConfigEntryDto, ScopeLevel } from '@gelyan/sdk-angular';

import { normalizeAdminDecimal } from '../../core/admin-decimal';

/** Text of each cell of an edited table row, by column key. */
export type ShippingRateDraft = Record<string, string>;

export interface TableColumn {
  key: string;
  label: string;
  mode: 'text' | 'numeric' | 'decimal';
}

export const SHIPPING_RATE_COLUMNS = [
  { key: 'country_code', label: 'Pays', mode: 'text' },
  { key: 'method_code', label: 'Méthode', mode: 'text' },
  { key: 'title', label: 'Libellé', mode: 'text' },
  { key: 'min_weight_grams', label: 'Poids min (g)', mode: 'numeric' },
  { key: 'max_weight_grams', label: 'Poids max (g)', mode: 'numeric' },
  { key: 'min_order_amount', label: 'Montant min', mode: 'decimal' },
  { key: 'max_order_amount', label: 'Montant max', mode: 'decimal' },
  { key: 'price', label: 'Prix', mode: 'decimal' },
] as const satisfies readonly TableColumn[];

/** Weight bands of the relay carriers: country, weight limit, price (P14C-015). */
export const WEIGHT_BAND_COLUMNS = [
  { key: 'country_code', label: 'Pays', mode: 'text' },
  { key: 'up_to_grams', label: 'Jusqu’à (g)', mode: 'numeric' },
  { key: 'price', label: 'Prix', mode: 'decimal' },
] as const satisfies readonly TableColumn[];

/** Mondial Relay prices its two methods (relay, relay_xl) in the same table. */
export const RELAY_BAND_COLUMNS = [
  { key: 'country_code', label: 'Pays', mode: 'text' },
  { key: 'method_code', label: 'Méthode', mode: 'text' },
  { key: 'up_to_grams', label: 'Jusqu’à (g)', mode: 'numeric' },
  { key: 'price', label: 'Prix', mode: 'decimal' },
] as const satisfies readonly TableColumn[];

const WEIGHT_BAND_MODULES = ['shipping_chronopost', 'shipping_mondial_relay'];

export interface ShippingRateRow {
  key: number;
  draft: ShippingRateDraft;
  original: Record<string, unknown>;
}

export interface SettingsEntry {
  moduleId: string;
  schema: ConfigFieldSchema;
  editable: boolean;
  source: ConfigValueSourceDto;
  inherited: boolean;
  secretConfigured: boolean;
  reset: boolean;
  text: string;
  checked: boolean;
  options: { value: string; selected: boolean }[];
  rows: ShippingRateRow[];
}

export function frenchCopy(item: { label: string; description?: string | null; i18n?: Record<string, { label?: string; description?: string | null }> }) {
  const fr = item.i18n?.['fr-FR'];
  return { label: fr?.label ?? item.label, description: fr ? fr.description ?? '' : item.description ?? '' };
}

export function allowsScope(max: ScopeLevel, selected: ScopeLevel): boolean {
  const levels: ScopeLevel[] = ['global', 'channel', 'store'];
  return levels.indexOf(selected) <= levels.indexOf(max);
}

export const SCOPE_NAMES: Record<ScopeLevel, string> = { global: 'Global', channel: 'Canal', store: 'Boutique' };
export const SOURCE_NAMES: Record<ConfigValueSourceDto, string> = { ...SCOPE_NAMES, default: 'Défaut', unset: 'Défaut' };

export function isShippingTable(entry: Pick<SettingsEntry, 'moduleId' | 'schema'>): boolean {
  return isRateTable(entry) || isWeightBandTable(entry);
}

function isRateTable(entry: Pick<SettingsEntry, 'moduleId' | 'schema'>): boolean {
  return entry.moduleId === 'shipping_standard' && entry.schema.path === 'table_rates.rows';
}

export function isWeightBandTable(entry: Pick<SettingsEntry, 'moduleId' | 'schema'>): boolean {
  return WEIGHT_BAND_MODULES.includes(entry.moduleId) && entry.schema.path === 'weight_bands';
}

/** Columns of an editable table setting. */
export function tableColumns(entry: Pick<SettingsEntry, 'moduleId' | 'schema'>): readonly TableColumn[] {
  if (!isWeightBandTable(entry)) return SHIPPING_RATE_COLUMNS;
  return entry.moduleId === 'shipping_mondial_relay' ? RELAY_BAND_COLUMNS : WEIGHT_BAND_COLUMNS;
}

export function weightBandRow(columns: readonly TableColumn[], key: number, original: Record<string, unknown> = {}): ShippingRateRow {
  const blank: Record<string, string> = { country_code: 'FR', method_code: 'relay' };
  return {
    key, original,
    draft: Object.fromEntries(columns.map(({ key: column }) => [column, String(original[column] ?? blank[column] ?? '')])),
  };
}

/** A new or stored row of the table setting `entry`. */
export function tableRow(entry: Pick<SettingsEntry, 'moduleId' | 'schema'>, key: number, original: Record<string, unknown> = {}): ShippingRateRow {
  return isWeightBandTable(entry) ? weightBandRow(tableColumns(entry), key, original) : shippingRow(key, original);
}

const RATE_DEFAULTS = {
  country_code: '', method_code: '', title: '', min_weight_grams: '', max_weight_grams: '',
  min_order_amount: '', max_order_amount: '', price: '',
};

export function shippingRow(key: number, original: Record<string, unknown> = {}): ShippingRateRow {
  return {
    key, original,
    draft: {
      country_code: String(original['country_code'] ?? ''), method_code: String(original['method_code'] ?? ''),
      title: String(original['title'] ?? ''), min_weight_grams: String(original['min_weight_grams'] ?? 0),
      max_weight_grams: String(original['max_weight_grams'] ?? ''), min_order_amount: String(original['min_order_amount'] ?? '0.00'),
      max_order_amount: String(original['max_order_amount'] ?? ''), price: String(original['price'] ?? ''),
    },
  };
}

export function hydrateEntry(section: ConfigSectionSchema, schema: ConfigFieldSchema, resolved: ResolvedConfigEntryDto | undefined, scope: ScopeLevel): SettingsEntry {
  const secret = schema.field_type === 'secret';
  const value = secret ? null : resolved ? resolved.value : schema.default_value;
  return {
    moduleId: section.module_id, schema, editable: allowsScope(section.scope_level, scope),
    source: resolved?.source ?? (schema.default_value == null ? 'unset' : 'default'),
    inherited: resolved?.source !== scope,
    secretConfigured: resolved?.secret_configured ?? false, reset: false,
    text: value == null ? '' : typeof value === 'string' ? value : JSON.stringify(value),
    checked: value === true,
    options: (schema.options ?? []).map(({ value: option }) => ({ value: option, selected: Array.isArray(value) && value.includes(option) })),
    rows: isShippingTable({ moduleId: section.module_id, schema }) && Array.isArray(value)
      ? value.map((row, index) => tableRow({ moduleId: section.module_id, schema }, index, row)) : [],
  };
}

function integer(raw: string): number | null {
  const normalized = normalizeAdminDecimal(raw, { allowSign: true, maxFractionDigits: 0 });
  if (normalized === null) return null;
  const value = Number.parseInt(normalized, 10);
  return Number.isSafeInteger(value) ? value : null;
}

function ratePayload(row: ShippingRateRow): Record<string, unknown> | undefined {
  const draft = row.draft as Record<keyof typeof RATE_DEFAULTS, string>;
  const minWeight = integer(draft.min_weight_grams || '0');
  const maxWeight = integer(draft.max_weight_grams);
  const minAmount = normalizeAdminDecimal(draft.min_order_amount || '0');
  const maxAmount = normalizeAdminDecimal(draft.max_order_amount);
  const price = normalizeAdminDecimal(draft.price);
  const country = draft.country_code.trim().toUpperCase();
  if (!/^(?:[A-Z]{2}|DOM|\*)$/.test(country) || !draft.method_code.trim() || !draft.title.trim()
      || minWeight === null || minWeight < 0 || (draft.max_weight_grams.trim() && (maxWeight === null || maxWeight < minWeight))
      || minAmount === null || (draft.max_order_amount.trim() && maxAmount === null) || price === null) return undefined;
  return {
    ...row.original, country_code: country, method_code: draft.method_code.trim(), title: draft.title.trim(),
    min_weight_grams: minWeight, max_weight_grams: maxWeight,
    min_order_amount: minAmount, max_order_amount: maxAmount, price,
  };
}

function weightBandPayload(row: ShippingRateRow): Record<string, unknown> | undefined {
  const country = row.draft['country_code'].trim().toUpperCase();
  const upTo = integer(row.draft['up_to_grams']);
  const price = normalizeAdminDecimal(row.draft['price']);
  const method = row.draft['method_code']?.trim();
  if (!/^[A-Z]{2}$/.test(country) || upTo === null || upTo < 1 || price === null || method === '') return undefined;
  return { ...row.original, country_code: country, ...(method === undefined ? {} : { method_code: method }), up_to_grams: upTo, price };
}

/** Rows (1-based) that repeat the country and weight limit of an earlier row (P14C-016). */
export function duplicateBandRows(entry: SettingsEntry): number[] {
  if (!isWeightBandTable(entry)) return [];
  const seen = new Set<string>();
  const repeated: number[] = [];
  entry.rows.forEach((row, index) => {
    const band = weightBandPayload(row);
    if (!band) return;
    const key = `${String(band['country_code'])}:${String(band['method_code'] ?? '')}:${String(band['up_to_grams'])}`;
    if (seen.has(key)) repeated.push(index + 1);
    seen.add(key);
  });
  return repeated;
}

/** Undefined denotes an invalid edit. Null clears an optional setting. */
export function settingsPayload(entry: SettingsEntry): unknown {
  const raw = entry.text.trim();
  switch (entry.schema.field_type) {
    case 'boolean': return entry.checked;
    case 'multi_select': return entry.options.filter((option) => option.selected).map((option) => option.value);
    case 'secret': return entry.text || null;
    case 'integer': {
      if (!raw) return entry.schema.required ? undefined : null;
      const value = integer(raw);
      const { min, max } = entry.schema;
      return value !== null && (min == null || value >= min) && (max == null || value <= max) ? value : undefined;
    }
    case 'decimal': return raw ? normalizeAdminDecimal(raw, { allowSign: true }) ?? undefined : entry.schema.required ? undefined : null;
    case 'json_table': {
      if (isShippingTable(entry)) {
        const rows = entry.rows.map(isWeightBandTable(entry) ? weightBandPayload : ratePayload);
        return rows.includes(undefined) || duplicateBandRows(entry).length ? undefined : rows;
      }
      if (!raw) return entry.schema.required ? undefined : null;
      try {
        const parsed: unknown = JSON.parse(raw);
        return Array.isArray(parsed) && parsed.every((row) => row && typeof row === 'object' && !Array.isArray(row)) ? parsed : undefined;
      } catch {
        return undefined;
      }
    }
    default: return raw ? entry.text : entry.schema.required ? undefined : null;
  }
}

export function settingsChanged(entry: SettingsEntry, initial: SettingsEntry): boolean {
  if (!entry.editable) return false;
  if (entry.reset) return !initial.inherited;
  const value = settingsPayload(entry);
  const baseline = settingsPayload(initial);
  if (value !== undefined || baseline !== undefined) return JSON.stringify(value) !== JSON.stringify(baseline);
  return entry.text !== initial.text || JSON.stringify(entry.rows) !== JSON.stringify(initial.rows);
}

export function settingsUnit(field: ConfigFieldSchema): string {
  const { unit, min, max } = field;
  if (min != null && max != null) return `${unit ? `${unit} ` : ''}(${min} à ${max})`;
  if (min != null) return `${unit ? `${unit} ` : ''}(minimum ${min})`;
  if (max != null) return `${unit ? `${unit} ` : ''}(maximum ${max})`;
  return unit ?? '';
}

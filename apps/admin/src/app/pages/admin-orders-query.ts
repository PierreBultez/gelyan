import type { ParamMap } from '@angular/router';
import {
  AdminOrderSortDto,
  AdminOrderViewDto,
  FulfillmentStatus,
  type GetAdminOrderViewCountsParams,
  type ListAdminOrdersParams,
  OrderStatus,
  PaymentStatus,
} from '@gelyan/sdk-angular';

export const ORDER_VIEWS = [
  { id: 'all', label: 'Toutes' },
  { id: 'needs_action', label: 'À traiter' },
  { id: 'awaiting_payment', label: 'Paiement en attente' },
  { id: 'to_ship', label: 'À expédier' },
  { id: 'on_hold', label: 'Suspendues' },
  { id: 'canceled', label: 'Annulées' },
] as const;

export function orderView(query: ParamMap): AdminOrderViewDto | undefined {
  return enumValue(AdminOrderViewDto, query.get('view'));
}

export function readOrderFilters(query: ParamMap): GetAdminOrderViewCountsParams {
  const from = dateBound(query.get('created_from'));
  const to = dateBound(query.get('created_to'));
  return {
    q: query.get('q')?.trim().slice(0, 100) || undefined,
    payment_status: enumValue(PaymentStatus, query.get('payment_status')),
    fulfillment_status: enumValue(FulfillmentStatus, query.get('fulfillment_status')),
    order_status: enumValue(OrderStatus, query.get('order_status')),
    created_from: from,
    created_to: to && (!from || Date.parse(to) > Date.parse(from)) ? to : undefined,
  };
}

export function orderSort(query: ParamMap, view: AdminOrderViewDto): AdminOrderSortDto {
  return (
    enumValue(AdminOrderSortDto, query.get('sort')) ??
    (view === 'needs_action' ? 'oldest' : 'newest')
  );
}

export function orderListQuery(query: ParamMap, view: AdminOrderViewDto): ListAdminOrdersParams {
  const size = Number(query.get('limit'));
  const limit = size === 50 || size === 100 ? size : 25;
  const rawOffset = readOrderPosition(query.get('offset')) ?? 0;
  return {
    ...readOrderFilters(query),
    view,
    sort: orderSort(query, view),
    limit,
    offset: Math.floor(rawOffset / limit) * limit,
  };
}

export function readOrderPosition(raw: string | null): number | undefined {
  if (!raw || !/^\d+$/.test(raw)) return undefined;
  const value = Number(raw);
  return Number.isSafeInteger(value) && value <= 2_147_483_647 ? value : undefined;
}

function enumValue<T extends string>(choices: Record<T, T>, value: string | null): T | undefined {
  return value && Object.hasOwn(choices, value) ? choices[value as T] : undefined;
}

function dateBound(raw: string | null): string | undefined {
  return raw &&
    /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})$/.test(raw) &&
    Number.isFinite(Date.parse(raw))
    ? raw
    : undefined;
}

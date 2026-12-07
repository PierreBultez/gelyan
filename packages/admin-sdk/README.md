# `@gelyan/admin-sdk`

Typed Angular Standalone DI extension slots for the Gelyan Admin back-office (`apps/admin`).

> **Zero-rebuild vs compiled extensions**: declarative module configuration (`GET /api/admin/v1/config/schema`) renders automatically in the Admin Settings pages without rebuilding the frontend. Use `@gelyan/admin-sdk` when an extension needs custom Angular screens, detail tabs, extra table columns, or dashboard/sidebar widgets.

## Available DI Tokens & Providers

| Token | Provider helper | Purpose |
| :--- | :--- | :--- |
| `ADMIN_NAV_ROUTES` | `provideAdminNavRoutes(...)` | Register navigation entries and standalone Angular routes. Sidebar grouping is rendered by the Sprint 5b shell. |
| `ORDER_DETAIL_TABS` | `provideOrderDetailTabs(...)` | Register custom standalone panels on the Order Detail page. |
| `PRODUCT_DETAIL_TABS` | `provideProductDetailTabs(...)` | Register custom standalone panels on the Product Detail page. |
| `TABLE_EXTRA_COLUMNS` | `provideTableExtraColumns(...)` | Append read-only columns to Admin tables (`'orders'`, `'products'`, `'customers'`). |
| `ADMIN_WIDGETS` | `provideAdminWidgets(...)` | Register standalone widget cards in `'dashboard'`, `'order_sidebar'`, or `'settings_header'` slots. |

Use `provideAdminExtension({ ... })` to register any combination in a single `appConfig.providers` entry.

## Grouped Navigation (`AdminNavRouteExtension`)

```ts
import { provideAdminExtension } from '@gelyan/admin-sdk';

export const loyaltyExtension = provideAdminExtension({
  navRoutes: [
    {
      id: 'loyalty_ext',
      label: 'Fidélité',
      path: '/loyalty',
      group: 'customers', // 'sales' | 'catalog' | 'customers' | 'settings' | 'extensions' (default: 'extensions')
      icon: 'award',      // optional inline SVG icon name
      order: 20,
      route: {
        path: 'loyalty',
        loadComponent: () => import('./loyalty-page.component').then((m) => m.LoyaltyPageComponent),
      },
    },
  ],
});
```

Both `group` and `icon` are optional: omitting `group` places the entry in `'extensions'` (`DEFAULT_ADMIN_NAV_GROUP`) so older modules remain 100 % compatible.

import { type Routes } from '@angular/router';

import { adminAuthGuard, adminGuestGuard } from './core/admin-auth.guard';

export const routes: Routes = [
  {
    path: '',
    pathMatch: 'full',
    redirectTo: 'orders',
  },
  {
    path: 'login',
    canActivate: [adminGuestGuard],
    loadComponent: () =>
      import('./pages/login-page.component').then((m) => m.LoginPageComponent),
  },
  {
    path: 'orders',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/orders-list-page.component').then((m) => m.OrdersListPageComponent),
  },
  {
    path: 'orders/:id',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/order-detail-page.component').then((m) => m.OrderDetailPageComponent),
  },
  {
    path: 'products',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/products-list-page.component').then((m) => m.ProductsListPageComponent),
  },
  {
    path: 'products/new',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/product-edit-page.component').then((m) => m.ProductEditPageComponent),
  },
  {
    path: 'products/:id',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/product-edit-page.component').then((m) => m.ProductEditPageComponent),
  },
  {
    path: 'categories',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/categories-page.component').then((m) => m.CategoriesPageComponent),
  },
  {
    path: 'attributes',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/attributes-page.component').then((m) => m.AttributesPageComponent),
  },
  {
    path: 'taxes',
    canActivate: [adminAuthGuard],
    loadComponent: () => import('./pages/taxes-page.component').then((m) => m.TaxesPageComponent),
  },
  {
    path: 'settings',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/settings-page.component').then((m) => m.SettingsPageComponent),
  },
  {
    path: '**',
    redirectTo: 'orders',
  },
];

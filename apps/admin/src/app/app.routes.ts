import { type Routes } from '@angular/router';

import { adminAuthGuard, adminCatalogImportGuard, adminGuestGuard } from './core/admin-auth.guard';
import { unsavedChangesGuard } from './core/unsaved-changes.guard';

/** One `/settings/<category>` page per `ConfigSectionSchema.category` (README §4.1). */
const SETTINGS_CATEGORIES = ['stores', 'payments', 'shipping', 'search', 'mail', 'extensions'] as const;
const CATEGORY_BY_SEGMENT: Readonly<
  Record<(typeof SETTINGS_CATEGORIES)[number], { category: string; title: string }>
> = {
  stores: { category: 'store', title: 'Boutiques & canaux' },
  payments: { category: 'payments', title: 'Paiements' },
  shipping: { category: 'shipping', title: 'Livraison' },
  search: { category: 'search', title: 'Recherche' },
  mail: { category: 'mail', title: 'E-mails' },
  extensions: { category: 'extensions', title: 'Extensions' },
};

export const routes: Routes = [
  { path: '', pathMatch: 'full', redirectTo: 'dashboard' },
  {
    path: 'login',
    canActivate: [adminGuestGuard],
    loadComponent: () =>
      import('./pages/login-page.component').then((m) => m.LoginPageComponent),
  },
  {
    path: 'dashboard',
    title: 'Tableau de bord · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/dashboard-page.component').then((m) => m.DashboardPageComponent),
  },
  {
    path: 'orders',
    title: 'Commandes · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/orders-list-page.component').then((m) => m.OrdersListPageComponent),
  },
  {
    path: 'orders/:id',
    title: 'Commande · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/order-detail-page.component').then((m) => m.OrderDetailPageComponent),
  },
  {
    path: 'invoices',
    title: 'Factures · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/invoices-list-page.component').then((m) => m.InvoicesListPageComponent),
  },
  {
    path: 'credit-memos',
    title: 'Avoirs · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/credit-memos-list-page.component').then(
        (m) => m.CreditMemosListPageComponent,
      ),
  },
  {
    path: 'withdrawals',
    title: 'Rétractations · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () => import('./pages/withdrawals-page.component').then(m => m.WithdrawalsPageComponent),
  },
  {
    path: 'withdrawals/:id',
    title: 'Dossier de rétractation · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () => import('./pages/withdrawal-detail-page.component').then(m => m.WithdrawalDetailPageComponent),
  },
  {
    path: 'customers',
    title: 'Clients · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () => import('./pages/customers-page.component').then(m => m.CustomersPageComponent),
  },
  {
    path: 'customers/:id',
    title: 'Fiche client · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () => import('./pages/customers-page.component').then(m => m.CustomerDetailPageComponent),
  },
  {
    path: 'privacy',
    title: 'Demandes RGPD · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () => import('./pages/privacy-requests-page.component').then(m => m.PrivacyRequestsPageComponent),
  },
  {
    path: 'privacy/archive',
    title: 'Archive restreinte · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () => import('./pages/privacy-archive-page.component').then(m => m.PrivacyArchivePageComponent),
  },
  {
    path: 'privacy/:id',
    title: 'Demande RGPD · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () => import('./pages/privacy-request-detail-page.component').then(m => m.PrivacyRequestDetailPageComponent),
  },
  {
    path: 'messages',
    title: 'Messages · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/contact-messages-page.component').then((m) => m.ContactMessagesPageComponent),
  },
  {
    path: 'content/home',
    title: "Page d'accueil · Gelyan Admin",
    canActivate: [adminAuthGuard],
    canDeactivate: [unsavedChangesGuard],
    loadComponent: () =>
      import('./pages/home/home-content-page.component').then((m) => m.HomeContentPageComponent),
  },
  {
    path: 'content/pages',
    title: 'Pages · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/content-pages-page.component').then((m) => m.ContentPagesPageComponent),
  },
  {
    path: 'content/pages/new',
    title: 'Nouvelle page · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/content-page-edit-page.component').then((m) => m.ContentPageEditPageComponent),
  },
  {
    path: 'content/pages/:id',
    title: 'Page · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/content-page-edit-page.component').then((m) => m.ContentPageEditPageComponent),
  },
  {
    path: 'content/terms',
    title: 'Conditions générales de vente · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/content-terms-page.component').then((m) => m.ContentTermsPageComponent),
  },
  {
    path: 'settings/legal',
    title: 'Informations légales · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/legal-info-page.component').then((m) => m.LegalInfoPageComponent),
  },
  {
    path: 'mail',
    title: 'E-mails · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/mail-queue-page.component').then((m) => m.MailQueuePageComponent),
  },
  {
    path: 'products',
    title: 'Produits · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/products-list-page.component').then((m) => m.ProductsListPageComponent),
  },
  {
    path: 'products/new',
    title: 'Nouveau produit · Gelyan Admin',
    canActivate: [adminAuthGuard],
    canDeactivate: [unsavedChangesGuard],
    loadComponent: () =>
      import('./pages/product-edit-page.component').then((m) => m.ProductEditPageComponent),
  },
  {
    path: 'products/:id/variants/wizard',
    title: 'Assistant variantes · Gelyan Admin',
    canActivate: [adminAuthGuard],
    canDeactivate: [unsavedChangesGuard],
    loadComponent: () =>
      import('./pages/variant-wizard-page.component').then((m) => m.VariantWizardPageComponent),
  },
  {
    path: 'products/:id',
    title: 'Produit · Gelyan Admin',
    canActivate: [adminAuthGuard],
    canDeactivate: [unsavedChangesGuard],
    loadComponent: () =>
      import('./pages/product-edit-page.component').then((m) => m.ProductEditPageComponent),
  },
  {
    path: 'categories',
    title: 'Catégories · Gelyan Admin',
    canActivate: [adminAuthGuard],
    canDeactivate: [unsavedChangesGuard],
    loadComponent: () =>
      import('./pages/categories-page.component').then((m) => m.CategoriesPageComponent),
  },
  {
    path: 'catalog/import',
    title: 'Import CSV · Gelyan Admin',
    canActivate: [adminCatalogImportGuard],
    loadComponent: () =>
      import('./pages/catalog-import-page.component').then((m) => m.CatalogImportPageComponent),
  },
  {
    path: 'catalog/search',
    title: 'Recherche · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/search-settings-page.component').then((m) => m.SearchSettingsPageComponent),
  },
  {
    path: 'attributes',
    title: 'Attributs · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/attributes-page.component').then((m) => m.AttributesPageComponent),
  },
  {
    path: 'marketing/sales-rules',
    title: 'Règles panier · Gelyan Admin',
    canActivate: [adminAuthGuard],
    loadComponent: () =>
      import('./pages/marketing/sales-rules-list-page.component').then(
        (m) => m.SalesRulesListPageComponent,
      ),
  },
  {
    path: 'marketing/sales-rules/new',
    title: 'Nouvelle règle panier · Gelyan Admin',
    canActivate: [adminAuthGuard],
    canDeactivate: [unsavedChangesGuard],
    loadComponent: () =>
      import('./pages/marketing/sales-rule-edit-page.component').then(
        (m) => m.SalesRuleEditPageComponent,
      ),
  },
  {
    path: 'marketing/sales-rules/:id',
    title: 'Règle panier · Gelyan Admin',
    canActivate: [adminAuthGuard],
    canDeactivate: [unsavedChangesGuard],
    loadComponent: () =>
      import('./pages/marketing/sales-rule-edit-page.component').then(
        (m) => m.SalesRuleEditPageComponent,
      ),
  },
  {
    path: 'settings/tax',
    title: 'Fiscalité (TVA) · Gelyan Admin',
    canActivate: [adminAuthGuard],
    canDeactivate: [unsavedChangesGuard],
    loadComponent: () =>
      import('./pages/tax-settings-page.component').then((m) => m.TaxSettingsPageComponent),
  },
  ...SETTINGS_CATEGORIES.map((segment) => ({
    path: `settings/${segment}`,
    title: `${CATEGORY_BY_SEGMENT[segment].title} · Gelyan Admin`,
    canActivate: [adminAuthGuard],
    canDeactivate: [unsavedChangesGuard],
    data: { category: CATEGORY_BY_SEGMENT[segment].category },
    loadComponent: () =>
      import('./pages/settings-page.component').then((m) => m.SettingsPageComponent),
  })),
  // Old bookmarks keep working (README §4.1).
  { path: 'taxes', pathMatch: 'full', redirectTo: 'settings/tax' },
  { path: 'settings', pathMatch: 'full', redirectTo: 'settings/payments' },
  { path: '**', redirectTo: 'dashboard' },
];

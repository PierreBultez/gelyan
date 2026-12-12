import { type Routes } from '@angular/router';

const pending = (title: string) => ({
  loadComponent: () => import('./pages/pending-page.component').then((m) => m.PendingPageComponent),
  data: { title },
});

export const routes: Routes = [
  {
    path: '',
    loadComponent: () => import('./pages/home.component').then((m) => m.HomeComponent),
  },
  {
    path: 'p/:path',
    loadComponent: () =>
      import('./pages/product-page.component').then((m) => m.ProductPageComponent),
  },
  {
    path: 'c',
    children: [
      {
        path: '**',
        loadComponent: () =>
          import('./pages/category-page.component').then((m) => m.CategoryPageComponent),
      },
    ],
  },
  {
    path: 'cart',
    loadComponent: () => import('./pages/cart-page.component').then((m) => m.CartPageComponent),
  },
  {
    path: 'checkout',
    loadComponent: () =>
      import('./pages/checkout-page.component').then((m) => m.CheckoutPageComponent),
  },
  {
    path: 'order-confirmation',
    loadComponent: () =>
      import('./pages/order-confirmation-page.component').then(
        (m) => m.OrderConfirmationPageComponent,
      ),
  },
  {
    path: 'retractation',
    loadComponent: () =>
      import('./pages/withdrawal-page.component').then((m) => m.WithdrawalPageComponent),
  },
  {
    path: 'confidentialite',
    loadComponent: () =>
      import('./pages/privacy-request-page.component').then((m) => m.PrivacyRequestPageComponent),
  },
  {
    path: 'confidentialite/verification',
    loadComponent: () =>
      import('./pages/privacy-capability-page.component').then((m) => m.PrivacyVerificationPageComponent),
  },
  {
    path: 'confidentialite/telechargement',
    loadComponent: () =>
      import('./pages/privacy-capability-page.component').then((m) => m.PrivacyDownloadPageComponent),
  },
  { path: 'legal/mentions-legales', ...pending('Mentions légales') },
  { path: 'legal/cgv', ...pending('Conditions générales de vente') },
  { path: 'legal/donnees-personnelles', ...pending('Données personnelles') },
  { path: 'legal/cookies', ...pending('Cookies') },
  { path: 'aide/livraison-retours', ...pending('Livraison et retours') },
  { path: 'aide/garanties-legales', ...pending('Garanties légales') },
  { path: 'aide/contact', ...pending('Nous contacter') },
  {
    path: '**',
    loadComponent: () =>
      import('./pages/not-found-page.component').then((m) => m.NotFoundPageComponent),
  },
];

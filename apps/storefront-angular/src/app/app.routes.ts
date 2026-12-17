import { type Routes } from '@angular/router';

const authPages = () => import('./pages/account/auth-pages.component');
const areaPages = () => import('./pages/account/account-area.component');

const legal = (title: string) => ({
  loadComponent: () => import('./pages/legal-page.component').then((m) => m.LegalPageComponent),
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
    path: 'recherche',
    loadComponent: () => import('./pages/search-page.component').then((m) => m.SearchPageComponent),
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
  { path: 'compte/connexion', loadComponent: () => authPages().then((m) => m.SignInPageComponent) },
  { path: 'compte/inscription', loadComponent: () => authPages().then((m) => m.RegisterPageComponent) },
  { path: 'compte/mot-de-passe-oublie', loadComponent: () => authPages().then((m) => m.ForgotPasswordPageComponent) },
  { path: 'compte/reinitialiser', loadComponent: () => authPages().then((m) => m.ResetPasswordPageComponent) },
  { path: 'compte/verification', loadComponent: () => authPages().then((m) => m.VerifyEmailPageComponent) },
  { path: 'compte/confirmer-email', loadComponent: () => authPages().then((m) => m.ConfirmEmailChangePageComponent) },
  {
    path: 'compte',
    loadComponent: () => areaPages().then((m) => m.AccountAreaComponent),
    children: [
      { path: '', loadComponent: () => areaPages().then((m) => m.AccountDashboardComponent) },
      { path: 'commandes', loadComponent: () => areaPages().then((m) => m.AccountOrdersComponent) },
      { path: 'commandes/:id', loadComponent: () => areaPages().then((m) => m.AccountOrderComponent) },
      { path: 'adresses', loadComponent: () => areaPages().then((m) => m.AccountAddressesComponent) },
      { path: 'informations', loadComponent: () => areaPages().then((m) => m.AccountProfileComponent) },
      { path: 'confidentialite', loadComponent: () => areaPages().then((m) => m.AccountPrivacyComponent) },
    ],
  },
  {
    path: 'suivi-commande',
    loadComponent: () =>
      import('./pages/account/tracking-page.component').then((m) => m.TrackingPageComponent),
  },
  { path: 'legal/mentions-legales', ...legal('Mentions légales') },
  { path: 'legal/cgv', ...legal('Conditions générales de vente') },
  { path: 'legal/donnees-personnelles', ...legal('Données personnelles') },
  { path: 'legal/cookies', ...legal('Cookies') },
  { path: 'aide/livraison-retours', ...legal('Livraison et retours') },
  { path: 'aide/garanties-legales', loadComponent: () => import('./pages/guarantee-page.component').then((m) => m.GuaranteePageComponent) },
  { path: 'aide/contact', ...legal('Nous contacter') },
  {
    path: '**',
    loadComponent: () =>
      import('./pages/not-found-page.component').then((m) => m.NotFoundPageComponent),
  },
];

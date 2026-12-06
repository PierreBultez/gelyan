import { DOCUMENT } from '@angular/common';
import { InjectionToken, inject } from '@angular/core';

/**
 * Full-page navigation to a payment provider page (Stripe Checkout `redirect_url`). A token so unit
 * tests can assert the redirect without leaving the test page.
 */
export const EXTERNAL_REDIRECT = new InjectionToken<(url: string) => void>('GELYAN_EXTERNAL_REDIRECT', {
  providedIn: 'root',
  factory: () => {
    const document = inject(DOCUMENT);
    return (url: string) => document.defaultView?.location.assign(url);
  },
});

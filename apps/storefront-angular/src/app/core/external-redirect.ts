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

const LOOPBACK_HOSTS = new Set(['127.0.0.1', 'localhost', '[::1]']);

/**
 * Only follow PSP redirects to Stripe-hosted pages over HTTPS (`checkout.stripe.com` and other
 * `*.stripe.com` hosts). Loopback hosts are also accepted (http or https) for the local Stripe
 * mock used by `npm run dev -- --stripe-mock` and the E2E suite. Never `javascript:` / `data:`.
 */
export function isSafeRedirect(url: string | null | undefined): url is string {
  if (!url) {
    return false;
  }
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return false;
  }
  if (LOOPBACK_HOSTS.has(parsed.hostname)) {
    return parsed.protocol === 'http:' || parsed.protocol === 'https:';
  }
  return (
    parsed.protocol === 'https:' &&
    (parsed.hostname === 'stripe.com' || parsed.hostname.endsWith('.stripe.com'))
  );
}

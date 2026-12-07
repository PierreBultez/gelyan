import { HttpErrorResponse } from '@angular/common/http';
import { describe, expect, it } from 'vitest';

import { customOptionsLabel } from '../pages/cart-page.component';
import { pageParam } from '../pages/category-page.component';
import { cartFixture, problem, vatExemptCartFixture } from '../testing/fixtures';
import { withFinalStop } from '../ui/badges.component';
import {
  type OrderSnapshot,
  SNAPSHOT_TTL_MS,
  exemptionMention,
  isResumableStripeOrder,
  isSnapshotFresh,
  taxRatesLabel,
} from './cart-state.service';
import { isSafeRedirect } from './external-redirect';
import { discountLabel, formatDateFr, formatDateTimeFr, formatPercentLabel, formatRatePercent, parseQty } from './format';
import { problemMessage, problemOf, problemString } from './problem';
import { serializeJsonLd } from './seo.service';

const httpError = (status: number, body: unknown) =>
  new HttpErrorResponse({ status, error: body, url: '/api/store/v1/checkout/place-order' });

describe('problem (RFC 9457)', () => {
  it('parses the urn code and extension members', () => {
    const parsed = problemOf(
      httpError(503, problem('payment_initiation_failed', 503, { order_id: 'o1', tracking_token: 't1' })),
    );
    expect(parsed?.code).toBe('payment_initiation_failed');
    expect(problemString(parsed, 'order_id')).toBe('o1');
    expect(problemString(parsed, 'missing')).toBeNull();
  });

  it('shows French copy, never the English API detail', () => {
    const message = problemMessage(httpError(409, problem('price_changed', 409)), 'fallback');
    expect(message).toContain('Le montant de votre commande a changé');
    expect(message).not.toContain('detail');
    expect(problemMessage(httpError(409, problem('unknown_code', 409)), 'fallback')).toBe('fallback');
    expect(problemMessage(httpError(429, null), 'x')).toContain('Trop de tentatives');
  });

  it('maps every checkout / retry error code of the spec', () => {
    for (const code of [
      'shipping_method_required',
      'payment_initiation_failed',
      'order_not_retryable',
      'payment_attempt_in_progress',
      'payment_processing',
      'order_expiry_window_exhausted',
      'out_of_stock',
    ]) {
      expect(problemMessage(httpError(409, problem(code, 409)), 'fallback')).not.toBe('fallback');
    }
  });
});

describe('format helpers (no money)', () => {
  it('formats VAT rates the French way', () => {
    expect(formatRatePercent('20.00')).toBe('20');
    expect(formatRatePercent('5.5000')).toBe('5,5');
    expect(formatPercentLabel('20.00')).toBe('20 %');
  });

  it('formats dates in Europe/Paris', () => {
    expect(formatDateFr('2026-12-12T22:30:00Z')).toBe('12 décembre 2026');
    expect(formatDateTimeFr('2026-12-05T09:42:00Z')).toBe('5 décembre 2026, 10 h 42');
    expect(formatDateFr(null)).toBeNull();
  });

  it('builds the discount badge from the server percent only', () => {
    expect(discountLabel(21)).toBe('−21 %');
    expect(discountLabel(0)).toBeNull();
    expect(discountLabel(null)).toBeNull();
    expect(parseQty('3.0000')).toBe(3);
    expect(parseQty('abc')).toBe(1);
  });
});

describe('cart VAT labels', () => {
  it('labels the « dont TVA » line with the rates of the breakdown', () => {
    expect(taxRatesLabel(cartFixture())).toBe('dont TVA 20 %');
  });

  it('never builds a « dont TVA » label under Art. 293 B, and exposes the mention instead', () => {
    const cart = vatExemptCartFixture();
    expect(taxRatesLabel(cart)).toBeNull();
    expect(exemptionMention(cart)).toBe('TVA non applicable, art. 293 B du CGI');
  });
});

describe('serializeJsonLd', () => {
  it('cannot close the surrounding script element', () => {
    const out = serializeJsonLd({ name: '</script><script>alert(1)</script>' });
    expect(out).not.toContain('</script>');
    expect(JSON.parse(out).name).toBe('</script><script>alert(1)</script>');
  });
});

describe('isSafeRedirect (Stripe-hosted pages only)', () => {
  it('accepts https Stripe hosts and the local mock on loopback', () => {
    expect(isSafeRedirect('https://checkout.stripe.com/c/pay/cs_test_1')).toBe(true);
    expect(isSafeRedirect('http://127.0.0.1:12111/pay/cs_test_mock_1')).toBe(true);
    expect(isSafeRedirect('http://localhost:12111/pay/x')).toBe(true);
  });

  it('refuses other hosts, plain http to Stripe and script URLs', () => {
    expect(isSafeRedirect('https://evil.example/pay')).toBe(false);
    expect(isSafeRedirect('https://checkout.stripe.com.evil.example/x')).toBe(false);
    expect(isSafeRedirect('http://checkout.stripe.com/c/pay/x')).toBe(false);
    expect(isSafeRedirect('javascript:alert(1)')).toBe(false);
    expect(isSafeRedirect('/relative')).toBe(false);
    expect(isSafeRedirect(null)).toBe(false);
  });
});

describe('order snapshot lifetime and Stripe resumption', () => {
  const now = Date.UTC(2026, 11, 6, 12);
  const base = {
    paymentMethod: 'stripe',
    paymentStatus: 'pending',
    trackingToken: 'trk',
    expiresAt: new Date(now + 3_600_000).toISOString(),
    placedAt: new Date(now - 60_000).toISOString(),
  } as OrderSnapshot;

  it('keeps snapshots for 14 days only', () => {
    expect(isSnapshotFresh(base, now)).toBe(true);
    expect(isSnapshotFresh({ placedAt: new Date(now - SNAPSHOT_TTL_MS - 1).toISOString() }, now)).toBe(false);
    expect(isSnapshotFresh({ placedAt: 'garbage' }, now)).toBe(false);
  });

  it('resumes only a pending, unexpired, not-returned Stripe order with its token', () => {
    expect(isResumableStripeOrder(base, now)).toBe(true);
    expect(isResumableStripeOrder({ ...base, paymentMethod: 'bank_transfer' }, now)).toBe(false);
    expect(isResumableStripeOrder({ ...base, paymentReturned: true }, now)).toBe(false);
    expect(isResumableStripeOrder({ ...base, trackingToken: '' }, now)).toBe(false);
    expect(isResumableStripeOrder({ ...base, expiresAt: new Date(now - 1).toISOString() }, now)).toBe(false);
    expect(isResumableStripeOrder(null, now)).toBe(false);
  });
});

describe('display helpers of the pages', () => {
  it('labels cart custom options as « Clé : valeur »', () => {
    expect(customOptionsLabel({ gravure: 'E.L.', taille_tour: 95 })).toBe('Gravure : E.L. · Taille tour : 95');
    expect(customOptionsLabel({ nested: { a: 1 }, empty: ' ' })).toBeNull();
    expect(customOptionsLabel(null)).toBeNull();
    expect(customOptionsLabel(['x'])).toBeNull();
  });

  it('ends a merchant ground with exactly one full stop', () => {
    expect(withFinalStop('Bien scellé (art. L221-28 5°).')).toBe('Bien scellé (art. L221-28 5°).');
    expect(withFinalStop(' Denrée périssable ')).toBe('Denrée périssable.');
  });

  it('reads ?page= as a page number ≥ 1', () => {
    expect(pageParam(null)).toBe(1);
    expect(pageParam('3')).toBe(3);
    expect(pageParam('0')).toBe(1);
    expect(pageParam('-2')).toBe(1);
    expect(pageParam('2abc')).toBe(1);
  });
});

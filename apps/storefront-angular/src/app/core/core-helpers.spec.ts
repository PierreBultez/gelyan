import { HttpErrorResponse } from '@angular/common/http';
import { describe, expect, it } from 'vitest';

import { cartFixture, problem, vatExemptCartFixture } from '../testing/fixtures';
import { exemptionMention, taxRatesLabel } from './cart-state.service';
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

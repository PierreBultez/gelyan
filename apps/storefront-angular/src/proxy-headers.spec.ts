import { describe, expect, it } from 'vitest';

import { clientResponseHeaders, forwardableRequestHeaders } from './proxy-headers';

describe('SSR proxy header hygiene (m22)', () => {
  it('drops content-encoding / content-length of a decoded gzip upstream and sets the real length', () => {
    const upstream = new Headers({
      'content-type': 'application/json',
      'content-encoding': 'gzip',
      'content-length': '37',
      'transfer-encoding': 'chunked',
      connection: 'keep-alive, x-internal-hop',
      'keep-alive': 'timeout=5',
      'x-internal-hop': 'secret',
      etag: '"abc"',
      'cache-control': 'public, max-age=60',
    });
    const out = clientResponseHeaders(upstream, 200, 512, false);
    expect(out).toEqual({
      'content-type': 'application/json',
      etag: '"abc"',
      'cache-control': 'public, max-age=60',
      'content-length': '512',
    });
  });

  it('passes ETag through a 304 without advertising a body length', () => {
    const upstream = new Headers({ etag: '"abc"', 'cache-control': 'public, max-age=60', 'content-length': '0' });
    const out = clientResponseHeaders(upstream, 304, 0, false);
    expect(out).toEqual({ etag: '"abc"', 'cache-control': 'public, max-age=60' });
    expect(clientResponseHeaders(new Headers(), 204, 0, false)['content-length']).toBeUndefined();
    expect(clientResponseHeaders(new Headers(), 200, 0, true)['content-length']).toBeUndefined();
  });

  it('forwards If-None-Match but strips hop-by-hop, host, length, encoding and spoofable IP headers', () => {
    const out = forwardableRequestHeaders({
      host: 'shop.example',
      connection: 'keep-alive, x-hop',
      'x-hop': '1',
      'keep-alive': 'timeout=5',
      te: 'trailers',
      upgrade: 'h2c',
      'proxy-authorization': 'Basic Zm9vOmJhcg==',
      'content-length': '12',
      'accept-encoding': 'gzip, br',
      'x-forwarded-for': '6.6.6.6',
      forwarded: 'for=6.6.6.6',
      'x-real-ip': '6.6.6.6',
      'if-none-match': 'W/"abc", "def"',
      accept: 'application/json',
      'x-cart-token': 'tok',
      'set-cookie': undefined,
      'accept-language': ['fr-FR', 'en;q=0.5'],
    });
    expect(Object.fromEntries(out.entries())).toEqual({
      'if-none-match': 'W/"abc", "def"',
      accept: 'application/json',
      'x-cart-token': 'tok',
      'accept-language': 'fr-FR, en;q=0.5',
    });
  });
});

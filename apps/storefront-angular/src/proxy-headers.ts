/**
 * Header hygiene for the SSR same-origin proxy (`/api/store/v1/*`, `/media/*`, `/health`).
 *
 * Hop-by-hop headers (RFC 9110 §7.6.1) only describe a single connection and must never be
 * forwarded. On top of that, `fetch()` (undici) transparently decodes `gzip` / `br` / `deflate`
 * bodies before `arrayBuffer()`: re-emitting the upstream `content-encoding` would make the client
 * try to decompress plain bytes, and the upstream `content-length` (size of the *compressed* body)
 * would truncate or stall the response. Both are therefore dropped and the real length of the
 * decoded body is set by the proxy itself (`m22`).
 */
const HOP_BY_HOP = new Set([
  'connection',
  'keep-alive',
  'proxy-authenticate',
  'proxy-authorization',
  'proxy-connection',
  'te',
  'trailer',
  'transfer-encoding',
  'upgrade',
]);

/** Upstream response headers that no longer describe the decoded body `fetch()` hands back. */
const BODY_REPRESENTATION = new Set(['content-encoding', 'content-length']);

/**
 * Request headers never forwarded upstream: hop-by-hop, `host` (the internal origin is set by
 * `fetch`), `content-length` (recomputed from the buffered body), `accept-encoding` (undici
 * negotiates and decodes on its own), and client-supplied IP chains (rebuilt by the proxy).
 */
const REQUEST_DROPPED = new Set([
  ...HOP_BY_HOP,
  'host',
  'content-length',
  'accept-encoding',
  'x-forwarded-for',
  'forwarded',
  'x-real-ip',
]);

/** Names listed in a `Connection` header are hop-by-hop too (RFC 9110 §7.6.1). */
function connectionTokens(connection: string | string[] | null | undefined): Set<string> {
  const raw = Array.isArray(connection) ? connection.join(',') : (connection ?? '');
  return new Set(
    raw
      .split(',')
      .map((token) => token.trim().toLowerCase())
      .filter((token) => token.length > 0),
  );
}

/** Build the header set forwarded to the internal API from an incoming Node request. */
export function forwardableRequestHeaders(
  incoming: Record<string, string | string[] | undefined>,
): Headers {
  const extra = connectionTokens(incoming['connection']);
  const out = new Headers();
  for (const [rawKey, value] of Object.entries(incoming)) {
    const key = rawKey.toLowerCase();
    if (value === undefined || REQUEST_DROPPED.has(key) || extra.has(key)) {
      continue;
    }
    out.set(key, Array.isArray(value) ? value.join(', ') : value);
  }
  return out;
}

/**
 * Copy upstream response headers for the client, minus hop-by-hop and body-representation
 * headers, then set `content-length` to the decoded body size (except where the status forbids
 * a body: `204`, `304`, or a `HEAD` request, where Node must not advertise one).
 * `etag`, `cache-control`, `content-type`, `location`, … pass through untouched (`m23`).
 */
export function clientResponseHeaders(
  upstream: Headers,
  status: number,
  bodyByteLength: number,
  isHead: boolean,
): Record<string, string> {
  const extra = connectionTokens(upstream.get('connection'));
  const out: Record<string, string> = {};
  upstream.forEach((value, rawKey) => {
    const key = rawKey.toLowerCase();
    if (HOP_BY_HOP.has(key) || BODY_REPRESENTATION.has(key) || extra.has(key)) {
      return;
    }
    out[key] = value;
  });
  if (!isHead && status !== 204 && status !== 304) {
    out['content-length'] = String(bodyByteLength);
  }
  return out;
}

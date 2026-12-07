#!/usr/bin/env node
/**
 * Local Stripe API mock for E2E and manual tests (zero dependency, zero Docker, never a live key).
 *
 * Implements the subset `crates/gelyan-payment-stripe` calls, pointed to by `STRIPE_API_BASE_URL`:
 *   POST /v1/checkout/sessions            (Idempotency-Key aware: same key → same session)
 *   GET  /v1/checkout/sessions/:id
 *   POST /v1/checkout/sessions/:id/expire
 *   POST /v1/refunds
 * plus a fake hosted checkout page (`session.url`):
 *   GET  /pay/:id            « Payer » / « Annuler » buttons
 *   POST /pay/:id/complete   sends a SIGNED `checkout.session.completed` webhook to Gelyan
 *                            (HMAC-SHA256 `Stripe-Signature: t=…,v1=…`), then 303 → success_url
 *   POST /pay/:id/cancel     303 → cancel_url (session stays open, as on Stripe)
 *   GET  /__sessions         JSON dump for test assertions
 *   POST /__webhooks/replay  re-delivers the last webhook event as is (same event id): Stripe's
 *                            at-least-once delivery, to prove the API processes it only once
 *
 * Expiring a session (`POST /v1/checkout/sessions/:id/expire`) also sends a signed
 * `checkout.session.expired` webhook, asynchronously like Stripe.
 *
 * Env: STRIPE_MOCK_PORT (12111), STRIPE_MOCK_HOST (127.0.0.1),
 *      STRIPE_MOCK_WEBHOOK_URL (http://127.0.0.1:8090/api/webhooks/v1/stripe),
 *      STRIPE_MOCK_WEBHOOK_SECRET (whsec_gelyan_mock_only).
 */
import { createHmac, randomBytes } from 'node:crypto';
import { createServer } from 'node:http';

const PORT = Number(process.env.STRIPE_MOCK_PORT ?? 12111);
const HOST = process.env.STRIPE_MOCK_HOST ?? '127.0.0.1';
const WEBHOOK_URL =
  process.env.STRIPE_MOCK_WEBHOOK_URL ?? 'http://127.0.0.1:8090/api/webhooks/v1/stripe';
const WEBHOOK_SECRET = process.env.STRIPE_MOCK_WEBHOOK_SECRET ?? 'whsec_gelyan_mock_only';

/** @type {Map<string, any>} */
const sessions = new Map();
/** @type {Map<string, string>} idempotency key → session id */
const idempotency = new Map();
let counter = 0;

const json = (res, status, body) => {
  res.writeHead(status, { 'content-type': 'application/json' });
  res.end(JSON.stringify(body));
};
const stripeError = (res, status, message, code) =>
  json(res, status, { error: { type: 'invalid_request_error', message, code } });

async function readBody(req) {
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  return Buffer.concat(chunks).toString('utf8');
}

function checkAuth(req, res) {
  const auth = req.headers.authorization ?? '';
  const key = auth.replace(/^Bearer\s+/i, '');
  if (!key.startsWith('sk_test_')) {
    stripeError(res, 401, 'The Stripe mock only accepts sk_test_ keys.', 'invalid_api_key');
    return false;
  }
  return true;
}

export function signPayload(payload, secret = WEBHOOK_SECRET, timestamp = Math.floor(Date.now() / 1000)) {
  const sig = createHmac('sha256', secret).update(`${timestamp}.${payload}`).digest('hex');
  return `t=${timestamp},v1=${sig}`;
}

function publicSession(s) {
  return {
    id: s.id,
    object: 'checkout.session',
    url: s.status === 'open' ? s.url : null,
    status: s.status,
    payment_status: s.payment_status,
    amount_total: s.amount_total,
    currency: s.currency,
    client_reference_id: s.client_reference_id,
    customer_email: s.customer_email,
    metadata: s.metadata,
    payment_intent: s.payment_intent,
    expires_at: s.expires_at,
    success_url: s.success_url,
    cancel_url: s.cancel_url,
  };
}

function createSession(form, origin) {
  const id = `cs_test_mock_${++counter}_${randomBytes(4).toString('hex')}`;
  const unit = Number.parseInt(form.get('line_items[0][price_data][unit_amount]') ?? '0', 10);
  const qty = Number.parseInt(form.get('line_items[0][quantity]') ?? '1', 10);
  const metadata = {};
  for (const [key, value] of form) {
    const m = /^metadata\[(.+)\]$/.exec(key);
    if (m) metadata[m[1]] = value;
  }
  const session = {
    id,
    url: `${origin}/pay/${id}`,
    status: 'open',
    payment_status: 'unpaid',
    amount_total: unit * qty,
    currency: form.get('line_items[0][price_data][currency]') ?? 'eur',
    client_reference_id: form.get('client_reference_id'),
    customer_email: form.get('customer_email'),
    metadata,
    payment_intent: null,
    expires_at: form.get('expires_at') ? Number(form.get('expires_at')) : null,
    success_url: form.get('success_url'),
    cancel_url: form.get('cancel_url'),
  };
  sessions.set(id, session);
  return session;
}

/** Last delivered event payload (for `/__webhooks/replay`). */
let lastWebhookPayload = null;

async function deliver(payload) {
  const response = await fetch(WEBHOOK_URL, {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'stripe-signature': signPayload(payload) },
    body: payload,
  });
  return response.status;
}

async function sendWebhook(type, session) {
  const event = {
    id: `evt_mock_${randomBytes(8).toString('hex')}`,
    object: 'event',
    type,
    created: Math.floor(Date.now() / 1000),
    livemode: false,
    data: { object: publicSession(session) },
  };
  const payload = JSON.stringify(event);
  lastWebhookPayload = payload;
  return { status: await deliver(payload), event };
}


const escapeHtml = (s) =>
  String(s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);

function payPage(session) {
  const amount = (session.amount_total / 100).toFixed(2).replace('.', ',');
  return `<!doctype html><html lang="fr"><head><meta charset="utf-8"><title>Stripe (mock local)</title>
<meta name="viewport" content="width=device-width, initial-scale=1">
<style>body{font-family:system-ui,sans-serif;max-width:32rem;margin:3rem auto;padding:0 1rem;color:#111}
button{font:inherit;min-height:48px;padding:0 1.25rem;margin-right:.75rem;border:2px solid #111;cursor:pointer}
.pay{background:#111;color:#fff}</style></head><body>
<p><strong>Mock Stripe local</strong> — aucune carte, aucune clé live.</p>
<h1>Payer ${escapeHtml(amount)} ${escapeHtml(session.currency.toUpperCase())}</h1>
<p>Commande ${escapeHtml(session.metadata.order_number ?? '')} · session <code>${escapeHtml(session.id)}</code></p>
<form method="post" action="/pay/${encodeURIComponent(session.id)}/complete" style="display:inline"><button class="pay" type="submit">Payer</button></form>
<form method="post" action="/pay/${encodeURIComponent(session.id)}/cancel" style="display:inline"><button type="submit">Annuler</button></form>
</body></html>`;
}

const server = createServer(async (req, res) => {
  try {
    const url = new URL(req.url ?? '/', `http://${req.headers.host ?? `${HOST}:${PORT}`}`);
    const origin = `http://${req.headers.host ?? `${HOST}:${PORT}`}`;
    const parts = url.pathname.split('/').filter(Boolean);

    if (req.method === 'GET' && url.pathname === '/__health') return json(res, 200, { ok: true });
    if (req.method === 'GET' && url.pathname === '/__sessions') {
      return json(res, 200, [...sessions.values()].map(publicSession));
    }
    if (req.method === 'POST' && url.pathname === '/__webhooks/replay') {
      if (!lastWebhookPayload) {
        return json(res, 404, { error: 'no webhook delivered yet' });
      }
      const payload = lastWebhookPayload;
      return json(res, 200, { status: await deliver(payload), event_id: JSON.parse(payload).id });
    }

    if (parts[0] === 'v1') {
      if (!checkAuth(req, res)) return;
      const body = req.method === 'POST' ? await readBody(req) : '';
      const form = new URLSearchParams(body);

      if (req.method === 'POST' && url.pathname === '/v1/checkout/sessions') {
        const key = req.headers['idempotency-key'];
        if (typeof key === 'string' && idempotency.has(key)) {
          return json(res, 200, publicSession(sessions.get(idempotency.get(key))));
        }
        const session = createSession(form, origin);
        if (typeof key === 'string') idempotency.set(key, session.id);
        return json(res, 200, publicSession(session));
      }
      if (parts[1] === 'checkout' && parts[2] === 'sessions' && parts[3]) {
        const session = sessions.get(parts[3]);
        if (!session) return stripeError(res, 404, 'No such checkout.session', 'resource_missing');
        if (req.method === 'GET' && parts.length === 4) return json(res, 200, publicSession(session));
        if (req.method === 'POST' && parts[4] === 'expire') {
          if (session.status !== 'open') {
            return stripeError(res, 400, `Session is ${session.status}`, 'checkout_session_not_open');
          }
          session.status = 'expired';
          json(res, 200, publicSession(session));
          // Like Stripe: the event arrives after the API call returned (never while it waits).
          setTimeout(() => {
            sendWebhook('checkout.session.expired', session)
              .then((d) => console.log(`[stripe-mock] ${session.id} expired → webhook ${d.event.id} HTTP ${d.status}`))
              .catch((err) => console.error('[stripe-mock] expired webhook failed', err));
          }, 50);
          return;
        }
      }
      if (req.method === 'POST' && url.pathname === '/v1/refunds') {
        return json(res, 200, { id: `re_mock_${randomBytes(6).toString('hex')}`, status: 'succeeded' });
      }
      return stripeError(res, 404, 'Unknown mock endpoint', 'resource_missing');
    }

    if (parts[0] === 'pay' && parts[1]) {
      const session = sessions.get(parts[1]);
      if (!session) {
        res.writeHead(404, { 'content-type': 'text/plain; charset=utf-8' });
        return res.end('Session inconnue');
      }
      if (req.method === 'GET' && parts.length === 2) {
        res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
        return res.end(payPage(session));
      }
      if (req.method === 'POST' && parts[2] === 'complete') {
        if (session.status !== 'open') {
          res.writeHead(409, { 'content-type': 'text/plain; charset=utf-8' });
          return res.end(`Session ${session.status}`);
        }
        session.status = 'complete';
        session.payment_status = 'paid';
        session.payment_intent = `pi_mock_${randomBytes(6).toString('hex')}`;
        const delivery = await sendWebhook('checkout.session.completed', session);
        console.log(`[stripe-mock] ${session.id} paid → webhook ${delivery.event.id} HTTP ${delivery.status}`);
        res.writeHead(303, { location: session.success_url.replace('{CHECKOUT_SESSION_ID}', session.id) });
        return res.end();
      }
      if (req.method === 'POST' && parts[2] === 'cancel') {
        res.writeHead(303, { location: session.cancel_url });
        return res.end();
      }
    }

    res.writeHead(404, { 'content-type': 'text/plain; charset=utf-8' });
    res.end('Not found');
  } catch (err) {
    console.error('[stripe-mock] error', err);
    if (!res.headersSent) json(res, 500, { error: { message: String(err) } });
  }
});

if (import.meta.url === `file://${process.argv[1]}`) {
  server.listen(PORT, HOST, () => {
    console.log(`[stripe-mock] listening on http://${HOST}:${PORT} → webhooks to ${WEBHOOK_URL}`);
  });
}

export { server };

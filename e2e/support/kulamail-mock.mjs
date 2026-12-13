#!/usr/bin/env node
/**
 * Local KulaMail API mock for E2E, rollout rehearsal and manual tests (zero dependency, no account).
 *
 * Gelyan only reaches it through `GELYAN_KULAMAIL_TEST_ORIGIN`, which accepts loopback addresses.
 * It implements the published endpoints Gelyan calls: `/v1/me`, `/v1/emails`, `/v1/emails/:id`,
 * `/v1/domains`, `/v1/domains/:id/verify` and `/v1/webhooks`, with idempotent replays and signed
 * callbacks. Nothing is ever sent by e-mail.
 *
 * Keys: ml_live_mock_send, ml_live_mock_full (production), ml_test_mock_send, ml_test_mock_full.
 *
 * The local part of the recipient selects the outcome (before any `+`, `-` or digit):
 *   bounced · complained             the matching callbacks
 *   delayed                          sent, then a delay that only the status API reports
 *   suppressed                       blocked answer, no callback
 *   silent                           accepted, then nothing
 *   lost                             accepted, but the first answer never arrives; the callbacks
 *                                    wait for the repeated request
 *   unheard                          accepted, the answer never arrives, the callbacks do
 *   quota                            refused (402)
 *   anything else                    sent, then delivered
 *
 * GET /__state lists messages and calls, without credentials. `posts` holds the body digest of each
 * request received under the idempotency key of a message. Callbacks go to the path of the
 * registered endpoint on KULAMAIL_MOCK_CALLBACK_ORIGIN, whatever public host was registered. The
 * endpoints survive a restart when KULAMAIL_MOCK_STATE_FILE names a file, as at a real provider. The
 * manual setup signs with KULAMAIL_MOCK_WEBHOOK_SECRET on the path given to POST /__manual-webhook.
 */
import { createHash, createHmac, randomUUID } from 'node:crypto';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';

const HOST = '127.0.0.1';
const PORT = Number(process.env.KULAMAIL_MOCK_PORT ?? 12112);
const CALLBACK_ORIGIN = process.env.KULAMAIL_MOCK_CALLBACK_ORIGIN ?? 'http://127.0.0.1:8090';
const MANUAL_SECRET = process.env.KULAMAIL_MOCK_WEBHOOK_SECRET ?? 'whsec_gelyan_local_mock_only';
const STATE_FILE = process.env.KULAMAIL_MOCK_STATE_FILE;

const SPACES = {
  live: { id: 'space_mock_live', name: 'Espace local (production)', test: false },
  test: { id: 'space_mock_test', name: 'Espace local (test)', test: true },
};
const KEYS = new Map(
  ['live', 'test'].flatMap((mode) => [
    [`ml_${mode}_mock_send`, { permission: 'SENDING_ACCESS', space: SPACES[mode] }],
    [`ml_${mode}_mock_full`, { permission: 'FULL_ACCESS', space: SPACES[mode] }],
  ]),
);

const messages = new Map();
const replays = new Map();
const webhooks = new Map(
  STATE_FILE && existsSync(STATE_FILE) ? JSON.parse(readFileSync(STATE_FILE, 'utf8')) : [],
);
const keepWebhooks = () => STATE_FILE && writeFileSync(STATE_FILE, JSON.stringify([...webhooks]));
const domains = new Map();
const calls = [];

const json = (res, status, body, headers = {}) => {
  res.writeHead(status, { 'content-type': 'application/json', ...headers });
  res.end(JSON.stringify(body));
};
const refuse = (res, status, error) => json(res, status, { error, message: error, status });

async function readBody(req) {
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  return Buffer.concat(chunks).toString('utf8');
}

function view(message) {
  const at = (kind) => message.events.find((event) => event.type === kind)?.occurredAt ?? null;
  return {
    id: message.id,
    to: message.request.to,
    stream: 'TRANSACTIONAL',
    status: message.status,
    bounceType: message.status === 'BOUNCED' ? 'HARD' : null,
    createdAt: message.createdAt,
    sentAt: at('email.sent'),
    deliveredAt: at('email.delivered'),
    bouncedAt: at('email.bounced'),
    complainedAt: at('email.complained'),
  };
}

/** Events as the status API names them (`SENT`, `DELAYED`…). */
const published = (message) =>
  message.events.map((event) => ({ ...event, type: event.type.replace('email.', '').toUpperCase() }));

async function emit(message, type, status) {
  const occurredAt = new Date().toISOString();
  message.status = status;
  message.events.push({ type, occurredAt });
  const body = JSON.stringify({
    id: `evt_${randomUUID()}`,
    type,
    created_at: occurredAt,
    space_id: message.space.id,
    livemode: !message.space.test,
    data: {
      message_id: message.id,
      to: message.request.to,
      subject: message.request.subject,
      tags: message.request.tags,
      ...(type === 'email.bounced' ? { bounce_type: 'HARD', detail: '550 mailbox unavailable' } : {}),
    },
  });
  for (const hook of webhooks.values()) {
    if (hook.space !== message.space.id) continue;
    const seconds = Math.floor(Date.now() / 1000);
    const signature = createHmac('sha256', hook.secret).update(`${seconds}.${body}`).digest('hex');
    try {
      const response = await fetch(`${CALLBACK_ORIGIN}${new URL(hook.url).pathname}`, {
        method: 'POST',
        headers: {
          'content-type': 'application/json',
          'Mailler-Signature': `t=${seconds},v1=${signature}`,
        },
        body,
      });
      console.log(`${type} -> ${response.status}`);
    } catch {
      console.log(`${type} -> unreachable`);
    }
  }
}

function follow(message, outcome) {
  const steps = {
    bounced: [['email.sent', 'SENT'], ['email.bounced', 'BOUNCED']],
    complained: [['email.sent', 'SENT'], ['email.delivered', 'DELIVERED'], ['email.complained', 'COMPLAINED']],
    silent: [],
    delayed: [['email.sent', 'SENT']],
    suppressed: [],
  }[outcome] ?? [['email.sent', 'SENT'], ['email.delivered', 'DELIVERED']];
  setTimeout(async () => {
    for (const [type, status] of steps) await emit(message, type, status);
    if (outcome === 'delayed') message.events.push({ type: 'email.delayed', occurredAt: new Date().toISOString() });
  }, 300);
}

const outcomeOf = (request) => /^[a-z]+/.exec(request.to)?.[0] ?? '';

function send(req, res, key, body) {
  const request = JSON.parse(body);
  const digest = createHash('sha256').update(body).digest('hex');
  const replayKey = `${key.space.id}:${req.headers['idempotency-key']}`;
  const previous = replays.get(replayKey);
  if (previous) {
    const { message } = previous;
    message.posts.push(digest);
    if (message.posts.length === 2 && outcomeOf(message.request) === 'lost') follow(message, 'lost');
    return json(
      res,
      200,
      { id: message.id, status: message.status, to: message.request.to, createdAt: message.createdAt },
      { 'Idempotent-Replayed': 'true' },
    );
  }
  const outcome = outcomeOf(request);
  if (outcome === 'quota') return refuse(res, 402, 'quota_exceeded');
  const blocked = outcome === 'suppressed';
  const message = {
    id: `msg_${randomUUID().replaceAll('-', '')}`,
    space: key.space,
    request,
    posts: [digest],
    status: blocked ? 'SUPPRESSED' : 'QUEUED',
    createdAt: new Date().toISOString(),
    events: [],
  };
  messages.set(message.id, message);
  replays.set(replayKey, { message });
  if (outcome !== 'lost') follow(message, outcome);
  if (outcome === 'lost' || outcome === 'unheard') return res.destroy();
  return json(res, 201, { id: message.id, status: message.status, to: request.to, createdAt: message.createdAt });
}

createServer(async (req, res) => {
  const url = new URL(req.url ?? '/', `http://${HOST}`);
  const body = await readBody(req);
  if (url.pathname === '/__state') {
    return json(res, 200, {
      calls,
      messages: [...messages.values()].map((message) => ({
        id: message.id,
        to: message.request.to,
        subject: message.request.subject,
        status: message.status,
        tracked: message.request.track,
        posts: message.posts,
        attachments: (message.request.attachments ?? []).map((file) => ({
          filename: file.filename,
          sha256: createHash('sha256').update(Buffer.from(file.content, 'base64')).digest('hex'),
        })),
      })),
    });
  }
  if (req.method === 'POST' && url.pathname === '/__manual-webhook') {
    const { url: target, mode = 'live' } = JSON.parse(body);
    const id = `wh_${randomUUID()}`;
    webhooks.set(id, { id, url: target, enabled: true, secret: MANUAL_SECRET, space: SPACES[mode].id });
    keepWebhooks();
    return json(res, 201, { id });
  }
  const key = KEYS.get((req.headers.authorization ?? '').replace(/^Bearer /, ''));
  calls.push(`${req.method} ${url.pathname}`);
  if (!key) return refuse(res, 401, 'invalid_api_key');
  if (req.method === 'POST' && url.pathname === '/v1/emails') return send(req, res, key, body);
  if (url.pathname === '/v1/me') {
    return json(res, 200, {
      account: { id: 'acc_mock', name: 'Compte local' },
      key: { name: 'local', permission: key.permission, prefix: 'ml_', test: key.space.test },
      space: key.space,
    });
  }
  if (key.permission !== 'FULL_ACCESS') return refuse(res, 403, 'insufficient_permission');
  const [, , resource, id, action] = url.pathname.split('/');
  const own = (item) => item.space === key.space.id || item.space?.id === key.space.id;
  if (resource === 'emails' && id) {
    const message = messages.get(id);
    if (!message || !own(message)) return refuse(res, 404, 'not_found');
    return json(res, 200, { message: view(message), tags: message.request.tags ?? {}, events: published(message) });
  }
  if (resource === 'emails') {
    const [name, value] = (url.searchParams.get('tag') ?? '').split(/:(.*)/s);
    const items = [...messages.values()]
      .filter((message) => own(message) && message.request.tags?.[name] === value)
      .map(view);
    return json(res, 200, { items, page: 0, size: 2, total: items.length });
  }
  if (resource === 'domains') {
    if (action === 'verify' && domains.has(id)) domains.get(id).status = 'VERIFIED';
    if (action === 'verify') return domains.has(id) ? json(res, 200, domains.get(id)) : refuse(res, 404, 'not_found');
    if (!domains.size) domains.set('dom_1', { id: 'dom_1', domain: 'exemple.test', status: 'PENDING' });
    return json(res, 200, [...domains.values()]);
  }
  if (resource === 'webhooks') {
    const publicView = ({ secret: _secret, space: _space, ...hook }) => hook;
    if (req.method === 'GET') return json(res, 200, [...webhooks.values()].filter(own).map(publicView));
    if (req.method === 'POST') {
      const hook = { id: `wh_${randomUUID()}`, ...JSON.parse(body), enabled: true };
      const secret = `whsec_${randomUUID().replaceAll('-', '')}`;
      webhooks.set(hook.id, { ...hook, secret, space: key.space.id });
      keepWebhooks();
      return json(res, 201, { endpoint: hook, secret });
    }
    if (!webhooks.has(id) || !own(webhooks.get(id))) return refuse(res, 404, 'not_found');
    if (req.method === 'DELETE') {
      webhooks.delete(id);
      keepWebhooks();
      res.writeHead(204);
      return res.end();
    }
    return refuse(res, 405, 'method_not_allowed');
  }
  return refuse(res, 404, 'not_found');
}).listen(PORT, HOST, () => console.log(`KulaMail mock on http://${HOST}:${PORT}`));

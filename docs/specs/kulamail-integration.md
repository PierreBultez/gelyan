# KulaMail transactional email integration

**P1.3e contract · implemented on `sprint/p1.3e-kulamail`, K1–K4 passed.** The connector sends the [P1.3 transactional messages](withdrawal-privacy-and-transactional-emails.md#4-transactional-mail) and brings delivery events into the Gelyan Admin. The [public provider references](../../sources.md#kulamail-integration) define its external contract.

## 1. Merchant setup

In Settings, offer **SMTP personnalisé** and **KulaMail**. SMTP is the default transport choice for a new configuration. Require a deliberate provider selection and a successful test before switching an active store. Keep capture mode for demos and local development.

- The merchant creates their own KulaMail account, verifies a sending domain and connects one live KulaMail space per Gelyan legal entity. Allow dedicated test credentials for a non-production environment. Display the verified sender and space, separate live and test credentials and use the existing scoped configuration and encrypted secret storage.
- Guide the merchant through domain verification, API key entry, a synthetic test email and registration of the signed webhook. Use `GET /v1/me` to check the space binding before any test send. Show the endpoint URL, last verified webhook and dispatch result. With an explicitly granted full-access space key, show domain checks and permit creation or repair of that space's webhook via the public API. With a send-only key the merchant can register the webhook in KulaMail and paste its secret into Gelyan. Keep credentials server-side, write-only in the Admin and independently rotatable. If the merchant enables full-access operations, store that key separately from the worker's send-only key. Restrict changes to settings administrators and record who changed them.
- To show that the setup works, distinguish acceptance by KulaMail from verification of the signed callback. Show invalid keys, unverified sending domains, quota errors and missing callbacks separately. The merchant manages DNS, the KulaMail subscription and account ownership.
- Use the published space APIs and the merchant's credentials. A joint tutorial, referral arrangement, shared account provisioning or co-branding would require agreement with KulaMail. Keep provisioning and marketing campaigns outside this sprint.

## 2. Sending and recovery

Implement a dedicated HTTP adapter behind `EmailTransport`, using the project’s existing HTTP client and KulaMail’s published HTTPS API origin. Use the same event, worker, localized MiniJinja message, verified Factur-X bytes and delivery intent as SMTP. Send the original text and HTML and optional PDF to `POST /v1/emails`, with a stable `Idempotency-Key` derived from the logical delivery, no open/click tracking and no provider-side template. Keep the provider, space and idempotency key fixed for a delivery once attempted. Bind only the verified recipient, approved sender and required content. Include a random, non-personal correlation ID in provider tags for callbacks arriving before the send response is stored.

Persist the returned provider message ID under the tenant, space and live/test mode. Treat a queued response as provider acceptance. Surface `SUPPRESSED` as a blocked delivery. Bound and back off retries of temporary errors with the same idempotency key, honoring a valid retry hint when available. Put invalid credentials, an unverified domain, an invalid attachment or an exhausted quota into an actionable failed or blocked state. Treat a timeout after dispatch as uncertain. Retry the original request with the same idempotency key and check the returned message. Before any redelivery under a different key or provider, reconcile the original outcome through a verified callback, the status API or the provider activity screen. Avoid automatic fallback across transports after a possibly accepted request. Explicitly changing the address or provider requires an audited decision after resolving the prior outcome and checking the recipient again. Never mutate the underlying order, refund or case as a side effect of delivery.

Verify the PDF digest before attaching the sealed file and enforce KulaMail's documented limits. Reject oversize and unsupported attachments visibly and preserve the original document. Use private customer or Admin workflows for correcting the failure. Keep the original withdrawal statement in Gelyan, with its filing time and durable receipt snapshot, independently of KulaMail's content retention.

## 3. Webhooks, reconciliation and the Admin

Expose a dedicated KulaMail callback per connection using an opaque endpoint identifier. Verify the `Mailler-Signature` HMAC over the raw body with the connection secret, constant-time comparison and the documented five-minute timestamp tolerance before parsing the event. Scope every accepted event to the configured connection, provider space and live/test mode. Acknowledge only after committing a minimal event record. Deduplicate by provider event ID within the connection and process asynchronously. Retain the provider message ID, event ID, event type, provider time and a sanitized reason. Avoid retaining raw payloads, recipient addresses, subjects and credentials in webhook logs.

| Provider signal | Admin outcome |
| --- | --- |
| Local delivery intent before provider acceptance | « En attente d’envoi » |
| API result `QUEUED`, or webhook `email.sent` | « Accepté par KulaMail » or « Envoyé par KulaMail », according to the confirmed stage |
| Webhook `email.delivered` | « Accepté par la messagerie destinataire » |
| Delivery event `DELAYED` through the status API | « Livraison retardée » |
| Webhook `email.bounced` | « Rejeté par la messagerie », with a transient, permanent or refused reason when provided |
| Webhook `email.complained` or API `SUPPRESSED` | « Signalé comme indésirable » or « Envoi bloqué » |
| Uncertain network result, provider failure or rejection | « À vérifier » or « Échec d’envoi », with the appropriate recovery action |

Use the provider event time and allowed transitions so late or duplicate events preserve the current outcome. A complaint after delivery remains visible. An early webhook can be linked after the response arrives without inventing a delivery from unrecognized IDs. Ignore engagement events for transactional status. When a full-access space key is available, reconcile stale messages with `GET /v1/emails/{id}`. If the send response was lost before recording the provider ID, use `GET /v1/emails` with the exact correlation tag and transactional stream filter. Rate-limit these lookups and treat zero or multiple matches as unresolved. If callbacks are missing and the integration uses a send-only key, show the status as unconfirmed and give the operator a direct route to validate it in KulaMail. Provide an overview of stopped, rejected and stale priority messages, with a filtered history and permission-scoped details on the withdrawal case or order. Show only localized labels and dates. SMTP displays the confirmed relay handoff when no delivery events are available.

For a failed statutory receipt, keep the legal filing timestamp and surface the original proof and an operator recovery action. Make a missing or uncertain delivery visible promptly. Record the replacement or alternative durable handoff through the case with its actual date and time. A hard-bounced address cannot be retried as if the failure were transient.

## 4. Privacy and operation

The merchant's setup guide documents the [processing agreement](https://kulamail.com/legal/dpa), [subprocessors](https://kulamail.com/legal/subprocessors), the provider’s stated 30-day transactional content retention and the steps for a data-subject request ([instruction, answer and exceptions](../consumer-operations.md#erasure-at-the-mail-provider)). Include relevant provider records in verified access or erasure work as appropriate, track any processor action and keep Gelyan's own legal evidence subject to its retention policy. Restrict who can see delivery metadata, and apply the same archive checks to feedback, manual resend and reconciliation. The worker must not submit an expired export link or an archived PDF after access to it is withdrawn. Do not fetch provider message bodies to reconcile delivery and do not sync recipients to a marketing list.

## 5. Acceptance

| Case | Expected evidence |
| --- | --- |
| K1 · Configure and send | Verify invalid/live/test keys and a non-verified sender. Send synthetic text/HTML, the original sealed Factur-X PDF and a withdrawal receipt. Confirm the PDF digest, the receipt content/time, disabled tracking and no external sends in demo. |
| K2 · Handle feedback | Use signed test events for accepted, delivered, delayed, bounced and blocked cases. Exercise duplicates, out-of-order delivery, a callback before the HTTP response, incorrect signatures and wrong space/mode. Verify Admin labels, scoped permissions and one timeline. |
| K3 · Recover | Simulate a timeout after acceptance, a quota or suppression failure and a disabled webhook. Verify safe retries, reconciliation without exposing content, an operator alert for a stale withdrawal receipt and deliberate recovery with no duplicated business action. |
| K4 · Validate the real provider | Use a merchant-authorized KulaMail test space and synthetic addresses for callbacks, with the documented simulated delivery, bounce and complaint outcomes. Verify a separate controlled real mailbox receives a correct PDF and receipt using an approved sending domain. Keep marketing tracking off and record the results without keys or customer data. |

K1–K3 run locally against a provider stub. K4 passed on 13 December 2026 against the real provider ([record](../manual-testing/sprint-p1-3e.md#k4--real-provider)).

KulaMail test spaces can deliver a real test copy to account members. Use the provider’s synthetic recipients for automated tests against a KulaMail test space. The everyday local suite uses a provider stub and simulated callbacks. Live provider verification needs an account, a verified sender and an explicitly approved test mailbox.

## 6. Implementation decisions

Where the public contract leaves a point open, Gelyan takes the state that cannot duplicate or lose a message.

| Subject | Public contract | Gelyan |
| --- | --- | --- |
| Idempotency lifetime | No retention period is published for an `Idempotency-Key`. | An unresolved request is repeated byte for byte, with its key, for 24 hours at most. Later it becomes « À vérifier » (`kulamail_replay_expired`). A changed request is never sent under an unresolved key (`kulamail_request_changed`). |
| Delayed, failed and blocked states | Webhooks cover sent, delivered, bounced, complained, opened and clicked. | `DELAYED`, `FAILED`, `CANCELLED` and `SUPPRESSED` come from the API answer or the status API. Without the optional full-access key a delay stays « Accepté par KulaMail », then is flagged after one hour for a withdrawal receipt. |
| Order of events | Not guaranteed. | Ranks only go up: accepted, sent, delayed, then a final outcome. Among final outcomes a complaint always stays, otherwise the latest provider time wins. |
| `Retry-After` | Can reach midnight UTC when the daily limit is spent. | Honoured up to 24 hours. A longer or malformed value falls back to the normal backoff. |
| Exhausted quota (402) | Refused without processing. | Definite failure with an operator retry. No automatic loop on a commercial limit. |
| Blocked address | `SUPPRESSED` on the transactional stream means an earlier hard bounce. That suppression is global and cannot be removed. | Treated as a definitive refusal: no retry (`recipient_refused`). The operator records another way of informing the customer. |
| Replayed answer | A replay returns the first message with its current status. | Any documented status is accepted and its provider id kept. `BOUNCED`, `COMPLAINED`, `FAILED`, `CANCELLED` and `DELIVERED` settle the remote outcome. An undocumented status keeps the id and stays « Accepté par KulaMail ». |
| Temporary bounce | Reported once the provider gave up. | No resend from Gelyan: a message handed over stays final in the outbox. The operator informs the customer another way and closes the alert. |
| Several requests for one message | Not covered. | A late outcome of an earlier request counts. A complaint wins, then a delivery, then a refusal, then the newest request with a known state. |
| Closed alert | Not covered. | The server lists the reasons that the recorded facts allow: « Envoi constaté dans KulaMail » disappears once KulaMail reported a refusal. The operator decides on the revision displayed, and a message that changed since is shown again (`delivery_changed`). A different refusal learned later opens the alert again. A refused withdrawal receipt is not closed: its handoff is recorded in the case. |
| Change of transport | Not covered. | A message refused for certain by an SMTP relay may leave through a new one. Once a KulaMail request existed, the route changes only by an operator's decision. A doubt raised by an earlier attempt survives a later failure. |
| Key refused (401) | The key is invalid or revoked. | Met in a test or in a real sending, the active key revision proves no sender any more, so that a setting or a restart does not rely on it. The Admin asks for a new key. |
| Test space | Messages are simulated, with possible copies to account members. | Activation, selection, startup and sending are refused unless `GELYAN_PREPRODUCTION=true`. Its outcomes are marked « simulation » everywhere. |
| Proof of a sender | A domain can lose its verification. | The latest conclusive test of the address **with the key in use** decides. A quota or a refused control mailbox does not withdraw a proof. A later refused test blocks choosing this transport or sender again, but a store whose effective transport and sender stay the same blocks no setting, at any scope, and still starts, with an alert in the log. A new key replaces the active one once every sender in use passed a test with it. |
| Replaced connection | Not covered. | The operator confirms the connection that the activation retires. Another one active meanwhile answers `connection_changed`. A space keeps its legal entity while credentials of a former connection remain. |
| Webhook secret | Shown once, at creation. | One registration runs at a time, under a three-minute lease. If saving fails, the endpoint just created is removed. A callback verified with a former secret no longer proves the current one: « Nouveau test requis ». A repair always creates a new endpoint, stores its secret, then removes the former ones of this connection: a secret may have been renewed at the provider. An endpoint under another public address is removed only after confirmation, because a copy of the database shares the same callback token. |
| Status lookups | 20 requests per second and per key, and a daily limit. | 5 per second and 5,000 per day and per key, shared by the sweep and the operators. Each message is claimed on its own for two minutes, so a stopped worker loses no lookup. A sweep lasts 60 seconds at most and starts with the connection that waited longest. The key, the address and the pause are read again before each request. A refusal, a rate limit or an outage pauses the connection and gives the other messages back. A new full-access key resumes the lookups. |
| Sender name | `Name <address>`, no quoting rule. | Characters that would need quotes are dropped from the name. |
| Account-wide keys | Accepted by the API. | Refused: a key must belong to one space. A send key with full access is refused too. |
| Callback flood | Not covered. | Callbacks have their own limit, 600 per minute and per address by default (`GELYAN_CALLBACK_RATE_LIMIT_PER_MIN`), and four verifications at once. Beyond, Gelyan answers 429 and KulaMail retries. |
| Engagement events | `email.opened` and `email.clicked` exist. | Tracking is disabled in each request. These events are acknowledged and not stored. |

Three facts stay separate in storage and in the Admin. The **transport handoff** is the outbox row (`email_outbox`). The **remote outcome** is derived from provider events (`kulamail_deliveries`, `kulamail_events`). The **operator decision** is a journal (`mail_delivery_decisions`, `withdrawal_receipt_handoffs`). A bounced message therefore remains `sent` in the outbox and reads « Rejeté par la messagerie ».

The health of the queue keeps two facts apart: `status` includes decisions that wait for a person, `sending` describes the transport alone. One rejected address therefore does not announce a slow queue.

`GELYAN_KULAMAIL_TEST_ORIGIN` points the server at a local stub. It accepts loopback addresses only, logs a warning at startup and has no Admin setting. While it is set, SMTP only reaches a literal loopback address too (`relay_not_local`). Leave it unset in production.

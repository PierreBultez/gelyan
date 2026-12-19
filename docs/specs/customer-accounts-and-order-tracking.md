# Customer accounts and guest order tracking

**[P1.4a delivered](../manual-testing/sprint-p1-4a.md) · Original specification of 12 December 2026.** This is the implementation handoff for Sprint P1.4a. The [delivery plan](../05-roadmap-and-sprints.md#p14-delivery-plan) assigns the work and the [P1.4 evidence register](../../sources.md#p14-evidence-register) lists the public sources. Unless a legal text is cited, the rules below are Gelyan design decisions.

## 1. What must work when the sprint ships

1. A shopper creates an account with an email address and a password, confirms the address from a link, and signs in. One account exists per channel and email address.
2. A signed-in customer sees their orders, downloads their sealed invoices and credit notes, manages an address book, changes their password and email address, and reaches the privacy and withdrawal pages.
3. Signing in does not lose the guest cart. Both carts are merged and every adjustment is shown to the shopper.
4. A guest buyer follows their order from a private link in the confirmation email, without an account and without any lookup form that could be used to guess other buyers' orders.
5. Nothing in these flows reveals whether an email address has an account.

### Starting point

| Already in Gelyan | Gap owned by P1.4a |
| --- | --- |
| `customers` has an Argon2id `password_hash`, a per-channel unique email (`(channel_id, LOWER(email))` while not anonymised), B2B fields and `anonymized_at`. `customer_addresses` exists with default flags (P1.3c migration). | Email verification, login throttling, purpose-scoped tokens, address default uniqueness, the account API and screens. |
| `sessions` stores hashed tokens for `admin` and `customer` subjects. Only the Admin uses it. | Customer session cookie, rotation, idle and absolute expiry, revocation on password change and erasure. |
| `carts.customer_id` exists; guest carts use `guest_token_hash`. | One active cart per customer and store, and the login merge. |
| `orders.tracking_token_hash` stores the hash of the checkout token returned by `place-order` (used for payment attempts). | A dedicated, expiring tracking-link credential and the guest order page. |
| P1.3a renders the `guest_tracking_link` and `password_reset` emails in tests only. P1.3c erases operational customer data. | Live sending for both, four new account messages, and erasure of the new tables. |

## 2. Passwords and sign-in

Gelyan follows **case 2** of the CNIL password recommendation (deliberation 2022-100): a password protected by an access-restriction mechanism must give at least **50 bits** of entropy.

**Policy.** A password is accepted when all of these hold:

- it has at least 8 characters from at least 3 of the 4 classes (lowercase, uppercase, digits, specials), which is the CNIL's first 50-bit example; **or** its entropy estimate is at least 50 bits, computed as `length × log2(alphabet)`, where the alphabet is the sum of the classes actually used (26 lowercase, 26 uppercase, 10 digits, 33 printable specials, and 1,000 for any other Unicode character). The second branch accepts long passwords and passphrases: 11 lowercase letters, 10 lowercase letters and digits, or 16 digits all pass, matching the CNIL's other examples;
- it is at most 128 characters (this bounds Argon2 work per request);
- it is not in the bundled list of common passwords (CNIL §37). The list ships in `gelyan-core` with a licence allowed by `AGENTS.md`, and is recorded in `docs/third-party-assets.md`. The comparison ignores case;
- it does not contain the account's email local part, case ignored. The local part is only searched for when it has at least 3 characters (a one- or two-letter address would forbid almost every password), and a `+tag` suffix is ignored: for `camille+shop@…` the forbidden fragment is `camille`. Length is counted in Unicode code points, never in bytes.

A refusal states the policy and the reason (CNIL §36). The storefront shows a live checklist (strength, length, address; the common-password list stays on the server, so the checklist says that very common passwords are refused when sent) and refuses locally only what it can decide exactly; the server remains the only judge. The rules are pinned by shared conformance vectors, `crates/gelyan-core/data/passwords/policy-vectors.json`, read by the Rust tests and by the storefront tests. There is no forced periodic renewal for customers (CNIL §3.4.1).

**Storage.** Argon2id with a per-password salt, as decided in Sprint 0. Parameters live in one `gelyan-core` constant, and a hash with older parameters is re-hashed after a successful login.

**Access restriction.** Gelyan uses delays rather than a hard lockout, so nobody can lock a customer out by guessing on purpose (CNIL §43):

- after 5 consecutive failures for one account, each further attempt waits for a delay that doubles from 2 minutes up to 1 hour (2, 4, 8, 16, 32 minutes, then 1 hour; the first delay is strictly longer than one minute, as CNIL §43 requires);
- at most 25 failed attempts per account in 24 hours; the cap is stored with the counter and lifts when the 24-hour window ends;
- a separate per-IP limit protects against attempts spread over many accounts.

The counters live in `customer_login_throttles`, keyed by a keyed hash of the lower-cased email address, so they exist even for addresses that have no account. A blocked attempt gives `429 too_many_attempts` with `Retry-After`, whether or not the account exists. A successful login resets the account counter. P1.6 adds a CAPTCHA through `CaptchaProvider`; P1.4 does not depend on it.

**No enumeration.** Every public response is identical for a known and an unknown address: registration, login failure, password reset request and tracking-link request. The response time is levelled by always computing one Argon2 hash, using a fixed dummy hash for unknown addresses.

## 3. Account lifecycle

### Registration and email verification

1. `POST /api/store/v1/customer/registrations` takes `email`, `password`, `first_name`, `last_name` and optional `company_name`, `siren` and `vat_number`. No gender, date of birth or title is collected (GDPR Art. 5(1)(c)). SIREN must be 9 digits with a valid Luhn key. The VAT number is checked for format only; VIES checks are out of scope.
2. The response is always `202 Accepted` with a generic message. If the address is new, a `customers` row is created with `email_verified_at = NULL` and a verification link is sent. If the address already has an account, no row is created; that address receives an *account already exists* message with a password-reset link.
3. The verification link carries a 256-bit random token in the URL **fragment** (`/compte/verification#t=…`), so it never reaches server logs or `Referer` headers. The page posts it to `POST /api/store/v1/customer/email-verifications`. The token is single-use, expires after 24 hours (CNIL §35), and requesting a new link revokes the previous one (CNIL §58). A valid token sets `email_verified_at` and opens a session.
4. An unverified account cannot sign in. If the password is correct, login returns `403 email_not_verified` and offers to resend the link. Only a caller who knows the password learns that the account exists.
5. Unverified accounts older than 7 days are deleted by the housekeeping job, which frees the address.

### Sessions

- The session cookie is `__Host-gelyan_customer`: `HttpOnly`, `Secure`, `SameSite=Lax`, `Path=/`, and no `Max-Age`, so it ends when the browser closes. Only the SHA-256 of the token is stored in `sessions` (`subject_type = 'customer'`).
- Idle expiry is 12 hours and absolute expiry 7 days. Both are enforced on the server.
- The token is rotated at login, at email verification and after a password or email change. A password change or reset revokes all of the customer's other sessions.
- There is no long-lived "remember me" cookie in P1.4. It would need its own CNIL analysis and widens the risk of session theft.
- Every state-changing customer request must carry an `Origin` header matching a configured storefront origin, on top of `SameSite=Lax` (CSRF protection).
- The cookieless `/api/store/v1/resolve` contract and SSR caching are unchanged. Account pages are rendered in the browser only. Their SSR shell is generic, and every response that carries customer data is `Cache-Control: no-store, private`.

### Password reset

- `POST /api/store/v1/customer/password-resets` takes `email` and always returns `202` with "if an account exists, a link has been sent" (CNIL §56). An active account receives a single-use link that expires after 1 hour and revokes any previous reset link. An unverified account receives a real reset link too: using it sets the password chosen by the mailbox holder and confirms the address (§11). An unknown or deactivated address receives nothing, and the answer is the same.
- `POST /api/store/v1/customer/password-resets/confirm` takes `token` and `new_password`. It applies the policy, sets `password_changed_at`, revokes every session and reset token, sends a *password changed* notice and opens a fresh session.
- Reset requests are limited to 3 per address per hour and 20 per IP per hour, silently: the response is still `202`.

### Profile, email change and closure

- `GET` and `PATCH /api/store/v1/customer/me` cover the names, phone, company, SIREN and VAT number. Order snapshots are never rewritten.
- `POST /api/store/v1/customer/password` takes `current_password` and `new_password`.
- `POST /api/store/v1/customer/email-change` takes `current_password` and `new_email`. The new address receives a 24-hour verification link. The current address receives a notice naming the requested change, with the shop's contact details (CNIL §55). The email is replaced only when the link is used, and the per-channel uniqueness is rechecked at that moment.
- For 72 hours after an email change, the account cannot request a password reset (embargo on a recently changed channel, CNIL §55). The response stays the generic `202`, and the notice sent to the previous address explains how to contact the shop.
- Account closure is the P1.3c erasure flow, reached from the account page. Erasure revokes all sessions and tokens, deletes the address book, carts and throttle rows, and revokes the customer's tracking links.

### Address book

- Addresses have the existing columns and two street lines. There is at most one default billing and one default shipping address per customer, enforced by partial unique indexes. Changing the default is a single transaction.
- At most 20 addresses per customer.
- Checkout lets a signed-in customer pick a saved address or save the one they enter. A relay address ([pickup-point spec](pickup-point-carriers.md)) is never saved to the address book.

## 4. Carts after sign-in

- A customer has at most one `active` cart per store, enforced by a partial unique index on `(customer_id, store_id) WHERE status = 'active'`.
- **At login**, if the browser holds an active guest cart for the same store, the two carts are merged in one transaction:
  - identical lines (same product and same `custom_options_hash`) add their quantities, capped at the existing 10,000 limit;
  - the guest cart becomes `abandoned` and loses its personal data, as with the existing housekeeping;
  - the merged cart is then fully recalculated: stock, current prices, configurable validity, rule eligibility, shipping method and coupon validity ([coupon spec](cart-price-rules-and-coupons.md)).
- Any change made by the recalculation is returned as a list of typed `cart_adjustments` (`quantity_reduced`, `item_removed_unavailable`, `price_changed`, `coupon_removed`, `shipping_method_reset`). The storefront announces it in a polite live region.
- Stock is never reserved by a cart. Only `PlaceOrder` reserves stock, in the existing ascending `product_id` lock order.
- **At logout** the cart stays with the account and the browser starts without a cart.

## 5. Customer area

| Screen (Kopang) | Content |
| --- | --- |
| Tableau de bord | Name, latest three orders, default addresses, shortcuts to the other screens. |
| Mes commandes | Paginated list (number, `fr-FR` date, status label from the shared map, `grand_total_display`). Detail page: lines with the frozen variant options, delivery or relay address, shipments and tracking, payment state, and download buttons for sealed invoices and credit notes. |
| Mes adresses | List, add, edit, delete and set as default, with announced validation errors. |
| Mes informations | Profile, password change, email change. |
| Confidentialité | Links to the P1.3c privacy request flow and to account closure. |
| Rétractation | Link to the P1.3b page, which still needs no login. |

- `GET /api/store/v1/customer/orders` and `/orders/{id}` return only orders whose `customer_id` is the session's customer and which are not in the restricted archive (P1.3c). Anything else is `404`, never `403`.
- `GET /api/store/v1/customer/invoices/{id}/pdf` and `/credit-memos/{id}/pdf` stream the sealed file after checking ownership, `anonymized_at` and the SHA-256 seal, with `no-store`. They reuse the P1.2b readiness rule (`409 pdf_not_ready`).
- Orders placed as a guest before the account existed are **not** attached automatically. They remain reachable through their tracking link. Attaching them by matching the email address is P2.
- The order confirmation page offers to create an account for a guest buyer, with the email pre-filled. The new account is linked to **that** order once the email is verified, because the verified address is then the order's contact address.

## 6. Guest order tracking

The tracking page is the destination of the P1.3a `guest_tracking_link` email.

- **Credential.** A new `order_tracking_tokens` table holds `order_id`, the SHA-256 `token_hash`, `expires_at`, `revoked_at` and `created_at`. A 256-bit token is created when a guest order is placed, in the PlaceOrder transaction, and only its hash is stored. The plain token goes into the email intent through the P1.3a protected handoff. The checkout token in `orders.tracking_token_hash` keeps its current payment-attempt role and is **not** used for tracking.
- **Lifetime.** The link stays valid for 180 days after the order's last shipment is delivered or cancelled, or after the order is closed without shipment. Anonymisation, erasure and the restricted archive revoke it at once. A renewed link keeps the deadline of the link it replaces: renewing never pushes the end of tracking further. A settled order whose links carry no deadline (an order settled before P1.4a) gets a renewed link that expires 180 days after the renewal; once a settled order's deadline has passed, a renewal request sends nothing (the answer is still `202`).
- **Link format.** `/suivi-commande#t=<token>`. The page reads the fragment, removes it from the address bar and posts the token to `POST /api/store/v1/order-tracking/lookup`. The response is `no-store` and contains the order number, date, status labels, lines, delivery or relay address, shipments with carrier tracking links, payment state, and document ids. It never contains another order.
- **Documents.** `POST /api/store/v1/order-tracking/documents/{id}` with the token in the body streams the sealed invoice or credit note, under the same checks as the customer area.
- **New link.** `POST /api/store/v1/order-tracking/links` takes `order_number` and `email`. It always returns `202`. When both match a guest order that is not archived, a fresh link is sent **to the order's email address** and older links for that order are revoked. The page never shows order data in return, so the form cannot be used to guess orders. Requests are limited to 5 per address per hour and 20 per IP per hour.
- **Wrong or expired token.** The lookup returns `404 tracking_link_invalid`, whatever the reason, and the page offers the new-link form.

## 7. Admin

New **Clients** entry under the *Ventes* sidebar group (Gelyan Admin theme):

- **List.** Search by email or name, filters on verification and active state, `fr-FR` creation date, order count. The email is partly masked for operators without the customer-data permission, using the P1.3 masking rule.
- **Detail.** Profile, addresses, orders (links to the existing order detail, 50 per page, newest first, with the total and previous/next pages; the page number is a query parameter, never the address), active session count, last login date.
- **Actions.** Send a password-reset link (to the registered address only, active and confirmed accounts), resend the verification link (active, unconfirmed accounts), deactivate or reactivate (`is_active = false` blocks login and revokes sessions), and revoke all sessions. An active account shows three actions (reset or resend, which exclude each other, then revoke sessions and deactivate); a deactivated one shows only reactivate. An action that does not apply to the account's state answers `409 customer_action_not_applicable`. A reset requested during the 72-hour embargo after an email change sends nothing: the action answers `200` with `outcome = reset_embargoed` and `reset_available_at`, and the Admin says so with the date. Each action is logged with the actor; P1.6 moves the log to `admin_audit_logs`.
- An operator can never set or read a password and never sees a token.

## 8. Data model (forward migration P1.4a)

| Change | Purpose |
| --- | --- |
| `customers` + `email_verified_at TIMESTAMPTZ NULL`, `password_changed_at TIMESTAMPTZ NULL`, `last_login_at TIMESTAMPTZ NULL`, `email_changed_at TIMESTAMPTZ NULL`, `pending_order_id UUID NULL` | Verification, embargo and Admin display; `pending_order_id` holds the confirmation-page order offered to the account until the address is proved, so purging a verification link never loses the offer. Erasure clears them. |
| `customer_tokens` (`id`, `customer_id` FK cascade, `purpose` in `email_verification` / `password_reset` / `email_change`, `token_hash BYTEA UNIQUE`, `target_email TEXT NULL` only for `email_change`, `expires_at`, `consumed_at`, `created_at`) | Purpose-scoped single-use tokens. A partial unique index allows one unconsumed token per `(customer_id, purpose)`; issuing a new one locks the account row and deletes the old one in the same transaction, so concurrent requests leave exactly one open link. Named checks: `customer_tokens_hash_is_sha256` (32 bytes), `customer_tokens_target_only_for_email_change`, `customer_tokens_expiry_after_creation`. |
| `customer_login_throttles` (`subject_key BYTEA PRIMARY KEY`, `failures`, `window_started_at`, `blocked_until`, `updated_at`) | Delays and the 24-hour cap. Purged by housekeeping after 24 hours of inactivity. Keyed by HMAC so it holds no plain email address. |
| `order_tracking_tokens` (`id`, `order_id` FK, `token_hash BYTEA UNIQUE`, `expires_at`, `revoked_at`, `created_at`) | Guest tracking links. Revoked by the order anonymisation trigger and by the P1.3c restriction. |
| Partial unique indexes on `customer_addresses (customer_id) WHERE is_default_bill` and `… WHERE is_default_ship` | One default of each kind. |
| Partial unique index on `carts (customer_id, store_id) WHERE status = 'active' AND customer_id IS NOT NULL` | One active cart per customer and store. |
| Email template ids `email_verification`, `account_exists`, `email_change_verification`, `email_change_notice`, `password_changed` | New P1.3a message contracts. No marketing content, no tracking pixels. |

All new tables are covered by the P1.3c erasure routine and its replay journal. The login and tracking counters of the subject are deleted **before** the erasure is executed (an erasure is never reported done while they remain); a second pass after it catches a counter written meanwhile, and housekeeping removes any rest within 24 hours. The P1.3c copy of personal data (format 2.2) adds an `account_activity` block (dates, state, open sessions) and the account messages. `gelyan_app` gets only the grants it needs; nothing here is accounting data.

## 9. Errors

All errors use RFC 9457 with `urn:gelyan:error:<code>`. The storefront shows French messages and never displays a raw code.

| Code | HTTP | When |
| --- | --- | --- |
| `invalid_credentials` | 401 | Unknown email, wrong password, or deactivated account. |
| `email_not_verified` | 403 | Correct password on an unverified account. |
| `too_many_attempts` | 429 | Delay or cap reached (`Retry-After`). |
| `password_policy_violation` | 422 | Includes the failing rules (`too_weak`, `too_long`, `common_password`, `contains_email`). |
| `token_invalid` | 400 | Unknown, used, revoked or expired verification or reset token. One code for all four, so nothing leaks. |
| `email_change_conflict` | 409 | The new address was taken between the request and the verification. |
| `address_limit_reached` | 422 | More than 20 addresses. |
| `tracking_link_invalid` | 404 | Any failed tracking lookup. |
| `origin_not_allowed` | 403 | Missing or foreign `Origin` on a state-changing request. |

## 10. Acceptance

| ID | Observable pass condition |
| --- | --- |
| A1 | Register, verify, log out, log in. A second registration with the same address in another letter case sends an *account exists* mail and creates nothing. The same address in another channel creates a separate account. Unverified accounts cannot log in and are purged after 7 days. |
| A2 | Policy: `Azerty123` is refused (common list), `Kopang12` passes (8 characters, 3 classes), `motdepassesur` passes (13 lowercase letters, about 61 bits), `abc12345` fails (2 classes, about 41 bits). Five wrong passwords bring a delay above one minute; the 26th failure in 24 hours is refused even with the right password; the counters behave the same for a non-existent address. |
| A3 | Reset: generic response for unknown, unverified and verified addresses; the link works once, expires after one hour, and a second request revokes the first. A reset revokes every other session. An email change sends both messages and blocks resets for 72 hours. |
| A4 | Merge: guest cart (2 × A, 1 × B) and customer cart (1 × A, out-of-stock C) give 3 × A and B, with `item_removed_unavailable` for C. Two concurrent logins with the same guest cart produce one merged cart. |
| A5 | Customer area: a customer can open only their own orders and documents; another id returns 404; an archived order disappears. The invoice PDF bytes match the sealed SHA-256. |
| A6 | Guest tracking: the confirmation email link opens the order; the token never appears in server or proxy logs; a renewed link revokes the old one; erasure or anonymisation makes the link return `tracking_link_invalid`. The new-link form answers identically for real and fake order numbers. |
| A7 | Playwright and axe WCAG 2.1 AA at 375 and 1280 px on registration, login, reset, account pages and tracking page. Keyboard-only journey from registration to an invoice download. Demo mode captures every account email and sends nothing. |

Run SQL invariants as PostgreSQL 18 `#[sqlx::test]` under `gelyan_app`, with a deterministic clock for every expiry. Each implementation PR supplies its executed walkthrough.

## 11. Implementation notes and deviations (P1.4a, built)

Where this spec left a choice open or a detail had to change, the implementation took the option safest for privacy. The [walkthrough](../manual-testing/sprint-p1-4a.md) exercises each point.

| Topic | Spec | Built | Why |
| --- | --- | --- | --- |
| Token format | 256-bit random token, hash stored | `base64url(purpose tag ‖ row id ‖ HMAC-SHA256)`, keyed by `GELYAN_MASTER_KEY` derived for `gelyan/account-token/v1`; only the SHA-256 of the token is stored | Still unguessable (256-bit MAC) and single-use through the row; a token of one purpose never opens another; the plain token is rebuilt from the row id when the mail is rendered, so it never sits in the outbox. |
| Throttle key | Keyed hash of the address | HMAC with a key derived for `gelyan/login-throttle/v1`, scoped by channel and limit | No separate secret to provision; rows hold no plain address. |
| Throttle rows and erasure | Erasure deletes throttle rows | The API computes the subjects and deletes the rows before executing the erasure (a failure stops the erasure), then once more after it | The privacy role cannot read `customers`; the keyed subject needs the address and the key, which only the application holds. |
| *Account exists* mail | Contains a password-reset link | Links to the forgot-password page | Sending a live reset token to whoever typed an address would let anyone trigger valid reset tokens for that account. |
| Email change | `409 email_change_conflict` when taken | The request always answers `202`; the uniqueness check and `409` happen when the link is used | A `409` at request time would reveal that the address has an account. |
| Confirmation-page offer | Link the new account to that order | The attachment also needs the checkout token of that order (kept in the browser tab, and kept after a Stripe return), passed to the registration page in the navigation state, never in the URL, and checked when the address is verified; a trigger only lets `gelyan_app` move an order from guest to that account, never back | Knowing an order id alone must not be enough to take an order into an account, and the proof never lands in history, logs or referrers. |
| Logout | Browser starts without a cart | `DELETE /customer/sessions/current` answers `200 {cart_kept}`; the storefront forgets its cart token only after that answer, and on a failure keeps the session and says so; an account cart answers `404` to a request without its session | A shared computer never shows the previous customer's cart, and a failed logout never loses a cart. |
| Tracking lifetime | 180 days after settlement | `expires_at` stays `NULL` while the order is open and is set to settlement + 180 days; a renewal keeps that deadline (§6) | Same rule, computed once the settlement date exists. |
| Relay addresses | Never saved | The guard arrives with P1.4b, which introduces relay delivery | No relay address exists yet. |
| `email_verified_at` backfill | — | Every existing, non-anonymised customer is marked verified at its creation date | Before P1.4a only an operator could create or import a customer; leaving them unverified would let the first 7-day purge delete them and their address book. |
| Address confirmation | The link verifies the address and signs in | The confirmation page also asks for the account password (`401 invalid_credentials`, counted by the login throttle, the link stays usable) | Someone who registered another person's address first must not get that person signed into an account whose password they chose (pre-registration takeover). |
| Reset of an unverified account | — | « Mot de passe oublié » sends a real reset link; using it sets the new password, confirms the address, attaches the order of a pending confirmation-page offer and removes pending verification links | The mailbox holder takes the account over with their own password instead of confirming someone else's, and keeps the order they proved. |
| Email-change confirmation | The link switches the address and opens a session | The confirmation page also asks for the account password (`401 invalid_credentials`, throttled, the link stays usable) | Someone who points their own account at another person's address must not get that person signed into it from the link. |
| Admin « Renvoyer la confirmation » | Resend the verification link | Sends a new verification link (never a reset) to the registered address; the previous link stops working | Matches the action's label; an unverified holder who never chose the password uses « mot de passe oublié » themselves. |
| Login throttle under concurrency | Delay after failures | Each attempt is counted before the password is checked, in one locked transaction; a success clears the counter | Parallel requests can no longer fit several guesses into one delay window. |
| Cart started while signed in | Stays with the account at logout | Logout first merges the browser's guest cart (sent with `X-Cart-Token`) into the account's cart, in the session's channel only | A cart created after a signed-in checkout is not lost at logout. |
| Expired account cart | — | An `active` account cart past its expiry is abandoned before a sign-in merge | It still holds the one-active-cart index and would make the merge fail. |
| Channel boundary | One account per channel | A session from another channel orders as a guest; email-change links only work on their channel's storefront | The account and its email never cross channels. |
| Admin search | Masked roles see masked emails | Roles without the right search by name only | A match on a full address would confirm it to a role that may not read it. |
| Account emails | French copy | Five new UTF-8 French templates (`email_verification`, `account_exists`, `email_change_verification`, `email_change_notice`, `password_changed`), text and HTML. The notice to the former address is rendered from the address frozen in the message, not from a temporary row; a message whose link was signed with a rotated master key fails as `key_rotated` instead of sending a dead link | A notice must reach the former address even after the change completes. |
| Signed-in orders | — | A signed-in order always uses the account email; the checkout shows it read-only | The confirmation and tracking reach the verified address. |
| Storefront origins | Configured origins | `GELYAN_STOREFRONT_ORIGINS` (comma-separated); when empty, the `base_url` of the active stores | Works out of the box; `scripts/dev.sh` allows both `127.0.0.1` and `localhost` on the storefront port. |
| Admin placement and rights | *Clients* under *Ventes*; masked for operators without the permission | *Clients* in the *Clients & contenu* group (Gelyan Admin README §4.1); `super_admin` and `admin` see full emails and may act, every other role sees masked emails and no action | The Admin README is the UX source of truth; P1.6 introduces finer permissions. |
| Admin trace | Logged with the actor | `tracing` target `gelyan::audit` with the admin id and display name, never the customer's email | `admin_audit_logs` arrives in P1.6. |
| Demo e-mails on disk | — | In demo mode only, `GELYAN_DEMO_MAIL_DIR` also writes each captured message (recipient, subject, text body) as a `0600` file; `scripts/dev.sh` sets it to `<state dir>/mail` | Testers and the E2E suite open the link the shop really sent; production never writes a message to disk. |
| Tracking audit | — | A successful tracking lookup logs `order opened with a tracking link` with the order id only (`gelyan::audit`) | Guest access leaves a trace that carries no link and no address. |

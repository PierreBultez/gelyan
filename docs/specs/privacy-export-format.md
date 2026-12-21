# Privacy export format — `gelyan.privacy-export` 2.6

Implementation reference for the P1.3c export (GDPR Art. 15 access and Art. 20 portability) defined
in [withdrawal-privacy-and-transactional-emails.md §3](withdrawal-privacy-and-transactional-emails.md).
The builder is `gelyan_core::privacy::export::build_document`.

## File

- One UTF-8 JSON document, `application/json`, served as an attachment named `mes-donnees.json`.
- Stored privately under `privacy/exports/<uuid>.json` in the media storage. The public `/media`
  route refuses the `privacy/` prefix like `accounting/`.
- The database reserves a private object key before the write and records the SHA-256 and size.
  A download checks the digest and confirms access again once the bytes have been read.
- It expires 24 hours after preparation. A correction to the scope invalidates earlier copies.
  The worker deletes expired, invalidated or abandoned objects before marking their rows deleted.
  A failed deletion records its error category and the next retry.
- Only the verified requester obtains it, through a signed single-purpose link sent to the reply
  address of the request. The token travels in the link's fragment and then in a POST body. The
  response is `Cache-Control: no-store` and `Referrer-Policy: no-referrer`.

## Top level

| Key | Presence | Content |
| --- | --- | --- |
| `format` | always | `"gelyan.privacy-export"` |
| `format_version` | always | `"2.6"`. Additive changes bump the minor version. Renames or removals bump the major version. |
| `generated_at` | always | RFC 3339 UTC timestamp. |
| `scope` | always | `access`, `portability` or `access_and_portability`, from the rights in the request. |
| `controller` | always | Merchant name, legal entity contact address and store name. |
| `request` | always | Request reference, rights and reception time. |
| `notice` | always | A French reminder that the file contains personal data. |
| `context` | access scopes | Art. 15(1)(a)–(h) and 15(2) information in French: purposes, legal bases, recipients, retention rules (including the store’s handled and unhandled contact message periods), rights (including the CNIL complaint), source and the absence of automated decision-making. |
| `access` | access scopes | Every linked record the request includes (see below). |
| `portability` | portability scopes | The data the person provided, in a reusable structure (see below). |

## `access`

Read by `privacy_subject_data(request_id)` in one short transaction, restricted to the records whose
decision is `included` after identity review. Another person sharing the reply address is never
included without a handler's decision.

- `accounts`: account profile and `addresses` (with default billing/shipping flags).
- `orders`: number, time, archive state and `retained_until`, contact and address snapshots, pickup
  point, shipping method, totals, statuses, accepted terms version, `items`, `payments` (method,
  status and amounts only), `shipments` (number, status, dates, address, tracking), `invoices` and
  `credit_memos` (number, date, buyer, total, `retained_until`).
- `orders[].coupon_code` and `orders[].applied_rules` (2.3, P1.4e): the code the person typed and,
  for each cart price rule applied, `sales_rule_id`, `label`, `coupon_code`, `discount_amount`,
  `shipping_discount_amount`, `total_discount_amount` and `amounts_tax_included`. Per-line shares
  keyed by internal line ids are left out. `carts[].coupon_code` (2.3) is the code on the basket.
- `orders[].items[].cart_reductions` (2.6, P1.4i): the announced reductions the person saw on that
  line, in the order they applied, each with `label`, `currency`, `reference_unit_price` (the
  30-day prior price of one unit), `discounted_quantity`, `discount_amount` and
  `resulting_line_amount`. Amounts are decimal strings. The list is empty for any other line. Rule,
  launch and market identifiers are left out: they are commercial evidence of the shop, not data
  about the person. The shop's evidence of reference prices holds no customer, cart or order
  identifier and no raw code, so it is neither exported nor erased.
- `withdrawals`: the original statement and the case status.
- `carts`: matched active and abandoned baskets with the subject's contact, addresses and lines.
- `documents`: individually approved invoices and credit memos with their own retention deadlines.
- `account_activity` (2.2, P1.4a): one entry per included account, with its address, creation
  time, `email_verified_at`, `last_login_at`, `password_changed_at`, `email_changed_at`, whether it
  is active, and its `open_sessions` (start, last activity, expiry and the device string sent by the
  browser). Session identifiers, token hashes and IP addresses are left out: they are security data
  of the shop and the IP is not kept as a record of the customer. These dates are observed by the
  shop, not provided by the person, so they are not part of `portability`.
- `contact_messages` (2.4, P1.4g): messages from the request’s store that match
  the verified reply address or the address of an included account: `name`, `email`, `subject`,
  free `order_reference`, `message`, `created_at` and `handled_at`. The order reference is never
  resolved to another person's order.
- `shipment_labels` (2.5, P1.4h): carrier labels of the included orders with `carrier`, `status`,
  `parcel_number`, `carrier_reference`, `format`, `created_at` and `voided_at`. The parcel number
  is listed even after a void removed its tracking row; storage keys and digests are not exported
  here (the digest is an integrity control, not personal data).
- `messages` (2.1; account messages since 2.2): transactional messages about the included records,
  including the account messages of an included account (verification, password reset, address
  change and the password and address-change notices, matched on their `customer_id`). Each has its kind, creation
  and handoff times, the service used (`SMTP` or `KulaMail`), the handoff state with its date
  (`state`, `state_at`) and the last delivery status reported by the provider. The latter is `null`
  when the provider reported nothing, which is always the case with SMTP. `simulated` is `true` when
  a test space reported that status without delivering anything.
  Provider identifiers, bounce details and internal decisions are left out.
- `receipt_handoffs` (2.1): withdrawal receipts handed over by another means, with the case, the
  channel and the actual date. The handler's free-text evidence is a case note and is left out.
- `request_submission`: the requester's name, reply address and order references from the filing.
- Delivery addresses and tracking data are projected only for the subject named on the shipment.
- Archived (restricted) orders are included when the person is entitled to them; the archive is
  never opened for anyone else.

## `portability`

A subset of `access` that keeps only data provided by the person: account identity fields and
addresses, order contact, addresses, pickup point, the typed `coupon_code` (2.3), item
`sku`/`name`/`qty_ordered`/`selected_options`, and the label parcel numbers (`shipment_labels`,
2.5) that identify the deliveries of the order.
Withdrawal statements kept as legal evidence are included in the access scope.

## Never exported

Password hashes, session and capability tokens, token hashes, idempotency keys, internal staff
notes, other people's data, provider payment identifiers and secrets, and storage keys.

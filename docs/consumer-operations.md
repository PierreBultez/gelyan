# Consumer operations for the French storefront

Use this checklist for the default active storefront before accepting a first order, after any seller or mail change and after restoring a backup. The [local rehearsal](manual-testing/sprint-p1-3d.md) uses synthetic buyers and loopback delivery.

## Publish the merchant's information

1. Apply migrations through 38 with the migrator, following [the upgrade steps](#upgrade-to-migration-29) on a shop already in service. Give the API its ordinary login and the separate privacy connection described in [development setup](development-setup.md). Configure the actual legal entity, registered address, SIREN, contact mailbox, timezone, channel and HTTPS store origin. Review the rendered pages with the merchant, including any publisher, host and privacy disclosures specific to the business. Replace all seed values. While terms and mediation are process-wide, live mode requires exactly one selling entity across active channels with active stores. Recheck this before enabling any new store.

   From P1.4g the seller fields are edited in **Admin › Configuration › Informations légales** (role `admin` or `super_admin`). Provisioning the selling row of `legal_entities` with the migrator is only an initial bootstrap or recovery path. Every change is logged with its author and changed field names, computed on the locked row. In live mode an incomplete edition is a draft: the public legal blocks keep the last complete record and the dashboard lists the missing fields; pre-production and demo apply the values directly. The live start-up guard checks the public row, not the draft. Compare the public fields in `/api/store/v1/bootstrap` with `/legal/mentions-legales` and `/legal/donnees-personnelles`.

   | Fields | Merchant check |
   | --- | --- |
   | `legal_name`, `legal_form`, `registration`, `siren`, `siret`, `vat_number`, `share_capital_display` | Enter the registered name, form, applicable register and town, nine-digit SIREN, matching 14-digit SIRET if supplied and VAT number unless exempt. Only `EI` and `Entrepreneur individuel` may omit capital. Include the currency in the capital text. |
   | `legal_address`, `public_phone`, `contact_email` | Supply `street_line1`, optional `street_line2`, `postcode`, `city` and a known `country_code` in the address object. Check the French country name, test the phone and send a controlled message. Seed names, demo identifiers and reserved email domains can block startup. Format checks cannot verify ownership or delivery. |
   | `publication_director`, `hosting_provider`, `hosting_address`, `hosting_phone` | Verify the publisher and full hosting contact with the provider. |
   | `dpo_contact`, `privacy_recipients`, `privacy_transfers` | Include the DPO if appointed. Name the actual teams and providers for payments, fulfilment, hosting, support and mail. Describe any transfers, safeguards and how to obtain a copy, or explicitly state none. Recheck when changing providers. Compare all three public case durations with `evidence_retention_policies`. Only durations are public. Check the email link beside the publisher details and test its destination. |

2. **Choose the terms source.** Set `GELYAN_MEDIATOR_NAME`, `GELYAN_MEDIATOR_CONTACT` (full postal address and contact channel on one line) and `GELYAN_MEDIATOR_URL` (absolute HTTPS, no credentials) in every mode; use the actual mediator competent for this business. Each field takes 1–512 UTF-8 bytes with no controls. The server validates the shape; the merchant must check competence and reachability. Then either:
   - **Deployment-managed (existing deployments):** set `GELYAN_TERMS_VERSION` (1–100 characters) and `GELYAN_TERMS_FILE` (a readable plain UTF-8 file) containing the merchant's delivery, return, warranty and complaint conditions. Start-up registers the immutable `contract_documents` row, records the merchant source and mediator, and syncs the active per-store reference and the CMS source. The reserved `demo-v2.0-fr` label is refused outside demo mode. The Admin screen is read-only and `POST /api/admin/v1/terms/publications` answers `409 terms_managed_by_deployment`; this remains true in pre-production. Removing the variable hands control to the Admin with the document that was actually served, not an older Admin edition.
   - **Admin-managed:** leave `GELYAN_TERMS_VERSION` unset. The live start-up guard requires a terms document on **every selling store** (not only the default; on upgrade it adopts the last deployment-registered document for stores that have none, never an Admin publication of another store), refuses the synthetic `demo-v2.0-fr` label (`demo_terms_not_valid_live`) and refuses a store whose frozen mediator differs from the configured one. On a cold database start closed with `GELYAN_PREPRODUCTION=true` and the mediator settings, publish the first version for each selling store from **Admin › Contenu › Conditions générales de vente**, then restart live. A demo database switched to live must first publish real terms. Publishing freezes a new `contract_documents` row and the matching CMS version in one transaction, records the source text and mediator, and replaces that store's active reference; the next request uses it, and other instances converge within the 30-second in-memory cache bound. A demo start never replaces those merchant bindings. A draft is never used at checkout; a shopper still on the previous version receives `terms_version_mismatch` and must reload. Orders keep the version they froze.
3. The server appends the mediation block to the text (deployment file or Admin text). The result must fit 500,000 UTF-8 bytes. Missing live values, unreadable content or reuse of a version with different text are refused. **Issue a new version even for a mediator-only change**; the live guard refuses a document whose frozen mediator differs from the configured one. On upgrade from P1.3c, first publish a new version to include this block. Purge any external reverse-proxy cache at cutover; contractual HTML and version responses are marked for revalidation. Compare `GET /api/store/v1/terms`, `/legal/cgv`, the footer and checkout. When a written complaint remains unresolved, send the customer the contact sheet from `/aide/contact` with the written response. Check it against the applicable terms and retain evidence of the response. See [L616-1](https://www.legifrance.gouv.fr/codes/article_lc/LEGIARTI000032224762) and [R616-1](https://www.legifrance.gouv.fr/codes/article_lc/LEGIARTI000032808378).
4. [Publish the legal pages, test the contact form and check indexing](#operate-the-legal-cms-and-contact-form) for each store.
5. Check the [official French notice](third-party-assets.md) from a physical product and checkout with a keyboard and a phone. At 375 px read the reflowing text before the illustration. The link focuses the text heading on the same page. This preserves the complete artwork while providing readable text at phone width (Commission guide §2.3). New goods orders freeze the transcript in contract information v3. Keep it visible even where withdrawal is excluded. Confirm an order containing goods delivers the colour PDF, accessible contract information, terms and withdrawal form. Each attachment resolves from the order's frozen version and digest. A missing or corrupt reference requires investigation of the original evidence. Never replace a past document with today's edition. No separate commercial label is asserted. Require evidence of a free producer guarantee covering the entire item for more than two years before considering such a label.

## Operate the legal CMS and contact form

Apply all migrations before serving traffic. Migration 36 reserves seven existing footer paths for each store. If a path is already owned by another resource, identify its owner, preserve its content and move it through the appropriate editor before retrying the migration. Keep the worker running for mail, retention and sitemap jobs.

### Check the contract for each store

1. List the active stores on active channels. For each one, record its store code, public origin and expected terms version. Choose the publication mode described above once for the deployment.
2. With deployment-managed terms, check the file and version together. Admin publication returns `409 terms_managed_by_deployment`. With Admin-managed terms, publish from **Contenu › Conditions générales de vente** for the selected store. Use plain text and a new label. The server supplies the mediation block. The demo label `demo-v2.0-fr` is reserved.
3. On upgrade, startup can fill an empty binding from the latest eligible deployment document. It skips demo documents and other stores’ Admin publications. A concurrent Admin publication takes precedence over this recovery. If no eligible document exists, keep checkout closed and publish for every missing store. For `terms_mediator_mismatch`, verify the mediator settings and issue a new version before reopening.
4. After restarting live, compare the following responses for **each** store. Replace `beta` with its code and use the public API origin. The first response’s `terms_version` must equal the second response’s `version`. Compare `text` with the contract shown at checkout for a cart from that store.

   - `GET /api/store/v1/bootstrap?store=beta`
   - `GET /api/store/v1/terms?store=beta`

5. Repeat after changing a single store in Admin. Allow up to 30 seconds for other API processes to refresh. Check that the other stores kept their versions and that a previous order still opens its original contract. If a shopper sees `terms_version_mismatch`, reload the checkout and let them review the new terms before accepting again.

### Publish a page or update seller details

- In **Configuration › Informations légales**, review the seller details used by the generated notices. In live mode an incomplete draft leaves the public record intact. Check the dashboard warning and complete the draft. Reload before editing if another administrator has worked on the record. The audit captures the actual change, but a stale save can overwrite a colleague’s changes.
- In **Contenu › Pages**, check the generated blocks for legal information, terms, privacy, cookies, delivery and returns, legal guarantee and contact. The guarantee is entirely generated. Terms use the dedicated editor above. The other five accept merchant content alongside the generated block.
- For a custom page, enter visible content, save the draft and preview it before publication. Reopening selects the current publication unless a newer draft exists or you select another version. Only the current body and latest draft load with the history. Copy an older version to a new draft to edit it. Terms cannot be copied this way.
- On `cms_publish_conflict`, preserve local edits, reload the current publication and compare before retrying. Check both URLs after a rename. A system page redirects even without merchant text. A published custom page redirects from its former path with HTTP 301. An unpublished custom page creates no redirect.

### Handle contact messages

1. Open `/aide/contact` and check the legal basis and required fields. Use a test address in demo. The form obtains a store-bound token from `GET /api/store/v1/contact-form-token`. Allow at least three seconds to complete it. If the token expires, retry with a fresh token.
2. A normal `202` from `POST /api/store/v1/contact-messages` acknowledges queuing. Verify the record in **Ventes › Messages** and the notification in the merchant mailbox or demo capture. The shopper’s address is in `Reply-To`. The form sends no automatic email to the shopper. A filled honeypot silently skips storage and delivery. A `429` indicates a rolling hourly limit of five messages per IP or three per email address.
3. The order link appears only when the reference matches an order in this store with the same sender address. Without customer-data permission, addresses are masked. Mark the message handled after processing. Repeating this action preserves the first handling date.
4. In **Configuration › Boutiques & canaux › Pages légales, contact et robots.txt**, check both retention settings. Housekeeping deletes handled messages by default 365 days after handling and unhandled messages 548 days after receipt. The database clock determines the cutoffs. The [privacy export](specs/privacy-export-format.md) includes the applicable retention periods. Authorised erasure is journalled and scoped to the request’s store and verified reply address or included accounts.

### Verify indexing after publication

Check the public host and effective port of each store. In the same settings panel, enter one `Allow:` or `Disallow:` directive per line. Reserved private prefixes and wildcard patterns are refused in `Allow:` rules.

| Check | Expected result |
| --- | --- |
| `/robots.txt` | Fixed exclusions, accepted merchant rules and a sitemap URL for this host. |
| `/sitemap.xml` | A sitemap index. Follow one child URL at the root, such as `/sitemap-<run>-1.xml`. `/sitemaps/…` is private. HEAD returns metadata only. GET streams XML. |
| Child contents | Home, active categories, eligible products and public indexable pages. Check public prices and promotion boundaries for product dates, and the store’s active publication for the terms date. Drafts, noindex pages, search and filtered URLs stay out. |
| Demo | `User-agent: *` and an empty `Disallow:`, no sitemap, `noindex` on every page and `X-Robots-Tag: noindex` on every answer. |

The `cms.sitemap_build` job runs daily and after imports or publication. Changes within 15 minutes can schedule a delayed run. Check `sitemap_runs` for the store before investigating a missing update. Each child holds up to 45,000 URLs and 50 MiB. The worker replaces the index last, keeps old children for one hour and preserves the previous index if a build fails.

See the [local rehearsal and review regression tests](manual-testing/sprint-p1-4g.md) and [publication and indexing specification](specs/legal-cms-sitemap-and-contact.md).

## Upgrade to migration 29

The former server and the new one share the `default` queue. A former worker would claim the new follow-up jobs without knowing them, and it cannot send through KulaMail. Never run both.

This historical upgrade procedure applies to databases still at migration 28. Check the starting version first.

   ```bash
   psql "$MIGRATOR_DATABASE_URL" -Atc "SELECT max(version) FROM public._sqlx_migrations_core"
   ```

   Expect `20260101000028`. A rehearsal database that already ran an earlier draft of migration 29 follows [its own case](#rehearsal-database-already-at-a-draft-of-migration-29).

1. Close every entry: the storefront, the Admin, the public API and the payment and mail callbacks. Keep them closed until step 5.
2. Stop every former server and worker. Let each finish its current job: a message interrupted during its handoff becomes uncertain and waits for a decision. Check that nothing is still claimed and that no application session remains.

   ```bash
   psql "$MIGRATOR_DATABASE_URL" -Atc "SELECT (SELECT count(*) FROM async_jobs WHERE status='processing'), (SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND usename IN ('gelyan_app','gelyan_privacy'))"
   ```

   Expect `0|0`. A job left in `processing` by a process that was killed is claimed again by the new worker once its lease expires.
   Only now back up the database and the private media together, with the [erasure journal](development-setup.md#restore-privacy-erasure-after-a-backup). Nothing can change any more, so this backup is complete. Note its time.
3. Run the migrations. Migration 29 is one transaction: after an interruption or an error nothing of it is applied, and it can be run again. A lock wait means that a session is still open.
4. Deploy the new server everywhere, then start it. Queued SMTP messages keep their route and attempts: the worker sends them as soon as it starts.
5. Check the Admin and the queue, then open the entries again. Connect KulaMail afterwards.

**Going back.** Restoring the backup erases everything recorded since: orders, payments, invoices, withdrawals and personal data requests.

| Situation | What to do |
| --- | --- |
| The new server never started | Restore the backup of step 2 and start the former server. Nothing was lost. |
| The new server started, entries still closed | It may already have sent queued messages or executed refunds. Restore only if the database shows no write and the relay and the payment provider show no operation since the backup. Otherwise use the next row. |
| Entries were opened, even for a moment | Do not restore to go back. Keep the new server, select SMTP if KulaMail is at fault and fix the problem forward. |
| The database itself is lost or damaged | Follow the [production restore steps](#restore-or-copy-a-database). They include the comparison with the payment provider, the relays and KulaMail. |

Never start the former server on a database that worked on migration 29: it ignores the new jobs and states.

### Rehearsal database already at a draft of migration 29

Migration 29 changed while its pull request was open. `sqlx` then refuses to migrate, with `migration 20260101000029 was previously applied but has been modified`. This cannot happen to a shop that only ran published versions.

- The database is disposable: rebuild it, for instance with `npm run dev -- --fresh`.
- Its content matters: restore its backup taken at migration 28, then run the migrations.

Never edit the recorded checksum. The tables would keep the structure of the draft, and the server would fail later.

## Customer accounts and order tracking (P1.4a)

Migration 30 adds customer accounts. Before upgrading, follow the same closed-entry routine as for migration 29 (no former server or worker running). The migration repairs data first: when a customer has several default addresses of one kind or several active carts in one store, it keeps the most recent and clears the others, then adds the unique indexes. Every existing customer record that is not anonymised is marked as verified **at its creation date**, whether or not it ever ordered (an operator created or imported it before P1.4a, so nobody could confirm it). This is an administrative takeover, not a proof that the customer confirmed the address: the Admin shows that creation date as the confirmation date. If an imported record may carry a wrong address, deactivate it or ask the customer to use « Mot de passe oublié », which proves the mailbox.

1. Set `GELYAN_STOREFRONT_ORIGINS` to the public storefront origin(s), for example `https://boutique.example.fr`. Without it, the `base_url` of the active stores is used. A request from any other origin gets `403 origin_not_allowed`.
2. Serve the storefront over HTTPS. The customer session cookie is `__Host-gelyan_customer`, which browsers accept only over HTTPS (or on `localhost` / `127.0.0.1` during development).
3. Account emails go through the configured mail transport like other transactional emails. In demo mode they are captured and never sent; with `GELYAN_DEMO_MAIL_DIR` (set by `scripts/dev.sh`) a demo server also writes each one as a text file, so the links can be opened locally. The variable is ignored outside demo mode.
4. Account links (verification, reset, email change, tracking) are signed with a key derived from `GELYAN_MASTER_KEY`. Rotating the master key invalidates every link already sent, and a queued account message signed with the former key shows « Lien émis avec une ancienne clé maître » in the Admin mail queue instead of sending a dead link. After a rotation, tell customers to ask for a new link (« Mot de passe oublié », « Recevoir un lien de suivi »); guests keep access through the new-link form.

**Helping a customer.** In *Clients & contenu › Clients*, an administrator can send a password-reset link to the registered address (confirmed accounts), resend the verification link (unconfirmed accounts), close every session, and deactivate or reactivate the account. During the 72 hours after an email change a reset sends nothing, and the Admin shows until when. The customer's orders show 50 per page. Each action asks for confirmation and is written to the server log with the administrator's name. Nobody can read or set a customer's password. To delete an account, file a privacy erasure request: invoices stay archived for the legal period.

**A customer cannot sign in.** After 5 wrong passwords the next attempts wait 2 minutes, then 4, 8… up to 1 hour; after 25 failures in 24 hours sign-in is refused until the window ends. There is no manual unlock: the delay protects the customer. The reset link remains available, except during the 72 hours after an email change.

**A guest lost their tracking link.** They can ask for a new one on `/suivi-commande` with the order number and the order's email address. The new link goes to that address and replaces the old one. Links expire 180 days after the order is settled; a new link keeps that end date, and after it nothing is sent. Erasure or archiving revokes them at once.

## Select and rehearse the withdrawal destination

| Deployment | Settings and release check |
| --- | --- |
| Native B2C | Leave `GELYAN_WITHDRAWAL_URL` unset. Enable the worker and set the store's sender, public link origin and SMTP profile, or an [active KulaMail connection](#connect-kulamail), in **Configuration → E-mails** (`/admin/settings/mail`). Use TLS or STARTTLS and a coherent credential pair. Plaintext is reserved for literal loopback tests. Check `native_withdrawal=true` on `/api/store/v1/bootstrap` and follow **Renoncer au contrat ici** from the footer. File a synthetic guest case through both steps. Verify a durable copy reaches a controlled mailbox before opening. |
| External | Set `GELYAN_WITHDRAWAL_URL` to the merchant's working HTTPS function. A malformed URL aborts startup in any mode. A valid URL has priority, including in demo. Check the actual guest form, confirmation, durable receipt, monitoring and availability on that service. The native endpoint is disabled. Keep the local worker and delivery configured for orders and privacy. |
| Closed staging | Set `GELYAN_PREPRODUCTION=true` outside demo. Keep this instance private. The public bootstrap omits the active terms version and the order endpoint returns `409 checkout_closed` before creating an order. Configure mail here before enabling sales. An unready native function stays unannounced. With working settings, rehearse filing, then restart without the staging flag and check the live prerequisites. |
| Demo | `GELYAN_DEMO_MODE=true` forces synthetic `demo-v2.0-fr` terms, a fictional mediator and in-process capture. The Ministry link is informational. Leave the external override unset to test native filing. **Simulation** records handoff without sending or storing the rendered mail. Never enter real buyer details. |

The old `GELYAN_ALLOW_UNIMPLEMENTED_WITHDRAWAL` flag logs a warning and has no effect. Remove it from deployment settings. Live native startup checks filing and outbox permissions, the default store and origin, worker and scoped delivery settings. With KulaMail it requires a stored, tested and active connection. This check opens no SMTP connection and calls no provider. Use a supervised worker and monitor the public function independently. If a form cannot commit, offer the merchant's alternative contact channel, restore service or switch to a tested external function and verify the link. A database failure cannot produce valid proof of receipt.

## Connect KulaMail

Optional. SMTP remains the default and needs no KulaMail account. The merchant owns the KulaMail account, its subscription, its DNS records and its keys.

1. **Prepare the space.** Create one production space per legal entity and verify the sending domain. Accept the [processing agreement](https://kulamail.com/legal/dpa), review the [subprocessors](https://kulamail.com/legal/subprocessors) and update the privacy notice: the provider states it keeps transactional content for 30 days.
2. **Add the connection** under **Configuration → E-mails → Connexion KulaMail**, as Admin or super-admin. Paste a key limited to sending and to that space. Gelyan checks the space and its mode before saving. Keys are never shown again.
3. **Choose how to follow deliveries.** With the optional full-access key, Gelyan shows the domain state, creates or repairs the webhook and looks up silent messages. Without it, create the webhook in KulaMail with the displayed address and the transactional events, then store its secret. The address must reach `/api/webhooks/v1/kulamail/` on the API over HTTPS, with the body and the `Mailler-Signature` header untouched.
4. **Test.** Save the store's sender, enter a mailbox you control and send the synthetic message. It leaves for real from a production space. **Envoi accepté par KulaMail** proves the key and domain. **Reçu pour le dernier test** proves the signed callback. Check both. To change the sender later, enter the new address in **Nouvel expéditeur à tester**, send the test, then save it: the former address keeps working meanwhile.
5. **Activate**. One connection is active per legal entity: activating another retires the current one for good, and using that space again means adding it again with its keys. Then select KulaMail as the transport and save. The save is refused while a concerned store has no active connection or its sender was not tested. The latest test of that address with the key in use must be accepted. Restart the server if the native withdrawal function was not yet announced.

Messages already queued for SMTP and never attempted leave through the selected transport. A message whose SMTP handoff is uncertain stays on hold until an operator decides.

| Task | What to do |
| --- | --- |
| Rotate the send key | Store the new key. The previous one keeps sending until every store that uses KulaMail passed a test with the new one. Then revoke the old key in KulaMail. |
| Rotate the webhook secret | Replace it in KulaMail, then in Gelyan. Callbacks signed with the other value are refused in the meantime, and KulaMail retries them for about 33 hours. |
| Webhook disabled by KulaMail | It stops after repeated failures. Restore the public route, then use **Réparer le webhook** or enable it in KulaMail. The repair replaces the endpoint and its secret. After a change of public address, Gelyan asks before removing the former one: check in KulaMail which address it is. |
| Quota exhausted | Messages stop in **Échec d’envoi**. Raise the limit in KulaMail, then retry them from the queue. |
| Return to SMTP | Select SMTP and save, then retire the connection. Resolve open requests first. Gelyan deletes the stored keys 30 days after retirement. Revoke them in KulaMail too, after removing the webhook as described below. |
| Connection retired or replaced | Its webhook stays at KulaMail, uses one of the space's endpoints and is refused once its secret is erased. Wait until its messages have a final outcome. In KulaMail, list the endpoints of that space. The one to keep is the address displayed under **Adresse du webhook** for the active connection: compare the whole path, because only its last part differs. Delete the other Gelyan address, then send a test and check **Reçu pour le dernier test**. Never delete an endpoint whose path you do not recognise. |
| Copy or restore of the database | Follow [Restore or copy a database](#restore-or-copy-a-database) before any Gelyan process opens it. |
| Test space | It never delivers to customers. It can be activated only under `GELYAN_PREPRODUCTION=true`. A shop open to customers refuses to select it or to send through it, and reports it at startup. |
| A control test is refused | The store in service keeps sending and restarts, with an alert in the log. Fix the domain or the account, then send the test again. Until then the transport and sender cannot be changed to an unproved value. |
| Personal data request | The export lists messages and their delivery status. Erasure stops replays and lookups in Gelyan. It does not reach KulaMail: follow [Erasure at the mail provider](#erasure-at-the-mail-provider). |

### Erasure at the mail provider

KulaMail processes these messages for the merchant. An expiry date does not replace the merchant's instruction. [Article 19 GDPR](https://www.cnil.fr/fr/reglement-europeen-protection-donnees/chapitre3) asks for a notification to each recipient unless this is impossible or takes a disproportionate effort.

1. Open the case and attach the person's orders and withdrawals. **Références chez KulaMail** then lists every request made for them and for the case itself: the message, its date, the space and the provider identifier. An identifier that was never received is replaced by the tracking tag `gelyan_delivery`, which KulaMail can search. Copy the list before you close the case, then read it again after the last message of the case. These lines go when the messages are purged, 400 days after their creation.
2. Send KulaMail an erasure instruction through the contact of the [processing agreement](https://kulamail.com/legal/dpa), with that list. A message linked to neither the case nor an included record, such as a password reset, is not in it: give the address and the period for those.
3. Ask for an answer on each kind of data, because their retention differs.

   | Data | What to establish |
   | --- | --- |
   | Content and attachments | The provider states 30 days for transactional content. Ask for an earlier erasure or a confirmation of the date. |
   | Sending and event metadata | Address, subject, dates and outcome. The 30 days are not stated for them: ask for their retention and their erasure. |
   | Suppression entry | Kept after a permanent rejection or a complaint, to stop further sending. If it must stay, record its purpose, its basis and who decided. |

4. Record the instruction under **Consigner le suivi d’un destinataire**, with its date and reference. Record the answer, or the reason for an exception, as a second entry. An expected expiry alone is not an answer.
5. Set a reminder in your own follow-up tool and ask again without an answer. Tell the person about these recipients if they ask. If part of the data is kept, state what, why and until when in the reply.

### Restore or copy a database

A database contains queued messages, refunds, encrypted credentials and the callback address. Closing checkout does not stop the worker. Decide first which case applies.

**Copy for a rehearsal or an investigation.** It must reach nobody.

1. Restore it on a host without outbound network access. Do not start Gelyan.
2. Give the copy its own name and its own `GELYAN_MASTER_KEY`. Set no Stripe key.
3. Cut it off. The script deletes every stored credential, queued job and delivery address, stops unsent messages, renews the callback addresses and selects local capture. It refuses another database name and a database in use.

   ```bash
   psql "$COPY_MIGRATOR_URL" -v copy=gelyan_copy -f scripts/isolate-database-copy.sql
   ```

4. Start Gelyan with `GELYAN_PREPRODUCTION=true`, then check that the queue shows no message waiting and that the KulaMail section lists no open connection.
5. Keep access restricted: accounts, orders and addresses are still there. Never select SMTP or KulaMail on a copy. Rehearse a provider on a fresh database with synthetic data.

**Restore of production.** The shop must resume without repeating what left after the backup.

1. Keep every server stopped and traffic closed. Restore the database and the private media, then [replay the erasure journal](development-setup.md#restore-privacy-erasure-after-a-backup). The replay also deletes restored label PDFs and orphan keys of every restricted order; a storage failure stops the replay, so fix the volume and replay again before reopening.
2. Hold the messages that the backup considered unsent, the invoices not rendered yet, the pending refunds **and the carrier label jobs**. It prints five counts, then the privacy cases concerned.

   ```bash
   psql "$MIGRATOR_DATABASE_URL" -f scripts/hold-restored-mail.sql
   ```

3. Start the server and open **Ventes → E-mails → À traiter**. For each held message, search the recipient and the date in KulaMail or in the relay log. If it left, close the alert, or record the handoff in the case for a withdrawal receipt. An invoice rendered after the restore joins the same list. Retry a message only if it never left: the restored database no longer knows the former request, so KulaMail cannot recognise a repetition. A message that SMTP may have taken asks for an explicit decision before it can leave through KulaMail.
4. Give the listed case references to the authorised privacy handler. These messages never appear in **Ventes → E-mails**. In each case, after the same search in KulaMail or in the relay log:

   | Held message | Action in the case |
   | --- | --- |
   | `privacy_verification` | **Renvoyer le lien de confirmation**. The former link stops working. |
   | `privacy_export_ready` | **Préparer l’export** again when its 24 hours are over, otherwise **Renvoyer ce message**. |
   | `privacy_response`, extension notice | The original deadline applies. **Renvoyer ce message** if it never left, or inform the person another way and use **Consigner la remise de l’avis** with the real date. |
   | `privacy_response`, closing answer | **Renvoyer ce message** if it never left. |

   To print the list again:

   ```bash
   psql "$MIGRATOR_DATABASE_URL" -c "SELECT payload->>'privacy_request_id' AS privacy_case, template_id, created_at FROM email_outbox WHERE failure_code = 'restored_from_backup' AND template_id LIKE 'privacy\_%' ORDER BY created_at"
   ```

5. Compare payments and refunds made since the backup with the payment provider before reopening. Held refunds wait in a queue that no worker reads:

   ```bash
   psql "$MIGRATOR_DATABASE_URL" -c "SELECT id, job_type, payload->>'payment_refund_id' AS refund FROM async_jobs WHERE queue = 'restored' AND job_type IN ('payment.execute_refund', 'stripe.execute_refund')"
   ```

   If Stripe already shows the refund (its metadata carries `payment_refund_id`), resend its `refund.created` or `refund.updated` event from Stripe and check that the Admin shows it as settled. Never release it before. If Stripe has no such refund, release that one job by its id:

   ```bash
   psql "$MIGRATOR_DATABASE_URL" -v job=<id> <<< "UPDATE async_jobs SET queue = 'default', run_at = now() WHERE id = :'job' AND queue = 'restored' AND job_type IN ('payment.execute_refund', 'stripe.execute_refund') RETURNING id, job_type"
   ```

   **Held carrier-label jobs.** Stop the server started in step 3 and any separate workers before releasing any label job. The server runs the worker by default. Keep traffic closed. If R5e has not been completed in P1.7, keep label credentials unset and leave every label job in `restored`.

   The restore script moves every pending or processing `shipping.create_label` job to `restored` and counts them. A parcel may already have been created after the backup; releasing blindly could create a second parcel. Keep real label credentials **unset** while you reconcile, and never release a label job with the refund command above:

   ```bash
   psql "$MIGRATOR_DATABASE_URL" -c "SELECT j.id, j.payload->>'label_id' AS label_id, l.carrier_code, l.carrier_reference, l.status, l.parcel_number FROM async_jobs j LEFT JOIN shipment_labels l ON l.id = (j.payload->>'label_id')::uuid WHERE j.queue = 'restored' AND j.job_type = 'shipping.create_label'"
   ```

   Search each `carrier_reference` on the carrier portal. If a parcel exists, **do not release it**: keep real label credentials disabled until the carrier cancellation or a traced manual correction is completed. Only after P1.7 approval and reconciliation of all affected references, release jobs for which no parcel exists. Restore the label credentials in the startup configuration first. With all Gelyan processes still stopped, run the following command separately for each approved job.

   ```bash
   psql "$MIGRATOR_DATABASE_URL" -v job=<id> <<< "UPDATE async_jobs SET queue = 'default', run_at = now() WHERE id = :'job' AND queue = 'restored' AND job_type = 'shipping.create_label' RETURNING id, job_type"
   ```

   Only start (or restart) the worker after all released label jobs have their credentials in place and all unreconciled label jobs remain in `restored`. The refund command and the label command are deliberately separate: each one returns zero rows when given the other family's id. A label job restored with an open attempt is never called again automatically; the maintenance sweep marks it uncertain.

6. Send a test and check the signed callback, then reopen.

## Recover delayed acknowledgments

1. Monitor **Ventes → Rétractations** and **Ventes → E-mails** (`/admin/mail`, Admin or super-admin). Forward `gelyan::alert` to the on-call operator. A transient receipt failure emits `priority withdrawal receipt delayed` immediately and repeats only on attempts 7, 31 and 55. The dedicated indicator counts outstanding priority receipts and uses their creation time, including during backoff and manual review. The queue is degraded for a decision, a recent transport failure or a five-minute overdue job. Fifteen minutes overdue or three recent failures in one hour indicate an outage.
2. **Leave intake running during a relay outage.** A successful submission commits the original declaration, database time, frozen receipt and priority-1 delivery together. Check the worker, queue age, sender, host, TLS, credentials and provider response. Restore the original relay. Pending receipts retry automatically for up to 80 attempts. The default backoff starts at 30 seconds and caps at one hour, allowing over 72 hours of transient failures. Check custom settings separately. Migration 27 extends active budgets. Review already failed and uncertain messages manually after the upgrade. Check that the oldest pending receipt clears and compare the case, original filing time, content, Message-ID and later handoff time. Keep buyer data out of incident logs.
3. For a permanent failure or exhausted budget, correct the cause and use the queue retry on the existing intent. For an uncertain handoff, reconcile the Message-ID with the relay first. A retry can duplicate a delivered message. Approve a relay change only after checking the original handoff. Escalate undeliverable addresses to a case handler for verified, documented durable follow-up. Never recreate the declaration or move its filing time. Respect recipient erasure and expired evidence.
4. **With KulaMail, acceptance is not delivery.** A withdrawal receipt still queued after 15 minutes, or without a proved outcome one hour after acceptance, joins **À traiter**. A refusal learned after an alert was closed opens it again. The log repeats `priority withdrawal receipts need operator attention` every hour with a count, and a refusal logs `KulaMail reported a refused, blocked or unwanted transactional email` at once. Open the message and follow its timeline.

   | State | Decision |
   | --- | --- |
   | **À vérifier** | Use **Vérifier auprès de KulaMail**, or search the message in KulaMail. Close the alert if it was sent. Request a new sending only after confirming that KulaMail never received it. If the message changes while you decide, Gelyan shows its new state and asks again. |
   | **Envoi bloqué** | The address already bounced for good and KulaMail never removes that block. No retry is offered. Hand the original receipt over another way. |
   | **Rejeté par la messagerie** (permanent) | No retry is offered. Hand the original receipt over another way. |
   | **Accepté par KulaMail**, silent | Check the webhook, then KulaMail. A delivery confirmation says that the recipient's server accepted the message, never that it was read. |

5. For another durable handoff, open the case, copy **Texte de l’accusé d’origine** and send it without changing it. Record the channel, the real date and time and the evidence under **Consigner une remise par un autre moyen**. The filing time never changes.

## Review deadlines and privacy holds

- Review even partial, unmatched or apparently late cases. Verify delivery, exclusions and evidence against the purchased variant. Track declaration, return and reimbursement separately using the [case rules and exceptions](specs/withdrawal-privacy-and-transactional-emails.md#eligibility-belongs-in-case-review). Generally allow 14 days from receipt of the last good in a split order, excluding the triggering day and applying local non-working-day extensions. Check missing information, services and regular supply separately. Goods normally go back within 14 days of notice. Reimbursement generally falls due within 14 days of notification. Unless collecting, check the earlier of return receipt and proof of dispatch before withholding repayment. Reconcile prior refunds, standard shipping and attributable partial amounts.
- Route privacy cases to the authorised handler. Verify identity and the reply channel separately. Respond within one month or notify a justified extension within that first month. An extension only counts once the person was told: if the notice is refused, blocked or uncertain, the case shows the original deadline again until a handler records how the person was informed before that deadline. Verification lasts 30 minutes and a private export lasts 24 hours. An erasure requested with a copy waits until the copy was downloaded or its message handed over: accepted by the relay with SMTP, delivered to the recipient server with KulaMail. If the reply address does not work, ask the person for another one, verify it, file a new request with it and close the first one as refused, with that reason. Prepare authorised access before simultaneous erasure. Follow [P1.3c operations](manual-testing/sprint-p1-3c.md) for shared addresses, restricted access, recipient follow-up and exports.
- Record a justified finite evidence policy for withdrawal and privacy files (30–3650 days). Review each hold by record, purpose, supporting claim and expiry. Release it when the reason ends. A hold delays disposal and grants no general access. Check separately any temporary access exception for unfinished delivery, payment, refund, sealing or dispute. Keep immediately erasable accounts, carts and addresses out of the archive.
- Distinguish the address copy used for delivery from the underlying case. The outbox purge removes the copy 30 days after acceptance or 90 days after the last update for unsent mail. For privacy messages the deadlines are one day after acceptance and seven days after the last update for failed or uncertain delivery. Order anonymisation or restricted archive access can cause earlier erasure. Compare the public notice with `purge_email_outbox()` when these rules change.
- Review due cases, failed media disposal and the privacy worker. Accounting documents follow their own SQL retention floor from fiscal year-end, extended where required for deferred delivery. The worker rechecks holds and deadlines under lock. Migration 24 restores recovery of missed Factur-X purge jobs after the one-hour cooldown. Check deletion of private files separately from database anonymisation. After a restore, keep traffic closed through [journal replay and file verification](development-setup.md#restore-privacy-erasure-after-a-backup).

## Enable optional measurement

Default deployments use essential storage only. Closing the information banner grants nothing. To enable a purpose, provide a same-origin collection endpoint and configure the Node SSR process. Each prefix below requires `_VERSION` (1–48 ASCII letters, digits, underscores, dots or hyphens), `_OPERATOR`, `_RECIPIENTS`, `_RETENTION`, `_TRANSFERS` and `_POLICY` (absolute HTTPS URL without credentials). Supply plain public text of up to 512 characters per disclosure. A version without complete disclosures stops SSR startup. Change the version for every change in purpose, operator, recipients, policy or implementation. Restart Node, invalidate cached HTML and inspect the banner and `/legal/cookies` before opening.

| Prefix | Collector | Eligible pages |
| --- | --- | --- |
| `GELYAN_TRACKER_AUDIENCE` | `POST /trackers/audience/view` | Home, categories and products |
| `GELYAN_TRACKER_CATALOG` | `POST /trackers/catalog/view` | Products |

Route only those POSTs to the collector. Keep `/trackers/<purpose>/worker.js` on Gelyan SSR. The fixed worker receives only `view`, sends no credentials or referrer and rejects redirects. Forbid custom scripts, persistence, `Set-Cookie`, third-party imports and autonomous requests. Keep checkout, withdrawal and privacy pages free of measurement. The test collector stays on loopback. No analytics vendor ships with the storefront.

A browser remembers each acceptance or refusal in `gelyan_choice_<purpose>` for 183 days. On withdrawal, the storefront terminates that worker and clears its `kp_<purpose>` cookie, local marker, named cache and IndexedDB database. The refusal remains. A changed or expired decision requires a fresh choice. Use **Gérer mes cookies** and inspect network traffic before selection, after refusal, after an individual opt-in and after withdrawal, including reload and other tabs. Check provider-side requests separately for data already sent. See the [CNIL FAQ](https://www.cnil.fr/fr/cookies-et-autres-traceurs/regles/cookies/FAQ).

## Verify price announcements

Check the price-bearing SKU, channel, currency, tax basis and public quantity-one price against the [effective timeline](specs/vat-and-rounding.md#6-30-day-lowest-reference-price-eu-omnibus-directive-20192161--art-l112-1-1). The window covers 30 local calendar days before the first genuine contiguous markdown. A gap or increase starts a new campaign. Keep started intervals and the audit history. Compare the card, product page and each selected variant. A prior lower price or absent proof leaves the current price alone. A starting price cannot borrow a different variant's reduction. When two eligible variants tie at the minimum, only the selected variant can show a badge. Check for a temporary lower price during the campaign as well.

Migration 25 starts publication evidence at upgrade for already active SKUs. Unknown historical periods cannot justify a badge. Expect some discounts to disappear until the store has recorded public pricing. Do not backdate the journal. Drafts, archived periods, disabled product assignments and periods with an unpublished parent contribute no price evidence.

Migration 28 also checks the channel and its stores. An inactive channel or the closure of its last active store stops publication. Reactivation starts a new period. Closing one of two active stores leaves the shared price public. Moving a store checks both channels. The upgrade closes any still-open periods on currently closed channels at cutover. It cannot date earlier closures, so verify older promotions against deployment records before announcing a comparison.

Under **Catalogue → Produits → Conformité**, flag goods threatened with rapid deterioration, including at the parent level if appropriate. [L112-1-1 I, last paragraph](https://www.legifrance.gouv.fr/codes/article_lc/LEGIARTI000044549592) exempts these goods. Gelyan chooses to suppress the announcement. Migration and writes translate the legacy French withdrawal reason into the dedicated flag. Review that flag explicitly when correcting a classification. Review withdrawal eligibility separately. Do not treat competitors' prices, group or volume prices as earlier public prices.

---

## Pick-up point delivery and Mondial Relay (P1.4b)

### 1. Enable and configure Mondial Relay per channel

1. Apply all migrations. Pickup points require migration `31` (`20260101000031_p1_4b_pickup_points.sql`).
2. In Gelyan Admin, open **Paramètres → Livraison**, select the target **Canal** scope, and locate the **Mondial Relay — Point Relais** section.
3. Enter your **Code enseigne** (8 alphanumeric characters) and **Clé privée** API1 credentials. Both are encrypted with `GELYAN_MASTER_KEY` and stored as write-only secrets — they are never returned by the Admin API or printed in logs.
4. Enable **Activer Mondial Relay**, verify **Point Relais (24R)** is enabled (leave **Point Relais XL (24L)** disabled unless your Mondial Relay contract explicitly covers 24L), choose allowed destination countries (`FR` by default; `BE` and `LU` optional), review weight bands (`weight_bands`, following the channel tax mode) and optional free-shipping threshold, and click **Enregistrer**. The maximum weights can only lower the carrier limits: up to 25 kg for Point Relais (24R) and up to 30 kg for Point Relais XL (24L, own setting, 30 kg by default). The enseigne code is exactly 8 characters (2 letters or digits, then 6 letters, digits or spaces). Removing a country or disabling a mode takes effect at the next search, even for searches cached in the last 15 minutes.
5. Click **Tester la connexion** (`super_admin` / configuration writers only): Gelyan runs a synthetic search with zero customer data and reports whether credentials and API1 connectivity succeed. The search uses the **first enabled country** of the channel with a fixed postcode: `75001` (France), `1000` (Belgium) or `1111` (Luxembourg). With the local mock, `GET /__state` shows this call as the last `search` entry. Until valid credentials are stored, Mondial Relay stays inactive at checkout instead of failing during shopping.

### 2. Handling « Point non revérifié » orders

Before creating an order, Gelyan re-checks the chosen pick-up point against Mondial Relay outside the SQL transaction. If Mondial Relay times out, returns 5xx, 408, 429 or `STAT 99` while the shopper's selection snapshot is less than 24 hours old, the order still completes so sales are not blocked by a transient carrier outage, and `checked_at` is stored as `null`; the service log records `pickup point re-verification unavailable; outage tolerance applied` (no point, address or customer data). This tolerance never applies to an explicit refusal (unknown point, account or parameter error, HTTP 4xx) nor to a cart heavier than the weight Mondial Relay last accepted for that point: those orders are refused and the shopper picks another point.

- In Admin (**Commandes → Détail** and **Expéditions**), such orders carry the **Point non revérifié** warning badge alongside the frozen point address and selection timestamp (`fr-FR`).
- Before dispatching the parcel, verify on the Mondial Relay merchant portal that the copied `point_id` is still open and able to receive the parcel weight; if the point has closed permanently, contact the buyer to agree on a replacement point.

### 3. Creating labels

From P1.4h, generate the Mondial Relay label directly from the order's shipment: see [Carrier labels (P1.4h)](#carrier-labels-p14h). The manual portal procedure remains available if you do not configure API2 credentials: copy the frozen `point_id` from the order, create the label on the Mondial Relay portal, then create the shipment in the Admin with the parcel number.

## Chronopost Pickup (P1.4c)

Not yet checked against the real Chronopost service. Run the [live check](manual-testing/sprint-p1-4c.md#live-check-with-the-real-service-r4) with your account before you offer it to customers.

### 1. Open the account and find the product code

1. Sign a Chronopost contract that includes Pickup delivery (Chrono Relais).
2. Ask Chronopost for web-service access. You receive an 8-digit account number and a 6-digit password.
3. Ask your Chronopost contact for the **product code** of Pickup delivery in your contract. It depends on the contract, so Gelyan suggests no value.

### 2. Configure and test

1. In **Paramètres → Livraison**, choose the **Canal** scope and open the **Chronopost** section.
2. Enter the account number, the password and the product code. The first two are encrypted with `GELYAN_MASTER_KEY` and never shown again.
3. Review the weight bands in their table: one row per country and weight limit (two rows with the same country and limit are refused). The defaults are examples: replace them with your prices. The limit is 20 kg per parcel, mainland France and Corsica only. Chronopost may charge a supplement for Corsica: Gelyan does not add it, so include it in your prices. Prices follow the channel's tax mode.
4. Enable the module and save, then click **Tester la connexion**. It searches for points around `75001` and sends no customer data.

| Message | What to do |
| --- | --- |
| Recherche de test acceptée | Nothing. The method is offered at checkout. |
| Aucun point relais renvoyé | Ask Chronopost whether your contract covers Pickup points. |
| Identifiants refusés | Check the account number and password with Chronopost. |
| Code produit refusé | Ask Chronopost for the Pickup code of your contract. |
| Recherche impossible sans compte | Enter your account. |
| Requête refusée (code n) | Give this number to Chronopost. Their documentation does not list it. |
| Service indisponible | Try again later. Checkout keeps the other modes. |

If the badge shows **Indisponible** with « Impossible de lire la configuration du transporteur », a stored password or account number can no longer be decrypted, usually after a change of `GELYAN_MASTER_KEY`. Only Chronopost leaves the checkout. Type both values again and save.

At the **Global** scope, the status and the test concern the first channel and its first store, named under the badge. Choose a channel or a store to check another one.

When Chronopost refuses the account or the product, the method leaves the checkout for one hour, or until a test succeeds or you save other values. If it refuses the test search for an unknown reason, the method leaves for ten minutes and the badge shows **Recherche refusée**. A refusal met by a customer is always checked with the test search first, at most once a minute. Nothing else changes for customers. After a change of account or product code, customers never see points found with the old values, and a point is kept only once Chronopost has accepted a search with the new ones.

### 3. Run it next to Mondial Relay

Both can be active. Each has its own points, prices and refusals, so one can fail without the other. Customers who switch choose a point again. Search limits are shared: 30 per cart and 60 per IP address in one hour.

### 4. Orders and labels

- « Point non revérifié » means Chronopost did not answer when the order was placed. Check the point on the Chronopost site before you ship. This only happens for a point chosen less than 24 hours before, under the settings still in force: after you save the Chronopost settings, a point chosen before is refused during an outage, and the customer chooses again.
- From P1.4h, configure the Chronopost label credentials and generate the label from the shipment: see [Carrier labels (P1.4h)](#carrier-labels-p14h). Without label credentials, create the shipment and label on your Chronopost customer site as before.

## Carrier labels (P1.4h)

Gelyan creates Mondial Relay (API2) and Chronopost (`ShippingServiceWS`) labels from the order's shipment. **The real-service label check (R5e) is deferred to P1.7 and has not been exercised yet.** Until P1.7 closes R5e, keep the label credential variables below **unset in production**: the Admin then reports the carriers as not ready and no real carrier call is made. Automated and local tests use local fake carriers only; P1.7 must generate one sandbox Mondial Relay label and one real Chronopost label, and cancel the Chronopost letter of transport with the owner, before enabling real labels in production.

### 1. Obtain and export the credentials (server environment only)

The label credentials are read **only from the server environment** at start-up. They are never typed in the Admin, never stored in the database, never returned by an API and never written to logs. The Admin only reports whether they are present. Export the names below in the shell or service manager that launches `gelyan-server` (names only in `.env.example`; never commit values):

| Carrier | Variables | Where to obtain them |
| --- | --- | --- |
| Mondial Relay API2 | `GELYAN_MONDIAL_RELAY_API2_LOGIN`, `GELYAN_MONDIAL_RELAY_API2_PASSWORD`, `GELYAN_MONDIAL_RELAY_API2_CUSTOMER_ID`, `GELYAN_MONDIAL_RELAY_API2_ENVIRONMENT` | In your Mondial Relay Connect space, request API2 (shipment) access; the login, password and 8-character customer id are issued there. `GELYAN_MONDIAL_RELAY_API2_ENVIRONMENT` is `sandbox` by default; set it to `production` only when you are ready to create real parcels. The sandbox endpoint is `connect-api-sandbox.mondialrelay.com`; production is `connect-api.mondialrelay.com`. |
| Chronopost | `GELYAN_CHRONOPOST_ACCOUNT_NUMBER`, `GELYAN_CHRONOPOST_PASSWORD` | The 8-digit account number and 6-digit web-service password issued with your Chronopost contract for `ShippingServiceWS`. Chronopost publishes no sandbox: these credentials create real, billable shipments. |

The Chronopost **product code** of your contract stays in the Admin settings (see below). Mondial Relay API1 (point search) credentials in the Admin remain separate from API2 label credentials.

After changing an environment variable, restart `gelyan-server`. The service refuses to start if `GELYAN_MONDIAL_RELAY_API2_ENVIRONMENT` is neither `sandbox` nor `production`; any other malformed value makes the Admin show « Identifiants invalides » and hides the label button until fixed.

### 2. Configure the sender and the label format

1. In Gelyan Admin, open **Paramètres → Livraison**, select the **Canal** scope, and open the **Mondial Relay** or **Chronopost** section.
2. In the label settings, choose **Format d’étiquette** (`A4`, `A5` or `10×15` for Mondial Relay). Chronopost records the chosen format for display, but its published WSDL has no format selector: the PDF returned by Chronopost is used as-is.
3. Fill in the **expéditeur** (first name, last name, company if any, street, postcode, city, country, phone and e-mail). Only the fields needed by the carrier are sent; the sender address is never shown publicly.
4. For Chronopost, enter the **code produit** of your contract (it is already used for point search) and save.
5. The label readiness panel on the same page shows, without calling any carrier: **Prêt**, **Démo** (local synthetic label, no network), **Identifiants manquants/invalides**, **Expéditeur manquant/invalide**, **Code produit manquant/invalide** or **Indisponible**, plus whether credentials are present and whether the carrier has a cancellation service. A missing credential or sender hides the **Générer l’étiquette** button and explains why; nothing is sent.

### 3. Generate and download a label

1. Open the paid order (**Commandes → Détail**), confirm or create its shipment, and click **Générer l’étiquette** under the shipment. The dialog shows the recipient (masked for a role without the customer-data permission), the frozen pick-up point, the format, and the **weight prefilled from the shipment items**.
2. Confirm or correct the weight in grams (1 to 30 000 g; a carrier may refuse a weight above its own limit) and validate. The label enters **Demandée**; a background job creates it. The request itself never calls the carrier and the shipment is **not** marked shipped.
3. One label may be requested, created or uncertain per shipment. A second click or a concurrent request answers `label_already_exists` and shows the existing label.
4. When the job ends, the dialog/list refreshes: **Créée** shows the parcel number, the format and **Télécharger l’étiquette**; **Échec** shows the French reason (weight above the limit, closed point, refused credentials…); **Incertaine** is handled below. The panel also announces the change in a live region for keyboard and screen-reader users.
5. Downloading the label PDF is checked against the recorded SHA-256 before any byte is sent. A mismatch refuses the download and logs an alert. Before creation the API answers `409 label_not_ready`; after file deletion it answers `409 label_file_deleted`.
6. From the **Commandes** list, select several orders and click **Générer les étiquettes**. One label and one job are created per eligible shipment of the selected orders, never one grouped carrier call. The report shows, per shipment: **Étiquette demandée**, **Étiquette déjà existante**, **Non prise en charge** or **Refusée** with its reason. Orders without a shipment, or shipments where **at least one physical item has no known positive weight**, are reported as refused and no job is created; open the order to enter the full weight.

### 4. Mark the shipment shipped (the label does not do it)

Generating a label leaves the shipment status under the merchant's control. When you are ready to dispatch, click **Expédier** on the shipment. The parcel number was added as the shipment's tracking number when the label was created; the P1.3a shipment e-mail then includes the parcel number and the carrier's tracking link, and the customer area and guest tracking page show the same number and link. A tracking number or URL typed by hand is never turned into a link in the e-mail.

A tracking number added by a label is locked: **Supprimer** is hidden in the Admin and the API answers `409 label_tracking_locked`; void the label to remove it. Manually entered tracking numbers remain editable.

The shipment e-mail is frozen when the shipment is marked shipped. If you generate or retry a label **after** the shipment was already dispatched, the tracking number still appears in the customer area and guest tracking, but the e-mail already sent is not re-emitted with the link. Generate the label before marking the shipment shipped, or inform the customer separately.

### 5. Handle an uncertain label

A timeout after the request was sent, a truncated answer, a server error, an invalid PDF, a storage failure or a worker crash between the carrier call and the result save leaves the label **Incertaine**. Gelyan **never retries an uncertain label automatically**: a second carrier call could register a second billable parcel. The maintenance loop also marks any attempt left open by a crash as uncertain; a lost lease or a restarted server never re-calls the carrier.

1. Open the shipment. The label shows its **carrier reference** (`LBL-…`, the reference sent to the carrier) and **Vérifier sur le portail du transporteur**: `connect.mondialrelay.com` for Mondial Relay (search by shipment number, customer reference or order number) or `chronopost.fr` for Chronopost. Check whether a parcel exists for the reference before deciding.
2. If no parcel exists at the carrier and you accept the duplicate risk, click **Relancer quand même**, read the confirmation and optionally enter a reason. The retry is recorded with your administrator account and timestamp on the label and in the order history; it creates a new job and a new attempt with the same label and carrier reference.
3. If the label was in fact created at the carrier, do not retry: cancel the letter of transport (below) and create a new label only after the previous one is voided.

Each retry or cancellation dialog is bound to the attempt shown when it was opened. If another session retries or voids the label meanwhile, submitting the old dialog answers `409` (`label_retry_not_allowed` or `label_void_not_allowed`) without any carrier call, file deletion, tracking change or new job: reload the page and confirm the action again on the new attempt.

### 6. Cancel a letter of transport

Click **Annuler l’étiquette** on a **Créée** or **Incertaine** label and confirm explicitly.

- **Chronopost (Créée):** Gelyan calls the published `TrackingServiceWS.cancelSkybill` service outside any transaction. The Chronopost guide recommends waiting a few minutes after label creation and says only letters not yet taken in charge can be cancelled. If the carrier refuses or does not answer in time, the label **stays Créée** (the tracking number and file remain) and the Admin says so: an unconfirmed cancellation is never recorded. If the carrier confirms, the label becomes **Annulée**, its file is deleted and its tracking row removed.
- **Chronopost (Créée), après une réponse ambiguë ou un refus au second appel :** vérifiez l'annulation sur le portail Chronopost. Si la lettre y est bien annulée, utilisez l'action explicite **Réconcilier sur le portail** : elle enregistre l'annulation confirmée par l'opérateur (`mode: portal`), sans nouvel appel automatique au transporteur, et supprime le fichier et le suivi.
- **Mondial Relay (Créée), and any Incertaine label:** the approved Mondial Relay sources publish no cancellation service. Cancel the letter of transport on the Mondial Relay portal or the Chronopost portal, then confirm in Gelyan that you cancelled it; the label becomes **Annulée**, its file is deleted and its tracking row removed. An uncertain label can only be voided through this portal confirmation, never through a carrier API call.

A cancelled label releases the active-label slot, so a new label can be requested for the shipment. The `shipment_labels` row keeps the parcel number and the SHA-256 digest for audit. If the shipment was already marked shipped, its status is not changed automatically: inform the customer separately and follow your own process.

### 7. Retention, erasure and RGPD

- The label PDF is personal data. It is stored privately under `shipping-labels/{legal_entity_id}/{shipment_id}/{label_id}-a{attempt}.pdf` and never served by the public `/media` route; the attempt suffix keeps a stale worker from touching a newer retry's file.
- Housekeeping deletes the file **90 days after the shipment is delivered, returned or cancelled**, then clears the storage key and stamps `file_deleted_at`. The row keeps the parcel number and the SHA-256 digest until final anonymisation. Voiding and erasure delete the file at once. While the order is restricted or anonymised, no Admin role may download the PDF, even if a failed storage deletion left its key for the sweep; the label download answers `409 label_file_deleted`.
- Failed deletions are retried by the sweep with exponential backoff (5 minutes up to 6 hours), in bounded pages; a permanently failing key is deferred so it cannot starve the others. The sweep also removes abandoned local temp files of a label key and reaches erased customers' restricted archive through a dedicated `SECURITY DEFINER` helper. Each worker maintenance pass additionally scans `shipping-labels/` for abandoned `.tmp-*` siblings older than five minutes (bounded scan; a fresh temp that may belong to an active write is kept), so even a late temp write whose key was already closed and whose orphan row was consumed is removed. A file already recorded in `label_orphan_files` for an order erased later is cleared by a later sweep, not by the erasure call itself.
- P1.3c erasure deletes the label files of the erased customer's orders immediately after the erasure transaction commits. The RGPD export (`gelyan.privacy-export` 2.5) lists the parcel numbers and label statuses, including a voided label whose tracking row was removed; it applies the same recipient filter as the shipments export (a label for a different recipient is omitted). At final anonymisation, the label's parcel number and free-text retry/void reasons are wiped; the digest, format, carrier reference and non-nominative audit stay.
- If a label file cannot be deleted when the erasure commits, the erasure itself has succeeded and the Admin answers `503 erasure_label_files_pending` with a message saying so: the detail page then offers **Relancer la suppression des fichiers** (idempotent replay), or the housekeeping sweep retries.
- Two concurrent carrier-mode void confirmations can both reach the cancellation service; the database keeps one winner and the Admin disables the button while the action runs. This is an accepted low-risk residual.
- An operator without the customer-data permission never sees the recipient's address or phone in the label screens, and cannot generate, retry, void or download labels: those actions require the **Expéditions — étiquettes** permission (`super_admin` or `admin`).

### 8. Demo mode and local fake carriers

In demo mode (`GELYAN_DEMO_MODE=true`), Gelyan never calls a real carrier for labels. With `--mondial-relay-mock`/`--chronopost-mock` (or the E2E stack), labels go to the local fake servers, which simulate success, weight/point refusal, invalid credentials, quota, timeout, truncated answer, invalid PDF and cancellation outcomes. Without a mock, the carriers produce a synthetic PDF clearly marked **« DÉMO »** with a `DEMO-…` parcel number and no network call; the readiness panel shows **Démo**. In pre-production without a mock, label operations are disabled; in production, Mondial Relay label operations stay disabled while `GELYAN_MONDIAL_RELAY_API2_ENVIRONMENT` is still `sandbox`. The Admin panel warns when a label is generated after the dispatch e-mail was already sent; that e-mail is not re-emitted (the link is visible in the customer area and guest tracking).

## Import products from Magento (P1.4d)

Gelyan reads the file produced by Magento 2.4 in *System → Data Transfer → Export*, entity *Products*, format CSV, **without editing it**. It imports simple, virtual and configurable products, their translations, prices, special prices, stock, categories, attribute values and images. Bundle, grouped and downloadable products, custom options, tier prices and related products are reported and left out until P2.

### 1. Prepare the files

1. In Magento, export the products in CSV with the default separators. Keep the export as UTF-8: do not open and save it in a spreadsheet first, which can change the encoding and the dates.
2. Optionally, compress the folder `pub/media/catalog/product` of the old shop into a ZIP. Leave out its `cache` sub-folder: Gelyan ignores it, and the ZIP is much smaller without it. Gelyan never downloads images from the old shop.
3. Create in Gelyan, before importing: the attributes used in `additional_attributes` (Gelyan never guesses an attribute type), the variant axes of configurable products (*select*, not translatable), the attribute sets, the stores of each channel with their root category, and the product tax classes.

Limits by default: CSV 100 MB and 200,000 lines, ZIP 2 GB. Change them with `GELYAN_CATALOG_IMPORT_MAX_CSV_MB`, `GELYAN_CATALOG_IMPORT_MAX_CSV_ROWS` and `GELYAN_CATALOG_IMPORT_MAX_ZIP_MB`, and keep the reverse proxy's upload limit above them for `/api/admin/v1/catalog-imports`.

### 2. Run the import

Only `super_admin` and `admin` accounts see **Catalogue → Import CSV**. One import can be open at a time.

1. **Fichiers.** Choose the CSV and, optionally, the ZIP, then *Envoyer et analyser*. The analysis reads the whole file once; you can leave the page.
2. **Correspondances.** Map each website to a channel, each store view to a store (or *Ignorer ces lignes*), each root category to a store root, each tax class and each attribute set. Your choices are remembered for the next import. Check the options: export language (labels such as « Catalogue, Recherche »), prices TTC or HT (prefilled from the channel), weight unit, date format, rounding, creation of missing categories and options, and error handling (stop above *n* errors, or skip the lines in error).
3. **Vérification.** A dry run: nothing is written. Read the counts, the five prices **as customers will see them** (a wrong TTC/HT choice is visible here) and the report. *Modifier les correspondances* runs the check again.
4. **Import.** *Importer* writes the products in batches of 100 in the background; checkout keeps working. *Arrêter l’import* stops the run: the batches already written stay, the batch in progress is rolled back whole, and a stopped import cannot be resumed (upload the same file again: the products already written come back « inchangés »).

A product becomes **active** only when it is enabled on at least one channel and complete (price, weight for physical goods, required attributes). Otherwise it is imported as a **draft**, and the report says what is missing.

### 3. Read the report

Each line gives the line number in the file (as shown by a text editor), the SKU, the column, the severity and a French message. *Télécharger le rapport (CSV)* gives the same lines; cells that a spreadsheet would run as formulas are prefixed with `'`.

| Problem reported | What to do |
| --- | --- |
| The file is not UTF-8 | Export again from Magento, without opening the file in a spreadsheet. |
| Unknown label (visibility, status…) | Check the export language option, then the label in Magento. |
| Unknown attribute | Create the attribute in Gelyan, then import again. |
| Price with more decimals than the currency | Correct the price, or allow rounding in the options. |
| Image missing from the ZIP | Add the file to the ZIP, or import without it and add it in the product page. |
| Several images with that name | Keep the full folder tree in the ZIP (`m/e/photo.jpg`), not a flat folder. |
| Quantity below the reservations | Wait for the pending orders, or raise the quantity. |
| Missing variant, duplicate combination | The parent stays a draft: fix the variants in Magento and import again, or in the Admin. |

### 4. Import again, resume, clean up

- Importing the same files again changes nothing and adds no image twice. Changed values are updated, through the same price, stock and Omnibus rules as an Admin edit.
- **A failure the server catches** (database or disk error during a batch): the import shows **Échec**. The batch in progress is rolled back whole; the batches already written stay. *Reprendre l’import* appears only when at least one batch was written and the files are still there; it restarts after the last written batch. Otherwise, upload the same files again: the products already written come back « inchangés ».
- **An abrupt stop** (process killed, power cut, restart during a batch): the page keeps showing **Import en cours** without progress. Nothing to do: the import job is claimed again once its claim expires — at most **2 hours** after the stop — and it continues after the last written batch. To avoid waiting, click *Arrêter l’import* and upload the same files again.
- **A stop before the first batch was written**: there is nothing to resume; upload the same files again.
- Files and reports are deleted 30 days after the import ends. They stay in `GELYAN_CATALOG_IMPORT_DIR`, a private folder that must not be inside `GELYAN_MEDIA_DIR`; include it in backups only if you want to keep reports longer.

---

## Cart price rules and coupon codes (P1.4e)

Migration `33` (`20260101000033_p1_4e_coupons.sql`) adds cart price rules and coupon codes. Before upgrading, follow the same closed-entry routine as for migration `29` so no former server or worker runs against the new tables.

### 1. Creating and testing a rule

1. Sign in to Gelyan Admin with an `admin` or `super_admin` account (`operator` accounts have no access to Marketing rules) and open **Marketing › Règles panier** (`/admin/marketing/sales-rules`).
2. Fill the four sections:
   - **Général**: internal name, customer-facing French label (shown in the cart, checkout, confirmation e-mail, customer area, guest tracking and Factur-X `BG-27` / `BT-139`), channel (amounts follow the channel's currency and HT/TTC tax mode), customer groups (including `guest` for shoppers without an account), validity dates and times in the store's local timezone (DST-safe via `jiff`), priority (unique among active rules of the channel), and *Arrêter les règles suivantes*.
   - **Conditions**: minimum eligible subtotal (in the channel's tax mode, after product promotions and before cart discounts), minimum eligible quantity, destination countries, category/SKU/attribute-option inclusion or exclusion, and optional exclusion of items already on product promotion.
   - **Action**: `percent` (optionally on shipping), `fixed_per_item` (with optional unit cap), `fixed_cart`, or `free_shipping` (all methods or selected carriers/methods).
   - **Codes**: `automatic` (no code), `single_code` (one merchant-chosen code, 4–32 characters from `A–Z`, `0–9`, `-`), or `generated` (asynchronous batches).
3. Use the **Simulation** tab before activating a rule: select sample products, quantities, customer group, country, and optional code. Simulation runs in PostgreSQL `READ ONLY` mode through the exact same calculation engine as live carts and checkout without writing to the database.

### 2. Announced public reductions

Under French Code de la consommation **Art. L112-1-1** (transposing Directive 98/6/EC Art. 6a, guided by Commission Notice 2021/C 526/02), a reduction announced to consumers in general (e.g., *« -20 % avec le code NOEL »*) must be calculated from the lowest price applied over the preceding 30 days. Since P1.4i, Gelyan does this for cart rules too ([operating announced reductions](#announced-cart-reductions-p14i)):

- Gelyan classifies a rule as **réduction annoncée** when its announcement mode is `public`, its action is `percent` or `fixed_per_item`, and no single unit is kept out by a threshold. The rule editor says so in plain French and asks you to confirm before publishing.
- Conditional rules (e.g., *« -20 % dès 3 articles »*), whole-cart amounts (*« -10 € sur le panier »*) and free shipping keep the plain calculation from the current price. A threshold that one unit of a product already reaches is only nominal: the editor refuses it, so that you either announce the reduction or set a real threshold.
- A **personal** offer is only possible for generated single-use codes, with a reason (birthday, after-sales gesture…) and your confirmation that each code goes to one chosen customer. A shared code, a public mailing or an automatic rule is public.
- Product pages and listings never display crossed-out prices or percentages derived from a coupon; only the cart and checkout show the applied discount and its 30-day reference.
- A rule that would make every cart free (100 % on all products, shipping included) is refused, coded or automatic: zero-total orders are not supported (`order_total_zero`). Limit it to some products that are sold with paid ones, or use a lower value.
- A minimum subtotal of `0,01 €` is not a condition: every paid cart meets it.

### 3. Generating unique codes and exporting CSV

1. Create a rule in `generated` mode, save it, and open its **Codes** tab.
2. Configure quantity (up to `100,000` codes per batch), code length (default `12`), format (alphanumeric, letters only, or digits only), optional prefix/suffix, dash grouping, and per-code usage limit (default `1`). Gelyan refuses codes too short to resist guessing: the format and length must allow at least a million possible codes per code issued (12 alphanumeric characters cover 100,000 codes; 100,000 digit-only codes need 13 digits).
3. Click **Générer un lot**: the `async_jobs` worker generates cryptographically random codes (OS CSPRNG) using an unambiguous alphabet without `0`, `O`, `1`, `I`, or `L`, retrying collisions idempotently.
4. Click **Exporter CSV** once the batch completes. Cells starting with `=`, `+`, `-`, `@`, a tab, or a carriage return are escaped with a leading `'` to prevent spreadsheet formula injection. Never commit exported code lists to Git or store them in public folders.

### 4. Usage limits, reading usage counts, and release rules

- **Global & per-customer limits**: `times_used` on each code and per-account counters are locked and incremented atomically in Phase 1 of `PlaceOrder` before stock (`sales_rule_coupons` → `sales_rule_usage_counters` → `inventory_items` by ascending `product_id`). Concurrent checkouts cannot exceed the limit or deadlock with stock.
- **Guest e-mail limit (weak check)**: available only on rules with a code (`single_code` or `generated`), because the guest address is known only when the order is placed. If a code reaches this limit at that moment, the storefront removes it from the cart and shows the new total. If enabled (`uses_per_guest_email`), Gelyan computes a keyed HMAC-SHA256 of the normalised guest address using a key derived from `GELYAN_MASTER_KEY` (never the plain address). A guest can still bypass it with another address or alias. Rotating `GELYAN_MASTER_KEY` changes future guest-email HMACs, so previously recorded guest counters will no longer match new orders from the same guest address. Post-retention order anonymisation clears guest `subject_key` and deletes orphaned guest counters.
- **Lifecycle & release**:
  - `reserved` at `PlaceOrder` → `consumed` on payment confirmation.
  - Cancelling or expiring an **unpaid** order transitions the usage to `released` and decrements counters **exactly once** in the same transaction as stock release.
  - Issuing a **credit memo or refund** on a paid order does **not** release the coupon usage (so a buyer cannot repeatedly reuse a single-use code via refunds). Partial then final credit memos prorate and refund the exact discount share with zero cent drift.
- **100 % discounts**: a rule may bring a cart to `0 €`, but no payment module can collect a zero amount, so Gelyan refuses such an order (*« Une commande à 0 € ne peut pas être payée en ligne »*) without reserving stock or the code. Prefer a fixed amount that leaves something to pay.
- **Stacking**: a code placed after a rule with *Arrêter les règles suivantes* is shown as *« ne se cumule pas avec une offre déjà appliquée »*. Summaries always list discounts as already deducted from line totals, subtotal and shipping.
- **Deactivating vs deleting**: once a rule has been referenced by any order (`sales_rule_usages`), it can no longer be deleted — only deactivated (`Désactiver`) to preserve accounting and audit history.
- **Brute-force protection & privacy**: entering wrong codes is limited to **10 per cart per hour** and **30 per IP per hour** (`429 too_many_attempts`). Unknown, other-channel, inactive, future, and wrong-group codes return the exact same `422 coupon_invalid` response so callers cannot probe codes. Submitted codes, guest addresses, and HMACs are never written to logs. Customer GDPR exports (format `2.5`, which retains the 2.3 coupon and 2.4 contact-message fields) include `coupon_code` and `applied_rules` (with `sales_rule_id`) on the person's orders, `coupon_code` on their carts, contact messages sent from their address, and the parcel numbers of their carrier labels.

## Search and filters (P1.4f)

Storefront search and the filters of category pages run on Meilisearch Community Edition. Everything below is done in the Admin; changes reach the storefront after a reindex job that the Admin starts for you.

### 1. Choose the filters

1. Open **Catalogue › Attributs** and an attribute of type list, multi-select list or yes/no.
2. Under **Filtres en boutique**, set **Filtre sur les pages catégorie** and **Filtre sur la page de recherche** (a new attribute's search filter follows the category one until you change it), and the **Position du filtre** (0–10 000, smallest first). Price, availability and, on the search page, category have fixed positions in the store settings (`core_catalog_listing`: category 0, price 10, availability 20 by default).
3. Save. Some codes can never be a filter, and the form says so: the storefront address names `q`, `prix`, `tri`, `page`, `stock` and `categorie`, the built-in filters `price`, `category` and `in_stock`, and the campaign parameters (`utm_…`, `gclid`, `fbclid`, `msclkid`, `mc_cid`, `mc_eid`), so a campaign link never filters the catalogue.

The attribute **code** is the name of the filter in storefront addresses (`/c/vetements/pulls?color=noir`), so choose stable codes; renaming an option code breaks old bookmarks only for that option, which is then ignored.

### 2. Synonyms and stop words

Open **Catalogue › Recherche**. The page works on the store chosen in the sidebar.

- **Groupe équivalent**: every term finds the others (*pull, sweat, chandail*).
- **Sens unique**: the searched word also finds the listed terms, not the reverse (*laine → mérinos*).
- **Mots vides**: words ignored in searches.

The searched word and a stop word are one term each: a comma is refused. A term cannot be `.` or `..`. Changing the store in the sidebar drops what you were typing.

Limits: 64 Unicode code points per term, 20 terms per synonym, 500 synonyms and 500 stop words per store. The Admin counts them like the API. Deleting asks for confirmation. Only `super_admin` and `admin` can change this page; other roles read it.

### 3. Reindex and status

Every change to filters, positions, synonyms or stop words queues **one** reindex per store concerned (repeated changes are merged). **Mise à jour de la recherche** shows *En attente*, *En cours*, *Terminé* or *Échec*; **Réindexer maintenant** queues one by hand. The server also pushes the index settings to every store when it starts, and the P1.4f migration queues a first full reindex per store. After *Échec*, check that Meilisearch answers (`curl -s $MEILISEARCH_URL/health`) and click **Réindexer maintenant**.

Full reindexes run on their own queue (`search_reindex`) inside `gelyan-server`. No extra service is required. Changes made during a scan are replayed at its end. If a product update conflicts with that replay, the worker retries it with backoff. Check the queue for failed jobs if the engine remains unavailable.

All filters must match a single active variant. The *Pull marin* demo has black S and grey M but no grey S. Selecting grey M shows €74. Grey L is sold out, so selecting *En stock uniquement* hides it even though black S is available. If several variants match, each option counts the parent only once. The engine considers up to 5,000 candidate configurable parents per subquery before checking combinations. Simple and virtual products have separate counts. Use a narrower category or more specific search terms for very large result sets; when that window truncates a projection, the list says that some products are not shown.

A new filter appears on the storefront once its reindex has finished; until then listings keep working without it. Right after the P1.4f upgrade, category pages are listed from the database (*Filtres momentanément indisponibles*) until the first reindex of their store finishes, while search keeps answering from the existing index. Two reindexes of one store never run at the same time; a reindex that fails while another is already queued is merged into it.

Product publication, archiving and stock changes reach the search index through asynchronous jobs. Until those jobs have run (and while the public category cache, 60 s short / 300 s shared, still holds the previous page), a category can omit a new product or show a stale stock badge; the category page is not read from SQL while the index is current. This is the accepted freshness contract.

### 4. When Meilisearch is down

Category pages still list their products, from the database, sorted by newest or price, without filters, with the message *Filtres momentanément indisponibles*; these pages are cached 15 seconds only. The search page shows *Recherche momentanément indisponible* with links to the store's top-level categories (or to the home page) and is never cached; the API answers `503 search_unavailable` with `Retry-After: 30`. Nothing answers `500`. Restart Meilisearch: pages recover on the next request, and the queued jobs catch up. If the engine lost a store's index (data directory wiped, index deleted), the first request that notices it queues a full reindex of that store; categories are listed from the database until it finishes, and search answers *Recherche momentanément indisponible* until that full reindex has completed, even if a settings push or a document write later recreates the index empty.

Two stores cannot have codes that differ only by case or by characters other than letters, digits, `_` and `-` (`boutique.fr` and `boutique_FR`): they would share one search index. The P1.4f migration stops and names such codes; rename one store, then run the migration again.

### 5. Search engines and privacy

Filtered, sorted or `par-page` category addresses carry `noindex, follow` with a canonical link to the plain category; `?page=2` alone stays indexable. Search result pages are always `noindex, follow`. Search terms are never written to logs, metrics or a redirect `Location` header.

## Announced cart reductions (P1.4i)

Gelyan keeps, for each product, customer group and destination, the prices consumers could actually pay over time, including the cart prices that earlier codes and automatic rules gave. When an announced reduction starts on a product, its 30-day reference is frozen for the whole campaign and the customer sees it in the cart, the checkout and the order. These choices follow the [specification](specs/cart-announced-reductions.md) and are product decisions, not a legal certification.

### 1. After the upgrade

1. Migration 38 opens a new price history. An announced reduction can start once **30 complete local days** of history are recorded. Until then the editor refuses the start date with *Historique incomplet* and gives the first possible date. Schedule campaigns after that date, or use a catalogue promotion meanwhile.
2. In **Marketing › Règles panier**, look for inactive rules: the upgrade set aside for review the rules the new policy refuses, and their editor starts with *Suspendue pour vérification* and the reason. They are shared codes declared personal, generated codes without a confirmed individual distribution, nominal thresholds and offers that would make carts free. They are inactive and orders already placed are unchanged. Fix each rule, then activate it again.

### 2. Preparing a campaign

1. Create the rule. The editor shows *Réduction annoncée : prix de référence sur 30 jours* with the reason. For successive steps of one sale (−20 % then −30 % then −40 %), declare them as **progressive steps** of the same rule: they keep the reference of the first step. A new rule, or a raised price between two steps, is a new campaign that starts from the prices of the last 30 days, its own included.
2. Save. Before writing anything, the Admin asks the server which products the rule would reach and shows them in *Publier une réduction annoncée ?*: products reached, products left out with their reason, and products added to a campaign already running. Confirm, or cancel to change the rule. An unchanged campaign edited within its terms asks nothing. The rule detail then shows its classification and its publication: how many products are ready, waiting for history, blocked, or awaiting a destination. While the badge reads *Prix de référence en préparation*, the counts are still being computed; the page refreshes them by itself every few seconds. If a start date was refused with « Historique incomplet », you can click **Créer la règle** again later: the server checks the history again.
3. Open the **Prix de référence** tab. It lists, per product, customer group and destination, the frozen reference, the date it was frozen and its state. A blocked line gives its reason in French (incomplete history, a previous campaign still visible, a free unit, a price that rose during the campaign, a product out of stock).
4. Simulate a real basket in the rule editor. At €100 with an €80 low, a public 20 % code gives €64. The €36 cart allowance includes the difference from today's price.

### 3. During a campaign

- Codes on French carts are shown as *en attente du pays de livraison* until the checkout knows the postcode, because overseas departments have other prices. The reduction appears in the checkout recap, with *Articles remisés* (for example « 1 sur 2 » when the reduction is limited to one unit). A screen reader hears once that a reduction now applies or no longer does, with the new total.
- If the shopper's quote changed between the cart and payment (price, campaign or code edit), the order is refused once (`cart_changed`): the checkout reloads the cart and shows the new total before the shopper confirms again. Nothing is reserved or counted for the refused attempt.
- A product whose history is late does not show a reference it cannot prove: the code stays pending on that line and the catalogue hides its crossed-out price until the history catches up (normally within seconds).
- Ending, deleting or exhausting a campaign never changes orders already placed: the Admin order and the customer's order page keep the frozen reference and the reduced line. The invoice carries the reduction itself (its label and amount, one allowance per line), not the reference price: to show a customer the reference a reduction was computed from, use the order detail.

### 4. If something looks wrong

1. Pause the campaign (deactivate it) rather than deleting and recreating it: a recreated rule is a new campaign and does not bypass a warning.
2. Check the **Prix de référence** tab for the state and reason of the affected product and destination.
3. If the server log shows *price history late or broken: announced reductions are paused* or *price history projection failed*, check that `gelyan-server` runs with its worker. Each pass logs `price history projected` with its duration. The first message is logged every 15 seconds while the problem lasts, with these fields:

   | Field | Meaning | Needs attention |
   |---|---|---|
   | `channel_id` | the sales channel | |
   | `health` | `warming` (30 days not reached yet), `ready` or `blocked` | `blocked` |
   | `pending_revisions` | recorded changes not applied yet | |
   | `oldest_pending_seconds` | age of the oldest one, or of the oldest passed date | over 60 |
   | `overdue_boundaries` | product, market and group keys whose next date has passed | |
   | `blocked_keys` | keys stopped on a contradiction | over 0 |

   To read the same values at any time, run this query as the application role. It only reads:

   ```bash
   PGOPTIONS='-c default_transaction_read_only=on' psql "$DATABASE_URL" <<'SQL'
   -- price-history-lag
   SELECT c.code AS channel, l.*,
          l.health = 'blocked' OR l.blocked_keys > 0 OR l.oldest_pending_seconds > 60 AS needs_attention
   FROM (SELECT ch.channel_id, ch.health,
                ch.head_revision - ch.swept_revision AS pending_revisions,
                GREATEST(
                    COALESCE((SELECT floor(extract(epoch FROM cart_offer_clock() - r.effective_at))::bigint
                              FROM cart_offer_changes r
                              WHERE r.channel_id = ch.channel_id AND r.revision = ch.swept_revision + 1), 0),
                    COALESCE((SELECT floor(extract(epoch FROM cart_offer_clock() - min(p.next_boundary)))::bigint
                              FROM cart_offer_progress p
                              WHERE p.channel_id = ch.channel_id AND NOT p.blocked
                                AND p.next_boundary <= cart_offer_clock()), 0)) AS oldest_pending_seconds,
                (SELECT count(*) FROM cart_offer_progress p
                 WHERE p.channel_id = ch.channel_id
                   AND p.next_boundary <= cart_offer_clock()) AS overdue_boundaries,
                (SELECT count(*) FROM cart_offer_progress p
                 WHERE p.channel_id = ch.channel_id AND p.blocked) AS blocked_keys
         FROM cart_offer_channels ch) l
   JOIN channels c ON c.id = l.channel_id
   ORDER BY c.code;
   SQL
   ```

   A late channel (`needs_attention` true, `health` not `blocked`) recovers by itself once the worker runs: `oldest_pending_seconds` goes back to 0. A `blocked` channel or key does not: announced reductions stay paused, orders continue at current prices, and it needs a developer. Never edit `cart_offer_*` tables by hand (the application role cannot, by design).

   `gelyan-server` also refuses to start when it cannot record its delivery and payment defaults in the price history (the log shows *startup defaults not recorded, retrying*, then the process stops): restore the database connection or its privileges, then start it again. Until then no price is recorded with outdated defaults.
4. A privacy access export lists, per order line, the announced reductions the customer saw (format 2.6). The shop's reference-price evidence holds no customer data and is kept, like the commercial records, without automatic purge.

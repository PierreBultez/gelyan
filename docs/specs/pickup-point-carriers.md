# Pick-up point carriers: Mondial Relay, Chronopost Pickup and shipping labels

**Delivered in [P1.4b](../manual-testing/sprint-p1-4b.md), [P1.4c](../manual-testing/sprint-p1-4c.md) and [P1.4h](../manual-testing/sprint-p1-4h.md), live checks R4 and R5e pending · Original specification of 12 December 2026.** Implementation handoff for Sprints P1.4b (pick-up point foundation and Mondial Relay), P1.4c (Chronopost Pickup) and P1.4h (labels from the Admin). The [delivery plan](../05-roadmap-and-sprints.md#p14-delivery-plan) assigns the work. Carrier behaviour comes only from the carriers' published contracts listed in the [P1.4 evidence register](../../sources.md#p14-evidence-register). Everything else is a Gelyan design decision.

## 1. What must work when the phase ships

1. At checkout, a shopper picks **Point Relais Mondial Relay** or **Chronopost Pickup**, types a postcode, gets an accessible list of nearby points with address, distance, opening hours and closures, and chooses one. There is no map.
2. The chosen point is checked again just before the order is placed. Its public address is frozen in the order and shown everywhere the order appears: confirmation page, emails, customer area, guest tracking page, Admin, invoice.
3. The price of each relay method comes from weight bands configured by the merchant.
4. From P1.4h, the merchant generates the carrier label from the Admin shipment. The label file is stored privately, and the carrier's parcel number becomes the shipment's tracking number. Until then, the merchant creates labels in the carrier's portal using the relay id shown in the Admin.
5. Carrier credentials never reach the browser, and the shopper's browser never talks to a carrier, a map provider or a CDN.

## 2. Extension contract (`gelyan-ext`, zero Axum)

The current `PickupPoint` struct (`id`, `carrier_code`, `name`, `street_line1`, `city`, `postcode`, `country_code`) is replaced. This is a breaking change inside the workspace, made in P1.4b while nothing outside the workspace implements it yet.

```rust
pub struct PickupPoint {
    pub id: String,                    // carrier's point id, opaque to Gelyan
    pub carrier_code: String,
    pub method_code: String,
    pub name: String,
    pub street_lines: Vec<String>,     // 1 to 3 lines
    pub postcode: String,
    pub city: String,
    pub country_code: String,          // ISO 3166-1 alpha-2
    pub latitude: Option<Decimal>,     // decimal degrees, never f64
    pub longitude: Option<Decimal>,
    pub distance_meters: Option<u32>,  // from the searched location
    pub opening_hours: Vec<OpeningDay>,
    pub closures: Vec<ClosurePeriod>,  // announced future closures
    pub max_weight_grams: Option<i64>,
    pub point_kind: PickupPointKind,   // Shop, Locker, Other
    pub wheelchair_accessible: Option<bool>,
}
pub struct OpeningDay { pub weekday: u8 /* 1 = Monday */, pub slots: Vec<OpeningSlot> }
pub struct OpeningSlot { pub opens: time::Time, pub closes: time::Time }
pub struct ClosurePeriod { pub from: time::Date, pub to: time::Date }

pub struct PickupPointSearch {
    pub carrier_code: String,
    pub method_code: String,
    pub country_code: String,
    pub postcode: String,
    pub city: Option<String>,
    pub total_weight_grams: i64,
    pub max_results: u8,               // 1..=20
}
```

`ShippingCarrier` gains these methods, each with a default that returns "not supported":

| Method | Contract |
| --- | --- |
| `search_pickup_points(&PickupPointSearch) -> Result<Vec<PickupPoint>, GelyanError>` | Sorted by distance. Points that cannot take the cart weight or are closed for the whole coming week are excluded by the crate. |
| `get_pickup_point(method_code, country_code, id) -> Result<Option<PickupPoint>, GelyanError>` | Fresh lookup by id, used before PlaceOrder. `None` means the point no longer exists or no longer accepts parcels. |
| `supports_labels() -> bool` and `create_label(&LabelRequest) -> Result<LabelResult, GelyanError>` | Used by P1.4h only (section 6). |

Each crate maps carrier errors to `GelyanError` categories: `Unavailable` (timeout, 5xx, maintenance), `Rejected` (the carrier refused the input), `Misconfigured` (bad credentials). No carrier message text reaches the shopper.

## 3. Crates

Both crates follow the `gelyan-shipping-standard` pattern: a declarative config section, scope-aware enablement and weight-band pricing.

| | `gelyan-shipping-mondial-relay` (P1.4b) | `gelyan-shipping-chronopost` (P1.4c) |
| --- | --- | --- |
| Carrier code | `mondial_relay` | `chronopost` |
| Method codes | `relay` (Point Relais®, delivery mode `24R`). Optional `relay_xl` (`24L`) when the merchant's contract includes it. | `pickup` (Chrono Relais). The product code comes from the merchant's contract and is a configuration value. |
| Point search | SOAP web service `WSI4_PointRelais_Recherche` (API1) on `api.mondialrelay.com`, by country and postcode. The security field is the **uppercase MD5** of the concatenated parameters followed by the private key, as the carrier documents. The result count is capped by the carrier at 30; Gelyan asks for 10 by default. | SOAP `PointRelaisServiceWS`: `recherchePointChronopostInter` by address, postcode, city and country, with weight, shipping date and maximum number of points. Detail by id with `rechercheDetailPointChronopost`. |
| Lookup by id | Same service, searching by point id. | `rechercheDetailPointChronopost`. |
| Labels (P1.4h) | REST shipment API (API2) on `connect-api.mondialrelay.com`, with a separate sandbox. Collection mode and delivery mode `24R`/`24L` with the relay as delivery location. The label is a PDF in A4, A5 or 10×15, chosen in configuration. | SOAP `ShippingServiceWS` with the relay id in `idRelais`. The label comes back base64-encoded. |
| Credentials | API1: merchant code (*Enseigne*) and private key. API2: login and password. | Account number and password. |
| Test access | The carrier publishes test credentials for API1. API2 needs the sandbox account of the merchant contract. | Production endpoints only. Acceptance needs the owner's Chronopost account (section 8). |
| Published limits | Standard relay parcels up to 25 kg; small relays and lockers have lower limits. No batch or bulk calls: calls must follow real shopper demand. | Relay offers up to 20 kg per parcel. |

**Implementation rules shared by both crates:**

- SOAP envelopes are written and parsed with `quick-xml`, and HTTP goes through the workspace `reqwest` client. The MD5 helper uses the `md-5` crate. Each dependency must pass `cargo deny`. No generated SOAP client and no carrier SDK.
- Timeouts: 3 s to connect, 6 s in total. No automatic retry on a shopper request.
- Carrier quirks stay in the crate. Gelyan code outside the crate never sees *Enseigne*, `idRelais` or carrier field names.
- Unit tests use original XML and JSON fixtures written for Gelyan from the published contracts. An ignored integration test runs against the carrier when credentials are provided in the environment.

**Configuration** (one section per crate, `ConfigSectionCategory::Shipping`, scope `Channel`, full `fr-FR` i18n):

- enabled flag and method titles;
- enabled destination countries (default `FR`; Mondial Relay also offers `BE` and `LU` as opt-in);
- weight bands per country (`up_to_grams` → price, with `tax_included` following the channel, as for standard shipping) and an optional free-shipping threshold;
- maximum parcel weight (defaults 25,000 g and 20,000 g);
- number of points shown (default 10, maximum 20);
- credentials as secrets through the existing secret handling, never echoed back by the Admin API;
- label format (P1.4h).

A method is quoted only when the cart is physical, its weight is within the maximum and the destination country is enabled.

## 4. Checkout

### Searching for a point

`GET /api/store/v1/pickup-points?carrier=mondial_relay&method=relay&country=FR&postcode=75011`

- The weight comes from the server-side cart of the request, never from the query.
- The response lists points with display-ready fields: name, address lines, distance as a `fr-FR` string (`850 m`, `2,4 km`), opening hours per weekday as `fr-FR` strings, upcoming closures as `fr-FR` dates, and accessibility.
- Results are cached in process for 15 minutes per `(carrier, method, country, postcode, weight band)`. This keeps the number of carrier calls proportional to shopper demand, as Mondial Relay requires, and makes a repeated search fast.
- Limits: 30 searches per cart per hour and 60 per IP per hour (`429 too_many_requests`).
- The postcode is not stored in logs or analytics with the cart id.
- When the carrier is unavailable: `503 pickup_search_unavailable`. The storefront says the relay list is temporarily unavailable and leaves the other shipping methods selectable.

No browser geolocation in v1.0: it would add a permission prompt for little gain over a postcode.

### Choosing a point

`PUT /api/store/v1/cart/shipping` accepts `pickup_point_id` when the selected method is a pick-up method, and rejects it otherwise (`422 pickup_point_not_expected`). The server calls `get_pickup_point`, then stores the point in `carts.pickup_point_snapshot` using the schema of section 5. A point unknown to the carrier gives `422 pickup_point_unavailable`.

For a pick-up method, the shopper still enters a **recipient**: first name, last name and a mobile phone number, which carriers use to tell the recipient the parcel has arrived. The cart's `shipping_address` holds that recipient with the point's address as the delivery address. This keeps shipments, invoices and VAT working unchanged: the VAT destination is the point's country. The billing address is entered as usual.

The relay address is **never** saved to the customer's address book, and the address picker does not offer it.

### Placing the order

- Before Phase 1 of PlaceOrder, outside any SQL transaction, the server calls `get_pickup_point` again. If the point has disappeared, can no longer take the weight, or is closed for the next 7 days, PlaceOrder stops with `409 pickup_point_unavailable`, the snapshot is cleared from the cart and the storefront asks for another point.
- If the carrier does not answer within the timeout, the order is still placed with the snapshot taken when the point was chosen, provided it is less than 24 hours old. The Admin shows a *point not rechecked* badge on the order. Otherwise the shopper is asked to choose again.
- Phase 1 copies the snapshot to `orders.pickup_point_snapshot` and to the frozen `contract_snapshot`. The existing guards already make that column immutable and clear it on anonymisation.
- The method title and the point name and address appear on the confirmation page and in the order, shipment and tracking emails. Shipments created in P1.2 copy the snapshot to `shipments.pickup_point_snapshot`.

## 5. Frozen snapshot

```json
{
  "schema": 1,
  "carrier_code": "mondial_relay",
  "method_code": "relay",
  "point_id": "012345",
  "name": "Tabac de la Place",
  "street_lines": ["12 place de la République"],
  "postcode": "75011",
  "city": "Paris",
  "country_code": "FR",
  "opening_hours": [{ "weekday": 1, "slots": [{ "opens": "09:00", "closes": "19:00" }] }],
  "selected_at": "2026-12-12T14:03:11Z",
  "checked_at": "2026-12-12T14:09:40Z"
}
```

The snapshot holds only the point's public commercial address and hours, never the shopper's data. `checked_at` is the time of the last successful carrier lookup; it is `null` when the pre-order check timed out.

Three optional internal fields are omitted when unknown and never shown to the shopper:

- `max_weight_grams`: the point's capacity, capped by the mode's limit, when the carrier gives one.
- `checked_weight_grams`: the cart weight the carrier accepted at the last successful lookup (section 9).
- `contract_version`: an opaque version of the carrier's settings when the point was accepted (`v1:` followed by a SHA-256 hex). It holds no value and no secret, and gates the outage tolerance (section 10).

## 6. Labels from the Admin (P1.4h)

### Merchant journey

On the order page, each shipment of a pick-up method (and of any carrier whose crate supports labels) shows **« Générer l'étiquette »**. The merchant confirms the parcel weight, prefilled from the shipment's items. Once the label is ready they get **« Télécharger l'étiquette »**, and the shipment shows the parcel number and the carrier's tracking link. The orders list can generate the labels of several selected shipments at once; each label is still a separate job.

### Processing

1. `POST /api/admin/v1/shipments/{id}/labels` with `weight_grams` creates a `shipment_labels` row with status `requested` and an `async_jobs` job `shipping.create_label`, in one transaction. It refuses a shipment that is cancelled, already has a `created` label, or is not physical.
2. The worker reads the shipment, recipient and point, and calls `create_label` **outside any SQL transaction**. The request carries the label id as the carrier-side reference, so a carrier-side duplicate can be recognised.
3. On success, a short transaction stores the label file in `MediaStorage` under a private, attempt-scoped key (`shipping-labels/{legal_entity_id}/{shipment_id}/{label_id}-a{attempt}.pdf`), records its SHA-256 and the parcel number, adds the parcel number as a `shipment_tracks` row and sets the label to `created`.
4. On a definite carrier refusal, the label is set to `failed` with a sanitised category, and the Admin shows the French reason (for example, weight above the limit, or point closed).
5. If the worker crashes after sending the request but before saving the result, the label becomes `uncertain`. Gelyan never retries an uncertain label on its own, because that could register two parcels with the carrier. The Admin shows the carrier reference and offers **« Vérifier sur le portail du transporteur »** and **« Relancer quand même »**, which needs explicit confirmation.
6. The file is downloaded through `GET /api/admin/v1/shipment-labels/{id}/file` (`no-store`, permission-checked, digest verified before sending).

The shipment's P1.2 status stays under the merchant's control: generating a label does not mark the shipment as shipped. When the shipment is marked shipped, the P1.3a shipment email includes the tracking link.

### Personal data

The label and the carrier request contain the recipient's name, phone number, email and relay. This data goes to the carrier, which needs it to deliver. The merchant's privacy policy (P1.4g) names the enabled carriers as recipients. Label files are personal data, not accounting records: housekeeping deletes them 90 days after the shipment is delivered, returned or cancelled, and P1.3c erasure deletes them at once for an erased customer. The `shipment_labels` row keeps the parcel number and the digest.

### Tracking

Gelyan does not poll carrier tracking in P1.4. Mondial Relay limits polling to a few calls a day per parcel and recommends webhooks. The shipment shows the carrier's public tracking link, built from a URL template in the crate configuration. Automatic status updates are P2.

## 7. Data model

| Sprint | Change |
| --- | --- |
| P1.4b | No new table for search and selection. `carts.pickup_point_snapshot`, `orders.pickup_point_snapshot` and `shipments.pickup_point_snapshot` exist. Add a `CHECK` that a non-null snapshot has `schema`, `carrier_code`, `method_code` and `point_id`, and that `orders.shipping_carrier_code` equals the snapshot's `carrier_code`. |
| P1.4h | `shipment_labels` (`id`, `shipment_id` FK `ON DELETE RESTRICT`, `carrier_code`, `status` in `requested` / `created` / `failed` / `uncertain` / `voided`, bounded `weight_grams` 1..=30 000, `carrier_reference`, `parcel_number`, private `label_storage_key`, `label_sha256`, `label_format`, sanitised `failure_category`, `attempts`, `attempt_started_at`, `attempt_finished_at`, `requested_by_admin_id`, operator retry fields, void fields, `created_at`, `updated_at`, `file_deleted_at`). A partial unique index allows only one `requested`, `created` or `uncertain` label per shipment; a guard trigger enforces the state machine, immutability and file/key coherence. `shipment_tracks.source_label_id` (unique when set) links the tracking row added by a label. Details in §11. |

## 8. Errors and acceptance

| Code | HTTP | When |
| --- | --- | --- |
| `pickup_search_unavailable` | 503 | Carrier timeout or outage during search. |
| `pickup_point_unavailable` | 422 / 409 | Unknown point at selection (422) or failed pre-order check (409). |
| `pickup_point_not_expected` | 422 | `pickup_point_id` sent for a home-delivery method. |
| `pickup_point_required` | 422 | PlaceOrder with a pick-up method and no snapshot. |
| `label_not_supported` | 422 | The shipment's carrier has no label support. |
| `label_already_exists` | 409 | A label is already requested, created or uncertain. |
| `label_not_ready` | 409 | Download before the label is created. |
| `shipment_not_labelable` | 409 | Label request/retry on a canceled, delivered or returned shipment. |
| `shipment_not_physical` | 422 | Label request on a shipment without a physical item. |
| `label_configuration_incomplete` | 409 | Credentials, sender address or contract product missing/invalid for the carrier. |
| `invalid_shipping_address_snapshot` | 422 | The shipment's shipping address snapshot is unreadable when checking the label recipient. |
| `shipment_changed` | 409 | The shipment changed while the label was being requested; refresh and retry. |
| `label_changed` | 409 | The label changed while its result or cancellation was being recorded; refresh. |
| `label_storage_unavailable` | 503 | Private label storage is not configured or not reachable for a label operation. |
| `erasure_label_files_pending` | 503 | Erasure itself committed, but at least one label file could not be deleted now; replay the erasure action or let the housekeeping sweep retry. |
| `label_file_deleted` | 409 | Download after the file was deleted by retention, erasure or void, or while the order is restricted/anonymised. |
| `label_tracking_locked` | 409 | A tracking row created by a label cannot be removed by hand; void the label instead. |
| `label_integrity_failed` | 409 | Downloaded bytes do not match the recorded SHA-256; nothing is returned and an alert is logged. |
| `label_retry_not_allowed` | 409 | Retry of a label that is not `uncertain`, or whose displayed attempt changed since the dialog was opened (reload and confirm again). |
| `label_void_not_allowed` | 409 | Void of a label that is not `created`/`uncertain`, carrier-mode void of an uncertain label, or whose displayed attempt changed since the dialog was opened (reload and confirm again). |
| `label_cancel_unsupported` | 409 | Carrier has no published cancellation service (Mondial Relay). |
| `label_cancel_refused` | 409 | Carrier refused the cancellation; label stays `created`. |
| `label_cancel_uncertain` | 503 | Cancellation could not be confirmed; label stays `created`. |
| `confirmation_required` | 422 | Retry or void without explicit operator confirmation. |
| `label_file_delete_failed` | 503 | Portal void could not delete the file; no state change. |
| `label_carrier_unavailable` | 503 (job only) | Transient carrier failure before sending; never returned by the Admin API for a label result. |

| ID | Observable pass condition | Sprint |
| --- | --- | --- |
| R1 | Search Mondial Relay points for `75011` with the published test credentials: sorted list, hours and closures in French, keyboard-only choice, results announced in a live region. A repeated search within 15 minutes makes no carrier call. A 7 s carrier delay gives the *temporarily unavailable* message while home delivery stays selectable. | P1.4b |
| R2 | Choose a point, change cart weight above its limit: the method disappears or PlaceOrder returns `pickup_point_unavailable`. A point removed between selection and order is refused before Phase 1. A timeout with a recent snapshot places the order and shows the badge. The order, emails, invoice and guest tracking page show the frozen point. | P1.4b |
| R3 | No request leaves the shopper's browser for a carrier, map or CDN host (Playwright network log). Credentials never appear in API responses or logs. Axe WCAG 2.1 AA at 375 and 1280 px on the picker. | P1.4b |
| R4 | The same journey with Chronopost Pickup against the real service, using the owner's account. A missing credential disables the method in the Admin with a clear message instead of failing at checkout. | P1.4c |
| R5 | Generate a Mondial Relay sandbox label and a Chronopost label: the PDF downloads, its digest matches, the parcel number appears as tracking number and in the shipment email. A crash injected after the carrier call leaves an `uncertain` label with no automatic retry. A second request while one is pending gives `label_already_exists`. Label files are deleted by housekeeping and by erasure. The real-service part, **R5e**, is deferred to **P1.7** (owner decision of 20 December 2026). | P1.4h (R5a–R5d), P1.7 (R5e) |

**Owner input:** Chronopost web-service credentials are needed before P1.4c is accepted. Whether point search works without an account is not confirmed by the published WSDL: the Admin connection test tells (section 10).

## 9. Implementation notes and verified carrier details (P1.4b)

**What is generic and what is Mondial Relay only.** Since P1.4c, two pick-up carriers share the same code. Only these points of this section belong to Mondial Relay: the 15 g minimum `Poids`, the `STAT` table, the MD5 signature, the *enseigne* format, the missing `<PoidsMaxi>`, the 24R/24L weight caps, the wheelchair wording, the closure and hours formats, the Luxembourg postcodes and the live test account. Everything else is the shared contract and applies to every carrier: eligibility on every search, cache, limits, snapshot, 7-day closure rule, pre-order check, 24-hour tolerance, payment retry, `no-store`, recipient and billing rules.

The following carrier and validation details were verified against the public Mondial Relay API1 WSDL (`https://api.mondialrelay.com/Web_Services.asmx?WSDL`) and Web Service V-5.14 documentation (`sources.md § P1.4`) during P1.4b implementation:

- **Minimum parcel weight (`Poids`):** Mondial Relay API1 V-5.14 requires `Poids >= 15` (grams). When a physical cart weighs between `1` and `14` grams, `gelyan-shipping-mondial-relay` sends `15` to `WSI4_PointRelais_Recherche` so valid light parcels are not rejected with `STAT 24`.
- **Weight on every call, including the lookup by id:** both the search and the lookup by `NumPointRelais` send the cart's current `Poids` (minimum `15`), so the carrier itself filters a point that cannot take the parcel. A lookup that returns no point for that weight is a refusal (`pickup_point_unavailable`), never an outage.
- **Missing `<PoidsMaxi>` in WSDL `PointRelais_Details`:** The live API1 WSDL does not include a `<PoidsMaxi>` element in `PointRelais_Details`. When present it is parsed and capped with the mode cap (`min(point_max, mode_cap)`). When absent, the snapshot stores no `max_weight_grams` and records instead `checked_weight_grams`, the weight the carrier accepted at the last successful lookup. A heavier cart is always re-verified with the new weight, and the < 24 h outage tolerance only applies while `cart weight <= checked_weight_grams`.
- **Per-mode weight caps:** the carrier limits are fixed in the crate: `25 000 g` for `relay` (`24R`) and `30 000 g` for `relay_xl` (`24L`). The merchant settings `max_weight_grams` (relay, `1..=25 000`) and `relay_xl.max_weight_grams` (XL, `1..=30 000`, default `30 000`) can only lower them, and each mode's price bands are validated against that mode's own ceiling.
- **`pickup_countries` and eligibility on every search:** each relay rate option lists the countries it serves for the cart weight (`ShippingRateOption.pickup_countries`); the storefront selector only offers those. `GET /pickup-points` re-evaluates `(method, country, weight)` before the 15-minute cache, so a country or mode disabled in the Admin stops being served at once (`422 pickup_country_unavailable`). Every point returned by search or lookup must belong to the requested country; a point from another country is discarded.
- **Enseigne format:** exactly 8 characters, `^[0-9A-Z]{2}[0-9A-Z ]{6}$` (trailing spaces are significant and part of the MD5 signature; only other whitespace is trimmed).
- **Closure period formats & 7-day rule:** `<Informations_Dispo><Periode><Debut>...</Debut><Fin>...</Fin></Periode></Informations_Dispo>` accepts both `YYYY-MM-DD[THH:MM:SS]` and `DD/MM/YYYY` dates. A point is excluded when every calendar day in `[today ..= today + 6]` in `Europe/Paris` falls inside an active closure period.
- **Opening-hours midnight sentinel:** `0000`–`0000` indicates a closed slot; `0000`–`2400` is normalized to `00:00`–`23:59:59` (`time::Time`).
- **Live `BDTEST13` / `TestAPI1key` account status:** As of December 2026, calling `https://api.mondialrelay.com/Web_Services.asmx` with the V-5.14 published test credentials (`BDTEST13` / `TestAPI1key`) returns HTTP `200` with `<STAT>95</STAT>` (*Merchant account not activated* — verified distinct from unknown accounts such as `NOEXIST1` which return `<STAT>1</STAT>`). Two `#[ignore]` live tests separate what each run proves: `live_api1_public_credentials_diagnostic` prints only the numeric `STAT` (never a key, digest or SOAP body), passes on `0` or `95` and fails on `97` (a reported wrong signature is never blamed on the test account; a `95` only means the service reported the account as not activated and did not report `97`, since V-5.14 does not specify whether activation is checked before the signature); `live_api1_active_account_search_75011_and_lookup_by_id` needs `GELYAN_MONDIAL_RELAY_LIVE_ENSEIGNE` and `GELYAN_MONDIAL_RELAY_LIVE_PRIVATE_KEY` of an active account and is the only full proof (search `75011`, then lookup by id). Automated CI and local E2E runs use `e2e/support/mondial-relay-mock.mjs` via the demo/preproduction-only loopback override `GELYAN_MONDIAL_RELAY_TEST_ORIGIN`.
- **`STAT` and HTTP classification:** `0` OK; `70` point not found; `99` and HTTP `408`/`429`/`5xx`/timeouts are transient (`Unavailable`, the only category the < 24 h tolerance accepts); `1`, `2`, `3`, `5`, `7`, `8`, `69`, `91`, `95`, `96`, `97` and HTTP `401`/`403` are `Misconfigured`; every other `STAT` and HTTP `4xx` is `Rejected`. Explicit refusals and configuration errors at the pre-order check clear the selection and answer `409 pickup_point_unavailable`. A per-point `<STAT>` other than `0` drops that point. A response whose `</WSI4_PointRelais_RechercheResult>` or `</soap:Envelope>` is missing, or that ends inside a point, is treated as truncated (`Unavailable`), never as a shorter list.
- **Wheelchair access:** `Accessible PMR` is shown only on an explicit positive mention in `<Information>`; negative phrasings (`NON ACCESSIBLE`, `NON PMR`, `PAS ACCESSIBLE`, `INACCESSIBLE`, `SANS ACCES`, `PMR IMPOSSIBLE`, `NON ADAPTE`, `PAS D ACCES`…, accents folded), or a negating word in the same statement (`non`, `pas`, `sans`, `aucun`, `indisponible`, `impossible`, `interdit`, `fermé`, `HS`), give `false`. Text is judged statement by statement (split on `,` `;` `.` `/` `|` and line breaks; parenthesised remarks stay with their statement, so `Accès PMR (non)` is `false`). The badge needs a complete affirmative statement, optionally followed by « oui »; questions (`Accessible PMR ?`) and qualified statements (`Accès PMR (limité)`) stay unknown.
- **Snapshot `opening_hours` slots:** written as named objects `{ "opens": "HH:MM", "closes": "HH:MM" }` exactly as in §5; rows written as `["HH:MM", "HH:MM"]` pairs by earlier builds still read back. The database CHECK requires `carrier_code` (and `shipping_method_code` on carts and orders) to be non-null and equal to the snapshot's, and every required key to be present; the predicate never yields `NULL`.
- **Pre-order consistency (3-phase PlaceOrder):** a failed pre-order check clears the cart's point only if the stored snapshot is still the one that was checked (conditional `UPDATE … WHERE pickup_point_snapshot = $checked`), otherwise `409 cart_changed`; Phase 1 compares the locked snapshot with the pre-read one; a cart weight that changed between the shipping quote and the lock answers `409 cart_changed`. When a known point capacity is exceeded by a quantity change, the cart drops the relay method instead of charging its rate. The storefront sends `expected_pickup_point_id` (the point it shows as confirmed); a different cart selection answers `409 cart_changed` and changes nothing. While the selector's `PUT /cart/shipping` is in flight, the checkout does not submit.
- **Payment retry:** a `503 payment_initiation_failed` after Phase 1 carries a `pickup_point` extension with the frozen point's public fields (`carrier_code`, `point_id`, `name`, `street_lines`, `postcode`, `city`, `country_code`), so the retry screen shows the point stored on the order.
- **HTTP caching:** every response of `/cart*`, `/checkout/*`, `/pickup-points` and `/orders/*`, including early account-guard and rate-limit rejections, carries `Cache-Control: no-store`; `/resolve` keeps its public policy.
- **Luxembourg postcodes:** `L1111`, `L-1111` and `L 1111` are accepted and sent as `1111`, identically in the storefront and the API.
- **Recipient names:** trimmed, 1–120 characters each, checked identically by the storefront and the API; `invalid_pickup_recipient` lists the failing fields under `errors` (`first_name`, `last_name`, `phone`) and the storefront focuses the first one.
- **Billing in relay mode:** a distinct billing address already entered (« Adresse de facturation identique » unchecked) stays the billing address when switching to a pick-up method; the shopper's own address block is never overwritten, so going back to home delivery restores it.
- **Recipient mobile phone validation & E.164 normalization:** Required when placing a pick-up point order (`invalid_pickup_recipient`, HTTP 422). Whitespace, hyphens, dots, and parentheses are stripped; leading `00` is rewritten to `+`. Accepted per destination country:
  - **France (`FR`):** `0[67]XXXXXXXX` or `+33[67]XXXXXXXX` (9 national digits) → `+33{6|7}XXXXXXXX`.
  - **Belgium (`BE`):** `04XXXXXXXX` or `+324XXXXXXXX` (9 national digits) → `+324XXXXXXXX`.
  - **Luxembourg (`LU`):** `6XXXXXXXX` or `+3526XXXXXXXX` (9 national digits) → `+3526XXXXXXXX`.
- **Label methods (`supports_labels`, `create_label`):** Intentionally not added to `ShippingCarrier` in P1.4b; added in P1.4h together with `shipment_labels` (§11).

### Mondial Relay API2 labels (P1.4h)

Source: Dual Carrier API V-2.7.1 (`sources.md § P1.4`). The document names the production endpoint `https://connect-api.mondialrelay.com/api/shipment` and its sandbox `https://connect-api-sandbox.mondialrelay.com/api/shipment`, the `ShipmentCreationRequest`/`ShipmentCreationResponse` trees, the `OutputFormat` values `A4`/`A5`/`10x15`, `OutputType` `PdfUrl`, the delivery modes `24R`/`24L`, the collection mode `CCC`, the error-code table and **no error-response XML example**.

- **Origin.** Chosen by the server only: `GELYAN_MONDIAL_RELAY_API2_ENVIRONMENT` is `sandbox` (default) or `production`; any other value stops the server at start-up. A merchant can never change it. In demo or pre-production, `GELYAN_MONDIAL_RELAY_TEST_ORIGIN` points API1 and API2 at a literal loopback mock. In demo without that mock, labels are synthetic and zero network call is made.
- **Credentials.** `GELYAN_MONDIAL_RELAY_API2_LOGIN`, `GELYAN_MONDIAL_RELAY_API2_PASSWORD` and `GELYAN_MONDIAL_RELAY_API2_CUSTOMER_ID` are read only from the server environment (not Admin configuration), never echoed and never logged; the Admin reports presence only. The customer id follows the published `^[0-9A-Z]{2}[0-9A-Z ]{6}$` format (the same shape as the API1 *enseigne*).
- **Request.** `Context` (Login, Password, CustomerId, Culture `fr-FR`, VersionAPI `1.0`), `OutputOptions` (OutputFormat = Admin `label.format`, OutputType `PdfUrl`), one `Shipment` with `OrderNo` = the 15-character label reference (`LBL-` + 11 uppercase hex digits of the SHA-256 of the label id, unique in the database, valid for `[0-9A-Z_-]{0,15}`), `ParcelCount=1`, `DeliveryMode Mode=24R|24L` (`relay` → `24R`, `relay_xl` → `24L`) with `Location=<frozen point id>`, `CollectionMode Mode=CCC Location=""`, one `Parcel` whose `Weight` is the confirmed grams (`Unit=gr`), and the sender/recipient addresses restricted to the fields the carrier needs (name, street, postcode, city, country, phone, e-mail) plus the frozen point. No product content is sent.
- **Response and PDF.** One `Shipment@ShipmentNumber` and one `Label/Output` URL. The URL is fetched by a bounded GET, with no redirect and no credentials, only when its host is one of the two official API2 hosts, the documented `connect.mondialrelay.com` host or the exact loopback test origin; userinfo, fragments and any other host are refused. An allowlisted host returned with `http` is upgraded to `https`; the loopback mock stays `http`. The PDF is at most 5 MiB and must start with `%PDF-`; any download failure, invalid PDF or bad URL is uncertain.
- **Errors and uncertainty.** `StatusList` is read from attributes or child elements (`Code`/`Level`/`Message`), because the specification gives the field names without an example; this is an assumption to settle by R5e in P1.7. Warnings never block. Documented `Error`/`Critical` codes: `10001`/`10005` → credentials refusal; `10000`, `10002`–`10004`, `10006`, `10007`, `10066`, `10067`, `10079` → contract/configuration refusal; `10012` sender; `10013` recipient; `10033`/`10034` weight; `10054`/`10071` unknown point; `10072`–`10075` closed or unavailable point; `99998`/`10061` invalid request; any other documented error → definite refusal. `10078`, `10080`, `10081`, `-1` and `99999` → uncertain (they can occur after routing or registration). Unknown codes, a missing/duplicate shipment or output, truncated XML and unreadable bodies → uncertain. HTTP `401`/`403` → credentials refusal; `404` → contract refusal; `429` → quota refusal (`failed`); other `4xx` → definite refusal; `408`, `3xx`, `5xx` → uncertain. Only a connect/DNS/TLS failure or connect timeout before any byte is sent is retryable automatically (`UnavailableBeforeSend`); every other transport failure is uncertain.
- **Tracking and cancellation.** Fixed template `https://www.mondialrelay.fr/suivi-de-colis?numeroExpedition=<parcel>`; merchant portal `https://connect.mondialrelay.com`. The approved sources publish no cancellation service: a created Mondial Relay label is voided only after the operator confirms on the portal.

## 10. Implementation notes and verified carrier details (P1.4c)

Sources: the public `PointRelaisServiceWS` WSDL and the public Shopify module guide 1.2.1, read as documentation (`sources.md § P1.4`). **No call to the real service has been made yet.** Every "assumption" below must be settled by R4 with the owner's account.

### What the WSDL guarantees

- Endpoint `https://ws.chronopost.fr/recherchebt-ws-cxf/PointRelaisServiceWS`, SOAP 1.1 document/literal, empty `soapAction`, namespace `http://cxf.rechercheBt.soap.chronopost.fr/`, unqualified child elements in a fixed order.
- `recherchePointChronopostInter` and `rechercheDetailPointChronopost` take the account and password as plain elements and return a mandatory integer `errorCode`, an optional `errorMessage` and a list of points.
- It documents **no** unit, date format, weekday numbering, error number or message text, and publishes no test account. The module guide mentions a preconfigured test contract but gives no value: ask Chronopost for one before R4.
- The guide says that Corsica may carry a supplement. Gelyan does not add it: the Admin says so next to the weight bands, and the merchant includes it in the price.

### Requests

| Field | Sent | Status |
| --- | --- | --- |
| `accountNumber`, `password` | 8 digits and 6 digits, checked before any call | Format from the public guide |
| `zipCode`, `city`, `countryCode` | What the shopper typed; `city` only when given, 100 printable characters at most (control characters are refused with `invalid_city` before any call); `FR` only | WSDL |
| `productCode` | Contract value typed by the merchant, 1 to 4 letters or digits | The guide says it depends on the contract: there is no default |
| `weight` | Exact cart weight in grams. The search cache is keyed by this exact weight: Chronopost publishes no capacity tiers, so a rounded weight could hide a point | **Assumption** (unit) |
| `shippingDate` | Today in `Europe/Paris`, `DD/MM/YYYY` | **Assumption** (format) |
| `maxPointChronopost` | Points asked, 1 to 20 | WSDL |
| `address`, `type`, `service`, `maxDistanceSearch`, `holidayTolerant`, `language`, `version` | Not sent: their values are undocumented | **Assumption**: they are optional in the WSDL |

A wrong unit or date format should make the carrier refuse the request, which withdraws the method, or answer without any point, which the Admin test reports as abnormal. The other delivery modes keep working. **A wrong weekday numbering is different: it would show opening hours shifted by one day, with no error, and freeze them in orders.** R4 must therefore compare the days with the Chronopost site before any real use.

### Answers

| Field | Reading |
| --- | --- |
| `actif` | Must be `true`, otherwise the point is dropped |
| `codePays`, `codePostal` | Mainland France and Corsica only. `97…` and `98…` are dropped: another offer and another VAT territory |
| `poidsMaxi` | `0` or unreadable: unknown. `1` to `30`: kilograms (**assumption**). Larger: grams. Always capped at 20 kg or at the merchant's lower limit |
| `jour` | `1` = Monday (**assumption**). Any day out of range, repeated or unreadable makes the whole table unknown, and no hours are shown |
| `listePeriodeFermeture` | `xs:dateTime` read as a Paris day. A nil or completely empty element is no closure. A period with a missing or unreadable date drops the point: it might be closed. Without a time zone, only `HH:MM:SS` with an optional all-digit fraction is accepted |
| `accesPersonneMobiliteReduite` | Badge only for `true`. A mandatory boolean cannot say "unknown", so `false` shows nothing |
| `typeDePoint`, `pudoType`, name | "Consigne automatique" or "Commerce de proximité" when a known word is present, else "Point relais" |

A day the carrier lists without opening slot shows « Fermé ». A day missing from a partial list shows « Non communiqué ». This rule is now shared by both carriers: Mondial Relay keeps only the days whose `Horaires_*` element is present (P14C-011).

An answer is read only when the envelope and its single `Body` are in the SOAP 1.1 namespace, the body holds exactly one `<operation>Response` in the service namespace, with exactly one `return` and one `errorCode`. A detail lookup must come back as `rechercheDetailPointChronopostResponse`. Anything else is `Unavailable`.

### Error classification

Error numbers are undocumented. The classification therefore never guesses a success or an outage from a number or a text. The first matching line applies.

| Answer | Category | 24-hour tolerance |
| --- | --- | --- |
| HTTP `408`, `429`, `502`, `503`, `504`, whatever the body says | `Unavailable` | Yes |
| Timeout, no connection | `Unavailable` | Yes |
| HTTP `401`, or `403` with a SOAP body, whatever its fault code or text | `Misconfigured` (credentials) | No |
| HTTP `403` with another body, such as a firewall page | `Rejected` | No |
| `Server` fault, or other `5xx`, unless its text explicitly refuses the password, the login or the credentials ("mot de passe invalide", "compte inconnu", "accès refusé"), or says that the account itself is suspended, closed or blocked ("compte suspendu", "blocked account"). "Connexion refusée" and "timed out" describe the transport and refuse nobody | `Unavailable` | Yes |
| Non-zero code or `Client` fault whose text names the account, the contract, the password or a denied access | `Misconfigured` (credentials) | No |
| A fault code whose local part starts with `Client.` (`soap:Client.Authentication`…) | Same as `Client`: never the outage tolerance | No |
| Same, naming the product | `Misconfigured` (product) | No |
| Any other non-zero code, `Client` fault or HTTP `4xx` | `Rejected`, only the number is logged | No |
| Truncated, oversized, non-XML, multipart, DTD, or missing `errorCode` | `Unavailable` | Yes |
| `errorCode` `0` | Accepted | — |

An explicit refusal of the account wins over incident words in the same text (« Compte refusé : erreur technique » is a refusal). A text that only speaks of an incident ("indisponible", "technique", "temporarily"…) never blames the account. In a detail answer, « identifiant » names the point, not the account. A generic denial that names the product is a product refusal. With a non-zero code it stays `Rejected`, without tolerance: the code says that the carrier answered. The city or point id typed by the shopper is removed from the text first. Carrier text is never logged nor shown. The words are a stopgap: R4 must replace them with the real error numbers. **Known limit until R4:** no word list classifies every text right. A carrier fault that refuses the account in words the list does not know (« Authentication failed », « Contrat inconnu ») is read as an outage, and a fault from an internal system that uses account words (« ORA-28000: the account is locked ») is read as a refusal. The first keeps the method offered and answers 503; the second withdraws it for one hour while the other modes keep working. Business refusals are expected in `errorCode` (the WSDL requires it), which this limit does not concern. R4 records the real codes and texts of a wrong password, an unknown account and an outage, and the classification then rests on the codes.

Only UTF-8 answers that are not multipart are read. Another format looks like an outage. The live diagnostic tells the two apart.

### Withdrawing the method (R4)

- The method is offered only when the module is enabled, the account, password and product code are valid in form and readable, and the carrier has not refused them recently. The configuration of a scope, secrets included, is read in one query. A stored secret that cannot be decrypted (rotated key, damaged row) takes Chronopost out of checkout and shows « Indisponible » in the Admin, or « Désactivé » when the module is off; the other delivery modes and the Admin settings keep working, and typing the secret again brings the method back (P14C-004).
- **A shopper's request never withdraws the method by itself**, because the shopper controls the postcode, the city and the point id. When it is refused, Gelyan runs the synthetic search of the Admin test, at most once a minute per account. It runs on its own with its own 6-second limit, so a slow carrier or a shopper who leaves cannot cancel it. The shopper waits for it only within the 6 seconds of the request. An Admin test that finishes meanwhile has the last word. Only that search decides:

| Synthetic search | Effect |
| --- | --- |
| Accepted | The method stays. The shopper's request was refused, not the account |
| Account or product refused | Withdrawn for one hour |
| Refused for an unknown reason | Withdrawn for ten minutes, status "Recherche refusée" |
| Outage | Nothing changes. The shopper's refusal still opens no tolerance |

- If the account is refused less than a minute after an accepted check, shoppers first read that their point or postcode is unavailable. The next refusal after that minute withdraws the method.
- A point refused with an unknown code is an ordinary unavailable point and starts no synthetic search.
- The memory is keyed by a SHA-256 of the account, password and product code. Saving other values or a successful Admin test lifts it at once. An Admin test never resets the one-a-minute pace of automatic synthetic searches, and a synthetic search overtaken by an Admin test records nothing. It holds at most 64 accounts: expired entries go first, then only the oldest one. It lives in each server process: after a restart, or on another instance, the first refusal is checked again.
- **Proof before a point is kept.** The detail lookup sends neither product nor weight. A point chosen or ordered therefore needs, within 15 minutes, a search accepted with the current account and product (a shopper search or the synthetic search). Without one, the synthetic search runs first; a refusal of the product withdraws the method, an outage refuses this point only. When the point publishes no capacity, Gelyan also searches its postcode and city with the parcel's exact weight and product; the point must be in that answer, else it is unavailable (P14C-001, P14C-002).
- When the method chosen in a cart is no longer offered, the checkout says so, gives the focus back to the delivery modes and does not send the order. This also covers an account refused while the order is being placed, and a shop where no other mode is left. While the delivery modes cannot be reloaded, no order is sent either.
- **The outage tolerance is bound to the settings.** The snapshot records an opaque version of the carrier's settings (a SHA-256 of the scope, path and last change of each stored value of its module, never a value) read before the carrier accepted the point. At order time, a point may use the 24-hour tolerance only if that version is still the current one. Any save or reset of the module's settings since the choice, including a new account or product code, makes an outage refuse the point instead. A snapshot without version, from before this rule, never uses the tolerance (counter-review of P14C-001). The version is also re-read inside the order transaction, under a shared advisory lock on the module's settings (`gelyan:module-settings:<module_id>`) that every settings save takes exclusively: a save committed during the carrier call makes the order refuse the point (409 `pickup_point_unavailable`), and a save started later waits until the order commits. This also applies when the carrier answered.
- The search cache key includes a version of the account and product (a per-process hash of their fingerprint): a change of either is never served from the old answers. The choice of a point and the order always call the carrier.
- The checkout places an order only after the latest reload of the delivery modes has answered, and against the modes it returned. A reload that fails blocks the order until one succeeds (P14C-003).
- No delivery time is announced for Chronopost: no public source gives one for the merchant's contract.

### Admin connection test

- It searches `75001` with 1 kg and no customer data. It needs a configuration-writer role and is limited to 10 tests per administrator in 10 minutes, all carriers together; beyond, `429` with `Retry-After`.
- At global scope, the Admin sends the first channel and its first store explicitly and names that shop next to the status.
- Without credentials it sends the search without account. The answer tells whether the service requires one, which settles the open question of section 8.
- Success means that the carrier accepted the search. It does not prove that the service checks the password: R4 must also try a wrong one. An accepted search without any point in the centre of Paris is reported as abnormal.
- Outcomes: search accepted, no point returned, refused credentials, refused product code, search impossible without an account, reachable without an account, refused request (number only), service unavailable, calls disabled.
- In demo mode without `GELYAN_CHRONOPOST_TEST_ORIGIN`, no call leaves the server and the method is not offered. That variable accepts a literal loopback address only, in demo or pre-production. Calls to it ignore `HTTP_PROXY`, so they stay on the machine.

### Shared code

`gelyan-shipping-support` holds what both crates need: clock, HTTP client and time limits, safe XML reading with namespaces resolved, loopback origin, distance sort and closure rule. Each carrier says whether it reads the body of an HTTP error: Chronopost does (SOAP faults), Mondial Relay does not and returns at once. Weight bands of both carriers are edited as a table in the Admin; a repeated (country, method, limit) is refused on its row. Cache key, snapshot, limits and checks were already keyed by carrier. P1.4c fixed the places that were not: the Admin status and test texts, the storefront selector (a snapshot now counts only for its own carrier and method) and the server start-up. No migration was needed.

### ShippingServiceWS labels and TrackingServiceWS cancellation (P1.4h)

Sources: the published `ShippingServiceWS` and `TrackingServiceWS` WSDLs and the module guide 1.2.1 (`sources.md § P1.4`). The WSDLs fix elements, order and XML types but document no units, no format selector and no error numbers or texts. No real call has been made; every assumption below must be settled by R5e in P1.7.

- **Operation.** `shippingMultiParcelV7` is the latest operation that carries the relay id: `idRelais` exists only in `refValueV2`, used by `shippingMultiParcelV3`–`V7`; `shippingV7` uses `refValue` and cannot carry a relay point. Its result is `resultMultiParcelExpeditionValue` with `resultMultiParcelValue/skybillNumber` and `resultMultiParcelValue/pdfEtiquette` (base64).
- **Request.** `headerValue` account number/sub-account 0; `shipperValue` and `recipientValue` with their mandatory pre-alert fields 0; `customerValue` as the merchant payer; `refValue` with `shipperRef` = the label reference and `idRelais` = the frozen point id; `skybillValue` with `productCode` = the Admin contract product code; `skybillParamsValue` with `mode` and `withReservation=0`; `numberOfParcel=1`; `password`.
- **Assumptions (to settle by R5e in P1.7).** Weight in kilograms formatted exactly from integer grams with `Decimal` (never a float), `weightUnit` `KG`; `height`/`length`/`width` = `0` (the WSDL type requires them while the guide says dimensions are optional); `shipHour` = current hour in `Europe/Paris` (required integer); `skybillParamsValue.mode` = `PDF`; `customerValue` = the merchant/payer; `service`, content and customs fields omitted; the Admin label format is recorded with the label but not transmitted, because the WSDL exposes no format selector — the carrier's PDF is used as-is.
- **Response and PDF.** SOAP 1.1 envelope and single Body, exactly one `shippingMultiParcelV7Response` in the service namespace, exactly one `return` with a mandatory `errorCode`. `errorCode=0` requires exactly one non-nil `resultMultiParcelValue` with one safe `skybillNumber` and one `pdfEtiquette`; base64 is decoded ignoring whitespace, bounded to 5 MiB and must start with `%PDF-`. Missing/multiple results, invalid base64 or invalid PDF → uncertain.
- **Errors, SOAP faults and uncertainty.** The SOAP error body is read even on non-2xx responses, because CXF reports SOAP faults — including an invalid account, password or product — with HTTP 500 or 403. On `400`/`403`/`404` and on `5xx` except gateway `502`–`504`, a parseable SOAP `Fault` is classified before the HTTP status: a `Client` fault naming the account, password or contract → misconfigured; naming the product → product refusal; any other `Client` fault → definite refusal; a `Server` fault → uncertain (even when its text names an account, so an outage is never blamed on the credentials). Status-first cases: `401` → credentials refusal; `408`, `502`–`504`, `3xx`, timeout, truncated/oversized/non-XML/multipart/DTD answer or missing `errorCode` → uncertain; `429` → quota refusal (`failed`); other `4xx` without a usable fault → definite refusal; connect/DNS/TLS/connect-timeout before send → retryable. Non-zero `errorCode` answers and `Client` faults returned with HTTP 200 follow the same text classification. Only the numeric `errorCode` may be logged; the carrier text is never logged or shown. The classifier is a stopgap until R5e (P1.7) records the real numbers and texts.
- **Cancellation.** `TrackingServiceWS.cancelSkybill` with account number, password, language `fr-FR` and `skybillNumber`; `errorCode=0` confirms. The guide says to wait a few minutes between creation and cancellation and that only letters not yet taken in charge can be cancelled; a refusal keeps the label `created`. The call is made outside any transaction, once, only after explicit operator confirmation; a timeout or `5xx` keeps the label `created` and answers `label_cancel_uncertain`.
- **Credentials.** `GELYAN_CHRONOPOST_ACCOUNT_NUMBER` and `GELYAN_CHRONOPOST_PASSWORD` only from the environment (no fallback to Admin secrets); the product code stays the Admin `product_code`; the Admin shows presence only.
- **Tracking and portal.** Fixed template `https://www.chronopost.fr/tracking-no-cms/suivi-page?listeNumerosLT=<parcel>`; portal `https://www.chronopost.fr/`.

`gelyan-shipping-chronopost` now contains `shipping.rs` for `shippingMultiParcelV7` and `TrackingServiceWS.cancelSkybill`; its search code is unchanged.

## 11. Implementation notes (P1.4h)

### What was built

- **Extension contract (`gelyan-ext`, zero Axum).** `LabelFormat`, `LabelParty`, `LabelPickupPoint`, `LabelRequest`, `LabelResult`, `CancelLabelRequest`, typed `LabelError` (`Rejected`, `Misconfigured`, `UnavailableBeforeSend`, `Uncertain`) with sanitized `LabelFailureReason`, `LabelReadiness`/`LabelReadinessStatus`, `LabelSettings` and the `ShippingCarrier` methods `supports_labels`, `label_readiness`, `label_settings`, `create_label`, `supports_label_cancellation`, `cancel_label`, `label_tracking_url` and `label_portal_url`. `gelyan-shipping-standard` keeps `supports_labels() == false`. A carrier never resolves a merchant origin, and `LabelRequest` carries no credential.
- **Migration 37** (`20260101000037_p1_4h_carrier_labels.sql`; migration 36 was taken by P1.4g). It does not depend on any table from P1.4e, P1.4f or P1.4g, so merge order does not matter. It creates `shipment_labels` and its invariants (attempt-scoped key, digest/format/parcel/file coherence, `generation` request owner, `file_cleanup_*` retry schedule, final `anonymized_at`, partial active-label index, unique `idx_shipment_labels_carrier_reference`, state-machine guard refusing `DELETE` for every role), `shipment_tracks.source_label_id` with a partial unique index, `label_orphan_files` with `next_attempt_at`, `privacy_subject_shipment_labels` (recipient-filtered like the shipments export), `privacy_erasure_label_files`, the `SECURITY DEFINER` helpers `label_files_due_for_retention(cutoff, now, limit)` and `recover_label_attempts_with_orphans`, the extended order-anonymisation scrub, and the `gelyan_app` grants (`SELECT, INSERT, UPDATE` on labels — the guard reserves `anonymized_at` to the owner's order-anonymisation transition; `SELECT, INSERT, UPDATE, DELETE` on `label_orphan_files`; `EXECUTE` on the helpers).
- **State machine.** `requested` → `created` | `failed` | `uncertain`; `uncertain` → `requested` only with a recorded operator retry; `created` | `uncertain` → `voided`; `failed` and `voided` are immutable, except the owner-only final order-anonymisation transition which clears recipient data. All transitions are conditional `UPDATE … WHERE status = … RETURNING` statements backed by the database trigger. `requested` carries no artifact; `created` requires parcel number, format, SHA-256 and, until deletion, the private key — except after final anonymisation, where the parcel number and free-text reasons are wiped while the digest/format/audit stay; `file_deleted_at` and `label_storage_key` are coupled; `attempts`, attempt timestamps, operator retry fields and void fields have dedicated checks.
- **Request and worker.** `POST /api/admin/v1/shipments/{id}/labels` locks the shipment, refuses terminal shipments, non-physical shipments, carriers without label support, an incomplete configuration (`409 label_configuration_incomplete`) and an active label (`409 label_already_exists`, also enforced by the unique index under concurrency), then inserts the `requested` row (`generation = 1`) and a `shipping.create_label` job (payload: label/shipment ids + `generation`) in one transaction. The carrier reference is `LBL-` followed by 11 uppercase hex digits of the SHA-256 of the label id (15 characters, valid `OrderNo`/`shipperRef`), unique in the database: it is never taken from the UUIDv7 timestamp bits, which only change every millisecond and would give every label of a bulk batch the same reference. The worker verifies `payload.generation` before any action, starts an attempt durably **before** calling the carrier (incrementing `attempts` and stamping `attempt_started_at`), calls the carrier outside any SQL transaction, writes the PDF first, then records digest, parcel number, format and the tracking row in a short transaction.
- **Crash and uncertainty.** An open attempt (worker killed or lease lost) is never restarted: a re-run of the job or the maintenance sweep marks the label `uncertain` with `failure_category = interrupted` and makes no carrier call. The recovery path must win the conditional `requested → uncertain` transition and record the attempt-scoped orphan key atomically **before** deleting the file; a concurrent creation makes it lose and leaves the PDF intact. A stale job from an older `generation` is a no-op even after a confirmed retry. A definite refusal becomes `failed`; only `UnavailableBeforeSend` clears the attempt marker so the job may retry. A pending request whose job is dead is failed by maintenance. `uncertain` is never retried automatically. `save_created` reconciliation on a fresh connection distinguishes a committed row (keep PDF), an open attempt (conditional close + orphan), a superseded attempt (re-read references and remove only its own unreferenced attempt-scoped key) and an unavailable database (leave the attempt/file for recovery), so a lost COMMIT acknowledgement never deletes a valid PDF. If the conditional close loses (`LostRace`), the reconciliation re-reads `shipment_labels.label_storage_key` after the winning transaction has committed: a live reference, or any database doubt, keeps the PDF — only an unreferenced key is removed (an orphan row alone is a cleanup request for that exact attempt key, not a live reference). A regression test holds the winning `created` transaction uncommitted while the reconciliation probes `requested`, then commits it before the close returns zero rows.
- **Operator retry.** `POST /api/admin/v1/shipment-labels/{id}/retry` requires `confirm: true`, records the operator, timestamp and optional reason on the row, adds an order-history entry, increments `generation`, keeps the same carrier reference and creates a new job carrying that generation. The database refuses `uncertain → requested` without both the operator and its timestamp and without a generation increment; an older job can no longer touch the new generation. The Admin label DTO exposes an opaque `attempt_version` (`generation:attempts:started-at nanos`); retry and void request bodies must echo it. The server compares it with the current row immediately after reading, before any carrier call, file deletion, tracking change, readiness work or new job, and again in the final SQL transition; a stale dialog or missing token answers `409 label_retry_not_allowed` / `label_void_not_allowed` with no side effect and must be confirmed again. The DTO's `retry_allowed` also reflects the shipment being labelable and the carrier being ready; the portal link stays offered when retrying is refused.
- **Void and cancellation.** Chronopost uses `TrackingServiceWS.cancelSkybill` outside any transaction; Mondial Relay has no published cancellation service and uses operator-confirmed portal cancellation. An uncertain label can only be voided through the portal path. A void deletes the file, clears the key, stamps `file_deleted_at`, removes exactly the tracking row created by the label (`shipment_tracks.source_label_id`) and keeps the parcel number and digest. The request must echo the displayed `attempt_version`, checked before any carrier call or file deletion; the final transition compares the `generation`, `attempts` and `attempt_started_at` read before the carrier/storage work (a stale dialog or portal confirmation is refused with `409 label_void_not_allowed`), and the carrier-confirmed orphan-key insert happens **inside** the void transaction so a rollback leaves neither orphan row nor audit note. If storage deletion fails after a carrier-confirmed cancellation, the label is still voided (never downloadable) and the exact attempt-scoped key is recorded for the sweep; portal-mode deletion failure aborts before any DB change with `503 label_file_delete_failed`. If the DB transition fails after a carrier-confirmed cancellation, the API answers `label_cancel_uncertain` and the Admin offers an explicit portal reconciliation (`mode: portal`) for a created Chronopost label, with no second carrier call. A carrier refusal or an unconfirmed cancellation leaves the label `created`.
- **Download.** `GET /api/admin/v1/shipment-labels/{id}/file` requires the label permission, answers `Cache-Control: no-store`, `409 label_not_ready` before creation, `409 label_file_deleted` after deletion/void **or when the order is restricted/anonymised** (even if a failed storage delete left the key), verifies the SHA-256 **before** sending any byte and refuses a mismatch with `409 label_integrity_failed` while logging an alert. The object is size-checked through `metadata` (at most 5 MiB) and read through a bounded stream of limit + 1 byte before digest verification; a file missing from storage is reconciled as deleted.
- **Bulk.** `POST /api/admin/v1/orders/labels` accepts 1..=100 order ids and loops shipment by shipment: one transaction and one job per eligible shipment, no carrier call in the request. The report has one entry per shipment (`requested`, `rejected`, `already_exists`, `not_supported`) and one `rejected` entry for an order without any shipment. The weight is prefilled from the shipment items; **every physical line must have a known positive product weight**, otherwise the shipment is reported as `rejected` and no job is created, so a mixed parcel is never priced or sent from part of its contents. The merchant opens the order to enter the weight manually.
- **Retention and erasure.** Housekeeping deletes label files 90 days after the shipment is delivered (using `delivered_at`, so a later non-terminal edit does not extend the clock), returned or canceled, or immediately when the order is erased or anonymised, then clears the key and stamps `file_deleted_at`; the row keeps the parcel number and digest until final anonymisation. P1.3c erasure deletes the files of the erased orders immediately after the erasure transaction commits (idempotent on replay), and the RGPD export lists the parcel numbers (`shipment_labels`, format version 2.5) in both the access and portability scopes, applying the same recipient filter as the shipments export (a label for a different recipient is omitted). If a file cannot be deleted during erasure, the API answers `503 erasure_label_files_pending` with a message saying the erasure itself succeeded; replaying the action retries the files. The retention sweep runs as `gelyan_app`, which RLS prevents from seeing a restricted erasure archive or an anonymised order; it therefore selects due files through the `SECURITY DEFINER` helper `label_files_due_for_retention(cutoff, now, limit)`, which returns only due label files. Files whose deletion failed at the moment (carrier-confirmed void, crash between the storage write and the result save) are recorded in `label_orphan_files` by exact attempt-scoped key and retried by the same sweep; crash recovery and its orphan record are written atomically by `recover_label_attempts_with_orphans`. Failed cleanups are deferred with exponential backoff and the sweep rotates past them (bounded pages), so 100 permanently failing keys cannot starve the 101st. Local media temp files of a private label key are removed on failure and by key deletion/cleanup; in addition, the worker maintenance pass sweeps abandoned `.tmp-*` siblings anywhere under `shipping-labels/` once they are older than the five-minute safety age (bounded scan; a fresh temp that may belong to an active write is protected), covering a late temp write whose key was already closed and whose orphan row was consumed. Final order anonymisation wipes the label's parcel number and free-text retry/void reasons, and the offline erasure journal replay also removes restored label PDFs and orphan keys (failing if storage is unavailable). A failed deletion is therefore retried even when the operator never replays the action.
- **Customer surfaces.** Generating a label adds the parcel number as a `shipment_tracks` row with a URL built by the carrier crate. That generated row is locked: deleting it by hand answers `409 label_tracking_locked`; only voiding the label removes it, while manually entered rows stay editable. Marking the shipment shipped sends the P1.3a shipment email with the parcel number and its tracking link; the customer area and guest tracking show the same row. A label created or retried after the shipment was marked shipped does not re-emit the frozen dispatch email; the Admin warns the operator and the link remains in the customer area/guest tracking. A manually typed tracking URL is never turned into a link in the email (only a track created by a label is trusted).
- **Admin settings and permissions.** `GET /api/admin/v1/shipping/label-carriers/status` reports readiness and presence of credentials only. The new permission « Expéditions — étiquettes » (`SHIPMENT_LABEL_ROLES`: `super_admin`, `admin`) guards every label write and download route. Every admin can read label states in the shipment panel; the label recipient preview is masked server-side for a role without the customer-data permission (`operator`), and no action button is shown to it. `operator` requests answer `403 insufficient_role`.
- **Demo mode.** In demo without a loopback carrier mock, both carriers produce a synthetic PDF clearly marked « DÉMO », with a `DEMO-…` parcel number, and no network call; the label readiness status is `demo`. In demo/pre-production with the local mocks, labels go to the fake servers. The mocks implement success, weight/point refusal, invalid credentials, quota, timeout, truncated answer, invalid PDF and slow answer, plus Chronopost cancellation success/refusal/timeout.
- **Runtime safety.** In pre-production without a loopback mock, and in production with Mondial Relay still on the sandbox origin, label operations are disabled (no real carrier call). Production Chronopost remains live only when credentials are configured; the operator sees the readiness message. A loopback PDF URL test origin refuses any URL that is not the exact loopback origin (it never falls through to the official hosts), and the XML parser refuses malformed/duplicate attributes and ambiguous business fields as uncertain.
- **Admin UX.** Label dialogs lock implicit closing (Escape/backdrop) while a request is in flight and report the result once. Polling keeps the last reliable shipment list on a transient error, shows a French retry message and recovers; a failed label enrichment after a committed shipment mutation returns the validated shipment with the label projection marked temporarily unavailable. Label history notes are rendered in French without raw carrier/mode codes; the generate button is secondary when several shipments are eligible; configuration errors direct credentials to the server administrator and sender/product settings to Livraison.

### Spec decisions and deviations

- **Migration number.** Migration 36 was taken by P1.4g; this sprint uses 37. `shipment_tracks.source_label_id` and the `shipment_labels` audit/attempt columns are additive to §7.
- **Credentials for labels come only from environment variables.** This deliberately narrows §3 for P1.4h: the Admin never stores or echoes label credentials, it only reports presence; Chronopost label credentials do not fall back to the P1.4c Admin secrets. The existing Admin settings for search are unchanged. The names are documented in `.env.example` (names only).
- **Mondial Relay sandbox/production** is server-selected (`GELYAN_MONDIAL_RELAY_API2_ENVIRONMENT`, default `sandbox`); the merchant cannot change it. Chronopost publishes no sandbox: production is the only real origin, and loopback is allowed only in demo/pre-production.
- **Chronopost label format** is recorded on the label but not transmitted (the WSDL exposes no format selector); the carrier's PDF is used as-is. The Mondial Relay format is transmitted as `OutputFormat`.
- **Void semantics.** Voiding deletes the label file immediately (a voided label must not be printable), removes only the tracking row it created, and keeps the parcel number and digest for audit. If the shipment was already marked shipped, its status is left to the merchant and the customer should be informed separately; this is documented rather than silently changing P1.2 state.
- **Review fixes (second independent review).** P14H-001 to P14H-041 are addressed as described in the bullets above: open-order download guard, recipient-filtered export, attempt/generation ownership, recovery/commit reconciliation, atomic void orphan, local temp cleanup, sweep fairness, pipeline/tracking locks, bulk weight completeness, anonymisation wipe, export notice, enrichment fallback, XML strictness and Admin interactions. R-012 (two concurrent carrier-mode voids may both call cancellation; single DB winner, dialogs locked while busy) and the deferred-sweep delay for an orphan recorded before a later erasure remain the accepted low-risk residuals.
- **Tracking links.** The fixed public templates and portals were added to `sources.md`. A tracking URL built by a carrier crate is trusted in the shipment email; a URL recorded by hand is not.
- **Manual tracking URLs.** A manually entered `https://` tracking URL is recorded but never turned into a link in the shipment e-mail, the customer area or guest tracking; only a row created by a carrier label may expose a link. The tracking number itself remains visible everywhere.
- **Operator masking scope.** The label recipient preview is masked server-side for a role without the customer-data permission; the existing order-detail and shipment-address endpoints keep their P1.2 order-view permission (this sprint does not change order-level customer-data access), and the label screens use the masked preview only.
- **Retry reason.** The operator retry always records who and when; the optional note is kept when supplied. An explicit confirmation checkbox is mandatory in every case.
- **Recipient address for pick-up shipments.** The carrier recipient address is the frozen relay-point address, while the recipient name, phone and e-mail are the shopper's confirmation data. R5e (P1.7) must confirm that both carriers accept this shape for a relay delivery.
- **Erasure orphans.** The erasure endpoint deletes live label files immediately (and offers an idempotent replay in the Admin after `503 erasure_label_files_pending`). An object already recorded in `label_orphan_files` for an order that is erased later is cleared by a later housekeeping sweep (hourly run; failed deletions are deferred with exponential backoff), not by the erasure call itself.
- **Concurrent carrier-mode voids.** Two concurrent carrier-mode confirmations can each reach the cancellation service; the database keeps one winner, no false cancellation is recorded, and the Admin disables the action while it is busy. A claim marker or advisory lock would be required to guarantee a single carrier call across processes; accepted as a low-risk residual.
- **RGPD export format 2.5** adds `shipment_labels` (parcel numbers, carrier reference, status, dates) to the access export and the parcel numbers to the portability subset. The privacy export format specification and its version test were updated accordingly.
- **Order-history audit.** Label request, confirmed retry and void append an order-history entry naming the operator and the label reference (no personal data).
- **Mondial Relay API2 `StatusList` XML shape** (attributes vs child elements) and the **Chronopost field assumptions** listed in §10 are unverified; R5e (P1.7) must settle them before production label activation.
- **R5e deferred to P1.7 (owner decision, 20 December 2026).** P1.4h is delivered and reviewed on R5a–R5d; its code may be merged with R5e open. R5e remains the production activation gate: keep `GELYAN_MONDIAL_RELAY_API2_*` and `GELYAN_CHRONOPOST_*` label credentials unset in production until P1.7 closes it. The ignored live tests and the walkthrough checklist remain the P1.7 script; P1.4h's own acceptance does not include real-service execution.

### Acceptance status

| Criterion | Evidence | Status |
| --- | --- | --- |
| R5a (fake servers) | Mondial Relay and Chronopost labels generated through the Admin API and real carrier crates against in-process fake servers; PDF downloaded with `no-store` and matching digest; parcel number in shipment, dispatch email, customer area and guest tracking. `crates/gelyan-api/tests/p1_4h_carrier_labels_http.rs`, `crates/gelyan-core/tests/p1_4h_carrier_labels.rs`, E2E 26. | Passed on fake servers |
| R5b (fake servers) | Crash injected after the carrier call (worker task aborted while the fake carrier blocks): `uncertain`, no second carrier call after re-run, lost lease or a new handler; maintenance recovery; confirmed retry audited with operator and new attempt; before-send failure is the only auto-retry. | Passed on fake servers |
| R5c | Second request while pending gives `label_already_exists`; six concurrent requests produce exactly one label and one job; backed by the partial unique index. | Passed |
| R5d | 90-day housekeeping deletion after delivered/returned/canceled (delivered uses `delivered_at`); immediate erasure deletion; storage deletion failure during erasure answers 503 and is retried on replay and by the sweep (including restricted erasure archives via the Security Definer helper); orphan files from a carrier-confirmed void or a crash between storage write and result save are retried by the sweep with backoff/pagination; row keeps parcel number and digest until final anonymisation, which wipes the parcel number and free-text reasons; tampered/oversized file refused; download refused while the order is restricted; export lists parcel numbers with the recipient filter; offline replay purges restored PDFs/orphans. | Passed |
| R5e (real service) | Mondial Relay API2 sandbox label and Chronopost label + documented cancellation, plus the real error codes/texts and relay-address shape. | **Deferred to P1.7 (owner decision, 20 December 2026) — not executed.** P1.4h is accepted on R5a–R5d and review/merge; real label credentials must remain unset until P1.7 closes R5e. R5e needs a Mondial Relay API2 sandbox account, a Chronopost account and explicit approval for one real billable shipment and its cancellation. |

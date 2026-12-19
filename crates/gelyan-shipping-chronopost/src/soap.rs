//! `PointRelaisServiceWS` requests and answers.
//!
//! The public WSDL fixes the element names, their order and their XML types. It documents neither
//! units, date format, weekday numbering nor error codes. Every choice made here for those is
//! listed in `docs/specs/pickup-point-carriers.md §10`. A wrong unit or date makes the search fail;
//! a wrong weekday numbering would show shifted opening hours, so R4 must settle it.

use std::io::Cursor;

use gelyan_ext::{
    CarrierErrorCategory, ClosurePeriod, OpeningDay, OpeningSlot, PickupPoint, PickupPointKind,
    carrier_error,
};
use gelyan_shipping_support::{
    SoapReply, XmlNode, classify_http_status, collapse_spaces, paris_date_of, parse_decimal_coord,
    parse_loopback_endpoint, parse_xml_tree,
};
use gelyan_types::GelyanError;
use quick_xml::Writer;
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use time::format_description::well_known::Rfc3339;
use time::{Date, Month, OffsetDateTime, Time};

use crate::config::{
    CHRONOPOST_CARRIER_CODE, Credentials, MAX_PARCEL_WEIGHT_GRAMS, METHOD_PICKUP, PointId,
    ProductCode,
};

/// Fixed official HTTPS endpoint of `PointRelaisServiceWS`. Merchants can never override it.
pub const OFFICIAL_ENDPOINT: &str =
    "https://ws.chronopost.fr/recherchebt-ws-cxf/PointRelaisServiceWS";
/// Target namespace of the service. Its children are unqualified (`elementFormDefault`).
pub const SERVICE_NAMESPACE: &str = "http://cxf.rechercheBt.soap.chronopost.fr/";
/// The WSDL declares an empty `soapAction` for every operation.
pub const SOAP_ACTION: &str = "";
pub const SERVICE_LABEL: &str = "chronopost PointRelaisServiceWS";
pub const TEST_ORIGIN_ENV: &str = "GELYAN_CHRONOPOST_TEST_ORIGIN";

pub(crate) const SOAP_ENVELOPE_NAMESPACE: &str = "http://schemas.xmlsoap.org/soap/envelope/";
const SEARCH_OPERATION: &str = "recherchePointChronopostInter";
const DETAIL_OPERATION: &str = "rechercheDetailPointChronopost";

/// Validate the test-only loopback endpoint.
pub fn parse_loopback_test_endpoint(raw: &str) -> Result<String, GelyanError> {
    parse_loopback_endpoint(
        raw,
        TEST_ORIGIN_ENV,
        "invalid_chronopost_test_origin",
        "/recherchebt-ws-cxf/PointRelaisServiceWS",
    )
}

/// Search around a postcode. Optional WSDL elements whose values are undocumented are not sent.
pub struct SearchRequest<'a> {
    pub credentials: Option<&'a Credentials>,
    pub product_code: Option<&'a ProductCode>,
    pub postcode: &'a str,
    pub city: Option<&'a str>,
    pub country_code: &'a str,
    pub weight_grams: i64,
    pub shipping_date: Date,
    pub max_points: u8,
}

impl SearchRequest<'_> {
    pub fn envelope(&self) -> Result<String, GelyanError> {
        let weight = self
            .weight_grams
            .clamp(1, MAX_PARCEL_WEIGHT_GRAMS)
            .to_string();
        let date = format!(
            "{:02}/{:02}/{:04}",
            self.shipping_date.day(),
            u8::from(self.shipping_date.month()),
            self.shipping_date.year()
        );
        let max = self.max_points.clamp(1, 20).to_string();
        let mut fields = credential_fields(self.credentials);
        fields.extend([
            ("zipCode", self.postcode.trim()),
            ("city", self.city.map(str::trim).unwrap_or_default()),
            ("countryCode", self.country_code.trim()),
            (
                "productCode",
                self.product_code
                    .map(ProductCode::as_str)
                    .unwrap_or_default(),
            ),
            ("weight", &weight),
            ("shippingDate", &date),
            ("maxPointChronopost", &max),
        ]);
        envelope(SEARCH_OPERATION, &fields)
    }
}

/// Detail of one point, used at selection and before the order.
pub fn detail_envelope(credentials: &Credentials, id: &PointId) -> Result<String, GelyanError> {
    let mut fields = credential_fields(Some(credentials));
    fields.push(("identifiant", id.as_str()));
    envelope(DETAIL_OPERATION, &fields)
}

fn credential_fields(credentials: Option<&Credentials>) -> Vec<(&'static str, &str)> {
    credentials.map_or_else(Vec::new, |c| {
        vec![
            ("accountNumber", c.account.expose()),
            ("password", c.password.expose()),
        ]
    })
}

fn envelope(operation: &str, fields: &[(&str, &str)]) -> Result<String, GelyanError> {
    let write = || -> std::io::Result<Vec<u8>> {
        let mut w = Writer::new(Cursor::new(Vec::new()));
        w.write_event(Event::Decl(BytesDecl::new("1.0", Some("utf-8"), None)))?;
        let mut env = BytesStart::new("soapenv:Envelope");
        env.push_attribute(("xmlns:soapenv", "http://schemas.xmlsoap.org/soap/envelope/"));
        env.push_attribute(("xmlns:cxf", SERVICE_NAMESPACE));
        w.write_event(Event::Start(env))?;
        w.write_event(Event::Start(BytesStart::new("soapenv:Body")))?;
        let op = format!("cxf:{operation}");
        w.write_event(Event::Start(BytesStart::new(op.as_str())))?;
        for (name, value) in fields.iter().filter(|(_, v)| !v.is_empty()) {
            w.write_event(Event::Start(BytesStart::new(*name)))?;
            w.write_event(Event::Text(BytesText::new(value)))?;
            w.write_event(Event::End(BytesEnd::new(*name)))?;
        }
        w.write_event(Event::End(BytesEnd::new(op.as_str())))?;
        w.write_event(Event::End(BytesEnd::new("soapenv:Body")))?;
        w.write_event(Event::End(BytesEnd::new("soapenv:Envelope")))?;
        Ok(w.into_inner().into_inner())
    };
    write()
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .ok_or_else(|| carrier_error(CarrierErrorCategory::Unavailable))
}

/// Which operation answered. Both echo shopper input, and « identifiant » means a point in a
/// detail answer but a login in a search answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Search,
    Detail,
}

impl Operation {
    fn response_name(self) -> &'static str {
        match self {
            Self::Search => "recherchePointChronopostInterResponse",
            Self::Detail => "rechercheDetailPointChronopostResponse",
        }
    }
}

/// The `Body` of a SOAP 1.1 envelope, or `None` for anything else.
fn soap_body(reply: &SoapReply) -> Option<XmlNode> {
    let root = parse_xml_tree(&reply.body).filter(|root| {
        root.name == "Envelope" && root.namespace.as_deref() == Some(SOAP_ENVELOPE_NAMESPACE)
    })?;
    let mut bodies = root
        .children
        .into_iter()
        .filter(|c| c.name == "Body" && c.namespace.as_deref() == Some(SOAP_ENVELOPE_NAMESPACE));
    let body = bodies.next()?;
    bodies.next().is_none().then_some(body)
}

/// The single `return` of the expected operation's answer. An answer to another operation, in
/// another namespace, or with a repeated element is not trusted.
fn operation_result(body: &XmlNode, operation: Operation) -> Option<&XmlNode> {
    let mut answers = body
        .children
        .iter()
        .filter(|c| c.name.ends_with("Response"));
    let answer = answers.next()?;
    if answers.next().is_some()
        || answer.name != operation.response_name()
        || answer.namespace.as_deref() != Some(SERVICE_NAMESPACE)
    {
        return None;
    }
    let mut results = answer.children_named("return");
    let result = results.next()?;
    (results.next().is_none() && result.children_named("errorCode").count() == 1).then_some(result)
}

/// Why an answer carries no usable point list. Never holds carrier text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The account or its password is refused, or an account is required.
    Credentials,
    /// The contract product is refused.
    Product,
    /// Explicit refusal, known only by its number (or not at all).
    Rejected(Option<i32>),
    /// Outage, or an answer that cannot be trusted.
    Unavailable,
}

impl Refusal {
    /// Only [`Self::Unavailable`] may benefit from the 24-hour PlaceOrder tolerance.
    #[must_use]
    pub fn category(self) -> CarrierErrorCategory {
        match self {
            Self::Credentials | Self::Product => CarrierErrorCategory::Misconfigured,
            Self::Rejected(_) => CarrierErrorCategory::Rejected,
            Self::Unavailable => CarrierErrorCategory::Unavailable,
        }
    }
}

/// Read the points of an answer, or why there are none.
///
/// `echoed_input` is free text the shopper typed: it is removed from the carrier's message before
/// any keyword is looked up, so a city name can never be mistaken for a credential refusal.
pub fn read_reply(
    reply: &SoapReply,
    today_paris: Date,
    operation: Operation,
    echoed_input: Option<&str>,
) -> Result<Vec<PickupPoint>, Refusal> {
    let by_status = || match classify_http_status(reply.status) {
        CarrierErrorCategory::Misconfigured => Refusal::Credentials,
        CarrierErrorCategory::Rejected => Refusal::Rejected(None),
        CarrierErrorCategory::Unavailable => Refusal::Unavailable,
    };
    match reply.status {
        401 => return Err(Refusal::Credentials),
        // The status alone proves an overload or an outage, whatever the body says.
        408 | 429 | 502..=504 => return Err(Refusal::Unavailable),
        _ => {}
    }
    let Some(body) = soap_body(reply) else {
        return Err(if reply.is_success() {
            Refusal::Unavailable
        } else if reply.status == 403 {
            // A firewall page blocks the request or the server: it says nothing of the account.
            Refusal::Rejected(None)
        } else {
            by_status()
        });
    };
    // The service itself forbids the request: the account is refused, whatever the fault says.
    if reply.status == 403 {
        return Err(Refusal::Credentials);
    }
    if let Some(fault) = body
        .children
        .iter()
        .find(|c| c.name == "Fault" && c.namespace.as_deref() == Some(SOAP_ENVELOPE_NAMESPACE))
    {
        let text = clean_text(fault.value("faultstring").unwrap_or_default(), echoed_input);
        // `soap:Client`, or a more precise `soap:Client.Validation` (SOAP 1.1 §4.4.1).
        let code = fault.value("faultcode").unwrap_or_default();
        let local = code.rsplit_once(':').map_or(code, |(_, local)| local);
        let is_client = local.split('.').next() == Some("Client");
        // CXF answers every fault with HTTP 500: a `Server` fault is an outage unless its text
        // explicitly refuses the credentials or says that the account is suspended, closed or
        // blocked.
        let named = refusal_from_text(&text, operation)
            .filter(|_| is_client || refuses_credentials(&text, operation));
        return Err(match named {
            Some(refusal) => refusal,
            None if is_client => Refusal::Rejected(None),
            None if reply.is_success() => Refusal::Unavailable,
            None => by_status(),
        });
    }
    if !reply.is_success() {
        return Err(by_status());
    }
    let result = operation_result(&body, operation).ok_or(Refusal::Unavailable)?;
    // `errorCode` is mandatory in the WSDL: an answer without a readable one is not trusted.
    let code: i32 = result
        .value("errorCode")
        .and_then(|raw| raw.parse().ok())
        .ok_or(Refusal::Unavailable)?;
    if code != 0 {
        let text = clean_text(
            result.value("errorMessage").unwrap_or_default(),
            echoed_input,
        );
        return Err(refusal_from_text(&text, operation).unwrap_or(Refusal::Rejected(Some(code))));
    }
    Ok(result
        .children_named("listePointRelais")
        .filter(|node| !node.is_nil)
        .filter_map(|node| normalize_point(node, today_paris))
        .collect())
}

/// Lower-case ASCII folding of French text, with every separator turned into one space.
fn fold(text: &str) -> String {
    let folded: String = text
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'à' | 'â' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' => 'i',
            'ô' | 'ö' => 'o',
            'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            c if c.is_alphanumeric() => c,
            _ => ' ',
        })
        .collect();
    format!(" {} ", collapse_spaces(&folded))
}

/// The carrier's message folded, without the text the shopper typed and without idioms that
/// name no account and no product.
pub(crate) fn clean_text(message: &str, echoed_input: Option<&str>) -> String {
    let mut text = fold(message);
    if let Some(input) = echoed_input.map(fold).filter(|i| !i.trim().is_empty()) {
        text = text.replace(&input, " ");
    }
    // « s'est produit », « prise en compte » and « compte tenu » name no product and no account.
    for idiom in [
        " est produit ",
        " est produite ",
        " se produit ",
        " en compte ",
        " compte tenu ",
    ] {
        text = text.replace(idiom, " ");
    }
    text
}

/// Recognise a credential or product refusal in a [`clean_text`].
///
/// Error codes are undocumented, so the message is the only hint. It only ever turns one refusal
/// into a more precise one: the words never produce a success nor an outage. A shopper's request
/// never withdraws the method on this hint alone (see `ChronopostCarrier::confirm`).
pub(crate) fn refusal_from_text(text: &str, operation: Operation) -> Option<Refusal> {
    let has = |words: &[&str]| words.iter().any(|w| text.contains(&format!(" {w} ")));
    // An explicit refusal wins over any technical word: « Incident technique : mot de passe
    // invalide » refuses the password.
    if refuses_credentials(text, operation) {
        return Some(Refusal::Credentials);
    }
    // An incident is not a refusal, even when it concerns the account service.
    if has(&[
        "indisponible",
        "unavailable",
        "temporairement",
        "temporarily",
        "technique",
        "technical",
        "incident",
        "timeout",
    ]) {
        return None;
    }
    if has(&[
        "mot de passe",
        "mdp",
        "password",
        "credentials",
        "authentification",
        "authentication",
    ]) {
        return Some(Refusal::Credentials);
    }
    if has(&["produit", "produits", "product", "productcode"]) {
        return Some(Refusal::Product);
    }
    let names_account = has(&[
        "compte",
        "account",
        "accountnumber",
        "contrat",
        "login",
        "acces refuse",
        "access denied",
        "non autorise",
        "not authorized",
        "unauthorized",
    ]) || (operation == Operation::Search
        && has(&["identifiant", "identifiants", "utilisateur", "user"]));
    names_account.then_some(Refusal::Credentials)
}

/// Whether a message explicitly says that something is refused, unknown or missing.
fn says_refused(message: &str) -> bool {
    const STEMS: [&str; 22] = [
        "suspend",
        "bloqu",
        "blocked",
        "clos",
        "resili",
        "disabled",
        "invalid",
        "incorrect",
        "erron",
        "inconnu",
        "unknown",
        "refus",
        "denied",
        "requi",
        "obligatoire",
        "autoris",
        "authoriz",
        "unauthoriz",
        "expir",
        "desactiv",
        "manquant",
        "missing",
    ];
    fold(message)
        .split(' ')
        .any(|word| STEMS.iter().any(|stem| word.starts_with(stem)))
}

/// Whether a [`clean_text`] explicitly refuses the credentials (« mot de passe invalide »,
/// « compte inconnu », « accès refusé »), or says that the account itself is suspended, closed or
/// blocked. « Connexion refusée » or « timed out » describe the transport and refuse nobody.
///
/// In a detail answer « identifiant » is the point, not the login. A refusal that names the
/// product (« produit non autorisé ») is about the product, not about the account.
fn refuses_credentials(text: &str, operation: Operation) -> bool {
    let has = |words: &[&str]| words.iter().any(|w| text.contains(&format!(" {w} ")));
    let names_credentials = has(&["mot de passe", "mdp", "password", "credentials", "login"])
        || (operation == Operation::Search && has(&["identifiant", "identifiants"]))
        || text.contains(" authentif");
    let names_product = has(&["produit", "produits", "product", "productcode"]);
    // « Connexion refusée » or « timed out » describe the transport, not the credentials.
    let mut refusal = text.to_owned();
    for phrase in [
        " connexion refusee ",
        " connection refused ",
        " connexion refuse ",
        " timed out ",
    ] {
        refusal = refusal.replace(phrase, " ");
    }
    let explicit = [
        " compte inconnu ",
        " unknown account ",
        " account unknown ",
        " acces refuse ",
        " access denied ",
        " non autorise ",
        " not authorized ",
        " unauthorized ",
    ]
    .iter()
    .any(|phrase| refusal.contains(phrase))
        && !names_product;
    (names_credentials && says_refused(&refusal)) || explicit || account_is_refused(text)
}

/// Whether a folded text says that the account itself is suspended, closed or blocked:
/// « compte suspendu », « compte temporairement bloqué », « account has been closed », « blocked
/// account ». « Account service blocked » or « compte : base bloquée » describe something else.
fn account_is_refused(text: &str) -> bool {
    const NOUNS: [&str; 3] = ["compte", "account", "contrat"];
    const STATES: [&str; 13] = [
        "suspendu",
        "suspendue",
        "suspended",
        "bloque",
        "blocked",
        "clos",
        "closed",
        "cloture",
        "resilie",
        "desactive",
        "deactivated",
        "disabled",
        "locked",
    ];
    const BETWEEN: [&str; 11] = [
        "est",
        "a",
        "ete",
        "is",
        "has",
        "been",
        "was",
        "temporairement",
        "definitivement",
        "temporarily",
        "permanently",
    ];
    let words: Vec<&str> = text.split(' ').filter(|w| !w.is_empty()).collect();
    words.iter().enumerate().any(|(i, word)| {
        if !NOUNS.contains(word) {
            return false;
        }
        let before = i
            .checked_sub(1)
            .and_then(|j| words.get(j))
            .is_some_and(|w| STATES.contains(w));
        let after = words[i + 1..]
            .iter()
            .find(|w| !BETWEEN.contains(w))
            .is_some_and(|w| STATES.contains(w));
        before || after
    })
}

/// Whether the body is a readable SOAP envelope, its error number and the first `poidsMaxi` as
/// sent (diagnostic only).
pub(crate) fn describe_reply(reply: &SoapReply) -> (bool, Option<i32>, Option<i64>) {
    let body = soap_body(reply);
    let result = body
        .as_ref()
        .and_then(|b| operation_result(b, Operation::Search));
    let number = |node: Option<&XmlNode>, tag: &str| node?.value(tag)?.parse::<i64>().ok();
    let first_point = result.and_then(|r| r.child("listePointRelais"));
    (
        body.is_some(),
        number(result, "errorCode").and_then(|code| i32::try_from(code).ok()),
        number(first_point, "poidsMaxi"),
    )
}

/// Normalise one `pointCHR`. `None` drops a point that is inactive, incomplete, outside mainland
/// France and Corsica, or whose closure cannot be read.
fn normalize_point(node: &XmlNode, today_paris: Date) -> Option<PickupPoint> {
    if node.value("actif")? != "true" && node.value("actif")? != "1" {
        return None;
    }
    let id = PointId::parse(node.value("identifiant")?)?;
    let name = collapse_spaces(node.value("nom")?);
    let postcode = node.value("codePostal")?.to_owned();
    let city = collapse_spaces(node.value("localite")?);
    let country_code = node.value("codePays")?.to_ascii_uppercase();
    let street_lines: Vec<String> = ["adresse1", "adresse2", "adresse3"]
        .into_iter()
        .filter_map(|tag| node.value(tag))
        .map(collapse_spaces)
        .collect();
    if street_lines.is_empty() || !is_served_postcode(&country_code, &postcode) {
        return None;
    }

    Some(PickupPoint {
        id: id.as_str().to_owned(),
        carrier_code: CHRONOPOST_CARRIER_CODE.to_owned(),
        method_code: METHOD_PICKUP.to_owned(),
        point_kind: point_kind(node, &name),
        name,
        street_lines,
        postcode,
        city,
        country_code,
        latitude: node
            .value("coordGeolocalisationLatitude")
            .and_then(|raw| parse_decimal_coord(raw, -90, 90)),
        longitude: node
            .value("coordGeolocalisationLongitude")
            .and_then(|raw| parse_decimal_coord(raw, -180, 180)),
        distance_meters: node
            .value("distanceEnMetre")
            .and_then(|raw| raw.parse().ok()),
        opening_hours: opening_hours(node),
        closures: closures(node, today_paris)?,
        max_weight_grams: max_weight_grams(node.value("poidsMaxi")),
        // A mandatory boolean cannot say « unknown »: only the affirmative is information.
        wheelchair_accessible: matches!(
            node.value("accesPersonneMobiliteReduite"),
            Some("true" | "1")
        )
        .then_some(true),
    })
}

/// Whether every character may appear in an XML 1.0 text node and is not a control character.
#[must_use]
pub fn is_plain_text(text: &str) -> bool {
    text.chars()
        .all(|c| !c.is_control() && !matches!(c, '\u{FFFE}' | '\u{FFFF}'))
}

/// Mainland France and Corsica: overseas postcodes (`97…`, `98…`) belong to another offer and
/// another VAT territory.
#[must_use]
pub fn is_served_postcode(country_code: &str, postcode: &str) -> bool {
    country_code == "FR"
        && postcode.len() == 5
        && postcode.bytes().all(|b| b.is_ascii_digit())
        && !postcode.starts_with("97")
        && !postcode.starts_with("98")
}

/// The WSDL gives no unit. Up to 30 can only be kilograms, larger values only grams. Zero or an
/// unreadable value means unknown, and the published 20 kg limit applies.
#[must_use]
pub fn max_weight_grams(raw: Option<&str>) -> Option<i64> {
    match raw?.parse::<i64>().ok()? {
        ..=0 => None,
        kg @ 1..=30 => Some(kg * 1_000),
        grams => Some(grams),
    }
}

fn point_kind(node: &XmlNode, name: &str) -> PickupPointKind {
    let described = fold(&format!(
        "{name} {} {}",
        node.value("typeDePoint").unwrap_or_default(),
        node.value("pudoType").unwrap_or_default()
    ));
    let has = |words: &[&str]| words.iter().any(|w| described.contains(&format!(" {w} ")));
    if has(&["consigne", "consignes", "locker", "lockers"]) {
        PickupPointKind::Locker
    } else if has(&["commerce", "commercant", "magasin", "shop"]) {
        PickupPointKind::Shop
    } else {
        PickupPointKind::Other
    }
}

/// Opening hours with `jour` read as `1 = Monday`. Wrong hours are worse than none: any day that
/// is out of range, duplicated or unreadable makes the whole table unknown (empty).
fn opening_hours(node: &XmlNode) -> Vec<OpeningDay> {
    let mut days: Vec<OpeningDay> = Vec::with_capacity(7);
    for day in node.children_named("listeHoraireOuverture") {
        let parsed = day
            .value("jour")
            .and_then(|raw| raw.parse::<u8>().ok())
            .filter(|d| (1..=7).contains(d) && days.iter().all(|seen| seen.weekday != *d))
            .and_then(|weekday| {
                Some(OpeningDay {
                    weekday,
                    slots: day_slots(day)?,
                })
            });
        match parsed {
            Some(day) => days.push(day),
            None => return Vec::new(),
        }
    }
    days.sort_by_key(|d| d.weekday);
    days
}

fn day_slots(day: &XmlNode) -> Option<Vec<OpeningSlot>> {
    let mut raw_slots: Vec<(&str, &str)> = Vec::new();
    for slot in day.children_named("listeHoraireOuverture") {
        match (slot.value("debut"), slot.value("fin")) {
            (Some(from), Some(to)) => raw_slots.push((from, to)),
            (None, None) => {}
            _ => return None,
        }
    }
    if raw_slots.is_empty()
        && let Some(text) = day.value("horairesAsString")
    {
        for part in text.split_whitespace() {
            raw_slots.push(part.split_once('-')?);
        }
    }
    let mut slots: Vec<OpeningSlot> = Vec::with_capacity(raw_slots.len());
    for (from, to) in raw_slots {
        let (opens, closes) = (parse_clock(from, false)?, parse_clock(to, true)?);
        if opens == Time::MIDNIGHT && closes == Time::MIDNIGHT {
            continue; // « 00:00-00:00 » is the closed sentinel.
        }
        if closes <= opens || slots.last().is_some_and(|prev| opens < prev.closes) {
            return None;
        }
        slots.push(OpeningSlot { opens, closes });
    }
    Some(slots)
}

/// `H:MM`, `HH:MM`, `HH:MM:SS` or `HHMM`. `24:00` closes the day at `23:59:59`.
fn parse_clock(raw: &str, is_closing: bool) -> Option<Time> {
    let t = raw.trim();
    if !t.bytes().all(|b| b.is_ascii_digit() || b == b':') {
        return None;
    }
    let (hour, minute) = match t.split(':').collect::<Vec<_>>().as_slice() {
        [h, m] | [h, m, _] if (1..=2).contains(&h.len()) && m.len() == 2 => {
            (h.parse::<u8>().ok()?, m.parse::<u8>().ok()?)
        }
        [digits] if digits.len() == 4 => (
            digits[..2].parse::<u8>().ok()?,
            digits[2..].parse::<u8>().ok()?,
        ),
        _ => return None,
    };
    if is_closing && hour == 24 && minute == 0 {
        return Time::from_hms(23, 59, 59).ok();
    }
    Time::from_hms(hour, minute, 0).ok()
}

/// Announced closures still relevant today. `None` when one cannot be read: the point might be
/// closed and must not be offered.
fn closures(node: &XmlNode, today_paris: Date) -> Option<Vec<ClosurePeriod>> {
    let mut periods = Vec::new();
    for period in node.children_named("listePeriodeFermeture") {
        // `xsi:nil` or an empty element announces no closure. Anything else must give both
        // dates: a period with only its number, or with blank dates, may close the point.
        if period.is_nil || (period.children.is_empty() && period.text.trim().is_empty()) {
            continue;
        }
        let from = parse_paris_day(period.value("calendarDeDebut")?)?;
        let to = parse_paris_day(period.value("calendarDeFin")?)?;
        if to < from {
            return None;
        }
        if to >= today_paris {
            periods.push(ClosurePeriod { from, to });
        }
    }
    periods.sort_by_key(|p| (p.from, p.to));
    Some(periods)
}

/// Paris calendar day of an `xs:dateTime`, with or without a time-zone offset.
fn parse_paris_day(raw: &str) -> Option<Date> {
    if let Ok(instant) = OffsetDateTime::parse(raw, &Rfc3339) {
        return Some(paris_date_of(instant));
    }
    // Without an offset: `YYYY-MM-DDTHH:MM:SS` with optional decimal seconds, nothing else.
    let (day, clock) = raw.split_once('T')?;
    let (clock, fraction) = clock.split_once('.').unwrap_or((clock, "0"));
    if fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let units: Vec<&str> = clock.split(':').collect();
    let [h, m, sec] = units.as_slice() else {
        return None;
    };
    if [h, m, sec].iter().any(|u| u.len() != 2) {
        return None;
    }
    Time::from_hms(h.parse().ok()?, m.parse().ok()?, sec.parse().ok()?).ok()?;
    let mut parts = day.split('-');
    let (y, m, d) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || y.len() != 4 || m.len() != 2 || d.len() != 2 {
        return None;
    }
    let month = Month::try_from(m.parse::<u8>().ok()?).ok()?;
    Date::from_calendar_date(y.parse().ok()?, month, d.parse().ok()?).ok()
}

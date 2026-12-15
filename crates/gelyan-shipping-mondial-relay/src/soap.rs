use std::io::Cursor;

use gelyan_ext::{
    CarrierErrorCategory, ClosurePeriod, OpeningDay, OpeningSlot, PickupPoint, PickupPointKind,
    carrier_error,
};
use gelyan_shipping_support::{
    MAX_RESPONSE_BYTES, REQUEST_TIMEOUT, classify_http_status, collapse_spaces, contains_dtd,
    is_closed_for_coming_week, parse_decimal_coord, parse_loopback_endpoint, post_soap,
    resolve_safe_xml_entity, sort_by_distance,
};
use gelyan_types::GelyanError;
use md5::{Digest, Md5};
use quick_xml::Reader;
use quick_xml::Writer;
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use time::{Date, Month, Time};

use crate::config::{METHOD_RELAY, METHOD_RELAY_XL, MONDIAL_RELAY_CARRIER_CODE};

/// Fixed official HTTPS endpoint for Mondial Relay API1 SOAP Web Services.
///
/// Merchants can never override this origin; only a test-only loopback override can target a
/// local mock server.
pub const OFFICIAL_API1_ENDPOINT: &str = "https://api.mondialrelay.com/Web_Services.asmx";

/// XML namespace and SOAPAction documented by Mondial Relay Web Service V-5.14.
pub const SOAP_NAMESPACE: &str = "http://www.mondialrelay.fr/webservice/";
pub const WSI4_SOAP_ACTION: &str =
    "http://www.mondialrelay.fr/webservice/WSI4_PointRelais_Recherche";

/// Parameters for `WSI4_PointRelais_Recherche` in the exact documented MD5 concatenation order.
///
/// Order per Mondial Relay Web Service V-5.14:
/// `Enseigne + Pays + NumPointRelais + Ville + CP + Latitude + Longitude + Taille + Poids + Action + DelaiEnvoi + RayonRecherche + TypeActivite + NACE + NombreResultats + PrivateKey`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wsi4SearchParams {
    pub enseigne: String,
    pub pays: String,
    pub num_point_relais: String,
    pub ville: String,
    pub cp: String,
    pub latitude: String,
    pub longitude: String,
    pub taille: String,
    pub poids: String,
    pub action: String,
    pub delai_envoi: String,
    pub rayon_recherche: String,
    pub type_activite: String,
    pub nace: String,
    pub nombre_resultats: String,
}

impl Wsi4SearchParams {
    /// Build search parameters for a postcode search.
    #[must_use]
    pub fn for_postcode_search(
        enseigne: &str,
        country_code: &str,
        postcode: &str,
        city: Option<&str>,
        weight_grams: i64,
        method_code: &str,
        max_results: u8,
    ) -> Self {
        let clamped_results = max_results.clamp(1, 20);
        // Mondial Relay V-5.14 requires Poids >= 15 grams when supplied (STAT 20 otherwise).
        let poids = if weight_grams > 0 {
            weight_grams.max(15).to_string()
        } else {
            String::new()
        };
        Self {
            enseigne: enseigne.to_owned(),
            pays: country_code.trim().to_ascii_uppercase(),
            num_point_relais: String::new(),
            ville: city.map(str::trim).unwrap_or_default().to_owned(),
            cp: postcode.trim().to_ascii_uppercase(),
            latitude: String::new(),
            longitude: String::new(),
            taille: String::new(),
            poids,
            action: delivery_mode_action(method_code).to_owned(),
            delai_envoi: "0".to_owned(),
            rayon_recherche: String::new(),
            type_activite: String::new(),
            nace: String::new(),
            nombre_resultats: clamped_results.to_string(),
        }
    }

    /// Build parameters for a single-point lookup by carrier-opaque `point_id`.
    ///
    /// The current parcel weight is always sent (`Poids`, floored at 15 g) so the carrier only
    /// confirms the point when it can take this parcel: the API1 WSDL does not publish a point's
    /// own capacity (`PoidsMaxi`), so the weight filter is the carrier's authority (P14B-002).
    #[must_use]
    pub fn for_point_lookup(
        enseigne: &str,
        country_code: &str,
        point_id: &str,
        method_code: &str,
        weight_grams: i64,
    ) -> Self {
        Self {
            enseigne: enseigne.to_owned(),
            pays: country_code.trim().to_ascii_uppercase(),
            num_point_relais: point_id.trim().to_owned(),
            ville: String::new(),
            cp: String::new(),
            latitude: String::new(),
            longitude: String::new(),
            taille: String::new(),
            poids: weight_grams.max(15).to_string(),
            action: delivery_mode_action(method_code).to_owned(),
            delai_envoi: "0".to_owned(),
            rayon_recherche: String::new(),
            type_activite: String::new(),
            nace: String::new(),
            nombre_resultats: "1".to_owned(),
        }
    }

    /// Compute the uppercase 32-char MD5 `Security` parameter.
    #[must_use]
    pub fn compute_security_key(&self, private_key: &str) -> String {
        let mut hasher = Md5::new();
        for part in [
            self.enseigne.as_str(),
            self.pays.as_str(),
            self.num_point_relais.as_str(),
            self.ville.as_str(),
            self.cp.as_str(),
            self.latitude.as_str(),
            self.longitude.as_str(),
            self.taille.as_str(),
            self.poids.as_str(),
            self.action.as_str(),
            self.delai_envoi.as_str(),
            self.rayon_recherche.as_str(),
            self.type_activite.as_str(),
            self.nace.as_str(),
            self.nombre_resultats.as_str(),
            private_key.trim(),
        ] {
            hasher.update(part.as_bytes());
        }
        hex::encode_upper(hasher.finalize())
    }
}

/// Map Gelyan method code to Mondial Relay `Action` delivery mode (`24R` / `24L`).
#[must_use]
pub fn delivery_mode_action(method_code: &str) -> &'static str {
    match method_code {
        METHOD_RELAY_XL => "24L",
        METHOD_RELAY => "24R",
        _ => "24R",
    }
}

/// Build the SOAP 1.1 XML envelope using `quick-xml` (`Writer`), escaping all text nodes.
pub fn build_wsi4_soap_envelope(
    params: &Wsi4SearchParams,
    private_key: &str,
) -> Result<String, GelyanError> {
    let security = params.compute_security_key(private_key);
    let mut writer = Writer::new(Cursor::new(Vec::new()));

    let xml_err = || carrier_error(CarrierErrorCategory::Unavailable);

    writer
        .write_event(Event::Decl(BytesDecl::new("1.0", Some("utf-8"), None)))
        .map_err(|_| xml_err())?;

    let mut env = BytesStart::new("soap:Envelope");
    env.push_attribute(("xmlns:xsi", "http://www.w3.org/2001/XMLSchema-instance"));
    env.push_attribute(("xmlns:xsd", "http://www.w3.org/2001/XMLSchema"));
    env.push_attribute(("xmlns:soap", "http://schemas.xmlsoap.org/soap/envelope/"));
    writer
        .write_event(Event::Start(env))
        .map_err(|_| xml_err())?;

    writer
        .write_event(Event::Start(BytesStart::new("soap:Body")))
        .map_err(|_| xml_err())?;

    let mut op = BytesStart::new("WSI4_PointRelais_Recherche");
    op.push_attribute(("xmlns", SOAP_NAMESPACE));
    writer
        .write_event(Event::Start(op))
        .map_err(|_| xml_err())?;

    let fields: [(&str, &str); 16] = [
        ("Enseigne", &params.enseigne),
        ("Pays", &params.pays),
        ("NumPointRelais", &params.num_point_relais),
        ("Ville", &params.ville),
        ("CP", &params.cp),
        ("Latitude", &params.latitude),
        ("Longitude", &params.longitude),
        ("Taille", &params.taille),
        ("Poids", &params.poids),
        ("Action", &params.action),
        ("DelaiEnvoi", &params.delai_envoi),
        ("RayonRecherche", &params.rayon_recherche),
        ("TypeActivite", &params.type_activite),
        ("NACE", &params.nace),
        ("NombreResultats", &params.nombre_resultats),
        ("Security", &security),
    ];

    for (tag, val) in fields {
        if val.is_empty() {
            writer
                .write_event(Event::Empty(BytesStart::new(tag)))
                .map_err(|_| xml_err())?;
        } else {
            writer
                .write_event(Event::Start(BytesStart::new(tag)))
                .map_err(|_| xml_err())?;
            writer
                .write_event(Event::Text(BytesText::new(val)))
                .map_err(|_| xml_err())?;
            writer
                .write_event(Event::End(BytesEnd::new(tag)))
                .map_err(|_| xml_err())?;
        }
    }

    writer
        .write_event(Event::End(BytesEnd::new("WSI4_PointRelais_Recherche")))
        .map_err(|_| xml_err())?;
    writer
        .write_event(Event::End(BytesEnd::new("soap:Body")))
        .map_err(|_| xml_err())?;
    writer
        .write_event(Event::End(BytesEnd::new("soap:Envelope")))
        .map_err(|_| xml_err())?;

    String::from_utf8(writer.into_inner().into_inner()).map_err(|_| xml_err())
}

/// Validate the test-only loopback endpoint (`http://127.0.0.1:<port>[/path]` or `http://[::1]:<port>`).
pub fn parse_loopback_test_endpoint(raw: &str) -> Result<String, GelyanError> {
    parse_loopback_endpoint(
        raw,
        "GELYAN_MONDIAL_RELAY_TEST_ORIGIN",
        "invalid_mondial_relay_test_origin",
        "/Web_Services.asmx",
    )
}

/// Outcome of parsing a `WSI4_PointRelais_Recherche` XML response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wsi4Outcome {
    Points(Vec<PickupPoint>),
    /// STAT = 70 (unknown / inactive relay point id).
    PointNotFound,
}

#[derive(Default)]
struct RawPoint {
    /// Per-point `STAT` (WSDL `PointRelais_Details/STAT`); empty or `0` means usable.
    stat: String,
    num: String,
    lg_adr1: String,
    lg_adr2: String,
    lg_adr3: String,
    lg_adr4: String,
    cp: String,
    ville: String,
    pays: String,
    latitude: String,
    longitude: String,
    distance: String,
    poids_maxi: String,
    type_activite: String,
    localisation1: String,
    localisation2: String,
    information: String,
    horaires: [Vec<String>; 7],
    /// Days whose `Horaires_*` element was present: a missing day is "not provided", never
    /// "closed" (P14C-011).
    days_given: [bool; 7],
    closures: Vec<(String, String)>,
}

fn local_name(raw: &str) -> &str {
    raw.rsplit(':').next().unwrap_or(raw)
}

fn weekday_index(tag: &str) -> Option<usize> {
    match tag {
        "Horaires_Lundi" => Some(0),
        "Horaires_Mardi" => Some(1),
        "Horaires_Mercredi" => Some(2),
        "Horaires_Jeudi" => Some(3),
        "Horaires_Vendredi" => Some(4),
        "Horaires_Samedi" => Some(5),
        "Horaires_Dimanche" => Some(6),
        _ => None,
    }
}

/// Parse a `WSI4_PointRelais_Recherche` SOAP XML response into normalized [`PickupPoint`]s.
///
/// - Rejects XML containing `<!DOCTYPE` or `<!ENTITY` declarations (no DTD/XXE).
/// - Maps Mondial Relay `STAT` codes to [`CarrierErrorCategory`] without leaking carrier text.
/// - Excludes malformed points safely (never panics).
/// - When `filter_weight_and_closures` is `true`, excludes points that cannot take
///   `total_weight_grams` or are closed for the entire coming 7 days (`today_paris`), then sorts
///   deterministically by `(distance_meters, id)`.
pub fn parse_wsi4_response(
    body: &[u8],
    method_code: &str,
    total_weight_grams: i64,
    today_paris: Date,
    filter_weight_and_closures: bool,
) -> Result<Wsi4Outcome, GelyanError> {
    if body.len() > MAX_RESPONSE_BYTES {
        return Err(carrier_error(CarrierErrorCategory::Unavailable));
    }
    // Defense in depth: reject DTD / entity declarations before parsing.
    if contains_dtd(body) {
        return Err(carrier_error(CarrierErrorCategory::Unavailable));
    }

    let xml_str =
        std::str::from_utf8(body).map_err(|_| carrier_error(CarrierErrorCategory::Unavailable))?;

    let mut reader = Reader::from_str(xml_str);
    reader.config_mut().trim_text(false);

    let mut stat_code: Option<String> = None;
    let mut in_result = false;
    let mut in_point = false;
    let mut current_point: Option<RawPoint> = None;
    let mut current_day: Option<usize> = None;
    let mut current_slot_buf = String::new();
    let mut in_periode = false;
    let mut current_debut = String::new();
    let mut current_fin = String::new();
    let mut current_field: Option<String> = None;
    let mut raw_points: Vec<RawPoint> = Vec::new();
    let mut saw_fault = false;
    // Structural completeness: the result element and the SOAP envelope must both be closed,
    // and no point may be left open, otherwise the body was truncated (P14B-011).
    let mut result_closed = false;
    let mut envelope_closed = false;

    let append_text = |text: &str,
                       in_point: bool,
                       current_field: &Option<String>,
                       current_day: Option<usize>,
                       in_periode: bool,
                       stat_code: &mut Option<String>,
                       current_slot_buf: &mut String,
                       current_debut: &mut String,
                       current_fin: &mut String,
                       current_point: &mut Option<RawPoint>| {
        let Some(field) = current_field.as_deref() else {
            return;
        };
        if !in_point && field == "STAT" {
            stat_code.get_or_insert_with(String::new).push_str(text);
        } else if in_point {
            if current_day.is_some() {
                if field == "string" {
                    current_slot_buf.push_str(text);
                }
            } else if in_periode {
                match field {
                    "Debut" => current_debut.push_str(text),
                    "Fin" => current_fin.push_str(text),
                    _ => {}
                }
            } else if let Some(pt) = current_point.as_mut() {
                assign_point_field(pt, field, text);
            }
        }
    };

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = local_name(e.name().as_ref()).to_owned();
                if name == "Fault" {
                    saw_fault = true;
                } else if name == "WSI4_PointRelais_RechercheResult" {
                    in_result = true;
                } else if in_result && name == "PointRelais_Details" {
                    in_point = true;
                    current_point = Some(RawPoint::default());
                } else if in_point {
                    if let Some(day_idx) = weekday_index(&name) {
                        current_day = Some(day_idx);
                        if let Some(pt) = current_point.as_mut() {
                            pt.days_given[day_idx] = true;
                        }
                    } else if name == "Periode" {
                        in_periode = true;
                        current_debut.clear();
                        current_fin.clear();
                    } else {
                        if current_day.is_some() && name == "string" {
                            current_slot_buf.clear();
                        }
                        current_field = Some(name);
                    }
                } else if in_result && name == "STAT" {
                    current_field = Some(name);
                }
            }
            Ok(Event::Empty(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if in_point
                    && name == "string"
                    && let (Some(day_idx), Some(pt)) = (current_day, current_point.as_mut())
                {
                    pt.horaires[day_idx].push(String::new());
                }
            }
            Ok(Event::Text(e)) => {
                let text = e.xml_content(quick_xml::XmlVersion::Implicit1_0);
                append_text(
                    &text,
                    in_point,
                    &current_field,
                    current_day,
                    in_periode,
                    &mut stat_code,
                    &mut current_slot_buf,
                    &mut current_debut,
                    &mut current_fin,
                    &mut current_point,
                );
            }
            Ok(Event::CData(e)) => {
                append_text(
                    e.as_ref(),
                    in_point,
                    &current_field,
                    current_day,
                    in_periode,
                    &mut stat_code,
                    &mut current_slot_buf,
                    &mut current_debut,
                    &mut current_fin,
                    &mut current_point,
                );
            }
            Ok(Event::GeneralRef(e)) => {
                if let Some(resolved) = resolve_safe_xml_entity(&e) {
                    append_text(
                        &resolved,
                        in_point,
                        &current_field,
                        current_day,
                        in_periode,
                        &mut stat_code,
                        &mut current_slot_buf,
                        &mut current_debut,
                        &mut current_fin,
                        &mut current_point,
                    );
                } else {
                    return Err(carrier_error(CarrierErrorCategory::Unavailable));
                }
            }
            Ok(Event::End(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if name == "WSI4_PointRelais_RechercheResult" {
                    in_result = false;
                    result_closed = !in_point;
                } else if name == "Envelope" {
                    envelope_closed = true;
                } else if name == "PointRelais_Details" {
                    in_point = false;
                    current_day = None;
                    in_periode = false;
                    current_field = None;
                    if let Some(pt) = current_point.take() {
                        raw_points.push(pt);
                    }
                } else if in_point && weekday_index(name).is_some() {
                    current_day = None;
                } else if in_point && name == "Periode" {
                    in_periode = false;
                    if let Some(pt) = current_point.as_mut()
                        && (!current_debut.trim().is_empty() || !current_fin.trim().is_empty())
                    {
                        pt.closures.push((
                            std::mem::take(&mut current_debut),
                            std::mem::take(&mut current_fin),
                        ));
                    }
                } else if current_field.as_deref() == Some(name) {
                    if in_point
                        && name == "string"
                        && let (Some(day_idx), Some(pt)) = (current_day, current_point.as_mut())
                    {
                        pt.horaires[day_idx].push(std::mem::take(&mut current_slot_buf));
                    }
                    current_field = None;
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => return Err(carrier_error(CarrierErrorCategory::Unavailable)),
            _ => {}
        }
    }

    if saw_fault {
        return Err(carrier_error(CarrierErrorCategory::Unavailable));
    }
    if !result_closed || !envelope_closed || in_point {
        // Truncated or structurally incomplete body: never cache it, never treat it as a recheck.
        return Err(carrier_error(CarrierErrorCategory::Unavailable));
    }

    let Some(stat) = stat_code.map(|s| s.trim().to_owned()) else {
        return Err(carrier_error(CarrierErrorCategory::Unavailable));
    };

    match classify_stat(&stat) {
        StatClass::Ok => {}
        StatClass::PointNotFound => return Ok(Wsi4Outcome::PointNotFound),
        StatClass::Error(category) => return Err(carrier_error(category)),
    }

    let mut points = Vec::with_capacity(raw_points.len());
    for raw in raw_points {
        // A point carrying its own non-zero STAT is in error and is never offered (P14B-010).
        let point_stat = raw.stat.trim();
        if !point_stat.is_empty() && point_stat != "0" {
            continue;
        }
        let Some(point) = normalize_raw_point(raw, method_code, today_paris) else {
            continue;
        };
        if filter_weight_and_closures {
            if let Some(max_w) = point.max_weight_grams
                && total_weight_grams > max_w
            {
                continue;
            }
            if is_closed_for_coming_week(&point.closures, today_paris) {
                continue;
            }
        }
        points.push(point);
    }

    sort_by_distance(&mut points);

    Ok(Wsi4Outcome::Points(points))
}

/// Classification of a global Mondial Relay API1 `STAT` code (V-5.14 p. 32–33).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatClass {
    Ok,
    PointNotFound,
    Error(CarrierErrorCategory),
}

/// Map a global `STAT` to a sanitized outcome.
///
/// Only identified transient incidents (`99`, generic service error) are `Unavailable` and may
/// benefit from the PlaceOrder outage tolerance. Account, signature and authorization refusals are
/// `Misconfigured`; every other explicit refusal — including unknown codes — is `Rejected`, so an
/// explicit carrier "no" never lets an order through (P14B-001).
#[must_use]
pub fn classify_stat(stat: &str) -> StatClass {
    match stat.trim() {
        "0" => StatClass::Ok,
        "70" => StatClass::PointNotFound,
        "99" => StatClass::Error(CarrierErrorCategory::Unavailable),
        // Merchant code / account / key / authorization refusals.
        "1" | "2" | "3" | "5" | "7" | "8" | "69" | "91" | "95" | "96" | "97" => {
            StatClass::Error(CarrierErrorCategory::Misconfigured)
        }
        _ => StatClass::Error(CarrierErrorCategory::Rejected),
    }
}

/// Stable numeric diagnostic of a global `STAT` (no carrier text, no secret), for the live test.
#[must_use]
pub fn extract_global_stat(body: &[u8]) -> Option<u16> {
    let text = std::str::from_utf8(body).ok()?;
    let mut reader = Reader::from_str(text);
    let mut depth_in_point = 0_u32;
    let mut in_stat = false;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = local_name(e.name().as_ref()).to_owned();
                if name == "PointRelais_Details" {
                    depth_in_point += 1;
                } else if name == "STAT" && depth_in_point == 0 {
                    in_stat = true;
                }
            }
            Ok(Event::End(e)) => {
                let raw = e.name();
                let name = local_name(raw.as_ref());
                if name == "PointRelais_Details" {
                    depth_in_point = depth_in_point.saturating_sub(1);
                }
                in_stat = false;
            }
            Ok(Event::Text(t)) if in_stat => {
                let decoded = t.xml_content(quick_xml::XmlVersion::Implicit1_0);
                return decoded.trim().parse().ok();
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
    }
}

fn assign_point_field(pt: &mut RawPoint, field: &str, text: &str) {
    match field {
        "STAT" => pt.stat.push_str(text),
        "Num" => pt.num.push_str(text),
        "LgAdr1" => pt.lg_adr1.push_str(text),
        "LgAdr2" => pt.lg_adr2.push_str(text),
        "LgAdr3" => pt.lg_adr3.push_str(text),
        "LgAdr4" => pt.lg_adr4.push_str(text),
        "CP" => pt.cp.push_str(text),
        "Ville" => pt.ville.push_str(text),
        "Pays" => pt.pays.push_str(text),
        "Latitude" => pt.latitude.push_str(text),
        "Longitude" => pt.longitude.push_str(text),
        "Distance" => pt.distance.push_str(text),
        "PoidsMaxi" => pt.poids_maxi.push_str(text),
        "TypeActivite" => pt.type_activite.push_str(text),
        "Localisation1" => pt.localisation1.push_str(text),
        "Localisation2" => pt.localisation2.push_str(text),
        "Information" => pt.information.push_str(text),
        _ => {}
    }
}

fn normalize_raw_point(raw: RawPoint, method_code: &str, today_paris: Date) -> Option<PickupPoint> {
    let id = raw.num.trim().to_owned();
    let name = collapse_spaces(&raw.lg_adr1);
    let postcode = raw.cp.trim().to_ascii_uppercase();
    let city = collapse_spaces(&raw.ville);
    let country_code = raw.pays.trim().to_ascii_uppercase();

    if id.is_empty()
        || name.is_empty()
        || postcode.is_empty()
        || city.is_empty()
        || country_code.len() != 2
        || !country_code.bytes().all(|b| b.is_ascii_alphabetic())
    {
        return None;
    }

    // Mondial Relay V-5.14: LgAdr1 = point name, LgAdr2 = name complement or street,
    // LgAdr3 = street line 1, LgAdr4 = street complement. Build 1..=3 clean street lines.
    let mut street_lines = Vec::with_capacity(3);
    for candidate in [&raw.lg_adr3, &raw.lg_adr4] {
        let cleaned = collapse_spaces(candidate);
        if !cleaned.is_empty() && street_lines.len() < 3 {
            street_lines.push(cleaned);
        }
    }
    if street_lines.is_empty() {
        let fallback = collapse_spaces(&raw.lg_adr2);
        if !fallback.is_empty() {
            street_lines.push(fallback);
        }
    } else {
        let complement = collapse_spaces(&raw.lg_adr2);
        if !complement.is_empty() && street_lines.len() < 3 {
            street_lines.push(complement);
        }
    }
    if street_lines.is_empty() {
        return None;
    }

    let latitude = parse_decimal_coord(&raw.latitude, -90, 90);
    let longitude = parse_decimal_coord(&raw.longitude, -180, 180);
    let distance_meters = raw.distance.trim().parse::<u32>().ok();
    let max_weight_grams = raw.poids_maxi.trim().parse::<i64>().ok().filter(|&w| w > 0);

    let mut opening_hours = Vec::with_capacity(7);
    for (idx, entries) in raw.horaires.iter().enumerate() {
        if !raw.days_given[idx] {
            continue;
        }
        let weekday = u8::try_from(idx + 1).ok()?;
        let slots = parse_opening_slots(entries);
        opening_hours.push(OpeningDay { weekday, slots });
    }

    let mut closures = Vec::new();
    for (from_raw, to_raw) in &raw.closures {
        if let Some(period) = parse_closure_period(from_raw, to_raw)
            && period.to >= today_paris
        {
            closures.push(period);
        }
    }
    closures.sort_by_key(|c| (c.from, c.to));

    let point_kind = detect_point_kind(&raw.type_activite, &name, &raw.information);
    let wheelchair_accessible =
        detect_wheelchair_access(&raw.information, &raw.localisation1, &raw.localisation2);

    Some(PickupPoint {
        id,
        carrier_code: MONDIAL_RELAY_CARRIER_CODE.to_owned(),
        method_code: method_code.to_owned(),
        name,
        street_lines,
        postcode,
        city,
        country_code,
        latitude,
        longitude,
        distance_meters,
        opening_hours,
        closures,
        max_weight_grams,
        point_kind,
        wheelchair_accessible,
    })
}

/// Parse 0..=4 `HHMM` strings returned by Mondial Relay for a single weekday into [`OpeningSlot`]s.
///
/// Pairs `(0, 1)` and `(2, 3)` represent morning and afternoon slots. `"0000"` or blank means closed.
/// `"2400"` is mapped safely to `23:59` for 24/7 lockers. Invalid entries are skipped safely.
#[must_use]
pub fn parse_opening_slots(raw_entries: &[String]) -> Vec<OpeningSlot> {
    let mut slots = Vec::new();
    for pair in raw_entries.chunks(2) {
        let [open_raw, close_raw] = pair else {
            continue;
        };
        let open_s = open_raw.trim();
        let close_s = close_raw.trim();
        if open_s.is_empty()
            || close_s.is_empty()
            || (open_s == "0000" && close_s == "0000")
            || open_s == "0000" && close_s.is_empty()
        {
            continue;
        }
        let Some(opens) = parse_hhmm(open_s, false) else {
            continue;
        };
        let Some(closes) = parse_hhmm(close_s, true) else {
            continue;
        };
        if closes > opens {
            slots.push(OpeningSlot { opens, closes });
        }
    }
    slots
}

fn parse_hhmm(raw: &str, is_closing: bool) -> Option<Time> {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if digits.len() != 4 {
        return None;
    }
    let hour = digits[0..2].parse::<u8>().ok()?;
    let minute = digits[2..4].parse::<u8>().ok()?;
    if is_closing && hour == 24 && minute == 0 {
        return Time::from_hms(23, 59, 59).ok();
    }
    Time::from_hms(hour, minute, 0).ok()
}

/// Parse a Mondial Relay closure period (`DD/MM/YYYY`, `YYYY-MM-DD`, or ISO datetime prefix).
#[must_use]
pub fn parse_closure_period(from_raw: &str, to_raw: &str) -> Option<ClosurePeriod> {
    let from = parse_carrier_date(from_raw)?;
    let to = parse_carrier_date(to_raw)?;
    if to < from {
        return None;
    }
    Some(ClosurePeriod { from, to })
}

fn parse_carrier_date(raw: &str) -> Option<Date> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Strip time component if present (`YYYY-MM-DDTHH:MM:SS` or `DD/MM/YYYY HH:MM:SS`).
    let date_part = trimmed.split(['T', ' ']).next().unwrap_or(trimmed).trim();

    if let Some((d_str, rest)) = date_part.split_once('/')
        && let Some((m_str, y_str)) = rest.split_once('/')
    {
        let day = d_str.parse::<u8>().ok()?;
        let month_num = m_str.parse::<u8>().ok()?;
        let year = y_str.parse::<i32>().ok()?;
        let month = Month::try_from(month_num).ok()?;
        return Date::from_calendar_date(year, month, day).ok();
    }

    if let Some((y_str, rest)) = date_part.split_once('-')
        && let Some((m_str, d_str)) = rest.split_once('-')
    {
        let year = y_str.parse::<i32>().ok()?;
        let month_num = m_str.parse::<u8>().ok()?;
        let day = d_str.parse::<u8>().ok()?;
        let month = Month::try_from(month_num).ok()?;
        return Date::from_calendar_date(year, month, day).ok();
    }

    None
}

fn detect_point_kind(type_activite: &str, name: &str, information: &str) -> PickupPointKind {
    let act = type_activite.trim().to_ascii_uppercase();
    let upper_name = name.to_ascii_uppercase();
    let upper_info = information.to_ascii_uppercase();
    if act == "APM"
        || act == "LOCKER"
        || upper_name.contains("LOCKER")
        || upper_name.contains("CONSIGNE")
        || upper_info.contains("LOCKER")
    {
        PickupPointKind::Locker
    } else if !name.is_empty() {
        PickupPointKind::Shop
    } else {
        PickupPointKind::Other
    }
}

/// Detect wheelchair accessibility from free-text point information.
///
/// Only an explicit affirmative phrase yields `Some(true)`; any negation near `PMR` / `HANDICAP`
/// yields `Some(false)`; anything else — including ambiguous mentions — stays unknown (`None`)
/// so the storefront never shows a misleading « Accessible PMR » badge (P14B-012).
#[must_use]
pub fn detect_wheelchair_access(info: &str, loc1: &str, loc2: &str) -> Option<bool> {
    // Fold accents and case so « accès », « ACCES », « Accés » compare equal. Sentence
    // separators are kept apart from word separators so each statement is judged on its own.
    let fold = |text: &str| -> String {
        text.chars()
            .map(|c| match c {
                'à' | 'â' | 'ä' | 'À' | 'Â' | 'Ä' => 'A',
                'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => 'E',
                'î' | 'ï' | 'Î' | 'Ï' => 'I',
                'ô' | 'ö' | 'Ô' | 'Ö' => 'O',
                'ù' | 'û' | 'ü' | 'Ù' | 'Û' | 'Ü' => 'U',
                'ç' | 'Ç' => 'C',
                // Parenthesised remarks stay with their statement (« Accès PMR (non) »).
                ',' | ';' | '.' | '/' | '|' | '\n' | '\r' => '|',
                '-' | '\'' | '’' | ':' | '!' | '(' | ')' | '[' | ']' => ' ',
                // Kept so questions (« Accessible PMR ? ») can be told apart below.
                '?' => '?',
                other => other.to_ascii_uppercase(),
            })
            .collect()
    };
    // Phrases that state the point is not accessible, wherever they appear in a statement.
    const NEGATIVE: [&str; 9] = [
        "NON ACCESSIBLE",
        "NON PMR",
        "PAS ACCESSIBLE",
        "INACCESSIBLE",
        "SANS ACCES",
        "ACCES PMR IMPOSSIBLE",
        "PMR IMPOSSIBLE",
        "NON ADAPTE",
        "PAS D ACCES",
    ];
    // Words that negate or withdraw a statement about PMR access (« Accès PMR : non »,
    // « Accès PMR indisponible »).
    const NEGATING_WORDS: [&str; 9] = [
        "NON",
        "PAS",
        "SANS",
        "AUCUN",
        "INDISPONIBLE",
        "IMPOSSIBLE",
        "INTERDIT",
        "FERME",
        "HS",
    ];
    // The badge is only shown for a complete affirmative statement, optionally followed by
    // « oui ». Anything else (« Accès PMR limité », « PMR ? ») stays without badge.
    const POSITIVE: [&str; 6] = [
        "ACCESSIBLE PMR",
        "ACCES PMR",
        "ACCESSIBLE AUX PMR",
        "ACCESSIBLE AUX PERSONNES A MOBILITE REDUITE",
        "ACCESSIBLE HANDICAP",
        "ACCES HANDICAPE",
    ];
    let mut affirmative = false;
    for field in [info, loc1, loc2] {
        for statement in fold(field).split('|') {
            let statement = collapse_spaces(statement);
            let statement = statement.trim();
            if !(statement.contains("PMR") || statement.contains("HANDICAP")) {
                continue;
            }
            let words: Vec<&str> = statement.split(' ').collect();
            if NEGATIVE.iter().any(|neg| statement.contains(neg))
                || words.iter().any(|w| NEGATING_WORDS.contains(w))
            {
                return Some(false);
            }
            // A question is never an affirmation: no badge from it.
            if statement.contains('?') {
                continue;
            }
            let bare = statement.strip_suffix(" OUI").unwrap_or(statement);
            if POSITIVE.contains(&bare) {
                affirmative = true;
            }
        }
    }
    affirmative.then_some(true)
}

/// Execute a bounded SOAP 1.1 POST call to Mondial Relay API1.
///
/// Never follows redirects, enforces 3 s connect / 6 s total timeouts, bounds response size to
/// [`MAX_RESPONSE_BYTES`], and never logs credentials or raw request/response bodies.
pub async fn send_wsi4_request(
    client: &reqwest::Client,
    endpoint: &str,
    envelope: String,
) -> Result<Vec<u8>, GelyanError> {
    let reply = post_soap(
        client,
        endpoint,
        WSI4_SOAP_ACTION,
        envelope,
        REQUEST_TIMEOUT,
        "mondial_relay API1",
        // Mondial Relay reports refusals in a 200 reply: an HTTP error carries nothing to read.
        false,
    )
    .await?;
    if !reply.is_success() {
        return Err(carrier_error(classify_http_status(reply.status)));
    }
    Ok(reply.body)
}

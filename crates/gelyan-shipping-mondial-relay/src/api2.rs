//! Mondial Relay API2 (`ShipmentCreationRequest` / `ShipmentCreationResponse`) support.
//!
//! Built only from the public Dual Carrier API V-2.7.1 documentation. The request carries the
//! minimum fields the carrier documents for a relay label; the response parser accepts both the
//! attribute and child-element forms of the undocumented `Status` layout and classifies business
//! errors conservatively (any unknown/unparsable status is `Uncertain`).

use std::io::{Cursor, Write};

use gelyan_ext::{LabelError, LabelFailureReason, LabelFormat, LabelParty, LabelPickupPoint};
use gelyan_shipping_support::{
    MAX_MONDIAL_RELAY_API2_XML_BYTES, XmlNode, is_safe_carrier_reference, is_safe_parcel_number,
    is_xml_safe_text, parse_xml_tree_bounded,
};
use quick_xml::Writer;
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};

use crate::config::{
    METHOD_RELAY, METHOD_RELAY_XL, carrier_ceiling_grams, is_valid_api2_customer_id,
    is_valid_api2_party,
};

/// Request namespace documented by the Dual Carrier API V-2.7.1 example.
pub const API2_REQUEST_NAMESPACE: &str = "http://www.example.org/Request";
/// Response namespace documented by the Dual Carrier API V-2.7.1 example.
pub const API2_RESPONSE_NAMESPACE: &str = "http://www.example.org/Response";
/// Official sandbox endpoint for API2 shipment creation.
pub const OFFICIAL_API2_SANDBOX_ENDPOINT: &str =
    "https://connect-api-sandbox.mondialrelay.com/api/shipment";
/// Official production endpoint for API2 shipment creation.
pub const OFFICIAL_API2_PRODUCTION_ENDPOINT: &str =
    "https://connect-api.mondialrelay.com/api/shipment";
/// Maximum number of characters accepted in `OrderNo` (`^[0-9A-Z_-]{0,15}$`).
pub const MAX_ORDER_NO_LEN: usize = 15;
/// Maximum length of a pick-up point `Location` code (`[0-9A-Z]{0,10}` in the table, with a
/// hyphen in the published example; Gelyan accepts letters, digits, `_` and `-` up to 10).
pub const MAX_LOCATION_LEN: usize = 10;

/// Whether API2 uses the sandbox or the production endpoint. Sandbox is the default; production
/// is only reachable when explicitly selected by the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Api2Environment {
    #[default]
    Sandbox,
    Production,
}

impl Api2Environment {
    /// Parse the server environment switch (`sandbox` or `production`, case-insensitive).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "sandbox" => Some(Self::Sandbox),
            "production" => Some(Self::Production),
            _ => None,
        }
    }

    /// Endpoint URL for this environment.
    #[must_use]
    pub const fn endpoint(self) -> &'static str {
        match self {
            Self::Sandbox => OFFICIAL_API2_SANDBOX_ENDPOINT,
            Self::Production => OFFICIAL_API2_PRODUCTION_ENDPOINT,
        }
    }
}

fn rejected(reason: LabelFailureReason) -> LabelError {
    LabelError::Rejected { reason }
}

fn misconfigured(reason: LabelFailureReason) -> LabelError {
    LabelError::Misconfigured { reason }
}

fn uncertain(reason: LabelFailureReason) -> LabelError {
    LabelError::Uncertain { reason }
}

fn invalid_response() -> LabelError {
    uncertain(LabelFailureReason::InvalidResponse)
}

fn invalid_request() -> LabelError {
    rejected(LabelFailureReason::InvalidRequest)
}

/// Normalise a `relay` / `relay_xl` method to the API2 delivery mode. Any other method is refused
/// before any network call.
#[must_use]
pub fn delivery_mode(method_code: &str) -> Option<&'static str> {
    match method_code {
        METHOD_RELAY => Some("24R"),
        METHOD_RELAY_XL => Some("24L"),
        _ => None,
    }
}

/// Split a leading house number from a street line when it is unambiguous.
///
/// `12 rue de la Paix` becomes (`Some("12")`, `rue de la Paix`), `12B avenue` becomes
/// (`Some("12B")`, `avenue`). A street that does not start with a digit (`Rue du 12`) or has no
/// remainder (`12`) stays whole. The carrier prints `[HouseNo] [Streetname]`.
#[must_use]
pub fn split_house_number(street: &str) -> (Option<String>, String) {
    let trimmed = street.trim();
    let Some(split_at) = trimmed.find(char::is_whitespace) else {
        return (None, trimmed.to_owned());
    };
    let first = &trimmed[..split_at];
    let rest = trimmed[split_at..].trim();
    let separable = !rest.is_empty()
        && first.chars().count() <= 10
        && first.chars().next().is_some_and(|c| c.is_ascii_digit())
        && first.chars().all(|c| c.is_ascii_alphanumeric());
    if separable {
        (Some(first.to_owned()), rest.to_owned())
    } else {
        (None, trimmed.to_owned())
    }
}

/// Valid API2 `Location` value: bounded, printable, no XML/URL syntax.
#[must_use]
pub fn is_safe_location(raw: &str) -> bool {
    let t = raw.trim();
    !t.is_empty()
        && t.len() <= MAX_LOCATION_LEN
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn address_ok(party: &LabelParty) -> bool {
    is_valid_api2_party(party)
}

/// Input of one API2 shipment creation request.
pub struct ShipmentRequest<'a> {
    pub login: &'a str,
    pub password: &'a str,
    pub customer_id: &'a str,
    pub carrier_reference: &'a str,
    pub format: LabelFormat,
    pub method_code: &'a str,
    pub weight_grams: i64,
    pub sender: &'a LabelParty,
    pub recipient: &'a LabelParty,
    pub pickup_point: &'a LabelPickupPoint,
}

impl ShipmentRequest<'_> {
    fn validate(&self) -> Result<(&'static str, &'static str), LabelError> {
        if self.login.trim().is_empty()
            || self.password.trim().is_empty()
            || !is_xml_safe_text(self.login)
            || !is_xml_safe_text(self.password)
            || !is_xml_safe_text(self.customer_id)
            || !is_valid_api2_customer_id(self.customer_id)
        {
            return Err(misconfigured(LabelFailureReason::CredentialsRefused));
        }
        if !is_safe_carrier_reference(self.carrier_reference, MAX_ORDER_NO_LEN) {
            return Err(invalid_request());
        }
        let Some(mode) = delivery_mode(self.method_code) else {
            return Err(invalid_request());
        };
        if self.weight_grams <= 0 {
            return Err(invalid_request());
        }
        if self.weight_grams > carrier_ceiling_grams(self.method_code) {
            return Err(rejected(LabelFailureReason::WeightAboveLimit));
        }
        if !is_safe_location(&self.pickup_point.point_id) {
            return Err(if self.pickup_point.point_id.trim().is_empty() {
                rejected(LabelFailureReason::PickupPointUnknown)
            } else {
                invalid_request()
            });
        }
        if !address_ok(self.sender) {
            return Err(rejected(LabelFailureReason::InvalidSender));
        }
        if !address_ok(self.recipient) {
            return Err(rejected(LabelFailureReason::InvalidRecipient));
        }
        Ok((mode, api2_format(self.format)))
    }
}

/// API2 `OutputFormat` value for a Gelyan label format.
#[must_use]
pub const fn api2_format(format: LabelFormat) -> &'static str {
    match format {
        LabelFormat::A4 => "A4",
        LabelFormat::A5 => "A5",
        LabelFormat::TenByFifteen => "10x15",
    }
}

fn write_text<W: Write>(writer: &mut Writer<W>, name: &str, value: &str) -> std::io::Result<()> {
    writer.write_event(Event::Start(BytesStart::new(name)))?;
    writer.write_event(Event::Text(BytesText::new(value)))?;
    writer.write_event(Event::End(BytesEnd::new(name)))?;
    Ok(())
}

fn write_open<W: Write>(writer: &mut Writer<W>, name: &str) -> std::io::Result<()> {
    writer.write_event(Event::Start(BytesStart::new(name)))
}

fn write_close<W: Write>(writer: &mut Writer<W>, name: &str) -> std::io::Result<()> {
    writer.write_event(Event::End(BytesEnd::new(name)))
}

fn write_empty<W: Write>(
    writer: &mut Writer<W>,
    name: &str,
    attributes: &[(&str, &str)],
) -> std::io::Result<()> {
    let mut start = BytesStart::new(name);
    for (key, value) in attributes {
        start.push_attribute((*key, *value));
    }
    writer.write_event(Event::Empty(start))
}

fn write_address<W: Write>(
    writer: &mut Writer<W>,
    party: &LabelParty,
    is_recipient: bool,
) -> std::io::Result<()> {
    write_open(writer, "Address")?;
    let first_name = party.first_name.trim();
    let last_name = party.last_name.trim();
    let (house_no, streetname) = split_house_number(&party.street_line1);
    if !first_name.is_empty() {
        write_text(writer, "Firstname", first_name)?;
    }
    if !last_name.is_empty() {
        write_text(writer, "Lastname", last_name)?;
    }
    write_text(writer, "Streetname", &streetname)?;
    if let Some(house_no) = house_no.as_deref() {
        write_text(writer, "HouseNo", house_no)?;
    }
    write_text(
        writer,
        "CountryCode",
        &party.country_code.trim().to_ascii_uppercase(),
    )?;
    write_text(writer, "PostCode", party.postcode.trim())?;
    write_text(writer, "City", party.city.trim())?;
    if let Some(company) = party
        .company
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        write_text(writer, "AddressAdd2", company)?;
    }
    if let Some(line2) = party
        .street_line2
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        write_text(writer, "AddressAdd3", line2)?;
    }
    if let Some(phone) = party
        .phone
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        // The shopper enters a mobile number for a pick-up delivery; the merchant sender's phone
        // is a business number. Both are documented optional fields.
        write_text(
            writer,
            if is_recipient { "MobileNo" } else { "PhoneNo" },
            phone,
        )?;
    }
    if let Some(email) = party
        .email
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        write_text(writer, "Email", email)?;
    }
    write_close(writer, "Address")
}

/// Build the API2 shipment creation XML. Validation happens before any byte is sent.
pub fn build_shipment_request(request: &ShipmentRequest<'_>) -> Result<String, LabelError> {
    let (mode, format) = request.validate()?;
    let write = || -> std::io::Result<Vec<u8>> {
        let mut writer = Writer::new(Cursor::new(Vec::new()));
        writer.write_event(Event::Decl(BytesDecl::new("1.0", Some("utf-8"), None)))?;
        let mut root = BytesStart::new("ShipmentCreationRequest");
        root.push_attribute(("xmlns", API2_REQUEST_NAMESPACE));
        writer.write_event(Event::Start(root))?;

        write_open(&mut writer, "Context")?;
        write_text(&mut writer, "Login", request.login.trim())?;
        write_text(&mut writer, "Password", request.password)?;
        write_text(&mut writer, "CustomerId", request.customer_id)?;
        write_text(&mut writer, "Culture", "fr-FR")?;
        write_text(&mut writer, "VersionAPI", "1.0")?;
        write_close(&mut writer, "Context")?;

        write_open(&mut writer, "OutputOptions")?;
        write_text(&mut writer, "OutputFormat", format)?;
        write_text(&mut writer, "OutputType", "PdfUrl")?;
        write_close(&mut writer, "OutputOptions")?;

        write_open(&mut writer, "ShipmentsList")?;
        write_open(&mut writer, "Shipment")?;
        write_text(&mut writer, "OrderNo", request.carrier_reference)?;
        write_text(&mut writer, "ParcelCount", "1")?;
        write_empty(
            &mut writer,
            "DeliveryMode",
            &[
                ("Mode", mode),
                ("Location", request.pickup_point.point_id.trim()),
            ],
        )?;
        write_empty(
            &mut writer,
            "CollectionMode",
            &[("Mode", "CCC"), ("Location", "")],
        )?;
        write_open(&mut writer, "Parcels")?;
        write_open(&mut writer, "Parcel")?;
        let weight = request.weight_grams.to_string();
        write_empty(&mut writer, "Weight", &[("Value", &weight), ("Unit", "gr")])?;
        write_close(&mut writer, "Parcel")?;
        write_close(&mut writer, "Parcels")?;
        write_open(&mut writer, "Sender")?;
        write_address(&mut writer, request.sender, false)?;
        write_close(&mut writer, "Sender")?;
        write_open(&mut writer, "Recipient")?;
        write_address(&mut writer, request.recipient, true)?;
        write_close(&mut writer, "Recipient")?;
        write_close(&mut writer, "Shipment")?;
        write_close(&mut writer, "ShipmentsList")?;
        write_close(&mut writer, "ShipmentCreationRequest")?;
        Ok(writer.into_inner().into_inner())
    };
    let bytes = write().map_err(|_| invalid_request())?;
    String::from_utf8(bytes).map_err(|_| invalid_request())
}

/// Successful API2 answer: carrier shipment number and allowlisted PDF URL (not yet downloaded).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShipmentSuccess {
    pub shipment_number: String,
    pub pdf_url: String,
}

/// Map an API2 HTTP status that is not a business answer, per the label contract.
#[must_use]
pub fn classify_api2_http_status(status: u16) -> LabelError {
    match status {
        401 | 403 => misconfigured(LabelFailureReason::CredentialsRefused),
        404 => misconfigured(LabelFailureReason::ContractRefused),
        408 => uncertain(LabelFailureReason::CarrierUnavailable),
        429 => rejected(LabelFailureReason::QuotaExceeded),
        300..=399 => uncertain(LabelFailureReason::CarrierUnavailable),
        400..=499 => rejected(LabelFailureReason::CarrierRefused),
        _ => uncertain(LabelFailureReason::CarrierUnavailable),
    }
}

/// How one documented API2 status code is interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodeClass {
    Warning,
    Definite(LabelFailureReason, bool),
    /// `true` = Misconfigured, `false` = Rejected.
    Uncertain(LabelFailureReason),
    Unknown,
}

/// Classify one documented API2 business error code.
///
/// The published table lists codes and descriptions but no XML example for `StatusList`; the
/// classification follows `docs/specs/pickup-point-carriers.md §9` as amended for P1.4h.
/// `10071` appears in both the "closed" and "unknown" lists of the task brief; it is mapped to
/// `PickupPointUnknown` here because the published description is "Collection location not found".
fn classify_code(code: i64) -> CodeClass {
    use LabelFailureReason::{
        CarrierRefused, CarrierUnavailable, ContractRefused, CredentialsRefused, InvalidRecipient,
        InvalidRequest, InvalidSender, PickupPointClosed, PickupPointUnknown, WeightAboveLimit,
    };
    match code {
        -1 | 99999 | 10078 | 10080 | 10081 => CodeClass::Uncertain(CarrierUnavailable),
        10001 | 10005 => CodeClass::Definite(CredentialsRefused, true),
        10000 | 10002 | 10003 | 10004 | 10006 | 10007 | 10066 | 10067 | 10079 => {
            CodeClass::Definite(ContractRefused, true)
        }
        99998 | 10061 => CodeClass::Definite(InvalidRequest, false),
        10012 => CodeClass::Definite(InvalidSender, false),
        10013 => CodeClass::Definite(InvalidRecipient, false),
        10033 | 10034 => CodeClass::Definite(WeightAboveLimit, false),
        10054 | 10071 => CodeClass::Definite(PickupPointUnknown, false),
        10072..=10075 => CodeClass::Definite(PickupPointClosed, false),
        10008
        | 10014
        | 10015
        | 10018..=10022
        | 10025
        | 10028..=10032
        | 10035..=10038
        | 10041
        | 10048..=10053
        | 10062
        | 10069 => CodeClass::Warning,
        10009
        | 10010
        | 10011
        | 10016
        | 10017
        | 10023
        | 10024
        | 10026
        | 10027
        | 10039
        | 10040
        | 10042..=10047
        | 10055..=10060
        | 10063
        | 10065
        | 10068
        | 10070
        | 10076
        | 10077
        | 10085
        | 10090 => CodeClass::Definite(CarrierRefused, false),
        _ => CodeClass::Unknown,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusLevel {
    Warning,
    Error,
}

fn parse_level(raw: &str) -> Option<StatusLevel> {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("warning") {
        Some(StatusLevel::Warning)
    } else if lower.contains("error") || lower.contains("critical") {
        Some(StatusLevel::Error)
    } else {
        None
    }
}

/// Return the unique value of a business field, accepting either an attribute or a child element
/// (case-insensitive local names).
///
/// A conflicting or repeated source — two attributes, two child elements, an attribute and a child
/// element, even with identical text — or a present-but-blank/nil source is refused as uncertain
/// (P14H-038). The XML parser already refuses exact duplicate attribute names; this also covers
/// case variants and attribute/element coexistence.
fn unique_business_field(node: &XmlNode, name: &str) -> Result<Option<String>, LabelError> {
    let mut values: Vec<Option<String>> = Vec::new();
    for (key, value) in &node.attributes {
        let local = key
            .rsplit_once(':')
            .map_or(key.as_str(), |(_, local)| local);
        if local.eq_ignore_ascii_case(name) {
            let trimmed = value.trim();
            values.push((!trimmed.is_empty()).then(|| trimmed.to_owned()));
        }
    }
    for child in &node.children {
        if child.name.eq_ignore_ascii_case(name) {
            let trimmed = child.text.trim();
            values.push((!child.is_nil && !trimmed.is_empty()).then(|| trimmed.to_owned()));
        }
    }
    match values.len() {
        0 => Ok(None),
        1 => values
            .pop()
            .flatten()
            .map(Some)
            .ok_or_else(invalid_response),
        _ => Err(invalid_response()),
    }
}

/// Read `Code` and `Level` from a `Status` element, accepting either attribute or child form but
/// never both and never a duplicate.
fn status_fields(node: &XmlNode) -> Result<(i64, StatusLevel), LabelError> {
    let code_text = unique_business_field(node, "Code")?.ok_or_else(invalid_response)?;
    let code = code_text.parse::<i64>().map_err(|_| invalid_response())?;
    let level_text = unique_business_field(node, "Level")?.ok_or_else(invalid_response)?;
    let level = parse_level(&level_text).ok_or_else(invalid_response)?;
    Ok((code, level))
}

/// Why an answer carries no usable shipment. Never holds carrier text.
fn read_statuses(root: &XmlNode) -> Result<Option<LabelError>, LabelError> {
    let mut lists = root.children_named("StatusList");
    let Some(list) = lists.next() else {
        return Ok(None);
    };
    if lists.next().is_some() {
        return Err(invalid_response());
    }
    if list.is_nil {
        return Ok(None);
    }
    let mut first_definite: Option<LabelError> = None;
    let mut first_uncertain: Option<LabelError> = None;
    for child in &list.children {
        if child.name != "Status" {
            return Err(invalid_response());
        }
        let (code, level) = status_fields(child)?;
        let class = classify_code(code);
        if class == CodeClass::Unknown {
            return Err(uncertain(LabelFailureReason::InvalidResponse));
        }
        if level == StatusLevel::Warning {
            // Warnings never prevent label creation; a documented code (warning or not) is ignored
            // when the carrier itself marks the status as a warning.
            continue;
        }
        match class {
            CodeClass::Warning => continue,
            CodeClass::Definite(reason, is_misconfigured) => {
                if first_definite.is_none() {
                    first_definite = Some(if is_misconfigured {
                        misconfigured(reason)
                    } else {
                        rejected(reason)
                    });
                }
            }
            CodeClass::Uncertain(reason) => {
                if first_uncertain.is_none() {
                    first_uncertain = Some(uncertain(reason));
                }
            }
            CodeClass::Unknown => return Err(uncertain(LabelFailureReason::InvalidResponse)),
        }
    }
    Ok(first_uncertain.or(first_definite))
}

fn single_non_nil<'a>(parent: &'a XmlNode, child_name: &str) -> Option<&'a XmlNode> {
    let mut found = parent
        .children
        .iter()
        .filter(|c| c.name == child_name && !c.is_nil);
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// Parse a complete API2 creation answer.
///
/// Business errors in `StatusList` are classified first (an error answer may legitimately omit
/// `ShipmentsList`). Without an error status, exactly one `ShipmentsList/Shipment@ShipmentNumber`
/// and one `LabelList/Label/Output` PDF URL are required; anything else is `Uncertain`.
pub fn parse_shipment_response(body: &[u8]) -> Result<ShipmentSuccess, LabelError> {
    let root = parse_xml_tree_bounded(body, MAX_MONDIAL_RELAY_API2_XML_BYTES)
        .ok_or_else(invalid_response)?;
    if root.name != "ShipmentCreationResponse"
        || root.namespace.as_deref() != Some(API2_RESPONSE_NAMESPACE)
    {
        return Err(invalid_response());
    }
    if let Some(error) = read_statuses(&root)? {
        return Err(error);
    }
    let shipments_list = single_non_nil(&root, "ShipmentsList").ok_or_else(invalid_response)?;
    let shipment = single_non_nil(shipments_list, "Shipment").ok_or_else(invalid_response)?;
    let shipment_number =
        unique_business_field(shipment, "ShipmentNumber")?.ok_or_else(invalid_response)?;
    if !is_safe_parcel_number(&shipment_number) {
        return Err(invalid_response());
    }
    let label_list = single_non_nil(shipment, "LabelList").ok_or_else(invalid_response)?;
    let label = single_non_nil(label_list, "Label").ok_or_else(invalid_response)?;
    let output = single_non_nil(label, "Output").ok_or_else(invalid_response)?;
    if !output.children.is_empty() {
        return Err(invalid_response());
    }
    let pdf_url = output.text.trim();
    if pdf_url.is_empty() {
        return Err(invalid_response());
    }
    Ok(ShipmentSuccess {
        shipment_number,
        pdf_url: pdf_url.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gelyan_ext::LabelPickupPoint;
    use proptest::prelude::*;

    fn sender() -> LabelParty {
        LabelParty {
            first_name: "Camille".to_owned(),
            last_name: "Exemple".to_owned(),
            company: Some("Atelier Exemple".to_owned()),
            street_line1: "12 rue de la Paix".to_owned(),
            street_line2: Some("Bâtiment B".to_owned()),
            postcode: "75002".to_owned(),
            city: "Paris".to_owned(),
            country_code: "FR".to_owned(),
            phone: Some("+33 1 23 45 67 89".to_owned()),
            email: Some("expediteur@example.invalid".to_owned()),
        }
    }

    fn recipient() -> LabelParty {
        LabelParty {
            first_name: "Jean".to_owned(),
            last_name: "Test".to_owned(),
            company: None,
            street_line1: "4 avenue des Tests".to_owned(),
            street_line2: None,
            postcode: "69001".to_owned(),
            city: "Lyon".to_owned(),
            country_code: "FR".to_owned(),
            phone: Some("0612345678".to_owned()),
            email: Some("destinataire@example.invalid".to_owned()),
        }
    }

    fn point() -> LabelPickupPoint {
        LabelPickupPoint {
            point_id: "000101".to_owned(),
            name: "Relais Exemple".to_owned(),
            street_lines: vec!["14 boulevard Voltaire".to_owned()],
            postcode: "75011".to_owned(),
            city: "Paris".to_owned(),
            country_code: "FR".to_owned(),
        }
    }

    fn request(method: &str, format: LabelFormat) -> String {
        build_shipment_request(&ShipmentRequest {
            login: "test-api2@gelyan.local",
            password: "test-api2-password",
            customer_id: "BDTEST13",
            carrier_reference: "GEL_LABEL_1",
            format,
            method_code: method,
            weight_grams: 1_500,
            sender: &sender(),
            recipient: &recipient(),
            pickup_point: &point(),
        })
        .unwrap()
    }

    fn response(statuses: &str, with_shipment: bool) -> String {
        let shipment = if with_shipment {
            "<ShipmentsList><Shipment ShipmentNumber=\"96408887\"><LabelList><Label><Output>https://connect-api-sandbox.mondialrelay.com/label.pdf?crc=ABC</Output></Label></LabelList></Shipment></ShipmentsList>"
        } else {
            ""
        };
        format!(
            "<ShipmentCreationResponse xmlns=\"{API2_RESPONSE_NAMESPACE}\"><OutputOptions><OutputFormat>A4</OutputFormat><OutputType>PdfUrl</OutputType></OutputOptions>{shipment}<StatusList>{statuses}</StatusList></ShipmentCreationResponse>"
        )
    }

    fn parse(body: &str) -> Result<ShipmentSuccess, LabelError> {
        parse_shipment_response(body.as_bytes())
    }

    #[test]
    fn request_maps_documented_fields_and_escapes_text() {
        let xml = request(METHOD_RELAY, LabelFormat::TenByFifteen);
        let root = parse_xml_tree_bounded(xml.as_bytes(), 64 * 1024).unwrap();
        assert_eq!(root.name, "ShipmentCreationRequest");
        assert_eq!(root.namespace.as_deref(), Some(API2_REQUEST_NAMESPACE));
        let context = root.child("Context").unwrap();
        assert_eq!(context.value("Login"), Some("test-api2@gelyan.local"));
        assert_eq!(context.value("Password"), Some("test-api2-password"));
        assert_eq!(context.value("CustomerId"), Some("BDTEST13"));
        assert_eq!(context.value("Culture"), Some("fr-FR"));
        assert_eq!(context.value("VersionAPI"), Some("1.0"));
        let options = root.child("OutputOptions").unwrap();
        assert_eq!(options.value("OutputFormat"), Some("10x15"));
        assert_eq!(options.value("OutputType"), Some("PdfUrl"));
        let shipment = root
            .child("ShipmentsList")
            .unwrap()
            .child("Shipment")
            .unwrap();
        assert_eq!(shipment.value("OrderNo"), Some("GEL_LABEL_1"));
        assert_eq!(shipment.value("ParcelCount"), Some("1"));
        let delivery = shipment.child("DeliveryMode").unwrap();
        assert_eq!(delivery.attr("Mode"), Some("24R"));
        assert_eq!(delivery.attr("Location"), Some("000101"));
        let collection = shipment.child("CollectionMode").unwrap();
        assert_eq!(collection.attr("Mode"), Some("CCC"));
        assert_eq!(collection.attr("Location"), Some(""));
        let weight = shipment
            .child("Parcels")
            .unwrap()
            .child("Parcel")
            .unwrap()
            .child("Weight")
            .unwrap();
        assert_eq!(weight.attr("Value"), Some("1500"));
        assert_eq!(weight.attr("Unit"), Some("gr"));
        let sender_address = shipment.child("Sender").unwrap().child("Address").unwrap();
        assert_eq!(sender_address.value("Firstname"), Some("Camille"));
        assert_eq!(sender_address.value("Lastname"), Some("Exemple"));
        assert_eq!(sender_address.value("Streetname"), Some("rue de la Paix"));
        assert_eq!(sender_address.value("HouseNo"), Some("12"));
        assert_eq!(sender_address.value("CountryCode"), Some("FR"));
        assert_eq!(sender_address.value("PostCode"), Some("75002"));
        assert_eq!(sender_address.value("City"), Some("Paris"));
        assert_eq!(sender_address.value("AddressAdd2"), Some("Atelier Exemple"));
        assert_eq!(sender_address.value("AddressAdd3"), Some("Bâtiment B"));
        assert_eq!(sender_address.value("PhoneNo"), Some("+33 1 23 45 67 89"));
        assert_eq!(
            sender_address.value("Email"),
            Some("expediteur@example.invalid")
        );
        let recipient_address = shipment
            .child("Recipient")
            .unwrap()
            .child("Address")
            .unwrap();
        assert_eq!(recipient_address.value("HouseNo"), Some("4"));
        assert_eq!(
            recipient_address.value("Streetname"),
            Some("avenue des Tests")
        );
        assert_eq!(recipient_address.value("MobileNo"), Some("0612345678"));
        assert_eq!(recipient_address.value("PhoneNo"), None);
        // No undocumented sensitive fields are sent.
        for forbidden in ["Title", "AddressAdd1", "CustomerNo", "DeliveryInstruction"] {
            assert!(shipment.child(forbidden).is_none(), "{forbidden}");
        }
        // relay_xl maps to 24L.
        assert!(request(METHOD_RELAY_XL, LabelFormat::A5).contains("Mode=\"24L\""));
    }

    #[test]
    fn request_escapes_xml_special_characters() {
        let mut party = sender();
        party.first_name = "A<B>&\"C".to_owned();
        party.last_name = "D'É".to_owned();
        party.company = Some("L'Atelier & Fils".to_owned());
        party.city = "Saint-<Denis>&Co".to_owned();
        let xml = build_shipment_request(&ShipmentRequest {
            login: "test-api2@gelyan.local",
            password: "p<a>ss&word",
            customer_id: "BDTEST13",
            carrier_reference: "GEL_LABEL_2",
            format: LabelFormat::A4,
            method_code: METHOD_RELAY,
            weight_grams: 500,
            sender: &party,
            recipient: &recipient(),
            pickup_point: &point(),
        })
        .unwrap();
        assert!(xml.contains("A&lt;B&gt;&amp;&quot;C"));
        assert!(xml.contains("D&apos;É"));
        assert!(xml.contains("Saint-&lt;Denis&gt;&amp;Co"));
        assert!(xml.contains("L&apos;Atelier &amp; Fils"));
        assert!(xml.contains("p&lt;a&gt;ss&amp;word"));
        // The generated XML is still parseable and round-trips the values.
        let root = parse_xml_tree_bounded(xml.as_bytes(), 64 * 1024).unwrap();
        let address = root
            .child("ShipmentsList")
            .unwrap()
            .child("Shipment")
            .unwrap()
            .child("Sender")
            .unwrap()
            .child("Address")
            .unwrap();
        assert_eq!(address.value("Firstname"), Some("A<B>&\"C"));
        assert_eq!(address.value("City"), Some("Saint-<Denis>&Co"));
    }

    #[test]
    fn padded_customer_id_and_password_are_sent_verbatim() {
        let xml = build_shipment_request(&ShipmentRequest {
            login: "  test-api2@gelyan.local  ",
            password: "  p<a>ss  ",
            customer_id: "BDTEST  ",
            carrier_reference: "GEL_LABEL_3",
            format: LabelFormat::A4,
            method_code: METHOD_RELAY,
            weight_grams: 500,
            sender: &sender(),
            recipient: &recipient(),
            pickup_point: &point(),
        })
        .unwrap();
        let root = parse_xml_tree_bounded(xml.as_bytes(), 64 * 1024).unwrap();
        let context = root.child("Context").unwrap();
        assert_eq!(context.value("Login"), Some("test-api2@gelyan.local"));
        // Raw element text keeps the significant padding; `value()` trims by design.
        assert_eq!(context.child("Password").unwrap().text, "  p<a>ss  ");
        assert_eq!(context.child("CustomerId").unwrap().text, "BDTEST  ");
        assert!(xml.contains("<Password>  p&lt;a&gt;ss  </Password>"));
        assert!(xml.contains("<CustomerId>BDTEST  </CustomerId>"));
    }

    #[test]
    fn request_refuses_invalid_fields_before_any_call() {
        let good_sender = sender();
        let good_recipient = recipient();
        let good_point = point();
        fn base<'a>(
            sender: &'a LabelParty,
            recipient: &'a LabelParty,
            point: &'a LabelPickupPoint,
            method: &'a str,
            weight: i64,
            reference: &'a str,
        ) -> ShipmentRequest<'a> {
            ShipmentRequest {
                login: "test-api2@gelyan.local",
                password: "test-api2-password",
                customer_id: "BDTEST13",
                carrier_reference: reference,
                format: LabelFormat::A4,
                method_code: method,
                weight_grams: weight,
                sender,
                recipient,
                pickup_point: point,
            }
        }
        assert_eq!(
            build_shipment_request(&base(
                &good_sender,
                &good_recipient,
                &good_point,
                "pickup",
                1000,
                "REF"
            )),
            Err(rejected(LabelFailureReason::InvalidRequest))
        );
        assert_eq!(
            build_shipment_request(&base(
                &good_sender,
                &good_recipient,
                &good_point,
                METHOD_RELAY,
                0,
                "REF"
            )),
            Err(rejected(LabelFailureReason::InvalidRequest))
        );
        assert_eq!(
            build_shipment_request(&base(
                &good_sender,
                &good_recipient,
                &good_point,
                METHOD_RELAY,
                25_001,
                "REF"
            )),
            Err(rejected(LabelFailureReason::WeightAboveLimit))
        );
        assert!(
            build_shipment_request(&base(
                &good_sender,
                &good_recipient,
                &good_point,
                METHOD_RELAY_XL,
                30_000,
                "REF"
            ))
            .is_ok()
        );
        assert_eq!(
            build_shipment_request(&base(
                &good_sender,
                &good_recipient,
                &good_point,
                METHOD_RELAY,
                1000,
                "lower"
            )),
            Err(rejected(LabelFailureReason::InvalidRequest))
        );
        assert_eq!(
            build_shipment_request(&base(
                &good_sender,
                &good_recipient,
                &good_point,
                METHOD_RELAY,
                1000,
                &"A".repeat(16)
            )),
            Err(rejected(LabelFailureReason::InvalidRequest))
        );
        // Invalid point id, sender and recipient are all definite refusals.
        let bad_point = LabelPickupPoint {
            point_id: "bad point!".to_owned(),
            ..point()
        };
        let mut req = base(
            &good_sender,
            &good_recipient,
            &good_point,
            METHOD_RELAY,
            1000,
            "REF",
        );
        req.pickup_point = &bad_point;
        assert_eq!(
            build_shipment_request(&req),
            Err(rejected(LabelFailureReason::InvalidRequest))
        );
        let mut bad_sender = self::sender();
        bad_sender.email = Some("not-an-email".to_owned());
        let mut req = base(
            &good_sender,
            &good_recipient,
            &good_point,
            METHOD_RELAY,
            1000,
            "REF",
        );
        req.sender = &bad_sender;
        assert_eq!(
            build_shipment_request(&req),
            Err(rejected(LabelFailureReason::InvalidSender))
        );
        let mut bad_recipient = self::recipient();
        bad_recipient.street_line1 = "   ".to_owned();
        let mut req = base(
            &good_sender,
            &good_recipient,
            &good_point,
            METHOD_RELAY,
            1000,
            "REF",
        );
        req.recipient = &bad_recipient;
        assert_eq!(
            build_shipment_request(&req),
            Err(rejected(LabelFailureReason::InvalidRecipient))
        );
        let mut req = base(
            &good_sender,
            &good_recipient,
            &good_point,
            METHOD_RELAY,
            1000,
            "REF",
        );
        req.login = "  ";
        assert_eq!(
            build_shipment_request(&req),
            Err(misconfigured(LabelFailureReason::CredentialsRefused))
        );
        // CustomerId must match ^[0-9A-Z]{2}[0-9A-Z ]{6}$ (the published six-character example
        // BDTEST is shorter and therefore refused by the documented pattern).
        let mut req = base(
            &good_sender,
            &good_recipient,
            &good_point,
            METHOD_RELAY,
            1000,
            "REF",
        );
        req.customer_id = "BDTEST";
        assert_eq!(
            build_shipment_request(&req),
            Err(misconfigured(LabelFailureReason::CredentialsRefused))
        );
        for valid in ["BDTEST13", "AB CD123"] {
            let mut req = base(
                &good_sender,
                &good_recipient,
                &good_point,
                METHOD_RELAY,
                1000,
                "REF",
            );
            req.customer_id = valid;
            assert!(build_shipment_request(&req).is_ok(), "{valid}");
        }
    }

    #[test]
    fn house_number_split_is_conservative() {
        assert_eq!(
            split_house_number("12 rue de la Paix"),
            (Some("12".to_owned()), "rue de la Paix".to_owned())
        );
        assert_eq!(
            split_house_number("12B avenue des Tests"),
            (Some("12B".to_owned()), "avenue des Tests".to_owned())
        );
        assert_eq!(
            split_house_number("Rue du 12"),
            (None, "Rue du 12".to_owned())
        );
        assert_eq!(split_house_number("12"), (None, "12".to_owned()));
        assert_eq!(
            split_house_number("12345678901 rue"),
            (None, "12345678901 rue".to_owned())
        );
    }

    #[test]
    fn successful_response_needs_shipment_and_output() {
        let body = response("", true);
        let success = parse(&body).unwrap();
        assert_eq!(success.shipment_number, "96408887");
        assert!(
            success
                .pdf_url
                .starts_with("https://connect-api-sandbox.mondialrelay.com/")
        );

        assert_eq!(parse("not xml"), Err(invalid_response()));
        assert_eq!(
            parse(&response("", false)),
            Err(invalid_response()),
            "missing ShipmentsList"
        );
        let no_output = format!(
            "<ShipmentCreationResponse xmlns=\"{API2_RESPONSE_NAMESPACE}\"><ShipmentsList><Shipment ShipmentNumber=\"1\"><LabelList><Label/></LabelList></Shipment></ShipmentsList><StatusList/></ShipmentCreationResponse>"
        );
        assert_eq!(parse(&no_output), Err(invalid_response()));
        let two_shipments = format!(
            "<ShipmentCreationResponse xmlns=\"{API2_RESPONSE_NAMESPACE}\"><ShipmentsList><Shipment ShipmentNumber=\"1\"><LabelList><Label><Output>https://connect.mondialrelay.com/a.pdf</Output></Label></LabelList></Shipment><Shipment ShipmentNumber=\"2\"><LabelList><Label><Output>https://connect.mondialrelay.com/b.pdf</Output></Label></LabelList></Shipment></ShipmentsList><StatusList/></ShipmentCreationResponse>"
        );
        assert_eq!(parse(&two_shipments), Err(invalid_response()));
        let unsafe_number = response("", true).replace("96408887", "96 40/88");
        assert_eq!(parse(&unsafe_number), Err(invalid_response()));
        let wrong_namespace = response("", true).replace(API2_RESPONSE_NAMESPACE, "urn:wrong");
        assert_eq!(parse(&wrong_namespace), Err(invalid_response()));
        // Every strict prefix of a valid answer is truncated and must be uncertain, never a success.
        let full = response("", true);
        for cut in 0..full.len() {
            assert_eq!(parse(&full[..cut]), Err(invalid_response()), "cut at {cut}");
        }
    }

    #[test]
    fn duplicate_or_conflicting_business_fields_are_uncertain() {
        let output = "<LabelList><Label><Output>https://connect.mondialrelay.com/label.pdf</Output></Label></LabelList>";
        let with_shipment = |attrs: &str, children: &str| {
            format!(
                "<ShipmentCreationResponse xmlns=\"{API2_RESPONSE_NAMESPACE}\"><ShipmentsList><Shipment {attrs}>{children}{output}</Shipment></ShipmentsList><StatusList/></ShipmentCreationResponse>"
            )
        };
        for (name, body) in [
            (
                "identical duplicate attribute",
                with_shipment(r#"ShipmentNumber="101" ShipmentNumber="101""#, ""),
            ),
            (
                "conflicting duplicate attribute",
                with_shipment(r#"ShipmentNumber="101" ShipmentNumber="102""#, ""),
            ),
            (
                "case-variant duplicate attribute",
                with_shipment(r#"ShipmentNumber="101" shipmentnumber="102""#, ""),
            ),
            (
                "attribute and identical child element",
                with_shipment(
                    r#"ShipmentNumber="101""#,
                    "<ShipmentNumber>101</ShipmentNumber>",
                ),
            ),
            (
                "attribute and conflicting child element",
                with_shipment(
                    r#"ShipmentNumber="101""#,
                    "<ShipmentNumber>102</ShipmentNumber>",
                ),
            ),
            (
                "identical duplicate child elements",
                with_shipment(
                    "",
                    "<ShipmentNumber>101</ShipmentNumber><ShipmentNumber>101</ShipmentNumber>",
                ),
            ),
            (
                "conflicting child elements",
                with_shipment(
                    "",
                    "<ShipmentNumber>101</ShipmentNumber><ShipmentNumber>102</ShipmentNumber>",
                ),
            ),
            (
                "nil and value child elements",
                with_shipment(
                    "",
                    r#"<ShipmentNumber xsi:nil="true" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"/><ShipmentNumber>101</ShipmentNumber>"#,
                ),
            ),
            (
                "unquoted attribute",
                with_shipment("ShipmentNumber=101", ""),
            ),
            (
                "unknown entity in attribute",
                with_shipment(r#"ShipmentNumber="&xxe;""#, ""),
            ),
        ] {
            assert_eq!(parse(&body), Err(invalid_response()), "{name}");
        }

        for (name, body) in [
            (
                "status code attribute and child identical",
                response(
                    r#"<Status Code="10012" Level="Error"><Code>10012</Code></Status>"#,
                    false,
                ),
            ),
            (
                "status code attribute and child conflicting",
                response(
                    r#"<Status Code="10012" Level="Error"><Code>10034</Code></Status>"#,
                    false,
                ),
            ),
            (
                "status code case-variant attributes",
                response(
                    r#"<Status Code="10012" code="10012" Level="Error"/>"#,
                    false,
                ),
            ),
            (
                "status code identical duplicate children",
                response(
                    r#"<Status><Code>10012</Code><Code>10012</Code><Level>Error</Level></Status>"#,
                    false,
                ),
            ),
            (
                "status level attribute and child",
                response(
                    r#"<Status Code="10012" Level="Error"><Level>Error</Level></Status>"#,
                    false,
                ),
            ),
            (
                "status level case-variant attributes",
                response(
                    r#"<Status Code="10012" Level="Error" level="Error"/>"#,
                    false,
                ),
            ),
            (
                "status level duplicate children",
                response(
                    r#"<Status><Code>10012</Code><Level>Error</Level><Level>Error</Level></Status>"#,
                    false,
                ),
            ),
            (
                "status code exact duplicate attributes",
                response(
                    r#"<Status Code="10012" Code="10012" Level="Error"/>"#,
                    false,
                ),
            ),
            (
                "status malformed attribute",
                response(r#"<Status Code=10012 Level="Error"/>"#, false),
            ),
        ] {
            assert_eq!(parse(&body), Err(invalid_response()), "{name}");
        }
    }

    #[test]
    fn attribute_and_child_status_forms_classify_every_documented_code() {
        let errors: &[(i64, bool, LabelFailureReason)] = &[
            (10001, true, LabelFailureReason::CredentialsRefused),
            (10005, true, LabelFailureReason::CredentialsRefused),
            (10000, true, LabelFailureReason::ContractRefused),
            (10002, true, LabelFailureReason::ContractRefused),
            (10003, true, LabelFailureReason::ContractRefused),
            (10004, true, LabelFailureReason::ContractRefused),
            (10006, true, LabelFailureReason::ContractRefused),
            (10007, true, LabelFailureReason::ContractRefused),
            (10066, true, LabelFailureReason::ContractRefused),
            (10067, true, LabelFailureReason::ContractRefused),
            (10079, true, LabelFailureReason::ContractRefused),
            (99998, false, LabelFailureReason::InvalidRequest),
            (10061, false, LabelFailureReason::InvalidRequest),
            (10012, false, LabelFailureReason::InvalidSender),
            (10013, false, LabelFailureReason::InvalidRecipient),
            (10033, false, LabelFailureReason::WeightAboveLimit),
            (10034, false, LabelFailureReason::WeightAboveLimit),
            (10072, false, LabelFailureReason::PickupPointClosed),
            (10073, false, LabelFailureReason::PickupPointClosed),
            (10074, false, LabelFailureReason::PickupPointClosed),
            (10075, false, LabelFailureReason::PickupPointClosed),
            (10071, false, LabelFailureReason::PickupPointUnknown),
            (10054, false, LabelFailureReason::PickupPointUnknown),
            (10009, false, LabelFailureReason::CarrierRefused),
            (10010, false, LabelFailureReason::CarrierRefused),
            (10011, false, LabelFailureReason::CarrierRefused),
            (10016, false, LabelFailureReason::CarrierRefused),
            (10017, false, LabelFailureReason::CarrierRefused),
            (10023, false, LabelFailureReason::CarrierRefused),
            (10024, false, LabelFailureReason::CarrierRefused),
            (10026, false, LabelFailureReason::CarrierRefused),
            (10027, false, LabelFailureReason::CarrierRefused),
            (10039, false, LabelFailureReason::CarrierRefused),
            (10040, false, LabelFailureReason::CarrierRefused),
            (10042, false, LabelFailureReason::CarrierRefused),
            (10043, false, LabelFailureReason::CarrierRefused),
            (10044, false, LabelFailureReason::CarrierRefused),
            (10045, false, LabelFailureReason::CarrierRefused),
            (10046, false, LabelFailureReason::CarrierRefused),
            (10047, false, LabelFailureReason::CarrierRefused),
            (10055, false, LabelFailureReason::CarrierRefused),
            (10056, false, LabelFailureReason::CarrierRefused),
            (10057, false, LabelFailureReason::CarrierRefused),
            (10058, false, LabelFailureReason::CarrierRefused),
            (10059, false, LabelFailureReason::CarrierRefused),
            (10060, false, LabelFailureReason::CarrierRefused),
            (10063, false, LabelFailureReason::CarrierRefused),
            (10065, false, LabelFailureReason::CarrierRefused),
            (10068, false, LabelFailureReason::CarrierRefused),
            (10070, false, LabelFailureReason::CarrierRefused),
            (10076, false, LabelFailureReason::CarrierRefused),
            (10077, false, LabelFailureReason::CarrierRefused),
            (10085, false, LabelFailureReason::CarrierRefused),
            (10090, false, LabelFailureReason::CarrierRefused),
        ];
        for &(code, is_misconfigured, reason) in errors {
            let expected = if is_misconfigured {
                misconfigured(reason)
            } else {
                rejected(reason)
            };
            for body in [
                response(
                    &format!("<Status Code=\"{code}\" Level=\"Error\" Message=\"x\"/>"),
                    false,
                ),
                response(
                    &format!(
                        "<Status><Code>{code}</Code><Level>Critical Error</Level><Message>x</Message></Status>"
                    ),
                    false,
                ),
            ] {
                assert_eq!(parse(&body), Err(expected), "code {code}");
            }
        }
        // The three uncertain business codes and the system errors stay uncertain.
        for code in [-1, 99999, 10078, 10080, 10081] {
            for body in [
                response(
                    &format!("<Status Code=\"{code}\" Level=\"Critical Error\"/>"),
                    false,
                ),
                response(
                    &format!("<Status><Code>{code}</Code><Level>Error</Level></Status>"),
                    false,
                ),
            ] {
                assert!(
                    matches!(
                        parse(&body),
                        Err(LabelError::Uncertain {
                            reason: LabelFailureReason::CarrierUnavailable
                        })
                    ),
                    "code {code}"
                );
            }
        }
        // Unknown / undocumented codes and unparsable status lists are always uncertain.
        for body in [
            response("<Status Code=\"10064\" Level=\"Error\"/>", false),
            response("<Status Code=\"12345\" Level=\"Error\"/>", false),
            response("<Status Code=\"abc\" Level=\"Error\"/>", false),
            response("<Status Code=\"10012\" Level=\"Whatever\"/>", false),
            response("<Status Code=\"10012\"/>", false),
            response("<Unexpected/>", false),
            response("<Status Code=\"10012\" Level=\"Error\">", false),
        ] {
            assert!(
                matches!(parse(&body), Err(LabelError::Uncertain { .. })),
                "{body}"
            );
        }
        // A warning with a valid shipment is ignored and the label succeeds.
        for code in [
            10008, 10014, 10015, 10018, 10019, 10020, 10021, 10022, 10025, 10028, 10029, 10030,
            10031, 10032, 10035, 10036, 10037, 10038, 10041, 10048, 10049, 10050, 10051, 10052,
            10053, 10062, 10069,
        ] {
            let body = response(
                &format!("<Status Code=\"{code}\" Level=\"Warning\" Message=\"x\"/>"),
                true,
            );
            assert_eq!(
                parse(&body).unwrap().shipment_number,
                "96408887",
                "warning {code}"
            );
        }
        // A warning listed with an error code (contradictory answer) is still ignored by level;
        // without Shipment/Output the missing success fields make the answer uncertain.
        let warning_error_code = response("<Status Code=\"10012\" Level=\"Warning\"/>", true);
        assert_eq!(
            parse(&warning_error_code).unwrap().shipment_number,
            "96408887"
        );
        // An uncertain status wins over an earlier definite refusal.
        let mixed = response(
            "<Status Code=\"10012\" Level=\"Error\"/><Status Code=\"10078\" Level=\"Error\"/>",
            false,
        );
        assert!(matches!(
            parse(&mixed),
            Err(LabelError::Uncertain {
                reason: LabelFailureReason::CarrierUnavailable
            })
        ));
        // A documented warning code marked as Error is ignored (table says warnings are ignored).
        let warning_as_error = response("<Status Code=\"10014\" Level=\"Error\"/>", true);
        assert_eq!(
            parse(&warning_as_error).unwrap().shipment_number,
            "96408887"
        );
    }

    #[test]
    fn http_statuses_follow_the_label_contract() {
        use LabelFailureReason::*;
        for (status, expected) in [
            (
                401,
                LabelError::Misconfigured {
                    reason: CredentialsRefused,
                },
            ),
            (
                403,
                LabelError::Misconfigured {
                    reason: CredentialsRefused,
                },
            ),
            (
                404,
                LabelError::Misconfigured {
                    reason: ContractRefused,
                },
            ),
            (
                429,
                LabelError::Rejected {
                    reason: QuotaExceeded,
                },
            ),
            (
                400,
                LabelError::Rejected {
                    reason: CarrierRefused,
                },
            ),
            (
                302,
                LabelError::Uncertain {
                    reason: CarrierUnavailable,
                },
            ),
            (
                408,
                LabelError::Uncertain {
                    reason: CarrierUnavailable,
                },
            ),
            (
                500,
                LabelError::Uncertain {
                    reason: CarrierUnavailable,
                },
            ),
            (
                503,
                LabelError::Uncertain {
                    reason: CarrierUnavailable,
                },
            ),
        ] {
            assert_eq!(classify_api2_http_status(status), expected, "{status}");
        }
    }

    #[test]
    fn api2_environment_defaults_to_sandbox_and_parses_explicit_values() {
        assert_eq!(Api2Environment::default(), Api2Environment::Sandbox);
        assert_eq!(
            Api2Environment::parse("sandbox"),
            Some(Api2Environment::Sandbox)
        );
        assert_eq!(
            Api2Environment::parse(" PRODUCTION "),
            Some(Api2Environment::Production)
        );
        assert_eq!(Api2Environment::parse(""), None);
        assert_eq!(Api2Environment::parse("prod"), None);
        assert_eq!(
            Api2Environment::Sandbox.endpoint(),
            OFFICIAL_API2_SANDBOX_ENDPOINT
        );
        assert_eq!(
            Api2Environment::Production.endpoint(),
            OFFICIAL_API2_PRODUCTION_ENDPOINT
        );
        assert!(OFFICIAL_API2_SANDBOX_ENDPOINT.starts_with("https://connect-api-sandbox."));
        assert!(OFFICIAL_API2_PRODUCTION_ENDPOINT.starts_with("https://connect-api."));
    }

    proptest! {
        #[test]
        fn request_generation_is_always_well_formed(
            first in "[A-Za-z0-9][A-Za-z0-9 '&<>-]{0,29}",
            last in "[A-Za-z0-9 '&<>-]{0,30}",
            street in "[A-Za-z0-9][A-Za-z0-9 '&<>-]{0,33}",
            city in "[A-Za-z0-9]{2,28}",
            postcode in "[0-9A-Z]{2,9}",
        ) {
            let sender = LabelParty {
                first_name: first,
                last_name: last,
                company: None,
                street_line1: street,
                street_line2: None,
                postcode,
                city,
                country_code: "FR".to_owned(),
                phone: None,
                email: None,
            };
            let recipient = LabelParty {
                first_name: "Jean".to_owned(),
                last_name: "Test".to_owned(),
                company: None,
                street_line1: "4 avenue des Tests".to_owned(),
                street_line2: None,
                postcode: "69001".to_owned(),
                city: "Lyon".to_owned(),
                country_code: "FR".to_owned(),
                phone: None,
                email: None,
            };
            let xml = build_shipment_request(&ShipmentRequest {
                login: "test-api2@gelyan.local",
                password: "test-api2-password",
                customer_id: "BDTEST13",
                carrier_reference: "GEL_TEST_1",
                format: LabelFormat::A4,
                method_code: METHOD_RELAY,
                weight_grams: 1000,
                sender: &sender,
                recipient: &recipient,
                pickup_point: &point(),
            }).unwrap();
            let root = parse_xml_tree_bounded(xml.as_bytes(), 64 * 1024);
            prop_assert!(root.is_some(), "request XML must stay well-formed: {xml}");
        }

        #[test]
        fn arbitrary_response_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..1024)) {
            let _ = parse_shipment_response(&bytes);
        }
    }
}

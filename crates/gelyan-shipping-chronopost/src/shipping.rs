//! Chronopost `ShippingServiceWS` (`shippingMultiParcelV7`) and `TrackingServiceWS`
//! (`cancelSkybill`) support.
//!
//! The public WSDL fixes the element names, order and XML types; it documents neither units,
//! format selectors nor error numbers. Every assumption made here is listed in the sprint report
//! for `docs/specs/pickup-point-carriers.md §10` and must be verified by R5e. Carrier text is never
//! logged or returned: only the numeric `errorCode` may be traced.

use std::io::{Cursor, Write};

use gelyan_ext::{LabelError, LabelFailureReason, LabelParty};
use gelyan_shipping_support::{
    MAX_CHRONOPOST_SOAP_ANSWER_BYTES, MAX_LABEL_PDF_BYTES, XmlNode,
    decode_base64_ignoring_whitespace, is_safe_carrier_reference, is_safe_parcel_number,
    parse_xml_tree_bounded, validate_label_pdf,
};
use quick_xml::Writer;
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use rust_decimal::Decimal;

use crate::config::{Credentials, PointId, ProductCode, is_valid_chronopost_party};
use crate::soap::{Operation, Refusal, SOAP_ENVELOPE_NAMESPACE, clean_text, refusal_from_text};

/// Official Chronopost `ShippingServiceWS` endpoint.
pub const OFFICIAL_SHIPPING_ENDPOINT: &str =
    "https://ws.chronopost.fr/shipping-cxf/ShippingServiceWS";
/// Official Chronopost `TrackingServiceWS` endpoint (cancellation).
pub const OFFICIAL_TRACKING_ENDPOINT: &str =
    "https://ws.chronopost.fr/tracking-cxf/TrackingServiceWS";
/// Target namespace of `ShippingServiceWS` (children are unqualified).
pub const SHIPPING_NAMESPACE: &str = "http://cxf.shipping.soap.chronopost.fr/";
/// Target namespace of `TrackingServiceWS` (children are unqualified).
pub const TRACKING_NAMESPACE: &str = "http://cxf.tracking.soap.chronopost.fr/";
/// Both WSDLs declare an empty `soapAction` for every operation.
pub const SOAP_ACTION: &str = "";
/// Cancellation language sent for human-readable carrier error text (never shown to the merchant).
pub const CANCELLATION_LANGUAGE: &str = "fr-FR";
/// Published Chrono Relais limit: 20 kg per parcel.
pub const MAX_CHRONOPOST_WEIGHT_GRAMS: i64 = 20_000;
const SHIPPING_OPERATION: &str = "shippingMultiParcelV7";
const SHIPPING_RESPONSE: &str = "shippingMultiParcelV7Response";
const CANCEL_OPERATION: &str = "cancelSkybill";
const CANCEL_RESPONSE: &str = "cancelSkybillResponse";
const MAX_SHIPPER_REFERENCE_LEN: usize = 64;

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

/// Input of one `shippingMultiParcelV7` call.
pub struct ShippingRequest<'a> {
    pub credentials: &'a Credentials,
    pub product_code: &'a ProductCode,
    pub carrier_reference: &'a str,
    pub weight_grams: i64,
    /// Current hour (`0..=23`) in `Europe/Paris`; the WSDL requires `shipHour`.
    pub ship_hour: u8,
    pub sender: &'a LabelParty,
    pub recipient: &'a LabelParty,
    pub pickup_point_id: &'a str,
}

/// Input of one `cancelSkybill` call.
pub struct CancelRequest<'a> {
    pub credentials: &'a Credentials,
    pub skybill_number: &'a str,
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

/// Write an optional non-empty element.
fn write_optional<W: Write>(
    writer: &mut Writer<W>,
    name: &str,
    value: Option<&str>,
) -> std::io::Result<()> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        Some(value) => write_text(writer, name, value),
        None => Ok(()),
    }
}

fn party_name(party: &LabelParty) -> String {
    party.full_name()
}

fn company_or_name(party: &LabelParty) -> String {
    party
        .company
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map_or_else(|| party_name(party), str::to_owned)
}

fn name_complement(party: &LabelParty) -> Option<String> {
    let company = party
        .company
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let full = party_name(party);
    company.and_then(|c| (!full.is_empty() && full != c).then_some(full))
}

fn write_shipper(writer: &mut Writer<Cursor<Vec<u8>>>, sender: &LabelParty) -> std::io::Result<()> {
    write_open(writer, "shipperValue")?;
    write_text(writer, "shipperAdress1", sender.street_line1.trim())?;
    write_optional(writer, "shipperAdress2", sender.street_line2.as_deref())?;
    write_text(writer, "shipperCity", sender.city.trim())?;
    write_optional(writer, "shipperContactName", Some(&party_name(sender)))?;
    write_text(
        writer,
        "shipperCountry",
        &sender.country_code.trim().to_ascii_uppercase(),
    )?;
    write_optional(writer, "shipperEmail", sender.email.as_deref())?;
    write_text(writer, "shipperName", &company_or_name(sender))?;
    write_optional(writer, "shipperName2", name_complement(sender).as_deref())?;
    write_optional(writer, "shipperPhone", sender.phone.as_deref())?;
    write_text(writer, "shipperPreAlert", "0")?;
    write_text(writer, "shipperZipCode", sender.postcode.trim())?;
    write_close(writer, "shipperValue")
}

fn write_customer(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    sender: &LabelParty,
) -> std::io::Result<()> {
    write_open(writer, "customerValue")?;
    write_text(writer, "customerAdress1", sender.street_line1.trim())?;
    write_optional(writer, "customerAdress2", sender.street_line2.as_deref())?;
    write_text(writer, "customerCity", sender.city.trim())?;
    write_optional(writer, "customerContactName", Some(&party_name(sender)))?;
    write_text(
        writer,
        "customerCountry",
        &sender.country_code.trim().to_ascii_uppercase(),
    )?;
    write_optional(writer, "customerEmail", sender.email.as_deref())?;
    write_text(writer, "customerName", &company_or_name(sender))?;
    write_optional(writer, "customerName2", name_complement(sender).as_deref())?;
    write_optional(writer, "customerPhone", sender.phone.as_deref())?;
    write_text(writer, "customerPreAlert", "0")?;
    write_text(writer, "customerZipCode", sender.postcode.trim())?;
    write_close(writer, "customerValue")
}

fn write_recipient(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    recipient: &LabelParty,
) -> std::io::Result<()> {
    write_open(writer, "recipientValue")?;
    write_text(writer, "recipientAdress1", recipient.street_line1.trim())?;
    write_optional(
        writer,
        "recipientAdress2",
        recipient.street_line2.as_deref(),
    )?;
    write_text(writer, "recipientCity", recipient.city.trim())?;
    write_optional(writer, "recipientContactName", Some(&party_name(recipient)))?;
    write_text(
        writer,
        "recipientCountry",
        &recipient.country_code.trim().to_ascii_uppercase(),
    )?;
    write_optional(writer, "recipientEmail", recipient.email.as_deref())?;
    // The checkout collects a mobile phone for pick-up recipients; the WSDL exposes both
    // recipientPhone and recipientMobilePhone, and only the mobile field is sent here.
    write_optional(writer, "recipientMobilePhone", recipient.phone.as_deref())?;
    write_text(writer, "recipientName", &company_or_name(recipient))?;
    write_optional(
        writer,
        "recipientName2",
        name_complement(recipient).as_deref(),
    )?;
    write_text(writer, "recipientPreAlert", "0")?;
    write_text(writer, "recipientZipCode", recipient.postcode.trim())?;
    write_close(writer, "recipientValue")
}

fn start_envelope(
    writer: &mut Writer<Cursor<Vec<u8>>>,
    service_namespace: &str,
    operation: &str,
) -> std::io::Result<()> {
    writer.write_event(Event::Decl(BytesDecl::new("1.0", Some("utf-8"), None)))?;
    let mut env = BytesStart::new("soapenv:Envelope");
    env.push_attribute(("xmlns:soapenv", SOAP_ENVELOPE_NAMESPACE));
    env.push_attribute(("xmlns:cxf", service_namespace));
    writer.write_event(Event::Start(env))?;
    write_open(writer, "soapenv:Body")?;
    let op = format!("cxf:{operation}");
    writer.write_event(Event::Start(BytesStart::new(op.as_str())))
}

fn end_envelope(writer: &mut Writer<Cursor<Vec<u8>>>) -> std::io::Result<()> {
    write_close(writer, "soapenv:Body")?;
    write_close(writer, "soapenv:Envelope")
}

/// Weight in kilograms as an exact decimal string (never a binary float).
#[must_use]
pub fn weight_kg(weight_grams: i64) -> String {
    Decimal::new(weight_grams, 3).normalize().to_string()
}

/// Build the `shippingMultiParcelV7` SOAP 1.1 document/literal envelope.
///
/// Assumptions (documented in the sprint report for spec §10): `weightUnit` = `KG`, dimensions
/// `height`/`length`/`width` = `0` (the WSDL type requires them while the merchant guide says
/// dimensions are optional), `shipHour` = current `Europe/Paris` hour, `skybillParamsValue/mode`
/// = `PDF` with `withReservation` = `0`, `customerValue` mirrors the sender as payer, and
/// `refValue/shipperRef` carries the Gelyan label reference with `refValueV2/idRelais` the frozen
/// pick-up point id. `version`, `modeRetour` and all undocumented optional fields are omitted.
pub fn build_shipping_envelope(request: &ShippingRequest<'_>) -> Result<String, LabelError> {
    if !is_safe_carrier_reference(request.carrier_reference, MAX_SHIPPER_REFERENCE_LEN) {
        return Err(invalid_request());
    }
    if request.weight_grams <= 0 {
        return Err(invalid_request());
    }
    if request.weight_grams > MAX_CHRONOPOST_WEIGHT_GRAMS {
        return Err(rejected(LabelFailureReason::WeightAboveLimit));
    }
    if request.ship_hour > 23 {
        return Err(invalid_request());
    }
    let point = PointId::parse(request.pickup_point_id).ok_or_else(|| {
        if request.pickup_point_id.trim().is_empty() {
            rejected(LabelFailureReason::PickupPointUnknown)
        } else {
            invalid_request()
        }
    })?;
    if !is_valid_chronopost_party(request.sender) {
        return Err(rejected(LabelFailureReason::InvalidSender));
    }
    if !is_valid_chronopost_party(request.recipient) {
        return Err(rejected(LabelFailureReason::InvalidRecipient));
    }
    let account: i32 = request
        .credentials
        .account
        .expose()
        .parse()
        .map_err(|_| misconfigured(LabelFailureReason::CredentialsRefused))?;
    let weight = weight_kg(request.weight_grams);
    let ship_hour = request.ship_hour.to_string();
    let product_code = request.product_code.as_str();
    let write = || -> std::io::Result<Vec<u8>> {
        let mut writer = Writer::new(Cursor::new(Vec::new()));
        start_envelope(&mut writer, SHIPPING_NAMESPACE, SHIPPING_OPERATION)?;
        write_open(&mut writer, "headerValue")?;
        write_text(&mut writer, "accountNumber", &account.to_string())?;
        write_text(&mut writer, "subAccount", "0")?;
        write_close(&mut writer, "headerValue")?;
        write_shipper(&mut writer, request.sender)?;
        write_customer(&mut writer, request.sender)?;
        write_recipient(&mut writer, request.recipient)?;
        write_open(&mut writer, "refValue")?;
        write_text(&mut writer, "shipperRef", request.carrier_reference)?;
        write_text(&mut writer, "idRelais", point.as_str())?;
        write_close(&mut writer, "refValue")?;
        write_open(&mut writer, "skybillValue")?;
        write_text(&mut writer, "productCode", product_code)?;
        write_text(&mut writer, "shipHour", &ship_hour)?;
        write_text(&mut writer, "weight", &weight)?;
        write_text(&mut writer, "weightUnit", "KG")?;
        write_text(&mut writer, "height", "0")?;
        write_text(&mut writer, "length", "0")?;
        write_text(&mut writer, "width", "0")?;
        write_close(&mut writer, "skybillValue")?;
        write_open(&mut writer, "skybillParamsValue")?;
        write_text(&mut writer, "mode", "PDF")?;
        write_text(&mut writer, "withReservation", "0")?;
        write_close(&mut writer, "skybillParamsValue")?;
        write_text(
            &mut writer,
            "password",
            request.credentials.password.expose(),
        )?;
        write_text(&mut writer, "numberOfParcel", "1")?;
        write_close(&mut writer, "cxf:shippingMultiParcelV7")?;
        end_envelope(&mut writer)?;
        Ok(writer.into_inner().into_inner())
    };
    let bytes = write().map_err(|_| invalid_request())?;
    String::from_utf8(bytes).map_err(|_| invalid_request())
}

/// Build the `cancelSkybill` SOAP 1.1 envelope on `TrackingServiceWS`.
pub fn build_cancel_envelope(request: &CancelRequest<'_>) -> Result<String, LabelError> {
    if !is_safe_parcel_number(request.skybill_number.trim()) {
        return Err(invalid_request());
    }
    let write = || -> std::io::Result<Vec<u8>> {
        let mut writer = Writer::new(Cursor::new(Vec::new()));
        start_envelope(&mut writer, TRACKING_NAMESPACE, CANCEL_OPERATION)?;
        write_text(
            &mut writer,
            "accountNumber",
            request.credentials.account.expose(),
        )?;
        write_text(
            &mut writer,
            "password",
            request.credentials.password.expose(),
        )?;
        write_text(&mut writer, "language", CANCELLATION_LANGUAGE)?;
        write_text(&mut writer, "skybillNumber", request.skybill_number.trim())?;
        write_close(&mut writer, "cxf:cancelSkybill")?;
        end_envelope(&mut writer)?;
        Ok(writer.into_inner().into_inner())
    };
    let bytes = write().map_err(|_| invalid_request())?;
    String::from_utf8(bytes).map_err(|_| invalid_request())
}

/// Successful label creation: carrier tracking number and validated PDF bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelSuccess {
    pub skybill_number: String,
    pub pdf: Vec<u8>,
}

/// Map a non-2xx HTTP status per the label contract. `None` means the status is 2xx and the SOAP
/// answer must be parsed.
#[must_use]
pub fn classify_label_http_status(status: u16) -> Option<LabelError> {
    match status {
        401 | 403 => Some(misconfigured(LabelFailureReason::CredentialsRefused)),
        // 429 is an explicit quota refusal: no label was created and automatic retry must stop.
        429 => Some(rejected(LabelFailureReason::QuotaExceeded)),
        408 | 500..=599 => Some(uncertain(LabelFailureReason::CarrierUnavailable)),
        300..=399 | 100..=199 => Some(uncertain(LabelFailureReason::CarrierUnavailable)),
        400..=499 => Some(rejected(LabelFailureReason::CarrierRefused)),
        200..=299 => None,
        _ => Some(uncertain(LabelFailureReason::CarrierUnavailable)),
    }
}

fn label_soap_body(body: &[u8]) -> Option<XmlNode> {
    let root = parse_xml_tree_bounded(body, MAX_CHRONOPOST_SOAP_ANSWER_BYTES)?;
    if root.name != "Envelope" || root.namespace.as_deref() != Some(SOAP_ENVELOPE_NAMESPACE) {
        return None;
    }
    let mut bodies = root
        .children
        .into_iter()
        .filter(|c| c.name == "Body" && c.namespace.as_deref() == Some(SOAP_ENVELOPE_NAMESPACE));
    let body = bodies.next()?;
    bodies.next().is_none().then_some(body)
}

/// Return the unique direct child with this local name (case-insensitive). Two occurrences —
/// even identical — or an attribute/element conflict are refused as uncertain (P14H-038).
fn unique_child<'a>(node: &'a XmlNode, name: &str) -> Result<Option<&'a XmlNode>, LabelError> {
    let mut found: Option<&XmlNode> = None;
    for child in &node.children {
        if child.name.eq_ignore_ascii_case(name) {
            if found.is_some() {
                return Err(invalid_response());
            }
            found = Some(child);
        }
    }
    Ok(found)
}

/// Trimmed text of a unique child; `None` when absent, nil or blank. Duplicates are uncertain.
fn unique_child_text<'a>(node: &'a XmlNode, name: &str) -> Result<Option<&'a str>, LabelError> {
    match unique_child(node, name)? {
        Some(child) if !child.is_nil => {
            let text = child.text.trim();
            Ok((!text.is_empty()).then_some(text))
        }
        _ => Ok(None),
    }
}

fn classify_fault(fault: &XmlNode, for_cancel: bool) -> LabelError {
    let code_raw = match unique_child_text(fault, "faultcode") {
        Ok(value) => value,
        Err(error) => return error,
    };
    let code = code_raw.map(|raw| raw.rsplit_once(':').map_or(raw, |(_, local)| local));
    let is_server = code.is_some_and(|c| c.eq_ignore_ascii_case("Server"));
    let is_client = code.is_some_and(|c| {
        c.split('.')
            .next()
            .is_some_and(|p| p.eq_ignore_ascii_case("Client"))
    });
    // A `Server` fault is an outage even when its text names an account (the spec classifies label
    // Server faults as uncertain and never blames the account on them).
    if is_server {
        return uncertain(LabelFailureReason::CarrierUnavailable);
    }
    if !is_client {
        return uncertain(LabelFailureReason::CarrierUnavailable);
    }
    let faultstring = match unique_child(fault, "faultstring") {
        Ok(Some(node)) if !node.is_nil => node.text.clone(),
        Ok(_) => String::new(),
        Err(error) => return error,
    };
    let text = clean_text(&faultstring, None);
    match refusal_from_text(&text, Operation::Detail) {
        Some(Refusal::Credentials) => misconfigured(LabelFailureReason::CredentialsRefused),
        Some(Refusal::Product) if !for_cancel => misconfigured(LabelFailureReason::ProductRefused),
        _ => rejected(LabelFailureReason::CarrierRefused),
    }
}

fn response_return<'a>(
    body: &'a XmlNode,
    response_name: &str,
    namespace: &str,
) -> Result<&'a XmlNode, LabelError> {
    let mut responses = body
        .children
        .iter()
        .filter(|c| c.name == response_name && c.namespace.as_deref() == Some(namespace));
    let response = responses.next().ok_or_else(invalid_response)?;
    if responses.next().is_some() {
        return Err(invalid_response());
    }
    let returns: Vec<&XmlNode> = response.children_named("return").collect();
    if returns.len() != 1 {
        return Err(invalid_response());
    }
    Ok(returns[0])
}

fn error_code(return_node: &XmlNode) -> Result<i32, LabelError> {
    let Some(node) = unique_child(return_node, "errorCode")? else {
        return Err(invalid_response());
    };
    if node.is_nil {
        return Err(invalid_response());
    }
    node.text
        .trim()
        .parse::<i32>()
        .map_err(|_| invalid_response())
}

fn business_refusal(return_node: &XmlNode, code: i32, for_cancel: bool) -> LabelError {
    let message = match unique_child_text(return_node, "errorMessage") {
        Ok(value) => value.unwrap_or_default(),
        Err(error) => return error,
    };
    let text = clean_text(message, None);
    let refusal = refusal_from_text(&text, Operation::Detail);
    if for_cancel {
        tracing::warn!(error_code = code, "chronopost cancellation refused");
        return match refusal {
            Some(Refusal::Credentials) => misconfigured(LabelFailureReason::CredentialsRefused),
            _ => rejected(LabelFailureReason::CarrierRefused),
        };
    }
    tracing::warn!(error_code = code, "chronopost shipping request refused");
    match refusal {
        Some(Refusal::Credentials) => misconfigured(LabelFailureReason::CredentialsRefused),
        Some(Refusal::Product) => misconfigured(LabelFailureReason::ProductRefused),
        _ => rejected(LabelFailureReason::CarrierRefused),
    }
}

/// Parse one `shippingMultiParcelV7Response` answer.
///
/// Requires a SOAP 1.1 envelope/Body, exactly one `shippingMultiParcelV7Response` in the shipping
/// namespace and exactly one `return` with an `errorCode`. `errorCode = 0` then requires exactly
/// one non-nil `resultMultiParcelValue` carrying one safe `skybillNumber` and one `pdfEtiquette`
/// whose base64 decodes (ASCII whitespace ignored, ≤ 5 MiB) to a valid PDF. Any missing, repeated,
/// truncated or malformed value is `Uncertain`.
pub fn parse_shipping_reply(status: u16, body: &[u8]) -> Result<LabelSuccess, LabelError> {
    if let Some(error) = classify_fault_before_status(status, body, false) {
        return Err(error);
    }
    if let Some(error) = classify_label_http_status(status) {
        return Err(error);
    }
    let body_node = label_soap_body(body).ok_or_else(invalid_response)?;
    if let Some(fault) = body_node
        .children
        .iter()
        .find(|c| c.name == "Fault" && c.namespace.as_deref() == Some(SOAP_ENVELOPE_NAMESPACE))
    {
        return Err(classify_fault(fault, false));
    }
    let return_node = response_return(&body_node, SHIPPING_RESPONSE, SHIPPING_NAMESPACE)?;
    let code = error_code(return_node)?;
    if code != 0 {
        return Err(business_refusal(return_node, code, false));
    }
    let parcels: Vec<&XmlNode> = return_node
        .children_named("resultMultiParcelValue")
        .filter(|c| !c.is_nil)
        .collect();
    if parcels.len() != 1 {
        return Err(invalid_response());
    }
    let parcel = parcels[0];
    let Some(number) = unique_child(parcel, "skybillNumber")? else {
        return Err(invalid_response());
    };
    if number.is_nil {
        return Err(invalid_response());
    }
    let skybill_number = number.text.trim();
    if !is_safe_parcel_number(skybill_number) {
        return Err(invalid_response());
    }
    let Some(etiquette) = unique_child(parcel, "pdfEtiquette")? else {
        return Err(invalid_response());
    };
    if etiquette.is_nil {
        return Err(invalid_response());
    }
    if !etiquette.children.is_empty() {
        return Err(invalid_response());
    }
    let raw_pdf = &etiquette.text;
    if raw_pdf.trim().is_empty() {
        return Err(uncertain(LabelFailureReason::InvalidPdf));
    }
    let pdf = decode_base64_ignoring_whitespace(raw_pdf, MAX_LABEL_PDF_BYTES)
        .map_err(|_| uncertain(LabelFailureReason::InvalidPdf))?;
    validate_label_pdf(&pdf, MAX_LABEL_PDF_BYTES)
        .map_err(|_| uncertain(LabelFailureReason::InvalidPdf))?;
    Ok(LabelSuccess {
        skybill_number: skybill_number.to_owned(),
        pdf,
    })
}

/// Parse one `cancelSkybillResponse` answer. `errorCode = 0` means the carrier confirmed the
/// cancellation; non-zero codes are refusals (or a misconfiguration when the text names
/// credentials). Transport failures are classified by the caller.
pub fn parse_cancel_reply(status: u16, body: &[u8]) -> Result<(), LabelError> {
    if let Some(error) = classify_fault_before_status(status, body, true) {
        return Err(error);
    }
    if let Some(error) = classify_label_http_status(status) {
        return Err(error);
    }
    let body_node = label_soap_body(body).ok_or_else(invalid_response)?;
    if let Some(fault) = body_node
        .children
        .iter()
        .find(|c| c.name == "Fault" && c.namespace.as_deref() == Some(SOAP_ENVELOPE_NAMESPACE))
    {
        return Err(classify_fault(fault, true));
    }
    let return_node = response_return(&body_node, CANCEL_RESPONSE, TRACKING_NAMESPACE)?;
    let code = error_code(return_node)?;
    if code == 0 {
        Ok(())
    } else {
        Err(business_refusal(return_node, code, true))
    }
}

/// A parseable SOAP Fault explains an HTTP error better than the status alone: CXF reports client
/// faults (unknown account, product or contract) with HTTP 500 or 403, which would otherwise be
/// classified as an outage. 401, 408, 429 and gateway 502–504 keep deciding by status (an
/// authentication proxy, a rate limiter or a gateway in front of the service may answer without a
/// usable fault), and 2xx answers are parsed by the caller.
fn classify_fault_before_status(status: u16, body: &[u8], for_cancel: bool) -> Option<LabelError> {
    if status < 400 || matches!(status, 401 | 408 | 429 | 502 | 503 | 504) {
        return None;
    }
    let body_node = label_soap_body(body)?;
    let fault = body_node
        .children
        .iter()
        .find(|c| c.name == "Fault" && c.namespace.as_deref() == Some(SOAP_ENVELOPE_NAMESPACE))?;
    Some(classify_fault(fault, for_cancel))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AccountNumber, AccountPassword, ProductCode};
    use proptest::prelude::*;

    fn credentials() -> Credentials {
        Credentials {
            account: AccountNumber::parse("10203040").unwrap(),
            password: AccountPassword::parse("505152").unwrap(),
        }
    }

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

    fn shipping_envelope() -> String {
        let product = ProductCode::parse("T1").unwrap();
        build_shipping_envelope(&ShippingRequest {
            credentials: &credentials(),
            product_code: &product,
            carrier_reference: "GEL_LABEL_1",
            weight_grams: 1_500,
            ship_hour: 10,
            sender: &sender(),
            recipient: &recipient(),
            pickup_point_id: "7501A",
        })
        .unwrap()
    }

    fn shipping_reply(code: i32, message: &str, values: &str) -> String {
        let message = if message.is_empty() {
            String::new()
        } else {
            format!("<errorMessage>{message}</errorMessage>")
        };
        format!(
            r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><ns2:shippingMultiParcelV7Response xmlns:ns2="{SHIPPING_NAMESPACE}"><return><errorCode>{code}</errorCode>{message}{values}</return></ns2:shippingMultiParcelV7Response></soap:Body></soap:Envelope>"#
        )
    }

    fn cancel_reply(code: i32, message: &str) -> String {
        let message = if message.is_empty() {
            String::new()
        } else {
            format!("<errorMessage>{message}</errorMessage>")
        };
        format!(
            r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><ns2:cancelSkybillResponse xmlns:ns2="{TRACKING_NAMESPACE}"><return><errorCode>{code}</errorCode>{message}<statusCode>0</statusCode></return></ns2:cancelSkybillResponse></soap:Body></soap:Envelope>"#
        )
    }

    fn base64_pdf() -> String {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(
            gelyan_shipping_support::demo_label_pdf("Chronopost", "GEL_LABEL_1", "CR900000001FR")
                .unwrap(),
        )
    }

    #[test]
    fn shipping_envelope_maps_every_required_field_in_wsdl_order() {
        let xml = shipping_envelope();
        let root = parse_xml_tree_bounded(xml.as_bytes(), 64 * 1024).unwrap();
        assert_eq!(root.name, "Envelope");
        assert_eq!(root.namespace.as_deref(), Some(SOAP_ENVELOPE_NAMESPACE));
        let body = root.child("Body").unwrap();
        let op = body.children_named("shippingMultiParcelV7").next().unwrap();
        assert_eq!(op.namespace.as_deref(), Some(SHIPPING_NAMESPACE));
        let names: Vec<&str> = op.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "headerValue",
                "shipperValue",
                "customerValue",
                "recipientValue",
                "refValue",
                "skybillValue",
                "skybillParamsValue",
                "password",
                "numberOfParcel",
            ]
        );
        let header = op.child("headerValue").unwrap();
        assert_eq!(header.value("accountNumber"), Some("10203040"));
        assert_eq!(header.value("subAccount"), Some("0"));
        let shipper = op.child("shipperValue").unwrap();
        let shipper_names: Vec<&str> = shipper.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            shipper_names,
            [
                "shipperAdress1",
                "shipperAdress2",
                "shipperCity",
                "shipperContactName",
                "shipperCountry",
                "shipperEmail",
                "shipperName",
                "shipperName2",
                "shipperPhone",
                "shipperPreAlert",
                "shipperZipCode",
            ]
        );
        assert_eq!(shipper.value("shipperAdress1"), Some("12 rue de la Paix"));
        assert_eq!(shipper.value("shipperAdress2"), Some("Bâtiment B"));
        assert_eq!(shipper.value("shipperContactName"), Some("Camille Exemple"));
        assert_eq!(shipper.value("shipperCountry"), Some("FR"));
        assert_eq!(shipper.value("shipperName"), Some("Atelier Exemple"));
        assert_eq!(shipper.value("shipperName2"), Some("Camille Exemple"));
        assert_eq!(shipper.value("shipperPreAlert"), Some("0"));
        assert_eq!(shipper.value("shipperZipCode"), Some("75002"));
        let customer = op.child("customerValue").unwrap();
        let customer_names: Vec<&str> = customer.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            customer_names,
            [
                "customerAdress1",
                "customerAdress2",
                "customerCity",
                "customerContactName",
                "customerCountry",
                "customerEmail",
                "customerName",
                "customerName2",
                "customerPhone",
                "customerPreAlert",
                "customerZipCode",
            ]
        );
        assert_eq!(customer.value("customerPreAlert"), Some("0"));
        let recipient = op.child("recipientValue").unwrap();
        let recipient_names: Vec<&str> =
            recipient.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            recipient_names,
            [
                "recipientAdress1",
                "recipientCity",
                "recipientContactName",
                "recipientCountry",
                "recipientEmail",
                "recipientMobilePhone",
                "recipientName",
                "recipientPreAlert",
                "recipientZipCode",
            ]
        );
        assert_eq!(recipient.value("recipientName"), Some("Jean Test"));
        assert_eq!(recipient.value("recipientMobilePhone"), Some("0612345678"));
        assert_eq!(recipient.value("recipientPreAlert"), Some("0"));
        let ref_value = op.child("refValue").unwrap();
        let ref_names: Vec<&str> = ref_value.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(ref_names, ["shipperRef", "idRelais"]);
        assert_eq!(ref_value.value("shipperRef"), Some("GEL_LABEL_1"));
        assert_eq!(ref_value.value("idRelais"), Some("7501A"));
        let skybill = op.child("skybillValue").unwrap();
        let skybill_names: Vec<&str> = skybill.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            skybill_names,
            [
                "productCode",
                "shipHour",
                "weight",
                "weightUnit",
                "height",
                "length",
                "width",
            ]
        );
        assert_eq!(skybill.value("productCode"), Some("T1"));
        assert_eq!(skybill.value("shipHour"), Some("10"));
        assert_eq!(skybill.value("weight"), Some("1.5"));
        assert_eq!(skybill.value("weightUnit"), Some("KG"));
        assert_eq!(skybill.value("height"), Some("0"));
        assert_eq!(skybill.value("length"), Some("0"));
        assert_eq!(skybill.value("width"), Some("0"));
        let params = op.child("skybillParamsValue").unwrap();
        let params_names: Vec<&str> = params.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(params_names, ["mode", "withReservation"]);
        assert_eq!(params.value("mode"), Some("PDF"));
        assert_eq!(params.value("withReservation"), Some("0"));
        assert_eq!(op.value("password"), Some("505152"));
        assert_eq!(op.value("numberOfParcel"), Some("1"));
        // Undocumented optional fields stay absent.
        for omitted in [
            "version",
            "modeRetour",
            "service",
            "content1",
            "customerSkybillNumber",
        ] {
            assert!(!xml.contains(&format!("<{omitted}>")), "{omitted}");
            assert!(!xml.contains(&format!("<{omitted}/>")), "{omitted}");
        }
    }

    #[test]
    fn weight_is_formatted_exactly_from_grams() {
        assert_eq!(weight_kg(1), "0.001");
        assert_eq!(weight_kg(1_000), "1");
        assert_eq!(weight_kg(1_500), "1.5");
        assert_eq!(weight_kg(12_345), "12.345");
        assert_eq!(weight_kg(20_000), "20");
    }

    #[test]
    fn shipping_envelope_escapes_text_and_keeps_xml_well_formed() {
        let mut s = sender();
        s.first_name = "A<B>&\"C".to_owned();
        s.last_name = "D'É".to_owned();
        s.city = "Saint-<Denis>&Co".to_owned();
        let mut r = recipient();
        r.street_line1 = "4 avenue <Test> & Co".to_owned();
        let product = ProductCode::parse("T1").unwrap();
        let xml = build_shipping_envelope(&ShippingRequest {
            credentials: &credentials(),
            product_code: &product,
            carrier_reference: "GEL_LABEL_2",
            weight_grams: 500,
            ship_hour: 0,
            sender: &s,
            recipient: &r,
            pickup_point_id: "7501A",
        })
        .unwrap();
        assert!(xml.contains("A&lt;B&gt;&amp;&quot;C"));
        assert!(xml.contains("D&apos;É"));
        assert!(xml.contains("Saint-&lt;Denis&gt;&amp;Co"));
        assert!(xml.contains("4 avenue &lt;Test&gt; &amp; Co"));
        let root = parse_xml_tree_bounded(xml.as_bytes(), 64 * 1024).unwrap();
        let body = root.child("Body").unwrap();
        let op = body.children_named("shippingMultiParcelV7").next().unwrap();
        assert_eq!(
            op.child("shipperValue")
                .unwrap()
                .value("shipperContactName"),
            Some("A<B>&\"C D'É")
        );
        assert_eq!(
            op.child("recipientValue")
                .unwrap()
                .value("recipientAdress1"),
            Some("4 avenue <Test> & Co")
        );
    }

    #[test]
    fn envelope_refuses_invalid_weight_reference_and_parties_before_any_call() {
        let product = ProductCode::parse("T1").unwrap();
        let build = |weight: i64, reference: &str, sender: &LabelParty, point: &str| {
            build_shipping_envelope(&ShippingRequest {
                credentials: &credentials(),
                product_code: &product,
                carrier_reference: reference,
                weight_grams: weight,
                ship_hour: 10,
                sender,
                recipient: &recipient(),
                pickup_point_id: point,
            })
        };
        assert_eq!(
            build(0, "GEL_LABEL_1", &sender(), "7501A"),
            Err(invalid_request())
        );
        assert_eq!(
            build(20_001, "GEL_LABEL_1", &sender(), "7501A"),
            Err(rejected(LabelFailureReason::WeightAboveLimit))
        );
        assert_eq!(
            build(1000, "lower", &sender(), "7501A"),
            Err(invalid_request())
        );
        assert_eq!(
            build(1000, "GEL_LABEL_1", &sender(), "bad point!"),
            Err(invalid_request())
        );
        assert_eq!(
            build(1000, "GEL_LABEL_1", &sender(), ""),
            Err(rejected(LabelFailureReason::PickupPointUnknown))
        );
        let mut bad = sender();
        bad.email = Some("nope".to_owned());
        assert_eq!(
            build(1000, "GEL_LABEL_1", &bad, "7501A"),
            Err(rejected(LabelFailureReason::InvalidSender))
        );
    }

    #[test]
    fn cancel_envelope_maps_tracking_fields_in_order() {
        let xml = build_cancel_envelope(&CancelRequest {
            credentials: &credentials(),
            skybill_number: "CR900000001FR",
        })
        .unwrap();
        let root = parse_xml_tree_bounded(xml.as_bytes(), 64 * 1024).unwrap();
        let body = root.child("Body").unwrap();
        let op = body.children_named("cancelSkybill").next().unwrap();
        assert_eq!(op.namespace.as_deref(), Some(TRACKING_NAMESPACE));
        let names: Vec<&str> = op.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            ["accountNumber", "password", "language", "skybillNumber"]
        );
        assert_eq!(op.value("accountNumber"), Some("10203040"));
        assert_eq!(op.value("password"), Some("505152"));
        assert_eq!(op.value("language"), Some("fr-FR"));
        assert_eq!(op.value("skybillNumber"), Some("CR900000001FR"));
        assert_eq!(
            build_cancel_envelope(&CancelRequest {
                credentials: &credentials(),
                skybill_number: "bad number!",
            }),
            Err(invalid_request())
        );
    }

    #[test]
    fn shipping_reply_requires_envelope_operation_return_and_one_pdf() {
        let pdf = base64_pdf();
        let good = shipping_reply(
            0,
            "",
            &format!(
                "<resultMultiParcelValue><pdfEtiquette>{pdf}</pdfEtiquette><skybillNumber>CR900000001FR</skybillNumber></resultMultiParcelValue>"
            ),
        );
        let success = parse_shipping_reply(200, good.as_bytes()).unwrap();
        assert_eq!(success.skybill_number, "CR900000001FR");
        assert!(validate_label_pdf(&success.pdf, MAX_LABEL_PDF_BYTES).is_ok());

        // Base64 ignores XML line breaks and spaces.
        let wrapped = format!(
            "<resultMultiParcelValue><pdfEtiquette>\n{}\n</pdfEtiquette><skybillNumber>CR900000001FR</skybillNumber></resultMultiParcelValue>",
            pdf.as_bytes()
                .chunks(40)
                .map(|c| std::str::from_utf8(c).unwrap())
                .collect::<Vec<_>>()
                .join("\n")
        );
        assert!(parse_shipping_reply(200, shipping_reply(0, "", &wrapped).as_bytes()).is_ok());

        for (name, body) in [
            ("non xml", "not xml".to_owned()),
            ("wrong root", "<x/>".to_owned()),
            (
                "wrong operation",
                shipping_reply(0, "", "").replace(
                    "shippingMultiParcelV7Response",
                    "shippingMultiParcelV2Response",
                ),
            ),
            (
                "wrong namespace",
                shipping_reply(0, "", "").replace(SHIPPING_NAMESPACE, "urn:wrong"),
            ),
            (
                "missing return",
                format!(
                    r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><ns2:{SHIPPING_RESPONSE} xmlns:ns2="{SHIPPING_NAMESPACE}"/></soap:Body></soap:Envelope>"#
                ),
            ),
            (
                "missing errorCode",
                format!(
                    r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><ns2:{SHIPPING_RESPONSE} xmlns:ns2="{SHIPPING_NAMESPACE}"><return/></ns2:{SHIPPING_RESPONSE}></soap:Body></soap:Envelope>"#
                ),
            ),
            ("truncated", good[..good.len() / 2].to_owned()),
            ("no result", shipping_reply(0, "", "")),
            (
                "missing skybill",
                shipping_reply(
                    0,
                    "",
                    &format!(
                        "<resultMultiParcelValue><pdfEtiquette>{pdf}</pdfEtiquette></resultMultiParcelValue>"
                    ),
                ),
            ),
            (
                "missing pdf",
                shipping_reply(
                    0,
                    "",
                    "<resultMultiParcelValue><skybillNumber>CR900000001FR</skybillNumber></resultMultiParcelValue>",
                ),
            ),
            (
                "two results",
                shipping_reply(
                    0,
                    "",
                    &format!(
                        "<resultMultiParcelValue><pdfEtiquette>{pdf}</pdfEtiquette><skybillNumber>CR900000001FR</skybillNumber></resultMultiParcelValue><resultMultiParcelValue><pdfEtiquette>{pdf}</pdfEtiquette><skybillNumber>CR900000002FR</skybillNumber></resultMultiParcelValue>"
                    ),
                ),
            ),
            (
                "bad skybill",
                shipping_reply(
                    0,
                    "",
                    &format!(
                        "<resultMultiParcelValue><pdfEtiquette>{pdf}</pdfEtiquette><skybillNumber>CR 900</skybillNumber></resultMultiParcelValue>"
                    ),
                ),
            ),
        ] {
            assert!(
                matches!(
                    parse_shipping_reply(200, body.as_bytes()),
                    Err(LabelError::Uncertain { .. })
                ),
                "{name}"
            );
        }
    }

    #[test]
    fn duplicate_or_conflicting_business_fields_are_uncertain() {
        let pdf = base64_pdf();
        let result = format!(
            "<resultMultiParcelValue><pdfEtiquette>{pdf}</pdfEtiquette><skybillNumber>CR900000001FR</skybillNumber></resultMultiParcelValue>"
        );
        let reply = |code: &str, extra: &str, values: &str| {
            format!(
                r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><ns2:shippingMultiParcelV7Response xmlns:ns2="{SHIPPING_NAMESPACE}"><return>{code}{extra}{values}</return></ns2:shippingMultiParcelV7Response></soap:Body></soap:Envelope>"#
            )
        };
        for (name, body) in [
            (
                "identical duplicate errorCode",
                reply("<errorCode>0</errorCode><errorCode>0</errorCode>", "", &result),
            ),
            (
                "conflicting duplicate errorCode",
                reply("<errorCode>0</errorCode><errorCode>2</errorCode>", "", ""),
            ),
            (
                "nil and value errorCode",
                reply(
                    r#"<errorCode xsi:nil="true" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"/><errorCode>0</errorCode>"#,
                    "",
                    &result,
                ),
            ),
            (
                "duplicate errorMessage",
                reply(
                    "<errorCode>2</errorCode>",
                    "<errorMessage>Compte inconnu</errorMessage><errorMessage>ok</errorMessage>",
                    "",
                ),
            ),
            (
                "conflicting errorMessage and credential text",
                reply(
                    "<errorCode>2</errorCode>",
                    "<errorMessage>ok</errorMessage><errorMessage>mot de passe invalide</errorMessage>",
                    "",
                ),
            ),
            (
                "duplicate errorMessage with one nil",
                reply(
                    r#"<errorCode>2</errorCode><errorMessage xsi:nil="true" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"/>"#,
                    "<errorMessage>Compte inconnu</errorMessage>",
                    "",
                ),
            ),
            (
                "duplicate skybillNumber",
                reply(
                    "<errorCode>0</errorCode>",
                    "",
                    &format!(
                        "<resultMultiParcelValue><pdfEtiquette>{pdf}</pdfEtiquette><skybillNumber>CR900000001FR</skybillNumber><skybillNumber>CR900000002FR</skybillNumber></resultMultiParcelValue>"
                    ),
                ),
            ),
            (
                "identical duplicate skybillNumber",
                reply(
                    "<errorCode>0</errorCode>",
                    "",
                    &format!(
                        "<resultMultiParcelValue><pdfEtiquette>{pdf}</pdfEtiquette><skybillNumber>CR900000001FR</skybillNumber><skybillNumber>CR900000001FR</skybillNumber></resultMultiParcelValue>"
                    ),
                ),
            ),
            (
                "duplicate pdfEtiquette",
                reply(
                    "<errorCode>0</errorCode>",
                    "",
                    &format!(
                        "<resultMultiParcelValue><pdfEtiquette>{pdf}</pdfEtiquette><pdfEtiquette>{pdf}</pdfEtiquette><skybillNumber>CR900000001FR</skybillNumber></resultMultiParcelValue>"
                    ),
                ),
            ),
            (
                "nil and value pdfEtiquette",
                reply(
                    "<errorCode>0</errorCode>",
                    "",
                    &format!(
                        r#"<resultMultiParcelValue><pdfEtiquette xsi:nil="true" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"/><pdfEtiquette>{pdf}</pdfEtiquette><skybillNumber>CR900000001FR</skybillNumber></resultMultiParcelValue>"#
                    ),
                ),
            ),
            (
                "duplicate return",
                format!(
                    r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><ns2:shippingMultiParcelV7Response xmlns:ns2="{SHIPPING_NAMESPACE}"><return><errorCode>0</errorCode>{result}</return><return><errorCode>0</errorCode>{result}</return></ns2:shippingMultiParcelV7Response></soap:Body></soap:Envelope>"#
                ),
            ),
            (
                "duplicate attribute on return",
                r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><ns2:shippingMultiParcelV7Response xmlns:ns2="http://cxf.shipping.soap.chronopost.fr/"><return errorCode="0" errorCode="0"><errorCode>0</errorCode></return></ns2:shippingMultiParcelV7Response></soap:Body></soap:Envelope>"#.to_owned(),
            ),
            (
                "unquoted business attribute",
                r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><ns2:shippingMultiParcelV7Response xmlns:ns2="http://cxf.shipping.soap.chronopost.fr/"><return errorCode=0><errorCode>0</errorCode></return></ns2:shippingMultiParcelV7Response></soap:Body></soap:Envelope>"#.to_owned(),
            ),
        ] {
            assert_eq!(
                parse_shipping_reply(200, body.as_bytes()),
                Err(LabelError::Uncertain {
                    reason: LabelFailureReason::InvalidResponse
                }),
                "{name}"
            );
        }

        for (name, body) in [
            (
                "duplicate faultcode",
                r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><soap:Fault><faultcode>soap:Client</faultcode><faultcode>soap:Client</faultcode><faultstring>Compte inconnu</faultstring></soap:Fault></soap:Body></soap:Envelope>"#.to_owned(),
            ),
            (
                "conflicting faultcode",
                r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><soap:Fault><faultcode>soap:Client</faultcode><faultcode>soap:Server</faultcode><faultstring>Compte inconnu</faultstring></soap:Fault></soap:Body></soap:Envelope>"#.to_owned(),
            ),
            (
                "duplicate faultstring",
                r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><soap:Fault><faultcode>soap:Client</faultcode><faultstring>Compte inconnu</faultstring><faultstring>ok</faultstring></soap:Fault></soap:Body></soap:Envelope>"#.to_owned(),
            ),
        ] {
            assert_eq!(
                parse_shipping_reply(200, body.as_bytes()),
                Err(LabelError::Uncertain {
                    reason: LabelFailureReason::InvalidResponse
                }),
                "{name}"
            );
        }

        // Cancellation answers follow the same uniqueness rules.
        let cancel_with = |code: &str, extra: &str| {
            format!(
                r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><ns2:cancelSkybillResponse xmlns:ns2="{TRACKING_NAMESPACE}"><return>{code}{extra}<statusCode>0</statusCode></return></ns2:cancelSkybillResponse></soap:Body></soap:Envelope>"#
            )
        };
        for body in [
            cancel_with("<errorCode>0</errorCode><errorCode>0</errorCode>", ""),
            cancel_with(
                "<errorCode>5</errorCode>",
                "<errorMessage>Annulation refusée</errorMessage><errorMessage>ok</errorMessage>",
            ),
        ] {
            assert!(matches!(
                parse_cancel_reply(200, body.as_bytes()),
                Err(LabelError::Uncertain { .. })
            ));
        }
    }

    #[test]
    fn shipping_reply_classifies_business_codes_and_heuristics_without_text() {
        // Unknown error numbers are refusals by default (the carrier answered with a code).
        let refused =
            parse_shipping_reply(200, shipping_reply(99, "Expédition refusée", "").as_bytes());
        assert_eq!(refused, Err(rejected(LabelFailureReason::CarrierRefused)));
        // Credential words turn the refusal into Misconfigured.
        for message in [
            "Compte ou mot de passe invalide",
            "Compte inconnu",
            "Accès refusé",
            "Password invalid",
            "Contrat inconnu",
        ] {
            assert_eq!(
                parse_shipping_reply(200, shipping_reply(2, message, "").as_bytes()),
                Err(misconfigured(LabelFailureReason::CredentialsRefused)),
                "{message}"
            );
        }
        // Product words map to ProductRefused.
        for message in ["Produit non autorisé", "Product code refused"] {
            assert_eq!(
                parse_shipping_reply(200, shipping_reply(4, message, "").as_bytes()),
                Err(misconfigured(LabelFailureReason::ProductRefused)),
                "{message}"
            );
        }
        // Incident words without an explicit refusal stay a refusal (the code said no parcel).
        assert_eq!(
            parse_shipping_reply(
                200,
                shipping_reply(98, "Service indisponible", "").as_bytes()
            ),
            Err(rejected(LabelFailureReason::CarrierRefused))
        );
    }

    #[test]
    fn invalid_base64_or_pdf_is_uncertain_invalid_pdf() {
        for (label, pdf) in [
            ("not base64", "not base64!!"),
            ("empty", ""),
            ("non pdf bytes", "bm90IGEgcGRm"),
            ("too short pdf", "JVBERi0xLjQK"),
            ("oversized", ""),
        ] {
            let values = format!(
                "<resultMultiParcelValue><pdfEtiquette>{pdf}</pdfEtiquette><skybillNumber>CR900000001FR</skybillNumber></resultMultiParcelValue>"
            );
            let result = parse_shipping_reply(200, shipping_reply(0, "", &values).as_bytes());
            match result {
                Err(LabelError::Uncertain {
                    reason: LabelFailureReason::InvalidPdf | LabelFailureReason::InvalidResponse,
                }) => {}
                other => panic!("{label}: unexpected {other:?}"),
            }
        }
    }

    #[test]
    fn shipping_reply_faults_and_http_statuses_are_classified() {
        let fault = |code: &str, text: &str| {
            format!(
                r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><soap:Fault><faultcode>{code}</faultcode><faultstring>{text}</faultstring></soap:Fault></soap:Body></soap:Envelope>"#
            )
        };
        // Server faults are always uncertain, even with credential words.
        for body in [
            fault("soap:Server", "internal error"),
            fault("soap:Server", "mot de passe invalide"),
        ] {
            assert!(matches!(
                parse_shipping_reply(500, body.as_bytes()),
                Err(LabelError::Uncertain { .. })
            ));
            assert!(matches!(
                parse_shipping_reply(200, body.as_bytes()),
                Err(LabelError::Uncertain { .. })
            ));
        }
        // Client faults follow the same conservative text heuristic.
        assert_eq!(
            parse_shipping_reply(
                200,
                fault("soap:Client", "mot de passe invalide").as_bytes()
            ),
            Err(misconfigured(LabelFailureReason::CredentialsRefused))
        );
        assert_eq!(
            parse_shipping_reply(200, fault("soap:Client", "produit non autorisé").as_bytes()),
            Err(misconfigured(LabelFailureReason::ProductRefused))
        );
        assert_eq!(
            parse_shipping_reply(200, fault("soap:Client", "requête invalide").as_bytes()),
            Err(rejected(LabelFailureReason::CarrierRefused))
        );
        // Unknown/absent fault code is uncertain.
        assert!(matches!(
            parse_shipping_reply(200, fault("soap:VersionMismatch", "x").as_bytes()),
            Err(LabelError::Uncertain { .. })
        ));
        // HTTP status mapping.
        for (status, expected) in [
            (401, misconfigured(LabelFailureReason::CredentialsRefused)),
            (403, misconfigured(LabelFailureReason::CredentialsRefused)),
            (408, uncertain(LabelFailureReason::CarrierUnavailable)),
            (429, rejected(LabelFailureReason::QuotaExceeded)),
            (500, uncertain(LabelFailureReason::CarrierUnavailable)),
            (503, uncertain(LabelFailureReason::CarrierUnavailable)),
            (302, uncertain(LabelFailureReason::CarrierUnavailable)),
            (400, rejected(LabelFailureReason::CarrierRefused)),
            (404, rejected(LabelFailureReason::CarrierRefused)),
        ] {
            assert_eq!(
                parse_shipping_reply(status, b""),
                Err(expected),
                "status {status}"
            );
        }
    }

    #[test]
    fn cancel_reply_handles_success_refusal_credentials_and_malformed_answers() {
        assert_eq!(
            parse_cancel_reply(200, cancel_reply(0, "").as_bytes()),
            Ok(())
        );
        assert_eq!(
            parse_cancel_reply(200, cancel_reply(5, "Annulation refusée").as_bytes()),
            Err(rejected(LabelFailureReason::CarrierRefused))
        );
        assert_eq!(
            parse_cancel_reply(200, cancel_reply(2, "Compte inconnu").as_bytes()),
            Err(misconfigured(LabelFailureReason::CredentialsRefused))
        );
        // Product words do not make a cancellation a product refusal.
        assert_eq!(
            parse_cancel_reply(200, cancel_reply(4, "Produit non autorisé").as_bytes()),
            Err(rejected(LabelFailureReason::CarrierRefused))
        );
        assert_eq!(
            parse_cancel_reply(401, b""),
            Err(misconfigured(LabelFailureReason::CredentialsRefused))
        );
        assert_eq!(
            parse_cancel_reply(503, b""),
            Err(uncertain(LabelFailureReason::CarrierUnavailable))
        );
        assert_eq!(
            parse_cancel_reply(400, b""),
            Err(rejected(LabelFailureReason::CarrierRefused))
        );
        for (name, body) in [
            ("truncated", cancel_reply(0, "")[..40].to_owned()),
            ("non xml", "nope".to_owned()),
            (
                "wrong operation",
                cancel_reply(0, "").replace("cancelSkybillResponse", "somethingElseResponse"),
            ),
            (
                "missing error code",
                format!(
                    r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><ns2:{CANCEL_RESPONSE} xmlns:ns2="{TRACKING_NAMESPACE}"><return><statusCode>0</statusCode></return></ns2:{CANCEL_RESPONSE}></soap:Body></soap:Envelope>"#
                ),
            ),
            (
                "server fault",
                r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><soap:Fault><faultcode>soap:Server</faultcode><faultstring>boom</faultstring></soap:Fault></soap:Body></soap:Envelope>"#.to_owned(),
            ),
        ] {
            assert!(
                matches!(parse_cancel_reply(200, body.as_bytes()), Err(LabelError::Uncertain { .. })),
                "{name}"
            );
        }
    }

    proptest! {
        #[test]
        fn arbitrary_soap_answers_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..1024)) {
            let _ = parse_shipping_reply(200, &bytes);
            let _ = parse_cancel_reply(200, &bytes);
        }

        #[test]
        fn arbitrary_text_never_panics_in_shipping_envelope(
            first in "[A-Za-z0-9][A-Za-z0-9 '&<>-]{0,29}",
            city in "[A-Za-z0-9][A-Za-z0-9 '&<>-]{1,20}",
        ) {
            let mut s = sender();
            let mut r = recipient();
            s.first_name = first;
            s.city = city;
            r.city = "Lyon".to_owned();
            let product = ProductCode::parse("T1").unwrap();
            let xml = build_shipping_envelope(&ShippingRequest {
                credentials: &credentials(),
                product_code: &product,
                carrier_reference: "GEL_TEST_1",
                weight_grams: 1000,
                ship_hour: 23,
                sender: &s,
                recipient: &r,
                pickup_point_id: "7501A",
            }).unwrap();
            prop_assert!(parse_xml_tree_bounded(xml.as_bytes(), 64 * 1024).is_some());
        }
    }
}

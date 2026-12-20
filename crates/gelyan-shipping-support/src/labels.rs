//! Carrier-label helpers shared by Mondial Relay and Chronopost (zero Axum).
//!
//! Everything here is carrier-neutral and pure: size limits, bounded base64 decoding, the
//! independent PDF validity check, the synthetic demo label, and small syntax checks used by
//! both crates' configuration validation and request builders.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use gelyan_types::GelyanError;
use lopdf::{Document, Object, Stream, dictionary};

/// Maximum accepted shipping-label PDF size: 5 MiB.
pub const MAX_LABEL_PDF_BYTES: usize = 5 * 1024 * 1024;
/// Minimum size of a payload accepted as a shipping-label PDF.
pub const MIN_LABEL_PDF_BYTES: usize = 64;
/// Maximum accepted Mondial Relay API2 XML response size: 1 MiB.
pub const MAX_MONDIAL_RELAY_API2_XML_BYTES: usize = 1024 * 1024;
/// Maximum accepted Chronopost SOAP answer size: 8 MiB (a 5 MiB PDF is ~6.7 MiB in base64).
pub const MAX_CHRONOPOST_SOAP_ANSWER_BYTES: usize = 8 * 1024 * 1024;
/// Maximum length of a carrier parcel/tracking number accepted in tracking links.
pub const MAX_PARCEL_NUMBER_LEN: usize = 128;
/// Default sender country code for both carriers' label configuration.
pub const DEFAULT_LABEL_SENDER_COUNTRY: &str = "FR";

/// Why a byte payload is not accepted as a shipping-label PDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfValidationError {
    Empty,
    TooShort,
    TooLarge,
    MissingHeader,
}

/// Independent, carrier-agnostic PDF sanity check: non-empty, bounded, minimum size and `%PDF-`.
///
/// It never parses the PDF; it only rejects payloads that cannot be a label at all. A full PDF
/// parser stays in tests and demo generation.
pub fn validate_label_pdf(bytes: &[u8], max_bytes: usize) -> Result<(), PdfValidationError> {
    if bytes.is_empty() {
        return Err(PdfValidationError::Empty);
    }
    if bytes.len() > max_bytes {
        return Err(PdfValidationError::TooLarge);
    }
    if bytes.len() < MIN_LABEL_PDF_BYTES {
        return Err(PdfValidationError::TooShort);
    }
    if !bytes.starts_with(b"%PDF-") {
        return Err(PdfValidationError::MissingHeader);
    }
    Ok(())
}

/// Why a base64 label payload was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Base64DecodeError {
    /// Not canonical base64, or a non-ASCII character was found.
    Invalid,
    /// The decoded payload would exceed the caller's limit.
    TooLarge,
}

/// Decode standard base64, ignoring ASCII whitespace, with a hard decoded-size bound.
///
/// Non-ASCII characters, control characters other than ASCII whitespace and malformed padding
/// are refused. The limit is checked both from the encoded length and after decoding.
pub fn decode_base64_ignoring_whitespace(
    raw: &str,
    max_decoded_bytes: usize,
) -> Result<Vec<u8>, Base64DecodeError> {
    let mut filtered = Vec::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_whitespace() {
            continue;
        }
        if !ch.is_ascii() {
            return Err(Base64DecodeError::Invalid);
        }
        filtered.push(u8::try_from(u32::from(ch)).map_err(|_| Base64DecodeError::Invalid)?);
    }
    // Base64 of N bytes needs at most 4 * ceil(N / 3) characters.
    let max_encoded = max_decoded_bytes.div_ceil(3).saturating_mul(4);
    if filtered.len() > max_encoded {
        return Err(Base64DecodeError::TooLarge);
    }
    let decoded = BASE64
        .decode(&filtered)
        .map_err(|_| Base64DecodeError::Invalid)?;
    if decoded.len() > max_decoded_bytes {
        return Err(Base64DecodeError::TooLarge);
    }
    Ok(decoded)
}

/// Whether a carrier parcel/tracking number is safe to place in a public tracking URL or result.
///
/// Bounded to [`MAX_PARCEL_NUMBER_LEN`] and restricted to `[0-9A-Za-z_-]`, so it can never inject
/// a query parameter or a path segment.
#[must_use]
pub fn is_safe_parcel_number(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= MAX_PARCEL_NUMBER_LEN
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// Whether a carrier reference is a bounded uppercase identifier (`[0-9A-Z_-]{1..=max_len}`).
#[must_use]
pub fn is_safe_carrier_reference(raw: &str, max_len: usize) -> bool {
    !raw.is_empty()
        && raw.len() <= max_len
        && raw
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase() || matches!(b, b'_' | b'-'))
}

/// Whether text can be placed in an XML 1.0 element without control characters or non-characters.
#[must_use]
pub fn is_xml_safe_text(raw: &str) -> bool {
    raw.chars()
        .all(|c| !c.is_control() && !matches!(c, '\u{FFFE}' | '\u{FFFF}'))
}

/// Whether `raw` is a two-letter ISO 3166-1 alpha-2 country code (case-insensitive).
#[must_use]
pub fn is_valid_country_code(raw: &str) -> bool {
    let t = raw.trim();
    t.len() == 2 && t.bytes().all(|b| b.is_ascii_alphabetic())
}

/// Minimal, conservative e-mail syntax check used for sender configuration and optional fields.
///
/// It rejects whitespace, control characters and obviously malformed addresses; the carrier stays
/// the authority on deliverability.
#[must_use]
pub fn is_valid_email(raw: &str) -> bool {
    let t = raw.trim();
    if t.is_empty() || t.len() > 254 {
        return false;
    }
    if t.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let Some((local, domain)) = t.rsplit_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || local.contains('@') || !domain.contains('.') {
        return false;
    }
    let local_ok = local
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-' | '\''));
    if !local_ok {
        return false;
    }
    domain.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// Conservative phone syntax check: optional `+`, digits and common separators, 6 to 15 digits.
///
/// Both carriers' published contracts bound a phone to 20 characters. Spaces, dots, hyphens and
/// parentheses are ignored; anything else is refused.
#[must_use]
pub fn is_valid_phone(raw: &str) -> bool {
    let t = raw.trim();
    if t.is_empty() || t.len() > 20 {
        return false;
    }
    let cleaned: String = t
        .chars()
        .filter(|c| !matches!(c, ' ' | '.' | '-' | '(' | ')'))
        .collect();
    let digits = cleaned.strip_prefix('+').unwrap_or(&cleaned);
    (6..=15).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
}

/// WinAnsi/Latin-1 bytes of a PDF text string, sanitised and escaped for a `( ... ) Tj` operator.
fn pdf_text(raw: &str, max_chars: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for ch in raw.chars().take(max_chars) {
        let byte = match ch {
            '\u{2018}' | '\u{2019}' => b'\'',
            '\u{201C}' | '\u{201D}' => b'"',
            '\u{2013}' | '\u{2014}' => b'-',
            '\u{00A0}' => b' ',
            c if c.is_ascii() => {
                let b = u8::try_from(u32::from(c)).unwrap_or(b'?');
                if b < 0x20 || b == 0x7F { b' ' } else { b }
            }
            c => {
                let code = u32::from(c);
                if (0x00A0..=0x00FF).contains(&code) {
                    u8::try_from(code).unwrap_or(b'?')
                } else {
                    b'?'
                }
            }
        };
        match byte {
            b'(' | b')' | b'\\' => {
                out.push(b'\\');
                out.push(byte);
            }
            _ => out.push(byte),
        }
    }
    out
}

fn push_line(content: &mut Vec<u8>, font_size: u16, x: i32, y: i32, text: &str) {
    content.extend_from_slice(b"BT\n/F1 ");
    content.extend_from_slice(font_size.to_string().as_bytes());
    content.extend_from_slice(b" Tf\n");
    content.extend_from_slice(x.to_string().as_bytes());
    content.push(b' ');
    content.extend_from_slice(y.to_string().as_bytes());
    content.extend_from_slice(b" Td\n(");
    content.extend_from_slice(&pdf_text(text, 120));
    content.extend_from_slice(b") Tj\nET\n");
}

fn demo_pdf_error() -> GelyanError {
    GelyanError::Internal {
        message: "synthetic demo label PDF could not be generated".to_owned(),
    }
}

/// Generate a valid single-page synthetic demo label PDF.
///
/// The page is clearly marked « DÉMO » and carries the carrier title, the label reference and the
/// synthetic parcel number. It is only ever returned by the demo-synthetic label mode; no carrier
/// or merchant data beyond those three safe values is embedded.
pub fn demo_label_pdf(
    carrier_title: &str,
    label_reference: &str,
    parcel_number: &str,
) -> Result<Vec<u8>, GelyanError> {
    let mut content = Vec::new();
    push_line(&mut content, 32, 72, 780, "DÉMO");
    push_line(&mut content, 16, 72, 740, "Étiquette de démonstration");
    push_line(
        &mut content,
        13,
        72,
        704,
        &format!("Transporteur : {carrier_title}"),
    );
    push_line(
        &mut content,
        13,
        72,
        680,
        &format!("Référence : {label_reference}"),
    );
    push_line(
        &mut content,
        13,
        72,
        656,
        &format!("Colis synthétique : {parcel_number}"),
    );
    push_line(
        &mut content,
        11,
        72,
        620,
        "Document de démonstration — aucune valeur contractuelle.",
    );

    let mut doc = Document::with_version("1.5");
    let info_id = doc
        .try_add_object(dictionary! {
            "Title" => Object::string_literal("Gelyan demo label"),
            "Producer" => Object::string_literal("Gelyan"),
            "Creator" => Object::string_literal("Gelyan"),
        })
        .map_err(|_| demo_pdf_error())?;
    let pages_id = doc.try_new_object_id().map_err(|_| demo_pdf_error())?;
    let font_id = doc
        .try_add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
            "Encoding" => Object::Name(b"WinAnsiEncoding".to_vec()),
        })
        .map_err(|_| demo_pdf_error())?;
    let resources_id = doc
        .try_add_object(dictionary! {
            "Font" => dictionary! {
                "F1" => font_id,
            },
        })
        .map_err(|_| demo_pdf_error())?;
    let content_id = doc
        .try_add_object(Stream::new(dictionary! {}, content))
        .map_err(|_| demo_pdf_error())?;
    let page_id = doc
        .try_add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
        })
        .map_err(|_| demo_pdf_error())?;
    doc.set_object(
        pages_id,
        dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
            "Resources" => resources_id,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        },
    );
    let catalog_id = doc
        .try_add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        })
        .map_err(|_| demo_pdf_error())?;
    doc.trailer.set("Root", catalog_id);
    doc.trailer.set("Info", info_id);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).map_err(|_| demo_pdf_error())?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn base64_ignores_ascii_whitespace_and_is_bounded() {
        let raw = "  SGVs\r\nbG8g\tV29ybGQ= \n";
        assert_eq!(
            decode_base64_ignoring_whitespace(raw, 64).unwrap(),
            b"Hello World"
        );
        assert_eq!(
            decode_base64_ignoring_whitespace("", 64).unwrap(),
            Vec::<u8>::new()
        );
        for bad in ["not base64!", "SGVsbG8", "SGVsbG8===", "SGVsbG8é"] {
            assert_eq!(
                decode_base64_ignoring_whitespace(bad, 64),
                Err(Base64DecodeError::Invalid),
                "{bad:?}"
            );
        }
        // "AAAA" (3 bytes) then "AAAA" (3 bytes) = 6 bytes; a 5-byte limit refuses it.
        assert_eq!(
            decode_base64_ignoring_whitespace("AAAA\nAAAA", 5),
            Err(Base64DecodeError::TooLarge)
        );
        assert_eq!(
            decode_base64_ignoring_whitespace("AAAA", 3).unwrap(),
            vec![0, 0, 0]
        );
    }

    #[test]
    fn pdf_check_enforces_header_size_and_bounds() {
        let valid = demo_label_pdf("Mondial Relay", "LABEL-1", "DEMO-1").unwrap();
        assert!(validate_label_pdf(&valid, MAX_LABEL_PDF_BYTES).is_ok());
        assert_eq!(
            validate_label_pdf(&[], MAX_LABEL_PDF_BYTES),
            Err(PdfValidationError::Empty)
        );
        assert_eq!(
            validate_label_pdf(b"%PDF-1.4\n", MAX_LABEL_PDF_BYTES),
            Err(PdfValidationError::TooShort)
        );
        let not_pdf = vec![b'x'; MIN_LABEL_PDF_BYTES + 8];
        assert_eq!(
            validate_label_pdf(&not_pdf, MAX_LABEL_PDF_BYTES),
            Err(PdfValidationError::MissingHeader)
        );
        let too_big = vec![b'x'; MAX_LABEL_PDF_BYTES + 1];
        assert_eq!(
            validate_label_pdf(&too_big, MAX_LABEL_PDF_BYTES),
            Err(PdfValidationError::TooLarge)
        );
    }

    #[test]
    fn demo_label_is_a_readable_single_page_pdf_marked_demo() {
        let bytes = demo_label_pdf("Mondial Relay", "GEL-REF-1", "DEMO-PARCEL-1").unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
        let doc = Document::load_mem(&bytes).unwrap();
        assert_eq!(doc.get_pages().len(), 1);
        let page_id = *doc.get_pages().values().next().unwrap();
        let content = doc.get_page_content(page_id);
        // The text is WinAnsi: É is 0xC9.
        let demo = b"D\xC9MO";
        assert!(
            content.windows(demo.len()).any(|w| w == demo),
            "demo PDF must be clearly marked DÉMO"
        );
        let text = String::from_utf8_lossy(&content);
        assert!(text.contains("Mondial Relay"));
        assert!(text.contains("GEL-REF-1"));
        assert!(text.contains("DEMO-PARCEL-1"));
        assert!(
            content
                .windows(b"d\xE9monstration".len())
                .any(|w| w == b"d\xE9monstration"),
            "demo PDF must be marked as a demonstration"
        );
    }

    #[test]
    fn safe_identifiers_and_syntax_checks() {
        assert!(is_safe_parcel_number("96408887"));
        assert!(is_safe_parcel_number("AB-123_x"));
        assert!(!is_safe_parcel_number(""));
        assert!(!is_safe_parcel_number("AB 123"));
        assert!(!is_safe_parcel_number("https://evil"));
        assert!(!is_safe_parcel_number(
            &"A".repeat(MAX_PARCEL_NUMBER_LEN + 1)
        ));
        assert!(is_safe_carrier_reference("GEL_LABEL-1", 15));
        assert!(!is_safe_carrier_reference("gel-label", 15));
        assert!(!is_safe_carrier_reference("A".repeat(16).as_str(), 15));

        assert!(is_valid_country_code("FR"));
        assert!(is_valid_country_code("be"));
        assert!(!is_valid_country_code("FRA"));
        assert!(!is_valid_country_code(""));

        for ok in [
            "contact@example.invalid",
            "a.b+tag@example.invalid",
            "shop@example.co.uk",
        ] {
            assert!(is_valid_email(ok), "{ok}");
        }
        for bad in [
            "",
            "not-an-email",
            "a@b",
            "a b@example.fr",
            "@example.fr",
            "a@example..fr",
            "a@-example.fr",
            "a@example.fr\nx",
        ] {
            assert!(!is_valid_email(bad), "{bad:?}");
        }

        for ok in [
            "0612345678",
            "+33 6 12 34 56 78",
            "0033612345678",
            "+32470123456",
        ] {
            assert!(is_valid_phone(ok), "{ok}");
        }
        for bad in [
            "",
            "12345",
            "abcdef",
            "+33 6 12 34 56 78 90 12 34",
            "06.12.34.56.78 poste 2",
        ] {
            assert!(!is_valid_phone(bad), "{bad:?}");
        }
        assert!(is_xml_safe_text("12 rue de l'Église — Bât. B"));
        assert!(!is_xml_safe_text("line\nbreak"));
        assert!(!is_xml_safe_text("nul\0byte"));
    }

    proptest! {
        #[test]
        fn base64_decoder_never_panics(raw in ".{0,256}", max in 0_usize..256) {
            let _ = decode_base64_ignoring_whitespace(&raw, max);
        }

        #[test]
        fn pdf_check_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..256)) {
            let _ = validate_label_pdf(&bytes, MAX_LABEL_PDF_BYTES);
        }

        #[test]
        fn demo_label_never_panics_on_arbitrary_text(
            title in ".{0,80}",
            reference in ".{0,80}",
            parcel in ".{0,80}",
        ) {
            let bytes = demo_label_pdf(&title, &reference, &parcel).unwrap();
            prop_assert!(bytes.starts_with(b"%PDF-"));
            prop_assert!(validate_label_pdf(&bytes, MAX_LABEL_PDF_BYTES).is_ok());
        }
    }
}

//! Safe, bounded XML reading for carrier responses.

use quick_xml::Reader;
use quick_xml::events::{BytesRef, BytesStart, Event};

const MAX_NODES: usize = 50_000;
const MAX_DEPTH: usize = 32;

/// One element: local name, namespace, attributes, own text and children. Namespace declarations
/// resolve [`XmlNode::namespace`]; `xsi:nil` also sets [`XmlNode::is_nil`]. Every other attribute
/// is kept in [`XmlNode::attributes`] so carrier responses such as Mondial Relay API2, which put
/// `ShipmentNumber`, `Status` codes and levels in attributes, can be read safely.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct XmlNode {
    pub name: String,
    /// Namespace URI of the element, `None` when it is unqualified.
    pub namespace: Option<String>,
    /// Non-namespace attributes in document order, keyed by their raw name (prefix included).
    pub attributes: Vec<(String, String)>,
    pub text: String,
    pub is_nil: bool,
    pub children: Vec<XmlNode>,
}

impl XmlNode {
    /// First direct child with this local name.
    #[must_use]
    pub fn child(&self, name: &str) -> Option<&Self> {
        self.children.iter().find(|c| c.name == name)
    }

    /// Every direct child with this local name.
    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Self> {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// Trimmed text of a direct child; `None` when absent, nil or blank.
    #[must_use]
    pub fn value(&self, name: &str) -> Option<&str> {
        self.child(name)
            .filter(|c| !c.is_nil)
            .map(|c| c.text.trim())
            .filter(|t| !t.is_empty())
    }

    /// First attribute whose raw key or local name equals `name` (exact, case-sensitive).
    #[must_use]
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attributes.iter().find_map(|(key, value)| {
            let local = key
                .rsplit_once(':')
                .map_or(key.as_str(), |(_, local)| local);
            (key == name || local == name).then_some(value.as_str())
        })
    }

    /// First attribute whose local name equals `name`, ignoring ASCII case (carrier spelling).
    #[must_use]
    pub fn attr_ci(&self, name: &str) -> Option<&str> {
        self.attributes.iter().find_map(|(key, value)| {
            let local = key
                .rsplit_once(':')
                .map_or(key.as_str(), |(_, local)| local);
            local.eq_ignore_ascii_case(name).then_some(value.as_str())
        })
    }
}

/// Whether the body declares a DTD or an entity (refused before parsing: no DTD, no XXE).
#[must_use]
pub fn contains_dtd(body: &[u8]) -> bool {
    let contains = |needle: &[u8]| {
        body.windows(needle.len())
            .any(|win| win.eq_ignore_ascii_case(needle))
    };
    contains(b"<!doctype") || contains(b"<!entity")
}

/// Resolve a predefined or numeric reference. Any other entity is unknown, hence refused.
#[must_use]
pub fn resolve_safe_xml_entity(raw_ref: &BytesRef<'_>) -> Option<String> {
    match raw_ref.as_ref() {
        "amp" => Some("&".to_owned()),
        "lt" => Some("<".to_owned()),
        "gt" => Some(">".to_owned()),
        "apos" => Some("'".to_owned()),
        "quot" => Some("\"".to_owned()),
        _ => raw_ref
            .resolve_char_ref()
            .ok()
            .flatten()
            .map(|ch| ch.to_string()),
    }
}

/// Parse a complete document into a tree of local names.
///
/// `None` means the document must not be trusted: not UTF-8, DTD or custom entity, malformed,
/// deeper or larger than any carrier response, or **truncated** (an element is still open at the
/// end). A shortened list is therefore never mistaken for a complete one.
#[must_use]
pub fn parse_xml_tree(body: &[u8]) -> Option<XmlNode> {
    parse_xml_tree_bounded(body, crate::MAX_RESPONSE_BYTES)
}

/// Parse a complete document with the caller's own byte bound.
///
/// [`parse_xml_tree`] keeps the historical 512 KiB bound used by point searches; label answers use
/// their published bounds (1 MiB for Mondial Relay API2 XML, 8 MiB for Chronopost SOAP).
#[must_use]
pub fn parse_xml_tree_bounded(body: &[u8], max_bytes: usize) -> Option<XmlNode> {
    if body.len() > max_bytes || contains_dtd(body) {
        return None;
    }
    let text = std::str::from_utf8(body).ok()?;
    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(false);

    let mut stack: Vec<XmlNode> = Vec::new();
    // Namespace declarations in scope, one frame per open element.
    let mut scopes: Vec<Vec<(String, String)>> = Vec::new();
    let mut root: Option<XmlNode> = None;
    let mut nodes = 0_usize;
    loop {
        match reader.read_event().ok()? {
            Event::Start(e) => {
                nodes += 1;
                if root.is_some() || nodes > MAX_NODES || stack.len() >= MAX_DEPTH {
                    return None;
                }
                let (node, frame) = open_node(&e, &scopes)?;
                stack.push(node);
                scopes.push(frame);
            }
            Event::Empty(e) => {
                nodes += 1;
                if nodes > MAX_NODES || stack.len() >= MAX_DEPTH {
                    return None;
                }
                let (node, _) = open_node(&e, &scopes)?;
                match stack.last_mut() {
                    Some(parent) => parent.children.push(node),
                    None if root.is_none() => root = Some(node),
                    None => return None,
                }
            }
            Event::End(_) => {
                let done = stack.pop()?;
                scopes.pop();
                match stack.last_mut() {
                    Some(parent) => parent.children.push(done),
                    None => root = Some(done),
                }
            }
            Event::Text(e) => {
                let content = e.xml_content(quick_xml::XmlVersion::Implicit1_0);
                match stack.last_mut() {
                    Some(node) => node.text.push_str(&content),
                    None if content.trim().is_empty() => {}
                    None => return None,
                }
            }
            Event::CData(e) => stack.last_mut()?.text.push_str(e.as_ref()),
            Event::GeneralRef(e) => {
                let resolved = resolve_safe_xml_entity(&e)?;
                stack.last_mut()?.text.push_str(&resolved);
            }
            Event::DocType(_) => return None,
            Event::Eof => break,
            _ => {}
        }
    }
    if stack.is_empty() { root } else { None }
}

/// Open one element. Returns it with its namespace resolved, and its own declarations.
///
/// Malformed attributes, duplicate attributes (including business attributes) and attribute
/// normalization errors refuse the whole document: the caller then treats the answer as uncertain
/// instead of reading a first value from an incoherent element (P14H-038).
fn open_node(
    start: &BytesStart<'_>,
    scopes: &[Vec<(String, String)>],
) -> Option<(XmlNode, Vec<(String, String)>)> {
    let qname = start.name();
    let raw: &str = qname.as_ref();
    let mut is_nil = false;
    let mut frame: Vec<(String, String)> = Vec::new();
    let mut attributes: Vec<(String, String)> = Vec::new();
    for attr in start.attributes() {
        let attr = attr.ok()?;
        let key: &str = attr.key.as_ref();
        let value = attr
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .ok()?
            .into_owned();
        if key == "xmlns" {
            frame.push((String::new(), value));
        } else if let Some(prefix) = key.strip_prefix("xmlns:") {
            frame.push((prefix.to_owned(), value));
        } else {
            if key.ends_with(":nil") && matches!(value.as_str(), "true" | "1") {
                is_nil = true;
            }
            attributes.push((key.to_owned(), value));
        }
    }
    let (prefix, name) = raw.rsplit_once(':').unwrap_or(("", raw));
    let namespace = frame
        .iter()
        .rev()
        .chain(scopes.iter().rev().flat_map(|f| f.iter().rev()))
        .find(|(p, _)| p == prefix)
        .map(|(_, uri)| uri.clone())
        .filter(|uri| !uri.is_empty());
    let node = XmlNode {
        name: name.to_owned(),
        namespace,
        attributes,
        is_nil,
        ..XmlNode::default()
    };
    Some((node, frame))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn reads_namespaces_nil_cdata_and_entities() {
        let root = parse_xml_tree(
            br#"<?xml version="1.0"?><s:A xmlns:s="u"><b>x &amp; &#233;<![CDATA[<z>]]></b><c xsi:nil="true"/><d> </d></s:A>"#,
        )
        .unwrap();
        assert_eq!(root.name, "A");
        assert_eq!(root.namespace.as_deref(), Some("u"));
        assert_eq!(root.child("b").unwrap().namespace, None);
        assert_eq!(root.value("b"), Some("x & é<z>"));
        assert_eq!(root.value("c"), None);
        assert_eq!(root.value("d"), None);
    }

    #[test]
    fn keeps_attributes_for_carrier_business_fields() {
        let root = parse_xml_tree(
            br#"<r xmlns="urn:x" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><Shipment ShipmentNumber="96408887" xsi:nil="false"/><Status Code="10034" Level="Error" Message="x &amp; y"/><s:Status xmlns:s="urn:s" code="10073" level="Error"/></r>"#,
        )
        .unwrap();
        assert_eq!(root.namespace.as_deref(), Some("urn:x"));
        let shipment = root.child("Shipment").unwrap();
        assert_eq!(shipment.attr("ShipmentNumber"), Some("96408887"));
        assert_eq!(shipment.attr("shipmentnumber"), None);
        assert_eq!(shipment.attr_ci("shipmentnumber"), Some("96408887"));
        assert!(!shipment.is_nil);
        let status = root.child("Status").unwrap();
        assert_eq!(status.attr("Message"), Some("x & y"));
        assert_eq!(status.attr_ci("code"), Some("10034"));
        let prefixed = root.children_named("Status").nth(1).unwrap();
        assert_eq!(prefixed.namespace.as_deref(), Some("urn:s"));
        assert_eq!(prefixed.attr("code"), Some("10073"));
        assert_eq!(prefixed.attr("Code"), None);
        assert!(parse_xml_tree_bounded(b"<a/>", 3).is_none());
        assert!(parse_xml_tree_bounded(b"<a/>", 4).is_some());
    }

    #[test]
    fn malformed_or_duplicate_attributes_refuse_the_document() {
        for bad in [
            br#"<r ShipmentNumber="101" ShipmentNumber="102"/>"#.as_slice(),
            br#"<r Code="10034" Code="10034"/>"#.as_slice(),
            br#"<r ShipmentNumber=101/>"#.as_slice(),
            br#"<r ShipmentNumber="&unknown;"/>"#.as_slice(),
            br#"<r xmlns:x="urn:x" xmlns:x="urn:y"/>"#.as_slice(),
        ] {
            assert!(
                parse_xml_tree(bad).is_none(),
                "must refuse {:?}",
                String::from_utf8_lossy(bad)
            );
        }
        // Predefined and numeric references still normalize normally.
        let root = parse_xml_tree(br#"<r ShipmentNumber="A&amp;B" Code="&#49;"/>"#).unwrap();
        assert_eq!(root.attr("ShipmentNumber"), Some("A&B"));
        assert_eq!(root.attr("Code"), Some("1"));
    }

    #[test]
    fn resolves_prefixes_defaults_and_redeclarations() {
        let root = parse_xml_tree(
            br#"<e:E xmlns:e="env" xmlns="d"><x/><p:Y xmlns:p="one"><p:Z xmlns:p="two"/><w xmlns=""/></p:Y></e:E>"#,
        )
        .unwrap();
        assert_eq!(root.namespace.as_deref(), Some("env"));
        assert_eq!(root.child("x").unwrap().namespace.as_deref(), Some("d"));
        let y = root.child("Y").unwrap();
        assert_eq!(y.namespace.as_deref(), Some("one"));
        assert_eq!(y.child("Z").unwrap().namespace.as_deref(), Some("two"));
        assert_eq!(y.child("w").unwrap().namespace, None);
    }

    #[test]
    fn refuses_dtd_unknown_entities_and_every_truncation() {
        assert!(parse_xml_tree(b"<!DOCTYPE a><a/>").is_none());
        assert!(parse_xml_tree(b"<a>&xxe;</a>").is_none());
        let full = b"<a><b>1</b><b>2</b></a>";
        assert!(parse_xml_tree(full).is_some());
        for end in 0..full.len() {
            assert!(parse_xml_tree(&full[..end]).is_none(), "cut at {end}");
        }
        let deep = format!("{}{}", "<a>".repeat(40), "</a>".repeat(40));
        assert!(parse_xml_tree(deep.as_bytes()).is_none());
    }

    proptest! {
        #[test]
        fn never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = parse_xml_tree(&bytes);
        }

        #[test]
        fn never_panics_on_xml_like_text(text in "[<>/a-c&;!\\[\\] ?=\"]{0,200}") {
            let _ = parse_xml_tree(text.as_bytes());
        }
    }
}

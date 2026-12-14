//! Safe, bounded XML reading for carrier responses.

use quick_xml::Reader;
use quick_xml::events::{BytesRef, BytesStart, Event};

const MAX_NODES: usize = 50_000;
const MAX_DEPTH: usize = 32;

/// One element: local name, own text, children. Attributes are dropped except `xsi:nil`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct XmlNode {
    pub name: String,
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
    if body.len() > crate::MAX_RESPONSE_BYTES || contains_dtd(body) {
        return None;
    }
    let text = std::str::from_utf8(body).ok()?;
    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(false);

    let mut stack: Vec<XmlNode> = Vec::new();
    let mut root: Option<XmlNode> = None;
    let mut nodes = 0_usize;
    loop {
        match reader.read_event().ok()? {
            Event::Start(e) => {
                nodes += 1;
                if root.is_some() || nodes > MAX_NODES || stack.len() >= MAX_DEPTH {
                    return None;
                }
                stack.push(open_node(&e));
            }
            Event::Empty(e) => {
                nodes += 1;
                if nodes > MAX_NODES {
                    return None;
                }
                stack.last_mut()?.children.push(open_node(&e));
            }
            Event::End(_) => {
                let done = stack.pop()?;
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

fn open_node(start: &BytesStart<'_>) -> XmlNode {
    let qname = start.name();
    let raw: &str = qname.as_ref();
    let is_nil = start.attributes().flatten().any(|attr| {
        let key: &str = attr.key.as_ref();
        let value: &str = attr.value.as_ref();
        key.ends_with(":nil") && matches!(value, "true" | "1")
    });
    XmlNode {
        name: raw.rsplit(':').next().unwrap_or(raw).to_owned(),
        is_nil,
        ..XmlNode::default()
    }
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
        assert_eq!(root.value("b"), Some("x & é<z>"));
        assert_eq!(root.value("c"), None);
        assert_eq!(root.value("d"), None);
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

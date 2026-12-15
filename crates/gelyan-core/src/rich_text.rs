//! The single allow-list sanitiser for product rich text (`product-csv-import.md` §3.5).
//!
//! Introduced by P1.4d for imported descriptions and applied to every product description
//! saved through the Admin; P1.4g's CMS editor reuses [`sanitize_rich_text`] unchanged.
//!
//! The input is parsed as an HTML fragment by `html5ever` (the WHATWG parser), then a new
//! fragment is serialised from the parsed tree, keeping only:
//!
//! - `p`, `br`, `strong`, `em`, `u`, `ul`, `ol`, `li`, `h2`, `h3`, `h4`, `blockquote`;
//! - simple tables: `table`, `caption`, `thead`, `tbody`, `tfoot`, `tr`, `th`, `td`
//!   (with numeric `colspan` / `rowspan` only);
//! - `a` with an `href` that is `https:`, `mailto:` or a relative path, always rendered with
//!   `rel="noopener"`.
//!
//! Every other attribute (`style`, `class`, event handlers…) is dropped. Other elements are
//! unwrapped (their text stays, e.g. `span`, `div`, `font`) except the ones whose content is
//! code or embedded media, which are removed with their content (`script`, `style`, `iframe`,
//! `img`, `svg`, `math`, `object`, `template`…). Text is never altered beyond HTML escaping;
//! the parser normalises CRLF to LF, which does not change the rendering.
//!
//! Serialising from the tree (never echoing the input) means unbalanced or malformed markup
//! cannot survive: the output is always well-formed and re-sanitising it is a no-op.

use std::fmt::Write as _;

use html5ever::tendril::TendrilSink;
use html5ever::{ParseOpts, QualName, local_name, ns, parse_fragment};
use markup5ever_rcdom::{Handle, NodeData, RcDom};

/// Result of [`sanitize_rich_text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedRichText {
    /// Safe HTML fragment.
    pub html: String,
    /// `true` when an element, an attribute or a link target was removed.
    pub changed: bool,
}

/// Deepest element nesting kept; deeper content is flattened to its text.
const MAX_DEPTH: usize = 64;

const KEPT_ELEMENTS: &[&str] = &[
    "p",
    "br",
    "strong",
    "em",
    "u",
    "ul",
    "ol",
    "li",
    "h2",
    "h3",
    "h4",
    "blockquote",
    "a",
    "table",
    "caption",
    "thead",
    "tbody",
    "tfoot",
    "tr",
    "th",
    "td",
];

/// Elements removed together with everything inside them.
const DROPPED_WITH_CONTENT: &[&str] = &[
    "script",
    "style",
    "iframe",
    "frame",
    "frameset",
    "object",
    "embed",
    "applet",
    "img",
    "picture",
    "video",
    "audio",
    "source",
    "track",
    "canvas",
    "svg",
    "math",
    "template",
    "noscript",
    "noembed",
    "noframes",
    "textarea",
    "select",
    "option",
    "input",
    "button",
    "form",
    "title",
    "head",
    "meta",
    "link",
    "base",
    "xmp",
    "plaintext",
    "param",
    "map",
    "area",
];

/// Sanitise an HTML fragment with the product rich-text allow-list.
#[must_use]
pub fn sanitize_rich_text(input: &str) -> SanitizedRichText {
    let dom = parse_fragment(
        RcDom::default(),
        ParseOpts::default(),
        QualName::new(None, ns!(html), local_name!("body")),
        Vec::new(),
        false,
    )
    .one(input);

    let mut out = String::with_capacity(input.len());
    let mut changed = false;
    // `parse_fragment` wraps the fragment in a synthetic `<html>` element.
    for root in dom.document.children.borrow().iter() {
        match &root.data {
            NodeData::Element { name, .. } if name.local == local_name!("html") => {
                for child in root.children.borrow().iter() {
                    write_node(child, &mut out, &mut changed, 0);
                }
            }
            _ => write_node(root, &mut out, &mut changed, 0),
        }
    }
    SanitizedRichText { html: out, changed }
}

/// Sanitise an optional text, returning `None` for an empty result.
#[must_use]
pub fn sanitize_optional_rich_text(input: Option<&str>) -> Option<String> {
    let raw = input?.trim();
    if raw.is_empty() {
        return None;
    }
    let html = sanitize_rich_text(raw).html;
    let trimmed = html.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Visible text of a rich-text fragment (for search documents and plain-text previews).
#[must_use]
pub fn rich_text_to_plain(input: &str) -> String {
    let dom = parse_fragment(
        RcDom::default(),
        ParseOpts::default(),
        QualName::new(None, ns!(html), local_name!("body")),
        Vec::new(),
        false,
    )
    .one(input);
    let mut out = String::with_capacity(input.len());
    collect_text(&dom.document, &mut out);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn collect_text(node: &Handle, out: &mut String) {
    match &node.data {
        NodeData::Text { contents } => out.push_str(&contents.borrow()),
        NodeData::Element { name, .. } => {
            let local: &str = &name.local;
            if name.ns != ns!(html) || DROPPED_WITH_CONTENT.contains(&local) {
                return;
            }
            if is_block(local) {
                out.push(' ');
            }
            for child in node.children.borrow().iter() {
                collect_text(child, out);
            }
            if is_block(local) {
                out.push(' ');
            }
        }
        _ => {
            for child in node.children.borrow().iter() {
                collect_text(child, out);
            }
        }
    }
}

fn is_block(local: &str) -> bool {
    matches!(
        local,
        "p" | "br"
            | "li"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "div"
            | "blockquote"
            | "tr"
            | "td"
            | "th"
    )
}

fn write_node(node: &Handle, out: &mut String, changed: &mut bool, depth: usize) {
    match &node.data {
        NodeData::Text { contents } => escape_text(&contents.borrow(), out),
        NodeData::Element { name, attrs, .. } => {
            let local: &str = &name.local;
            if name.ns != ns!(html) || DROPPED_WITH_CONTENT.contains(&local) {
                *changed = true;
                return;
            }
            let keep = KEPT_ELEMENTS.contains(&local) && depth < MAX_DEPTH;
            if !keep {
                *changed = true;
                for child in node.children.borrow().iter() {
                    write_node(child, out, changed, depth);
                }
                return;
            }
            let attrs = attrs.borrow();
            if local == "a" {
                let href = attrs
                    .iter()
                    .find(|a| a.name.ns == ns!() && a.name.local == local_name!("href"))
                    .map(|a| a.value.to_string());
                let safe = href.as_deref().and_then(safe_href);
                if attrs.len() != usize::from(href.is_some()) || href.is_some() != safe.is_some() {
                    *changed = true;
                }
                let Some(target) = safe else {
                    // A link without a safe target keeps its text only.
                    *changed = true;
                    for child in node.children.borrow().iter() {
                        write_node(child, out, changed, depth);
                    }
                    return;
                };
                out.push_str("<a href=\"");
                escape_attribute(&target, out);
                out.push_str("\" rel=\"noopener\">");
            } else {
                out.push('<');
                out.push_str(local);
                for attr in attrs.iter() {
                    let kept_span = matches!(local, "th" | "td")
                        && attr.name.ns == ns!()
                        && (&*attr.name.local == "colspan" || &*attr.name.local == "rowspan")
                        && is_small_number(&attr.value);
                    if kept_span {
                        let _ = write!(out, " {}=\"{}\"", &*attr.name.local, attr.value.trim());
                    } else {
                        *changed = true;
                    }
                }
                out.push('>');
            }
            if local == "br" {
                return;
            }
            for child in node.children.borrow().iter() {
                write_node(child, out, changed, depth + 1);
            }
            out.push_str("</");
            out.push_str(local);
            out.push('>');
        }
        NodeData::Comment { .. }
        | NodeData::Doctype { .. }
        | NodeData::ProcessingInstruction { .. } => *changed = true,
        NodeData::Document => {
            for child in node.children.borrow().iter() {
                write_node(child, out, changed, depth);
            }
        }
    }
}

fn is_small_number(raw: &str) -> bool {
    let raw = raw.trim();
    !raw.is_empty() && raw.len() <= 3 && raw.bytes().all(|b| b.is_ascii_digit())
}

/// Accept `https:` and `mailto:` absolute URLs and scheme-less relative references.
fn safe_href(raw: &str) -> Option<String> {
    // Browsers ignore ASCII tab and newlines inside URLs and leading C0 controls / spaces, so
    // `java\tscript:` must be read as `javascript:`.
    let cleaned: String = raw
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect::<String>()
        .trim_matches(|c: char| c <= ' ')
        .to_owned();
    if cleaned.is_empty() || cleaned.starts_with("//") || cleaned.starts_with("\\\\") {
        return None;
    }
    if cleaned.chars().any(char::is_control) {
        return None;
    }
    let scheme_end = cleaned.find(':');
    let path_start = cleaned.find(['/', '?', '#']);
    let has_scheme = match (scheme_end, path_start) {
        (Some(colon), Some(path)) => colon < path,
        (Some(_), None) => true,
        _ => false,
    };
    if !has_scheme {
        return Some(cleaned);
    }
    let lower = cleaned.to_ascii_lowercase();
    if lower.starts_with("https://") && cleaned.len() > "https://".len() {
        return Some(cleaned);
    }
    if lower.starts_with("mailto:") && cleaned.len() > "mailto:".len() {
        return Some(cleaned);
    }
    None
}

fn escape_text(raw: &str, out: &mut String) {
    for c in raw.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            // The parser drops a leading byte-order mark and NUL characters on re-parse:
            // never emit them, so sanitising stays idempotent.
            '\0' | '\u{feff}' => {}
            _ => out.push(c),
        }
    }
}

fn escape_attribute(raw: &str, out: &mut String) {
    for c in raw.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean(input: &str) -> String {
        sanitize_rich_text(input).html
    }

    /// Every `<` of the output opens or closes an allowed element (text `<` is escaped), and
    /// the only attributes are `href`, `rel`, `colspan` and `rowspan`.
    fn only_allowed_tags(out: &str) -> bool {
        out.split('<').skip(1).all(|chunk| {
            let Some(tag) = chunk.split('>').next() else {
                return false;
            };
            let tag = tag.trim_start_matches('/');
            let mut words = tag.split(' ');
            let name = words.next().unwrap_or_default();
            KEPT_ELEMENTS.contains(&name)
                && words.all(|w| {
                    ["href=", "rel=", "colspan=", "rowspan="]
                        .iter()
                        .any(|p| w.starts_with(p))
                        || !w.contains('=')
                })
        })
    }

    #[test]
    fn keeps_the_allow_list_and_forces_noopener() {
        let out = clean(
            "<h2>Titre</h2><p>Un <strong>gras</strong>, <em>italique</em>, <u>souligné</u>.<br>Fin</p>\
             <ul><li>a</li></ul><ol><li>b</li></ol><blockquote>c</blockquote>\
             <p><a href=\"https://exemple.fr/x?a=1&amp;b=2\" target=\"_blank\">lien</a></p>",
        );
        assert_eq!(
            out,
            "<h2>Titre</h2><p>Un <strong>gras</strong>, <em>italique</em>, <u>souligné</u>.<br>Fin</p>\
             <ul><li>a</li></ul><ol><li>b</li></ol><blockquote>c</blockquote>\
             <p><a href=\"https://exemple.fr/x?a=1&amp;b=2\" rel=\"noopener\">lien</a></p>"
        );
    }

    #[test]
    fn removes_style_class_span_scripts_handlers_iframes_and_images() {
        let r = sanitize_rich_text(
            "<p style=\"color:red\" class=\"x\" onclick=\"alert(1)\"><span class=\"y\">Texte</span></p>\
             <script>alert(1)</script><iframe src=\"https://x\"></iframe><img src=x onerror=alert(1)>\
             <style>p{}</style>",
        );
        assert_eq!(r.html, "<p>Texte</p>");
        assert!(r.changed);
    }

    #[test]
    fn unsafe_links_keep_their_text_only() {
        for href in [
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            "java\tscript:alert(1)",
            " \u{1}javascript:alert(1)",
            "data:text/html;base64,PHNjcmlwdD4=",
            "vbscript:x",
            "http://non-tls.example",
            "//evil.example/x",
            "https:",
        ] {
            let html = format!("<a href=\"{href}\">lien</a>");
            assert_eq!(clean(&html), "lien", "{href}");
        }
        assert_eq!(
            clean("<a href=\"/categorie/pulls\">relatif</a>"),
            "<a href=\"/categorie/pulls\" rel=\"noopener\">relatif</a>"
        );
        assert_eq!(
            clean("<a href=\"mailto:contact@exemple.fr\">mail</a>"),
            "<a href=\"mailto:contact@exemple.fr\" rel=\"noopener\">mail</a>"
        );
    }

    #[test]
    fn plain_text_is_only_escaped() {
        let r = sanitize_rich_text("Laine & coton < 5 % \"pure\"");
        assert_eq!(r.html, "Laine &amp; coton &lt; 5 % \"pure\"");
        assert!(!r.changed);
    }

    #[test]
    fn crlf_inside_markup_is_kept_as_line_feeds() {
        let r = sanitize_rich_text("<p>Ligne 1\r\nLigne 2</p>\r\n<p>Ligne 3</p>");
        assert_eq!(r.html, "<p>Ligne 1\nLigne 2</p>\n<p>Ligne 3</p>");
        assert!(!r.changed);
    }

    #[test]
    fn simple_tables_keep_spans_only() {
        assert_eq!(
            clean(
                "<table border=1><tr><th colspan=\"2\" style=\"x\">A</th><td rowspan=\"x\">B</td></tr></table>"
            ),
            "<table><tbody><tr><th colspan=\"2\">A</th><td>B</td></tr></tbody></table>"
        );
    }

    #[test]
    fn mutation_xss_vectors_stay_inert() {
        for input in [
            "<svg><p><style><img src=x onerror=alert(1)></style></p></svg>",
            "<math><mtext><table><mglyph><style><img src=x onerror=alert(1)>",
            "<noscript><p title=\"</noscript><img src=x onerror=alert(1)>\">",
            "<form><math><mtext></form><form><mglyph><style></math><img src onerror=alert(1)>",
            "<a href=\"https://ok\"><a href=\"javascript:x\">y</a></a>",
            "<p>a<!-- <script>alert(1)</script> -->b</p>",
            "<scr<script>ipt>alert(1)</script>",
        ] {
            let out = clean(input);
            let lower = out.to_ascii_lowercase();
            assert!(!lower.contains("<script"), "{input} -> {out}");
            assert!(!lower.contains("<img"), "{input} -> {out}");
            assert!(!lower.contains("onerror"), "{input} -> {out}");
            assert!(!lower.contains("javascript:"), "{input} -> {out}");
            assert!(!lower.contains("<style"), "{input} -> {out}");
            assert_eq!(clean(&out), out, "not idempotent: {input}");
        }
    }

    #[test]
    fn plain_text_extraction_for_search() {
        assert_eq!(
            rich_text_to_plain(
                "<p>Pull <strong>doux</strong></p><p>Laine &amp; coton</p><script>x</script>"
            ),
            "Pull doux Laine & coton"
        );
    }

    proptest::proptest! {
        #[test]
        fn sanitising_is_idempotent_and_never_emits_active_content(input in ".{0,200}") {
            let once = clean(&input);
            proptest::prop_assert_eq!(clean(&once), once.clone());
            proptest::prop_assert!(only_allowed_tags(&once), "{once}");
        }

        #[test]
        fn tag_soup_stays_inert(parts in proptest::collection::vec(
            proptest::prop_oneof![
                proptest::strategy::Just("<p>".to_owned()),
                proptest::strategy::Just("</p>".to_owned()),
                proptest::strategy::Just("<svg>".to_owned()),
                proptest::strategy::Just("<math>".to_owned()),
                proptest::strategy::Just("<style>".to_owned()),
                proptest::strategy::Just("</style>".to_owned()),
                proptest::strategy::Just("<img src=x onerror=alert(1)>".to_owned()),
                proptest::strategy::Just("<a href=\"javascript:x\">".to_owned()),
                proptest::strategy::Just("<table>".to_owned()),
                proptest::strategy::Just("<!--".to_owned()),
                proptest::strategy::Just("-->".to_owned()),
                proptest::strategy::Just("<noscript>".to_owned()),
                proptest::strategy::Just("texte".to_owned()),
            ],
            0..24,
        )) {
            let out = clean(&parts.concat());
            proptest::prop_assert!(only_allowed_tags(&out), "{out}");
            let lower = out.to_ascii_lowercase();
            proptest::prop_assert!(!lower.contains("<img"));
            proptest::prop_assert!(!lower.contains("javascript:"));
            proptest::prop_assert!(!lower.contains("<style"));
            proptest::prop_assert_eq!(clean(&out), out.clone());
        }
    }
}

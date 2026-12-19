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
//! - ordered lists with a validated positive `start` attribute;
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

/// Nesting above which the input is not parsed as HTML: the parser's cost grows with the
/// square of the depth, so a few hundred kilobytes of nested wrappers would hold a worker for
/// minutes. Real descriptions stay far below this.
const MAX_SCANNED_DEPTH: usize = 256;

/// Tags above which the input is not parsed as HTML either (complexity budget).
const MAX_SCANNED_TAGS: usize = 100_000;

/// Void elements: never open.
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// Elements the parser closes when a sibling of the same family opens.
const IMPLIED_CLOSE: &[&[&str]] = &[
    &["p"],
    &["li"],
    &["dt", "dd"],
    &["tr"],
    &["td", "th"],
    &["option"],
    &["optgroup"],
    &["rb", "rt", "rp"],
    &["thead", "tbody", "tfoot"],
];

/// Elements whose content is raw text: the tags inside them are not elements.
const RAW_TEXT: &[&str] = &[
    "script", "style", "textarea", "title", "xmp", "iframe", "noembed", "noframes", "noscript",
];

/// Elements that bound the scope of an end tag: an end tag for an element above them is
/// ignored by the parser.
const SCOPE_BOUNDARY: &[&str] = &[
    "applet", "caption", "html", "table", "td", "th", "marquee", "object", "template", "svg",
    "math",
];

/// Linear **upper** estimate of the element nesting of `input`, or `true` when the input has
/// more than [`MAX_SCANNED_TAGS`] tags. Comments, attribute values and raw-text content are
/// skipped; an end tag lowers the estimate only when its element is open in the same scope,
/// and an implied close only when the same family is the innermost element, so the estimate
/// never falls below the depth the parser builds (P14D-046).
fn nesting_exceeds(input: &str, limit: usize) -> bool {
    let bytes = input.as_bytes();
    let mut stack: Vec<String> = Vec::new();
    let mut tags = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(b"<!--") {
            i = find(bytes, i + 4, b"-->").map_or(bytes.len(), |e| e + 3);
            continue;
        }
        let closing = bytes.get(i + 1) == Some(&b'/');
        let start = i + 1 + usize::from(closing);
        let mut end = start;
        while end < bytes.len() && bytes[end].is_ascii_alphanumeric() {
            end += 1;
        }
        if end == start {
            i += 1;
            continue;
        }
        let name = input[start..end].to_ascii_lowercase();
        i = tag_end(bytes, end);
        tags += 1;
        if tags > MAX_SCANNED_TAGS {
            return true;
        }
        if VOID.contains(&name.as_str()) {
            continue;
        }
        if closing {
            if let Some(pos) = stack.iter().rposition(|n| *n == name)
                && !stack[pos + 1..]
                    .iter()
                    .any(|n| SCOPE_BOUNDARY.contains(&n.as_str()))
            {
                stack.truncate(pos);
            }
            continue;
        }
        if RAW_TEXT.contains(&name.as_str()) {
            let close = format!("</{name}");
            i = find_ignore_case(bytes, i, close.as_bytes()).unwrap_or(bytes.len());
            continue;
        }
        if let Some(family) = IMPLIED_CLOSE.iter().find(|f| f.contains(&name.as_str()))
            && stack
                .last()
                .is_some_and(|top| family.contains(&top.as_str()))
        {
            stack.pop();
        }
        stack.push(name);
        if stack.len() > limit {
            return true;
        }
    }
    false
}

/// Index just after the `>` closing the tag whose name ends at `from`, skipping quoted
/// attribute values.
fn tag_end(bytes: &[u8], from: usize) -> usize {
    let mut quote = None;
    let mut i = from;
    while i < bytes.len() {
        match (quote, bytes[i]) {
            (None, b'>') => return i + 1,
            (None, q @ (b'"' | b'\'')) => quote = Some(q),
            (Some(q), c) if c == q => quote = None,
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

fn find(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    bytes
        .get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

fn find_ignore_case(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    bytes
        .get(from..)?
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle))
        .map(|p| p + from)
}

/// Text-only fallback for pathological markup: tags are dropped, the rest is escaped.
fn text_only(input: &str) -> SanitizedRichText {
    let mut text = String::with_capacity(input.len());
    let mut in_tag = false;
    for c in input.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => text.push(c),
            _ => {}
        }
    }
    let mut out = String::from("<p>");
    escape_text(text.trim(), &mut out);
    out.push_str("</p>");
    SanitizedRichText {
        html: out,
        changed: true,
    }
}

/// Sanitise an HTML fragment with the product rich-text allow-list.
#[must_use]
pub fn sanitize_rich_text(input: &str) -> SanitizedRichText {
    if nesting_exceeds(input, MAX_SCANNED_DEPTH) {
        return text_only(input);
    }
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

/// Visible text of a rich-text fragment (for search documents and plain-text fields).
#[must_use]
pub fn rich_text_to_plain(input: &str) -> String {
    if nesting_exceeds(input, MAX_SCANNED_DEPTH) {
        let mut text = String::with_capacity(input.len());
        let mut in_tag = false;
        for c in input.chars() {
            match c {
                '<' => in_tag = true,
                '>' if in_tag => {
                    in_tag = false;
                    text.push(' ');
                }
                _ if !in_tag => text.push(c),
                _ => {}
            }
        }
        return text.split_whitespace().collect::<Vec<_>>().join(" ");
    }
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

/// Iterative text collection (no recursion, see [`write_node`]).
fn collect_text(root: &Handle, out: &mut String) {
    enum Item {
        Node(Handle),
        Space,
    }
    let mut stack = vec![Item::Node(root.clone())];
    while let Some(item) = stack.pop() {
        let node = match item {
            Item::Space => {
                out.push(' ');
                continue;
            }
            Item::Node(node) => node,
        };
        let block = match &node.data {
            NodeData::Text { contents } => {
                out.push_str(&contents.borrow());
                continue;
            }
            NodeData::Element { name, .. } => {
                let local: &str = &name.local;
                if name.ns != ns!(html) || DROPPED_WITH_CONTENT.contains(&local) {
                    continue;
                }
                is_block(local)
            }
            _ => false,
        };
        if block {
            out.push(' ');
            stack.push(Item::Space);
        }
        for child in node.children.borrow().iter().rev() {
            stack.push(Item::Node(child.clone()));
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

/// One step of the iterative walk: visit a node, or close a kept element.
enum Step {
    Visit(Handle, usize),
    Close(&'static str),
}

/// Serialises the kept subset of `node`. The walk uses an explicit stack, never recursion:
/// an input with thousands of nested wrappers cannot overflow the thread stack.
fn write_node(node: &Handle, out: &mut String, changed: &mut bool, depth: usize) {
    let mut stack = vec![Step::Visit(node.clone(), depth)];
    while let Some(step) = stack.pop() {
        match step {
            Step::Close(tag) => {
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
            Step::Visit(node, depth) => visit(&node, depth, out, changed, &mut stack),
        }
    }
}

/// Pushes `node`'s children (in reverse, so they pop in document order).
fn push_children(node: &Handle, depth: usize, stack: &mut Vec<Step>) {
    for child in node.children.borrow().iter().rev() {
        stack.push(Step::Visit(child.clone(), depth));
    }
}

fn visit(node: &Handle, depth: usize, out: &mut String, changed: &mut bool, stack: &mut Vec<Step>) {
    match &node.data {
        NodeData::Text { contents } => escape_text(&contents.borrow(), out),
        NodeData::Element { name, attrs, .. } => {
            let local: &str = &name.local;
            if name.ns != ns!(html) || DROPPED_WITH_CONTENT.contains(&local) {
                *changed = true;
                return;
            }
            let kept = KEPT_ELEMENTS
                .iter()
                .copied()
                .find(|k| *k == local)
                .filter(|_| depth < MAX_DEPTH);
            let Some(tag) = kept else {
                *changed = true;
                push_children(node, depth, stack);
                return;
            };
            let attrs = attrs.borrow();
            if tag == "a" {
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
                    push_children(node, depth, stack);
                    return;
                };
                out.push_str("<a href=\"");
                escape_attribute(&target, out);
                out.push_str("\" rel=\"noopener\">");
            } else {
                out.push('<');
                out.push_str(tag);
                for attr in attrs.iter() {
                    let kept_span = matches!(tag, "th" | "td")
                        && attr.name.ns == ns!()
                        && (&*attr.name.local == "colspan" || &*attr.name.local == "rowspan")
                        && is_small_number(&attr.value);
                    let kept_start = tag == "ol"
                        && attr.name.ns == ns!()
                        && &*attr.name.local == "start"
                        && is_ordered_list_start(&attr.value);
                    if kept_span || kept_start {
                        let _ = write!(out, " {}=\"{}\"", &*attr.name.local, attr.value.trim());
                    } else {
                        *changed = true;
                    }
                }
                out.push('>');
            }
            if tag == "br" {
                return;
            }
            stack.push(Step::Close(tag));
            push_children(node, depth + 1, stack);
        }
        NodeData::Comment { .. }
        | NodeData::Doctype { .. }
        | NodeData::ProcessingInstruction { .. } => *changed = true,
        NodeData::Document => push_children(node, depth, stack),
    }
}

fn is_small_number(raw: &str) -> bool {
    let raw = raw.trim();
    !raw.is_empty() && raw.len() <= 3 && raw.bytes().all(|b| b.is_ascii_digit())
}

/// Positive list start accepted by the editor schema. Larger values are dropped rather than
/// retained as an unchecked HTML attribute.
fn is_ordered_list_start(raw: &str) -> bool {
    let raw = raw.trim();
    !raw.is_empty()
        && raw.len() <= 6
        && raw.bytes().all(|b| b.is_ascii_digit())
        && raw.parse::<u32>().is_ok_and(|n| (1..=999_999).contains(&n))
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

    /// Review R1: deep nesting neither overflows the stack nor holds the CPU: above
    /// `MAX_SCANNED_DEPTH` the text is kept without markup, without parsing.
    #[test]
    fn deep_nesting_does_not_overflow_the_stack() {
        let depth = 50_000;
        for (open, close) in [("<div>", "</div>"), ("<blockquote>", "</blockquote>")] {
            let input = format!("{}texte{}", open.repeat(depth), close.repeat(depth));
            let out = std::thread::Builder::new()
                .stack_size(256 * 1024)
                .spawn(move || clean(&input))
                .unwrap()
                .join()
                .unwrap();
            assert_eq!(out, "<p>texte</p>");
        }
        // Below the limit the markup is parsed and kept up to `MAX_DEPTH` levels.
        let input = format!(
            "{}texte{}",
            "<blockquote>".repeat(200),
            "</blockquote>".repeat(200)
        );
        let out = clean(&input);
        assert_eq!(out.matches("<blockquote>").count(), MAX_DEPTH);
        assert_eq!(out.matches("</blockquote>").count(), MAX_DEPTH);
        assert!(out.contains("texte"));
        assert_eq!(
            rich_text_to_plain(&format!(
                "{}a &amp; b{}",
                "<div>".repeat(50_000),
                "</div>".repeat(50_000)
            )),
            "a &amp; b"
        );
        assert_eq!(
            rich_text_to_plain("<p>Laine &amp; coton</p><ul><li>doux</li></ul>"),
            "Laine & coton doux"
        );
        // Unclosed paragraphs and list items do not count as nesting.
        let sloppy = "<p>a".repeat(1_000);
        assert!(clean(&sloppy).matches("<p>").count() == 1_000);
    }

    #[test]
    fn the_nesting_estimate_never_falls_below_the_parsed_depth() {
        // P14D-046: end tags the parser does not honour do not lower the estimate.
        let limit = MAX_SCANNED_DEPTH;
        let n = limit + 50;
        assert!(nesting_exceeds(&"<div title=\"</div>\">".repeat(n), limit));
        assert!(nesting_exceeds(&"<div><!-- </div> -->".repeat(n), limit));
        assert!(nesting_exceeds(
            &"<div><script></div></script>".repeat(n),
            limit
        ));
        assert!(nesting_exceeds(
            &"<div><table></div>".repeat(n / 2 + 1),
            limit
        ));
        assert!(nesting_exceeds(&"<br>".repeat(MAX_SCANNED_TAGS + 1), limit));
        // Ordinary markup stays well below.
        assert!(!nesting_exceeds(&"<p>a".repeat(1_000), limit));
        assert!(!nesting_exceeds(
            &"<ul><li>a<li>b</ul>".repeat(1_000),
            limit
        ));
        assert!(!nesting_exceeds(&"<div>a</div>".repeat(5_000), limit));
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
                    ["href=", "rel=", "colspan=", "rowspan=", "start="]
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
    fn ordered_list_start_round_trips_only_valid_positive_values() {
        assert_eq!(
            clean("<ol start=\"7\"><li>sept</li></ol>"),
            "<ol start=\"7\"><li>sept</li></ol>"
        );
        assert_eq!(
            clean("<ol start=\"0\"><li>zéro</li></ol>"),
            "<ol><li>zéro</li></ol>"
        );
        assert_eq!(
            clean("<ol start=\"x\"><li>x</li></ol>"),
            "<ol><li>x</li></ol>"
        );
        assert_eq!(
            clean("<ol start=\"1000000\"><li>trop grand</li></ol>"),
            "<ol><li>trop grand</li></ol>"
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

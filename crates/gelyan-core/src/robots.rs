//! `robots.txt` rendered per store according to RFC 9309 (`docs/specs/legal-cms-sitemap-and-contact.md §3`).

/// The fixed private paths disallowed for every real store.
pub const DISALLOWED_PATHS: [&str; 7] = [
    "/cart",
    "/checkout",
    "/order-confirmation",
    "/compte",
    "/suivi-commande",
    "/confidentialite/",
    "/recherche",
];

/// Render `robots.txt` for a store. In demo mode nothing is blocked and no sitemap is announced: a
/// crawler that may not read a page never sees its `noindex`, and could still list its address. The
/// storefront server sends `X-Robots-Tag: noindex` with every answer of a demo. Filtered category URLs are deliberately
/// not blocked: they carry `noindex, follow` and crawlers must be able to fetch them.
#[must_use]
pub fn render_robots_txt(base_url: &str, extra_lines: &[String], demo_mode: bool) -> String {
    if demo_mode {
        return "User-agent: *\nDisallow:\n".to_owned();
    }
    let origin = base_url.trim_end_matches('/');
    let mut out = String::from("User-agent: *\n");
    for path in DISALLOWED_PATHS {
        out.push_str("Disallow: ");
        out.push_str(path);
        out.push('\n');
    }
    for line in extra_lines {
        out.push_str(line);
        out.push('\n');
    }
    out.push('\n');
    out.push_str("Sitemap: ");
    out.push_str(origin);
    out.push_str("/sitemap.xml\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_store_matches_the_spec_block() {
        let text = render_robots_txt(
            "https://boutique.example.fr/",
            &["Disallow: /promotions".to_owned()],
            false,
        );
        assert_eq!(
            text,
            "User-agent: *\nDisallow: /cart\nDisallow: /checkout\nDisallow: /order-confirmation\nDisallow: /compte\nDisallow: /suivi-commande\nDisallow: /confidentialite/\nDisallow: /recherche\nDisallow: /promotions\n\nSitemap: https://boutique.example.fr/sitemap.xml\n"
        );
        assert!(!text.contains("Disallow: /c/"));
    }

    #[test]
    fn demo_store_lets_crawlers_read_noindex_and_announces_no_sitemap() {
        let text = render_robots_txt(
            "http://127.0.0.1:4200",
            &["Disallow: /should-not-appear".to_owned()],
            true,
        );
        assert_eq!(text, "User-agent: *\nDisallow:\n");
        assert!(!text.contains("Sitemap:"));
    }
}

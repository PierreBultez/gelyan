# Sitemap schemas used by the P1.4g tests

These local copies are read by `tests/p1_4g_legal_cms.rs`; the tests never download a schema.

| File | Source | Licence |
| --- | --- | --- |
| `sitemap.xsd` | <https://www.sitemaps.org/schemas/sitemap/0.9/sitemap.xsd> | Sitemaps protocol specification, © the sitemaps.org sponsors, licensed under [Creative Commons Attribution-ShareAlike 2.5](https://creativecommons.org/licenses/by-sa/2.5/) ([terms](https://www.sitemaps.org/terms.html)). Unmodified copy. |
| `siteindex.xsd` | <https://www.sitemaps.org/schemas/sitemap/0.9/siteindex.xsd> | Same protocol and licence. Unmodified copy. |
| `sitemap-image.xsd` | Gelyan original, minimal stand-in for the image-sitemap namespace documented at <https://developers.google.com/search/docs/crawling-indexing/sitemaps/image-sitemaps> | Project licence (MIT OR Apache-2.0). The Google 2010 file declares a copyright without an open licence, so it is not shipped; only `<image:loc>`, the element Gelyan emits, is declared. |
| `sitemap-with-image.xsd` | Gelyan original wrapper (imports the image namespace and includes `sitemap.xsd`) | Project licence (MIT OR Apache-2.0). |

Run locally with `python3` and `lxml` (the same validator already used by the Factur-X checks).

# Third-Party Assets & Licences (non-code)

Code dependencies are audited automatically: Rust with `cargo deny check licenses` (`deny.toml`), npm with
`npm run audit:licenses` (`scripts/audit-npm-licenses.mjs`, runtime vs dev/build allowlists in `AGENTS.md §3.8`).
This file records the **non-code assets** shipped with Gelyan, which those tools cannot see.

## EU harmonised legal guarantee notice (French)

© European Union, 2026. European Commission, [official distribution and practical guidelines](https://commission.europa.eu/publications/practical-guidelines-and-high-resolution-vector-files-eu-notice-and-label-product-guarantees_en).
The [Commission reuse notice](https://commission.europa.eu/legal-notice_en) applies [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) unless otherwise indicated.
Use the complete notice in accordance with [Implementing Regulation (EU) 2025/1960, Annex I](https://eur-lex.europa.eu/eli/reg_impl/2025/1960/oj/fra).
Keep its emblem, proportions, colours, illustration and QR together. No separate use of logos, implied endorsement or product durability certification.

| Local file | Source and integration | SHA-256 of shipped bytes |
| --- | --- | --- |
| `apps/storefront-angular/public/garantie-legale-ue-fr-2025-1960.png` | `PNG/Legal guarantee_notice_FR.png` in the PNG and JPG archive. Unmodified RGB, 1654 × 2339, self-hosted with a full-size link, attribution, reflowing equivalent and [QR destination](https://europa.eu/youreurope/garanties). | `ab882f710545493e2fcbf47f3fe2a509b8b6c093c4a864c92ffc8d9b4ea2bdb1` |
| `crates/gelyan-core/src/mail/garantie-legale-ue-fr-2025-1960.pdf` | Commission PDF archive, `Legal guarantee_notice FRN.pdf`. Page 1 extracted with `pdfseparate` to omit the duplicate monochrome page. Colour artwork unchanged. Attached as `garantie-legale.pdf` with a separate French text equivalent. | `7ce3c17183b20f2fd5f501325eb0d963d5cf652d94899448f33dc6a588a91acc` |

For each revision, compare the French text, QR target and artwork with Annex I and the Commission guide §2.3. Replace both assets together, record the new checksums and publish new document versions. Preserve all earlier sale references.

## Fonts — default Kopang storefront theme

| Font | Version | Use (Design System) | Source | Licence | Shipped file |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Inter** (variable, `opsz` 14–32) | 4.001 (`git-66647c0bb`) | Body, UI, forms, prices — weights 400–600 | Google Fonts download (`Inter-VariableFont_opsz,wght.ttf`), upstream [rsms/inter](https://github.com/rsms/inter) | SIL Open Font License 1.1 (`OFL-1.1`) | `apps/storefront-angular/public/fonts/inter-latin-wght-400-600.woff2` (43.9 KB) + `Inter/OFL.txt` |
| **Space Grotesk** (variable) | 2.000 | Wordmark (outlined SVG) & headings — weights 500–700 | Google Fonts download (`SpaceGrotesk-VariableFont_wght.ttf`), upstream [floriankarsten/space-grotesk](https://github.com/floriankarsten/space-grotesk) | SIL Open Font License 1.1 (`OFL-1.1`) | `apps/storefront-angular/public/fonts/space-grotesk-latin-wght-500-700.woff2` (19.7 KB) + `SpaceGrotesk/OFL.txt` |

- **Self-hosted only** (owner decision 2026-12-04): never `fonts.googleapis.com` / `fonts.gstatic.com` (IP transfer
  to Google, GDPR — LG München 3 O 17493/20) and never `@fontsource/*` npm packages (OFL-1.1 is outside the npm
  runtime allowlist). The files are static assets, not npm dependencies.
- **Modified font software (OFL §2–5)**: the woff2 files are subsets (Latin range, weight axis clamped, italic and
  static instances dropped). Space Grotesk ships no U+202F (narrow no-break space of French typography): the
  subset maps it to the font's own thin space glyph (U+2009), and its names drop the « Light » of the default
  instance (`scripts/fix-font-metadata.py`). Inter covers the whole French set (`’ « » € œ −`, U+202F); arrows
  are never typed as text (the UI uses the icon set). Neither font declares a Reserved Font Name (copyright lines: « The Inter Project
  Authors », « The Space Grotesk Project Authors »), so the original family names may be kept; each `OFL.txt`
  (copyright + licence) is shipped next to the files, which are never sold on their own.
- **Reproducible build**: `bash scripts/subset-fonts.sh <Inter…ttf> <SpaceGrotesk…ttf>` (fontTools + brotli,
  Python, MIT — a developer-machine tool, never an npm or runtime dependency). Unicode range and OpenType
  features (`tnum` kept for tabular prices) are those of `docs/design/kopang/README.md §3`.
- Total payload ≈ 64 KB; only Inter is preloaded (`apps/storefront-angular/src/index.html`).

## Fonts — Gelyan Admin

| Font | Use | Licence | Shipped file |
| :--- | :--- | :--- | :--- |
| **Inter** (same 4.001 Latin subset as the storefront, weights 400–600) | Every Admin text (`docs/design/gelyan-admin/README.md §3`) | SIL Open Font License 1.1 (`OFL-1.1`) | `apps/admin/src/styles/fonts/inter-latin-wght-400-600.woff2` (byte-identical copy of the storefront file) + `fonts/Inter/OFL.txt`, loaded through a relative `url()` in `gelyan-admin-theme.css` so the Angular CLI hashes it under any base href |

Same rules as the storefront: self-hosted only, never Google Fonts, never `@fontsource/*`.

## Common-password list — customer password policy (P1.4a)

CNIL deliberation 2022-100 §37 asks that common passwords be refused. `gelyan-core` embeds two lists with `include_str!` (`crates/gelyan-core/data/passwords/`); the comparison ignores case.

| Local file | Source and integration | Licence | SHA-256 of shipped bytes |
| :--- | :--- | :--- | :--- |
| `burnett-zxcvbn-ts.txt` (49,233 lines) | `src/passwords.json` of the npm package [`@zxcvbn-ts/language-common`](https://github.com/zxcvbn-ts/zxcvbn) **4.2.0** (tarball `https://registry.npmjs.org/@zxcvbn-ts/language-common/-/language-common-4.2.0.tgz`, source commit `f85444e5abd102b197bd2959880766de8dbaab3e`; the file is byte-identical in 3.0.4 and 4.1.3), converted to one password per line, order kept. The data is Mark Burnett's ten million passwords release. `diceware.json` of the same package (EFF word list, CC-BY-4.0) is **not** shipped. | `MIT` (`LICENSE-zxcvbn-ts.txt`); the package `NOTICE-zxcvbn-ts.md` is kept verbatim as it requires (the source author dedicates the data to the public domain) | `861b4d0bacb7ff670bd98e8f92260694f7d75e2267239ebd92c007357d1cfe2b` (source `passwords.json`: `f422773d94d630f27e08b26d7017e847bb1feb2a84809340e9c0b0c47b33e3f1`) |
| `gelyan-fr-bases.txt` (French bases, expanded at start-up with digits, years 1950–2030, department numbers and `!`) | Original work written for Gelyan from general knowledge of French password habits | Project licence (MIT OR Apache-2.0) | `6c1698cc4f75c3b90da6afb04120689852de46b8fc3f4024e6aeb4b5d7fb003b` |

Rejected: the *Richelieu* French list (CC-BY-4.0, not allowed by `AGENTS.md` for runtime data), lists derived from it, and any list whose licence or provenance could not be proved. The `zxcvbn` crate is not used: the policy only needs the list, not the strength estimator.

## Accounting documents — Factur-X

| Asset | Use | Origin and licence |
| :--- | :--- | :--- |
| `crates/gelyan-core/src/accounting/facturx/assets/Inter-Regular.ttf` | Embedded Inter 4.001 Latin, static weight 400, with the original optical-size axis | SIL OFL-1.1 notice adjacent. Derived using `fonttools ttLib.woff2 decompress` and `fonttools varLib.instancer … wght=400` from the byte-identical self-hosted storefront subset above. |
| `sRGB-v4.icc` | PDF/A-3b output intent and sRGB color space | [Compact ICC Profiles](https://github.com/saucecontrol/Compact-ICC-Profiles), CC0-1.0, bundled by `krilla` with its notice under `icc/`. |

The verification script downloads the Factur-X 1.07.3 EN 16931 profile XSDs distributed with
[factur-x 3.9](https://pypi.org/project/factur-x/3.9/), the [European Commission CII validation artifacts
1.3.15](https://github.com/ConnectingEurope/eInvoicing-EN16931/releases/tag/validation-1.3.15),
Saxon-HE 10.9 (MPL-2.0) and veraPDF Greenfield 1.30.4 (GPL-3.0-or-later / MPL-2.0). Their SHA-256
digests are pinned in `scripts/check-facturx.sh`. These are local and CI test inputs.

## Product CSV import — test files (P1.4d)

| Asset | Use | Origin and licence |
| :--- | :--- | :--- |
| `crates/gelyan-core/tests/fixtures/catalog-import/catalog_product_kopang.csv` | I1–I3 fixture in the Magento 2.4 product export **format** | Original work written for Gelyan (Kopang products, French labels). Only the column names come from the public format listed in [`sources.md`](../sources.md#p14-evidence-register). No merchant export was copied. Project licence. |
| `crates/gelyan-core/tests/fixtures/catalog-import/images_kopang.zip` | I1–I3 image archive: eight Kopang product photos (Plaid Granit ×3, cabas pair, black and granite-grey cabas, candle, gift card) under `catalog/product/k/p/`, plus `cache/` and `placeholder/` decoys | Original photos supplied by the repository owner for Gelyan (December 2026), JPEG 1600×2000 (4:5), cropped by 1 px and with all metadata removed. The two decoys are 160×200 thumbnails derived from them. Project licence. |
| Hostile archives of I5, the 450-SKU file of I4 and the e2e CSV/ZIP | Built in memory by the tests | Generated at test time; nothing is shipped. The e2e ZIP reuses Gelyan's own `apps/storefront-angular/public/icon-192.png`. |

The owner's real Magento export and image folder are used only for the local I7 check and are never copied into the repository.

## Brand marks & icons

| Asset | Origin | Licence |
| :--- | :--- | :--- |
| Icons of the shop (`favicon.svg`, `.ico`, PNG icons, `apple-touch-icon.png`) | Plain shopping bag drawn for Gelyan in P1.5d: they also serve real shops | Project licence |
| Kopang wordmarks (`kopang-wordmark*.svg`), shown in demo mode only | Owner's design canvas *Kopang — Design System Granite* (outlined Space Grotesk 700), exported from `docs/design/kopang/` | Project licence (MIT OR Apache-2.0); « Kopang » is a fictional demo brand (INPI / EUIPO check confirmed by the owner on 27 December 2026) |
| Stroke icon set (`apps/storefront-angular/src/app/ui/icon.component.ts`) | Drawn in the design canvas for Gelyan | Project licence |
| Static maintenance page (`apps/storefront-angular/public/503.html`) | Generated from the canvas « Page 503 » mockup | Project licence |
| Gelyan Admin icon set (`apps/admin/src/app/ui/admin-icon.component.ts`) | Stroke paths of the Admin mockups, which follow the [Lucide](https://lucide.dev) geometry | `ISC` (Lucide) — notice shipped in `apps/admin/src/app/ui/LUCIDE-LICENSE.txt` |
| Gelyan Admin mockups (`docs/design/gelyan-admin/mockups/`) | Static exports of the owner's design canvas *Gelyan Admin — refonte UX* (2026-12-07); stroke icons follow the [Lucide](https://lucide.dev) geometry | Project licence; Lucide-derived icon paths are `ISC` — keep the Lucide copyright notice if production code reuses them |
| P1.1 mockups (`docs/design/kopang/mockups-p1-1/`, `docs/design/gelyan-admin/mockups-p1-1/`) | Static HTML/CSS drawn for Gelyan on 2026-12-08 (Kopang component layer exported from the owner's canvas; admin shell reused from the Sprint 5 mockups); swatch textures are CSS gradients, no image files | Project licence; admin icons follow the Lucide geometry (`ISC`, same note as above) |

The Kopang demo photos are original, AI-generated with Nano Banana 3 and published under `CC0-1.0`. They are never committed: the photo pack carries a manifest with the origin, tool, date and licence of each file ([specification](specs/demo-storefront.md#43-photo-pack)). A product without its photo shows the Design System placeholder (concrete + 24 px grid). The six fixtures of `e2e/fixtures/demo-photos/` are plain gradients drawn for the tests with ImageMagick (project licence). The small catalogue of the Rust tests (`crates/gelyan-core/src/test_catalog.rs`) procedurally generates original granite-texture swatch PNGs and minimalist 4:5 color-card PNGs in Rust (project licence, `MIT OR Apache-2.0`).
Any future external image must be original or CC0, with its licence recorded per file here.

## ProseMirror editor (P1.4g)

The Admin content editor is built only from the official ProseMirror packages, all MIT licensed and
covered by the npm license audit (`npm run audit:licenses`): `prosemirror-state`, `prosemirror-view`,
`prosemirror-model`, `prosemirror-history`, `prosemirror-commands`, `prosemirror-keymap`,
`prosemirror-schema-basic`, `prosemirror-schema-list` and `prosemirror-tables`. No commercial editor
extension, subscription or hosted editor service is used. The schema is restricted to the shared
rich-text allow-list (`crates/gelyan-core/src/rich_text.rs`): the server sanitises every saved
version, so the editor is a convenience, never the security boundary.

## Sitemaps.org schemas (test fixtures)

`crates/gelyan-core/tests/fixtures/sitemaps/sitemap.xsd` and `siteindex.xsd` are unmodified copies of
the Sitemaps.org protocol 0.9 schemas (`https://www.sitemaps.org/schemas/sitemap/0.9/`). The protocol
specification is © its sponsors and licensed under
[Creative Commons Attribution-ShareAlike 2.5](https://creativecommons.org/licenses/by-sa/2.5/)
([terms](https://www.sitemaps.org/terms.html)). They are used only by the local XSD validation test,
which never downloads a schema. `sitemap-image.xsd` and `sitemap-with-image.xsd` are Gelyan-authored
minimal schemas (project licence) so the test validates the `<image:loc>` extension without shipping
a file that carries no open licence. See the fixture README for the full source and licence table.

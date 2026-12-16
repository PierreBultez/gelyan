//! Adapter for the Magento 2.4 product export format (`product-csv-import.md` §3).
//!
//! **Clean Room rule.** The column names below are an external file format. They appear only
//! in this adapter (and in the test fixtures); everything returned to the rest of Gelyan uses
//! Gelyan's own names ([`SourceRow`], [`Cell`], parsed values).

use std::collections::{BTreeMap, BTreeSet};

use rust_decimal::Decimal;
use time::{Date, Month};

use super::model::{DateFormat, ExportLanguage};

/// The empty-value marker of the export form: the only way to clear a value.
pub const EMPTY_VALUE_MARKER: &str = "__EMPTY__VALUE__";

/// External column names read by the import (format of the export file).
pub mod col {
    pub const SKU: &str = "sku";
    pub const STORE_VIEW: &str = "store_view_code";
    pub const ATTRIBUTE_SET: &str = "attribute_set_code";
    pub const PRODUCT_TYPE: &str = "product_type";
    pub const CATEGORIES: &str = "categories";
    pub const WEBSITES: &str = "product_websites";
    pub const NAME: &str = "name";
    pub const DESCRIPTION: &str = "description";
    pub const SHORT_DESCRIPTION: &str = "short_description";
    pub const WEIGHT: &str = "weight";
    pub const ONLINE: &str = "product_online";
    pub const TAX_CLASS: &str = "tax_class_name";
    pub const VISIBILITY: &str = "visibility";
    pub const PRICE: &str = "price";
    pub const SPECIAL_PRICE: &str = "special_price";
    pub const SPECIAL_FROM: &str = "special_price_from_date";
    pub const SPECIAL_TO: &str = "special_price_to_date";
    pub const URL_KEY: &str = "url_key";
    pub const META_TITLE: &str = "meta_title";
    pub const META_DESCRIPTION: &str = "meta_description";
    pub const META_KEYWORDS: &str = "meta_keywords";
    pub const BASE_IMAGE: &str = "base_image";
    pub const BASE_IMAGE_LABEL: &str = "base_image_label";
    pub const SMALL_IMAGE: &str = "small_image";
    pub const SMALL_IMAGE_LABEL: &str = "small_image_label";
    pub const THUMBNAIL_IMAGE: &str = "thumbnail_image";
    pub const THUMBNAIL_IMAGE_LABEL: &str = "thumbnail_image_label";
    pub const SWATCH_IMAGE: &str = "swatch_image";
    pub const SWATCH_IMAGE_LABEL: &str = "swatch_image_label";
    pub const ADDITIONAL_ATTRIBUTES: &str = "additional_attributes";
    pub const QTY: &str = "qty";
    pub const IS_IN_STOCK: &str = "is_in_stock";
    pub const MANAGE_STOCK: &str = "manage_stock";
    pub const USE_CONFIG_MANAGE_STOCK: &str = "use_config_manage_stock";
    pub const ALLOW_BACKORDERS: &str = "allow_backorders";
    pub const USE_CONFIG_BACKORDERS: &str = "use_config_backorders";
    pub const NOTIFY_BELOW: &str = "notify_on_stock_below";
    pub const USE_CONFIG_NOTIFY: &str = "use_config_notify_stock_qty";
    pub const ADDITIONAL_IMAGES: &str = "additional_images";
    pub const ADDITIONAL_IMAGE_LABELS: &str = "additional_image_labels";
    pub const HIDE_FROM_PRODUCT_PAGE: &str = "hide_from_product_page";
    pub const VARIATIONS: &str = "configurable_variations";
    pub const VARIATION_LABELS: &str = "configurable_variation_labels";

    /// Every column the import reads. Any other non-empty column is reported once and ignored.
    pub const READ: &[&str] = &[
        SKU,
        STORE_VIEW,
        ATTRIBUTE_SET,
        PRODUCT_TYPE,
        CATEGORIES,
        WEBSITES,
        NAME,
        DESCRIPTION,
        SHORT_DESCRIPTION,
        WEIGHT,
        ONLINE,
        TAX_CLASS,
        VISIBILITY,
        PRICE,
        SPECIAL_PRICE,
        SPECIAL_FROM,
        SPECIAL_TO,
        URL_KEY,
        META_TITLE,
        META_DESCRIPTION,
        // Read only to report them with a specific reason (plan).
        META_KEYWORDS,
        SWATCH_IMAGE,
        BASE_IMAGE,
        BASE_IMAGE_LABEL,
        SMALL_IMAGE,
        SMALL_IMAGE_LABEL,
        THUMBNAIL_IMAGE,
        THUMBNAIL_IMAGE_LABEL,
        ADDITIONAL_ATTRIBUTES,
        QTY,
        IS_IN_STOCK,
        MANAGE_STOCK,
        USE_CONFIG_MANAGE_STOCK,
        ALLOW_BACKORDERS,
        USE_CONFIG_BACKORDERS,
        NOTIFY_BELOW,
        USE_CONFIG_NOTIFY,
        ADDITIONAL_IMAGES,
        ADDITIONAL_IMAGE_LABELS,
        HIDE_FROM_PRODUCT_PAGE,
        VARIATIONS,
        VARIATION_LABELS,
    ];

    /// Columns that are meaningful only on the global row (Gelyan keeps them per product or per
    /// channel, never per store). A value on a store-view row is reported and ignored.
    pub const GLOBAL_ONLY: &[&str] = &[
        ATTRIBUTE_SET,
        PRODUCT_TYPE,
        CATEGORIES,
        WEBSITES,
        WEIGHT,
        TAX_CLASS,
        VISIBILITY,
        PRICE,
        SPECIAL_PRICE,
        SPECIAL_FROM,
        SPECIAL_TO,
        QTY,
        IS_IN_STOCK,
        MANAGE_STOCK,
        USE_CONFIG_MANAGE_STOCK,
        ALLOW_BACKORDERS,
        USE_CONFIG_BACKORDERS,
        NOTIFY_BELOW,
        USE_CONFIG_NOTIFY,
        BASE_IMAGE,
        SMALL_IMAGE,
        THUMBNAIL_IMAGE,
        ADDITIONAL_IMAGES,
        HIDE_FROM_PRODUCT_PAGE,
        VARIATIONS,
    ];
}

/// Position of each column of the file.
#[derive(Debug, Clone)]
pub struct ColumnIndex {
    names: Vec<String>,
    positions: BTreeMap<String, usize>,
}

impl ColumnIndex {
    #[must_use]
    pub fn new(header: &[String]) -> Self {
        let positions = header
            .iter()
            .enumerate()
            .map(|(i, name)| (name.clone(), i))
            .collect();
        Self {
            names: header.to_vec(),
            positions,
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.names.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    #[must_use]
    pub fn names(&self) -> &[String] {
        &self.names
    }

    #[must_use]
    pub fn position(&self, column: &str) -> Option<usize> {
        self.positions.get(column).copied()
    }

    /// Columns of the file that the import does not read.
    #[must_use]
    pub fn unread_columns(&self) -> Vec<(usize, String)> {
        self.names
            .iter()
            .enumerate()
            .filter(|(_, n)| !col::READ.contains(&n.as_str()))
            .map(|(i, n)| (i, n.clone()))
            .collect()
    }
}

/// Value of one cell, read with the export conventions (§3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cell<'a> {
    /// Empty: "no change" (or "inherit" on a store-view row).
    Empty,
    /// The empty-value marker: clear the value.
    Clear,
    /// A non-empty value, as written in the file (not trimmed).
    Value(&'a str),
}

impl<'a> Cell<'a> {
    #[must_use]
    pub fn value(self) -> Option<&'a str> {
        match self {
            Cell::Value(v) => Some(v),
            _ => None,
        }
    }

    #[must_use]
    pub fn trimmed(self) -> Option<&'a str> {
        self.value().map(str::trim).filter(|v| !v.is_empty())
    }

    #[must_use]
    pub fn is_empty(self) -> bool {
        matches!(self, Cell::Empty)
    }
}

/// One data row of the file with its physical line number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRow {
    pub line: u64,
    pub fields: Vec<String>,
}

impl SourceRow {
    #[must_use]
    pub fn cell<'a>(&'a self, columns: &ColumnIndex, name: &str) -> Cell<'a> {
        let Some(pos) = columns.position(name) else {
            return Cell::Empty;
        };
        match self.fields.get(pos).map(String::as_str) {
            None | Some("") => Cell::Empty,
            Some(v) if v.trim() == EMPTY_VALUE_MARKER => Cell::Clear,
            Some(v) if v.trim().is_empty() => Cell::Empty,
            Some(v) => Cell::Value(v),
        }
    }

    /// `store_view_code` of the row; `None` for the global row.
    #[must_use]
    pub fn store_view<'a>(&'a self, columns: &ColumnIndex) -> Option<&'a str> {
        self.cell(columns, col::STORE_VIEW).trimmed()
    }

    #[must_use]
    pub fn sku<'a>(&'a self, columns: &ColumnIndex) -> &'a str {
        self.cell(columns, col::SKU).trimmed().unwrap_or("")
    }
}

/// Product types of the export (§3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceProductType {
    Simple,
    Virtual,
    Configurable,
    /// `bundle`, `grouped`, `downloadable`: not before P2.
    NotSupported,
}

impl SourceProductType {
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "simple" => Some(Self::Simple),
            "virtual" => Some(Self::Virtual),
            "configurable" => Some(Self::Configurable),
            "bundle" | "grouped" | "downloadable" => Some(Self::NotSupported),
            _ => None,
        }
    }

    /// Gelyan `products.product_type`.
    #[must_use]
    pub const fn gelyan_type(self) -> Option<&'static str> {
        match self {
            Self::Simple => Some("simple"),
            Self::Virtual => Some("virtual"),
            Self::Configurable => Some("configurable"),
            Self::NotSupported => None,
        }
    }
}

/// Visibility labels of the export, in French and English (§3.6).
pub fn parse_visibility(raw: &str, language: ExportLanguage) -> Option<&'static str> {
    let normalized = raw.trim().to_lowercase();
    let table: &[(&str, &str)] = match language {
        ExportLanguage::Fr => &[
            ("catalogue, recherche", "catalog_search"),
            ("catalogue", "catalog"),
            ("recherche", "search"),
            ("non visible individuellement", "not_visible"),
        ],
        ExportLanguage::En => &[
            ("catalog, search", "catalog_search"),
            ("catalog", "catalog"),
            ("search", "search"),
            ("not visible individually", "not_visible"),
        ],
    };
    table
        .iter()
        .find(|(label, _)| *label == normalized)
        .map(|(_, v)| *v)
}

/// `product_online`: `1` enabled, `2` disabled.
#[must_use]
pub fn parse_online(raw: &str) -> Option<bool> {
    match raw.trim() {
        "1" => Some(true),
        "2" | "0" => Some(false),
        _ => None,
    }
}

/// `0`/`1` flags of the stock columns.
#[must_use]
pub fn parse_flag(raw: &str) -> Option<bool> {
    match raw.trim() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

/// Boolean attribute value: `1`, `0` and the French and English yes/no labels (§3.8).
#[must_use]
pub fn parse_boolean_label(raw: &str) -> Option<bool> {
    match raw.trim().to_lowercase().as_str() {
        "1" | "oui" | "yes" | "vrai" | "true" => Some(true),
        "0" | "non" | "no" | "faux" | "false" => Some(false),
        _ => None,
    }
}

/// Exact decimal with a dot separator and any number of decimals (`9.950000`), never a float.
#[must_use]
pub fn parse_decimal(raw: &str) -> Option<Decimal> {
    let s = raw.trim();
    let body = s.strip_prefix('-').unwrap_or(s);
    if body.is_empty() || body.len() > 40 {
        return None;
    }
    let mut parts = body.splitn(2, '.');
    let int = parts.next().unwrap_or_default();
    let frac = parts.next();
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    if !digits(int) || frac.is_some_and(|f| !digits(f)) {
        return None;
    }
    // Trailing zeros carry no value (`9.950000`); after them, a value that does not fit
    // exactly is refused rather than rounded before the precision checks (P14D-009).
    let trimmed = match frac {
        Some(f) => {
            let f = f.trim_end_matches('0');
            let sign = if s.starts_with('-') { "-" } else { "" };
            if f.is_empty() {
                format!("{sign}{int}")
            } else {
                format!("{sign}{int}.{f}")
            }
        }
        None => s.to_owned(),
    };
    Decimal::from_str_exact(&trimmed).ok()
}

/// Calendar date in the chosen format. A time part after a space is accepted and ignored:
/// the import works with whole days in the store time zone (§3.3).
#[must_use]
pub fn parse_date(raw: &str, format: DateFormat) -> Option<Date> {
    let day_part = raw.trim().split([' ', 'T']).next()?;
    let (a, b, c) = match format {
        DateFormat::YearMonthDay => {
            let mut it = day_part.split('-');
            let y = it.next()?;
            let m = it.next()?;
            let d = it.next()?;
            if it.next().is_some() {
                return None;
            }
            (d, m, y)
        }
        DateFormat::DayMonthYear | DateFormat::MonthDayYear => {
            let mut it = day_part.split(['/', '.', '-']);
            let first = it.next()?;
            let second = it.next()?;
            let year = it.next()?;
            if it.next().is_some() {
                return None;
            }
            if format == DateFormat::DayMonthYear {
                (first, second, year)
            } else {
                (second, first, year)
            }
        }
    };
    let num = |p: &str, max_len: usize| -> Option<u32> {
        (!p.is_empty() && p.len() <= max_len && p.bytes().all(|b| b.is_ascii_digit()))
            .then(|| p.parse().ok())
            .flatten()
    };
    let day = u8::try_from(num(a, 2)?).ok()?;
    let month = Month::try_from(u8::try_from(num(b, 2)?).ok()?).ok()?;
    let year_raw = num(c, 4)?;
    let year = if c.len() == 2 {
        2000 + year_raw
    } else {
        year_raw
    };
    if !(1900..=9999).contains(&year) {
        return None;
    }
    Date::from_calendar_date(i32::try_from(year).ok()?, month, day).ok()
}

/// Whether a date that does not parse with `format` would parse with the other day order
/// (`date_format_suspect`, §4).
#[must_use]
pub fn other_date_format_fits(raw: &str, format: DateFormat) -> bool {
    let other = match format {
        DateFormat::DayMonthYear => DateFormat::MonthDayYear,
        DateFormat::MonthDayYear => DateFormat::DayMonthYear,
        DateFormat::YearMonthDay => return false,
    };
    parse_date(raw, other).is_some()
}

/// Detect the day order from a date written `a/b/yyyy`: `Some(dmy)` when `a > 12`,
/// `Some(mdy)` when `b > 12`, `None` when undecidable.
#[must_use]
pub fn detect_date_order(raw: &str) -> Option<DateFormat> {
    let day_part = raw.trim().split([' ', 'T']).next()?;
    if day_part.contains('-') && day_part.len() == 10 && day_part.as_bytes().get(4) == Some(&b'-') {
        return Some(DateFormat::YearMonthDay);
    }
    let mut it = day_part.split(['/', '.']);
    let a: u32 = it.next()?.parse().ok()?;
    let b: u32 = it.next()?.parse().ok()?;
    match (a > 12, b > 12) {
        (true, false) => Some(DateFormat::DayMonthYear),
        (false, true) => Some(DateFormat::MonthDayYear),
        _ => None,
    }
}

/// Comma-separated list (websites, additional images, labels), trimmed, empty items dropped.
#[must_use]
pub fn split_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Comma-separated list keeping empty positions (image labels aligned with images).
#[must_use]
pub fn split_aligned(raw: &str) -> Vec<String> {
    raw.split(',').map(|s| s.trim().to_owned()).collect()
}

/// Category paths of one cell: `,` between paths and `/` between levels (§3.7).
#[must_use]
pub fn parse_category_paths(raw: &str) -> Vec<Vec<String>> {
    raw.split(',')
        .map(|path| {
            path.split('/')
                .map(|level| level.trim().to_owned())
                .collect::<Vec<_>>()
        })
        .filter(|levels| levels.iter().any(|l| !l.is_empty()))
        .collect()
}

/// One `code=value` pair of `additional_attributes` (§3.8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttributePair {
    pub code: String,
    pub value: String,
    /// A fragment without `=` was attached to this value.
    pub fragment_attached: bool,
}

/// Parse `additional_attributes`. A fragment without `=` is attached to the previous value
/// (with `,` restored) and flagged, so the caller reports it (§3.8).
#[must_use]
pub fn parse_additional_attributes(raw: &str) -> (Vec<AttributePair>, bool) {
    let mut pairs: Vec<AttributePair> = Vec::new();
    let mut orphan = false;
    for piece in raw.split(',') {
        if let Some((code, value)) = piece.split_once('=')
            && !code.trim().is_empty()
            && code
                .trim()
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            pairs.push(AttributePair {
                code: code.trim().to_owned(),
                value: value.to_owned(),
                fragment_attached: false,
            });
        } else if let Some(last) = pairs.last_mut() {
            last.value.push(',');
            last.value.push_str(piece);
            last.fragment_attached = true;
        } else if !piece.trim().is_empty() {
            orphan = true;
        }
    }
    (pairs, orphan)
}

/// Multi-select values inside `additional_attributes` are separated by `|`.
#[must_use]
pub fn split_multiselect(raw: &str) -> Vec<String> {
    raw.split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// One child of `configurable_variations`: `sku=<child>,axis=label,…` (§3.9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariationGroup {
    pub child_sku: String,
    /// Axis attribute code → option label, in file order.
    pub axes: Vec<(String, String)>,
}

/// Parse `configurable_variation_labels` (`color=Couleur,size=Taille`): axis code → label.
/// Used in messages only; the axes are identified by their codes.
#[must_use]
pub fn parse_variation_labels(raw: &str) -> BTreeMap<String, String> {
    raw.split(',')
        .filter_map(|pair| {
            let (code, label) = pair.split_once('=')?;
            let (code, label) = (code.trim(), label.trim());
            (!code.is_empty() && !label.is_empty()).then(|| (code.to_owned(), label.to_owned()))
        })
        .collect()
}

/// Parse `configurable_variations`. Groups without `sku=` are returned as `Err(index)`.
#[must_use]
pub fn parse_variations(raw: &str) -> Vec<Result<VariationGroup, usize>> {
    raw.split('|')
        .filter(|g| !g.trim().is_empty())
        .enumerate()
        .map(|(i, group)| {
            let mut sku = None;
            let mut axes = Vec::new();
            for pair in group.split(',') {
                let Some((k, v)) = pair.split_once('=') else {
                    return Err(i);
                };
                let k = k.trim();
                if k == "sku" {
                    sku = Some(v.trim().to_owned());
                } else if !k.is_empty() {
                    axes.push((k.to_owned(), v.trim().to_owned()));
                }
            }
            match sku {
                Some(s) if !s.is_empty() => Ok(VariationGroup { child_sku: s, axes }),
                _ => Err(i),
            }
        })
        .collect()
}

/// Ordered, deduplicated axis codes of a parent's variations.
#[must_use]
pub fn variation_axis_codes(groups: &[VariationGroup]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for g in groups {
        for (code, _) in &g.axes {
            if seen.insert(code.clone()) {
                out.push(code.clone());
            }
        }
    }
    out
}

/// Normalise a path written in an image column (`/m/e/mesh.jpg`): forward slashes, no
/// leading slash, no empty segments.
#[must_use]
pub fn normalize_image_path(raw: &str) -> String {
    raw.trim()
        .replace('\\', "/")
        .split('/')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

/// Lower-case ASCII slug in Gelyan's format (`^[a-z0-9]+(?:-[a-z0-9]+)*$`, ≤ 128 chars), with
/// French and other Latin diacritics removed (`Écharpe d'été` → `echarpe-d-ete`). Same rule as
/// the Admin helper that proposes slugs and option codes.
#[must_use]
pub fn slugify(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut dash = false;
    let mut push = |c: char, out: &mut String| {
        let lower = c.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            out.push(lower);
        } else {
            dash = true;
        }
    };
    for c in raw.chars() {
        if c.is_ascii() {
            push(c, &mut out);
        } else {
            for f in fold_diacritic(c).chars() {
                push(f, &mut out);
            }
        }
    }
    let mut truncated: String = out.chars().take(128).collect();
    while truncated.ends_with('-') {
        truncated.pop();
    }
    truncated
}

/// Option code in Gelyan's format (`^[a-z0-9][a-z0-9_-]{0,63}$`), from an option label.
#[must_use]
pub fn option_code(label: &str) -> String {
    slugify(label).chars().take(64).collect::<String>()
}

fn fold_diacritic(c: char) -> &'static str {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' | 'Ā' | 'Ă' | 'Ą' => "a",
        'æ' | 'Æ' => "ae",
        'ç' | 'ć' | 'č' | 'Ç' | 'Ć' | 'Č' => "c",
        'ď' | 'đ' | 'Ď' | 'Đ' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => "e",
        'È' | 'É' | 'Ê' | 'Ë' | 'Ē' | 'Ė' | 'Ę' | 'Ě' => "e",
        'ğ' | 'Ğ' => "g",
        'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' | 'ı' => "i",
        'Ì' | 'Í' | 'Î' | 'Ï' | 'Ī' | 'Į' | 'İ' => "i",
        'ł' | 'Ł' | 'ľ' | 'Ľ' => "l",
        'ñ' | 'ń' | 'ň' | 'Ñ' | 'Ń' | 'Ň' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => "o",
        'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' | 'Ō' | 'Ő' => "o",
        'œ' | 'Œ' => "oe",
        'ř' | 'Ř' => "r",
        'ś' | 'š' | 'ş' | 'Ś' | 'Š' | 'Ş' => "s",
        'ß' => "ss",
        'ť' | 'ţ' | 'Ť' | 'Ţ' => "t",
        'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' | 'ų' => "u",
        'Ù' | 'Ú' | 'Û' | 'Ü' | 'Ū' | 'Ů' | 'Ű' | 'Ų' => "u",
        'ý' | 'ÿ' | 'Ý' | 'Ÿ' => "y",
        'ź' | 'ż' | 'ž' | 'Ź' | 'Ż' | 'Ž' => "z",
        _ => " ",
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    #[test]
    fn decimals_are_exact_or_refused() {
        // P14D-009: trailing zeros are dropped, a value that cannot be held exactly is refused.
        assert_eq!(parse_decimal("9.950000"), Some(Decimal::new(995, 2)));
        assert_eq!(parse_decimal("-2.500"), Some(Decimal::new(-25, 1)));
        assert_eq!(parse_decimal("12.000000"), Some(Decimal::from(12)));
        assert_eq!(parse_decimal("0.12345678901234567890123456789"), None);
        assert_eq!(
            parse_decimal("1.10000000000000000000000000000000000"),
            Some(Decimal::new(11, 1))
        );
    }

    use super::*;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).unwrap()
    }

    #[test]
    fn decimals_are_exact_and_strict() {
        assert_eq!(parse_decimal("9.950000"), Some(dec("9.95")));
        assert_eq!(parse_decimal("10.0000"), Some(dec("10")));
        assert_eq!(parse_decimal(" 12 "), Some(dec("12")));
        assert_eq!(parse_decimal("0.1"), Some(dec("0.1")));
        for bad in [
            "", "1,5", "1e3", "1.", ".5", "abc", "1.2.3", "NaN", "+1", "1 000",
        ] {
            assert_eq!(parse_decimal(bad), None, "{bad}");
        }
    }

    #[test]
    fn visibility_labels_in_both_languages() {
        assert_eq!(
            parse_visibility(" catalogue, RECHERCHE ", ExportLanguage::Fr),
            Some("catalog_search")
        );
        assert_eq!(
            parse_visibility("Non visible individuellement", ExportLanguage::Fr),
            Some("not_visible")
        );
        assert_eq!(
            parse_visibility("Catalog, Search", ExportLanguage::En),
            Some("catalog_search")
        );
        assert_eq!(
            parse_visibility("Catalog, Search", ExportLanguage::Fr),
            None
        );
        assert_eq!(parse_visibility("Partout", ExportLanguage::Fr), None);
    }

    #[test]
    fn dates_follow_the_chosen_order() {
        let d = |y, m, day| Date::from_calendar_date(y, Month::try_from(m).unwrap(), day).unwrap();
        assert_eq!(
            parse_date("15/12/2026", DateFormat::DayMonthYear),
            Some(d(2026, 12, 15))
        );
        assert_eq!(
            parse_date("12/15/2026", DateFormat::MonthDayYear),
            Some(d(2026, 12, 15))
        );
        assert_eq!(
            parse_date("2026-12-15 00:00:00", DateFormat::YearMonthDay),
            Some(d(2026, 12, 15))
        );
        assert_eq!(
            parse_date("1/2/26", DateFormat::DayMonthYear),
            Some(d(2026, 2, 1))
        );
        assert_eq!(parse_date("15/12/2026", DateFormat::MonthDayYear), None);
        assert!(other_date_format_fits(
            "15/12/2026",
            DateFormat::MonthDayYear
        ));
        assert_eq!(parse_date("31/02/2026", DateFormat::DayMonthYear), None);
        assert_eq!(
            detect_date_order("15/12/2026"),
            Some(DateFormat::DayMonthYear)
        );
        assert_eq!(
            detect_date_order("12/15/2026"),
            Some(DateFormat::MonthDayYear)
        );
        assert_eq!(detect_date_order("05/06/2026"), None);
    }

    #[test]
    fn category_paths() {
        assert_eq!(
            parse_category_paths("Catalogue/Femme/Pulls,Catalogue/Soldes"),
            vec![
                vec!["Catalogue", "Femme", "Pulls"],
                vec!["Catalogue", "Soldes"]
            ]
        );
    }

    #[test]
    fn additional_attributes_with_multiselect_and_fragments() {
        let (pairs, orphan) = parse_additional_attributes(
            "matiere=coton|lin,entretien=Lavage 30°, à l'envers,color=Rouge",
        );
        assert!(!orphan);
        assert_eq!(pairs.len(), 3);
        assert_eq!(pairs[0].value, "coton|lin");
        assert_eq!(split_multiselect(&pairs[0].value), vec!["coton", "lin"]);
        assert_eq!(pairs[1].value, "Lavage 30°, à l'envers");
        assert!(pairs[1].fragment_attached);
        assert_eq!(pairs[2].code, "color");
    }

    #[test]
    fn variations_parse_groups() {
        let groups =
            parse_variations("sku=P-R-S,color=Rouge,size=S|sku=P-R-M,color=Rouge,size=M|bad");
        assert_eq!(groups.len(), 3);
        let ok: Vec<_> = groups
            .iter()
            .filter_map(|g| g.as_ref().ok())
            .cloned()
            .collect();
        assert_eq!(ok[0].child_sku, "P-R-S");
        assert_eq!(variation_axis_codes(&ok), vec!["color", "size"]);
        assert_eq!(groups[2], Err(2));
    }

    #[test]
    fn slugs_and_option_codes() {
        assert_eq!(slugify("Écharpe d'été « Granit »"), "echarpe-d-ete-granit");
        assert_eq!(slugify("  --Pull_Œuvre 2XL--  "), "pull-oeuvre-2xl");
        assert_eq!(slugify("¡¿!"), "");
        assert_eq!(option_code("Bleu nuit"), "bleu-nuit");
        assert!(crate::routing::is_valid_slug(&slugify(
            "Écru naturel 100 %"
        )));
    }

    #[test]
    fn image_paths_are_normalised() {
        assert_eq!(normalize_image_path("/m/e/mesh.jpg"), "m/e/mesh.jpg");
        assert_eq!(normalize_image_path("\\a\\\\b.png"), "a/b.png");
    }

    proptest::proptest! {
        #[test]
        fn slugify_always_returns_a_valid_slug_or_empty(input in ".{0,80}") {
            let s = slugify(&input);
            proptest::prop_assert!(s.is_empty() || crate::routing::is_valid_slug(&s), "{s}");
        }

        #[test]
        fn decimals_round_trip_their_text(int in 0_u64..1_000_000_000, frac in "[0-9]{0,6}") {
            let text = if frac.is_empty() { int.to_string() } else { format!("{int}.{frac}") };
            let parsed = parse_decimal(&text).unwrap();
            proptest::prop_assert_eq!(parsed, Decimal::from_str(&text).unwrap());
        }
    }
}

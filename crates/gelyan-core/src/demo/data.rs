//! Embedded data of the demo shop (`data/demo/*.csv`), parsed and checked before any write.

use std::collections::{BTreeMap, BTreeSet};

use gelyan_types::GelyanError;
use rust_decimal::Decimal;
use serde::Deserialize;

const PRODUCTS_CSV: &str = include_str!("../../data/demo/products.csv");
const DESCRIPTIONS_CSV: &str = include_str!("../../data/demo/descriptions.csv");
const OVERRIDES_CSV: &str = include_str!("../../data/demo/variant-overrides.csv");
const PHOTOS_CSV: &str = include_str!("../../data/demo/photos.csv");

/// Units in stock for a variant without an exception.
pub(super) const DEFAULT_STOCK: u32 = 12;
/// Start of a running promotion, unless `variant-overrides.csv` dates it.
const PROMOTION_STARTED_DAYS_AGO: i64 = 5;

/// `(code, French label, swatch colour)`, in filter order.
pub(super) const COLOURS: &[(&str, &str, &str)] = &[
    ("noir", "Noir", "#171717"),
    ("gris-granit", "Gris granit", "#7C7C78"),
    ("ecru", "Écru", "#EDE6D8"),
    ("sable", "Sable", "#C8B48A"),
    ("rouille", "Rouille", "#9A4A26"),
    ("brun-ecorce", "Brun écorce", "#5A3D2B"),
    ("vert-foret", "Vert forêt", "#1F4D3A"),
    ("bleu-nuit", "Bleu nuit", "#1E2F4A"),
    ("bleu-lave", "Bleu lavé", "#7F98B0"),
];

pub(super) const MATERIALS: &[(&str, &str)] = &[
    ("laine", "Laine"),
    ("coton", "Coton"),
    ("lin", "Lin"),
    ("cuir", "Cuir"),
    ("synthetique", "Synthétique"),
];

pub(super) const SEASONS: &[(&str, &str)] = &[
    ("hiver", "Hiver"),
    ("ete", "Été"),
    ("toute-saison", "Toute saison"),
];

/// Size attributes: `(code, French label, sizes in order)`.
pub(super) const SIZE_ATTRIBUTES: &[(&str, &str, &[&str])] = &[
    (
        "size",
        "Taille",
        &["XS", "S", "S/M", "M", "L", "L/XL", "XL", "XXL"],
    ),
    (
        "size_eu",
        "Taille française",
        &["34", "36", "38", "40", "42", "44", "46", "48"],
    ),
    (
        "shoe_size",
        "Pointure",
        &[
            "36", "37", "38", "39", "40", "41", "42", "43", "44", "45", "46",
        ],
    ),
    (
        "sock_size",
        "Pointure des chaussettes",
        &["36-38", "39-41", "42-44", "45-47"],
    ),
    (
        "belt_size",
        "Longueur de ceinture (cm)",
        &["85", "95", "105", "115"],
    ),
];

pub(super) struct Department {
    pub slug: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    /// Photo of the home page tile.
    pub image: &'static str,
    /// `(slug, name)` in menu order.
    pub children: &'static [(&'static str, &'static str)],
}

pub(super) const DEPARTMENTS: &[Department] = &[
    Department {
        slug: "homme",
        name: "Homme",
        description: "Laine, coton et cuir pour l’hiver et l’entre-saison, du premier t-shirt au manteau en loden.",
        image: "site__rayon-homme.jpg",
        children: &[
            ("vestes-manteaux", "Vestes et manteaux"),
            ("pulls", "Pulls"),
            ("t-shirts-sweats", "T-shirts et sweats"),
            ("pantalons", "Pantalons"),
            ("chemises", "Chemises"),
            ("chaussures", "Chaussures"),
        ],
    },
    Department {
        slug: "femme",
        name: "Femme",
        description: "Des coupes simples, des matières épaisses et quelques robes à porter toute l’année.",
        image: "site__rayon-femme.jpg",
        children: &[
            ("pulls", "Pulls"),
            ("chemises-robes", "Chemises et robes"),
            ("vestes-manteaux", "Vestes et manteaux"),
            ("t-shirts-sweats", "T-shirts et sweats"),
            ("pantalons-jupes", "Pantalons et jupes"),
            ("chaussures", "Chaussures"),
        ],
    },
    Department {
        slug: "accessoires",
        name: "Accessoires",
        description: "Bonnets, écharpes, gants, chaussettes, ceintures et sacs.",
        image: "site__rayon-accessoires.jpg",
        children: &[
            ("bonnets", "Bonnets"),
            ("echarpes", "Écharpes"),
            ("cuir", "Cuir"),
            ("gants", "Gants"),
            ("chaussettes", "Chaussettes"),
            ("sacs", "Sacs"),
        ],
    },
    Department {
        slug: "maison",
        name: "Maison et entretien",
        description: "De quoi entretenir la laine et le cuir, réparer, et garder la maison au chaud.",
        image: "site__rayon-maison.jpg",
        children: &[
            ("entretien", "Entretien"),
            ("textiles", "Textiles"),
            ("editions", "Éditions et ateliers"),
            ("objets", "Objets"),
        ],
    },
];

#[derive(Debug, Deserialize)]
struct ProductRow {
    sku: String,
    name_fr: String,
    slug: String,
    category: String,
    #[serde(rename = "type")]
    product_type: String,
    axes: String,
    colours: String,
    sizes: String,
    variants: usize,
    price_ttc: Decimal,
    promo_ttc: Option<Decimal>,
    vat_rate: String,
    composition_fr: String,
    material: String,
    season: String,
    weight_g: Option<i32>,
    unit_measure: String,
    unit_quantity: Option<Decimal>,
    published_days_ago: i64,
    short_description_fr: String,
    related: String,
}

#[derive(Debug, Deserialize)]
struct DescriptionRow {
    sku: String,
    description_fr: String,
    /// Empty when the product needs no care (books, cleaning products).
    care_fr: String,
}

#[derive(Debug, Deserialize)]
struct OverrideRow {
    sku: String,
    colour: String,
    size: String,
    rule: String,
    value: Decimal,
    min_qty: Option<Decimal>,
    from_days_ago: Option<i64>,
    to_days_ago: Option<i64>,
    reason: String,
}

#[derive(Debug, Deserialize)]
struct PhotoRow {
    file: String,
    sku: String,
    colour: String,
    kind: String,
    ratio: String,
    min_size: String,
    status: String,
    documented_date: String,
    alt_fr: String,
}

/// A promotion dated in days before the installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Promotion {
    pub price: Decimal,
    pub from_days_ago: i64,
    pub to_days_ago: Option<i64>,
}

/// What a shopper buys: a simple product, or one variant of a configurable product.
#[derive(Debug, Clone)]
pub(super) struct Sellable {
    pub sku: String,
    pub colour: Option<String>,
    pub size: Option<String>,
    pub stock: Decimal,
    pub price: Decimal,
    /// `(minimum quantity, unit price)`.
    pub tiers: Vec<(Decimal, Decimal)>,
    /// Oldest first, never overlapping.
    pub promotions: Vec<Promotion>,
}

#[derive(Debug, Clone)]
pub(super) struct Product {
    pub sku: String,
    pub name: String,
    pub slug: String,
    /// `department/sub-category`.
    pub category: String,
    pub product_type: String,
    /// Attribute codes of the variant axes.
    pub axes: Vec<String>,
    pub reduced_vat: bool,
    pub composition: String,
    pub care: String,
    pub material: Option<String>,
    pub season: String,
    pub weight_grams: Option<i32>,
    pub unit: Option<(String, Decimal)>,
    pub published_days_ago: i64,
    pub short_description: String,
    pub description: String,
    pub related: Vec<String>,
    /// One entry for a simple or virtual product, one per variant otherwise.
    pub sellables: Vec<Sellable>,
}

impl Product {
    pub fn is_configurable(&self) -> bool {
        self.product_type == "configurable"
    }

    /// Code of the size axis, when there is one.
    pub fn size_axis(&self) -> Option<&str> {
        self.axes.iter().map(String::as_str).find(|a| *a != "color")
    }
}

/// One expected photo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemoPhoto {
    /// Exact file name of the original, such as `kpg-skarv__vert-foret__packshot.jpg`.
    pub file: String,
    pub(super) sku: Option<String>,
    pub(super) colour: Option<String>,
    pub(super) kind: String,
    pub(super) ratio: (u32, u32),
    pub(super) min_size: (u32, u32),
    /// The owner accepted this photo. A file whose photo is still to generate is never used.
    pub(super) accepted: bool,
    /// Date found in the repository documents, for the files that carry none.
    pub(super) documented_date: Option<String>,
    pub(super) alt: String,
}

impl DemoPhoto {
    pub(super) fn is_home_media(&self) -> bool {
        self.sku.is_none() && !self.kind.starts_with("rayon-")
    }
}

fn data_err(message: impl Into<String>) -> GelyanError {
    GelyanError::Internal {
        message: format!("invalid demo data: {}", message.into()),
    }
}

fn parse<T: for<'de> Deserialize<'de>>(name: &str, raw: &str) -> Result<Vec<T>, GelyanError> {
    csv::Reader::from_reader(raw.as_bytes())
        .deserialize()
        .collect::<Result<Vec<T>, _>>()
        .map_err(|err| data_err(format!("{name}: {err}")))
}

fn list(raw: &str) -> Vec<String> {
    raw.split('|')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn some(raw: String) -> Option<String> {
    Some(raw).filter(|s| !s.is_empty())
}

/// Option code of a size: `S/M` → `s-m`, `36-38` → `36-38`.
pub(super) fn size_code(size: &str) -> String {
    size.to_ascii_lowercase().replace('/', "-")
}

/// Capitals without punctuation: `vert-foret` → `VERTFORET`, `36-38` → `3638` (§5.1).
fn sku_part(raw: &str) -> String {
    raw.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

fn known(options: &[(&str, &str)], code: &str) -> bool {
    options.iter().any(|(known, _)| *known == code)
}

/// The 100 products with their variants, exceptions applied.
pub(super) fn load_products() -> Result<Vec<Product>, GelyanError> {
    let rows: Vec<ProductRow> = parse("products.csv", PRODUCTS_CSV)?;
    let overrides: Vec<OverrideRow> = parse("variant-overrides.csv", OVERRIDES_CSV)?;
    let mut descriptions: BTreeMap<String, (String, String)> =
        parse::<DescriptionRow>("descriptions.csv", DESCRIPTIONS_CSV)?
            .into_iter()
            .map(|row| (row.sku, (row.description_fr, row.care_fr)))
            .collect();
    let skus: BTreeSet<String> = rows.iter().map(|row| row.sku.clone()).collect();
    if let Some(row) = overrides
        .iter()
        .find(|row| !skus.contains(&row.sku) || row.reason.is_empty())
    {
        return Err(data_err(format!(
            "variant-overrides.csv: '{}' is unknown or has no reason",
            row.sku
        )));
    }
    let products = rows
        .into_iter()
        .map(|row| {
            let texts = descriptions
                .remove(&row.sku)
                .ok_or_else(|| data_err(format!("{}: no description", row.sku)))?;
            let exceptions: Vec<&OverrideRow> =
                overrides.iter().filter(|o| o.sku == row.sku).collect();
            product(row, texts, &exceptions, &skus)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let sellables: BTreeSet<&str> = products
        .iter()
        .flat_map(|p| p.sellables.iter().map(|s| s.sku.as_str()))
        .collect();
    let expected: usize = products.iter().map(|p| p.sellables.len()).sum();
    if sellables.len() != expected || !descriptions.is_empty() {
        return Err(data_err("duplicate SKU or description without a product"));
    }
    Ok(products)
}

fn product(
    row: ProductRow,
    (description, care): (String, String),
    exceptions: &[&OverrideRow],
    skus: &BTreeSet<String>,
) -> Result<Product, GelyanError> {
    let sku = row.sku;
    let fail = |message: &str| data_err(format!("{sku}: {message}"));
    let known_category = row.category.split_once('/').is_some_and(|(top, sub)| {
        DEPARTMENTS
            .iter()
            .any(|d| d.slug == top && known(d.children, sub))
    });
    if !known_category {
        return Err(fail("unknown category"));
    }
    if !(row.material.is_empty() || known(MATERIALS, &row.material)) || !known(SEASONS, &row.season)
    {
        return Err(fail("unknown material or season"));
    }
    let axes: Vec<String> = row
        .axes
        .split('+')
        .filter(|a| !a.is_empty())
        .map(str::to_owned)
        .collect();
    let colours = list(&row.colours);
    let sizes = list(&row.sizes);
    if colours
        .iter()
        .any(|c| !COLOURS.iter().any(|(code, _, _)| code == c))
    {
        return Err(fail("unknown colour"));
    }
    let size_axis = axes.iter().find(|a| *a != "color");
    let sizes_known = match size_axis {
        Some(axis) => SIZE_ATTRIBUTES
            .iter()
            .find(|(code, _, _)| code == axis)
            .is_some_and(|(_, _, all)| {
                !sizes.is_empty() && sizes.iter().all(|s| all.contains(&s.as_str()))
            }),
        None => sizes.is_empty(),
    };
    if !sizes_known {
        return Err(fail("unknown size"));
    }
    let related = list(&row.related);
    if related.iter().any(|r| *r == sku || !skus.contains(r)) {
        return Err(fail("unknown linked product"));
    }

    let configurable = row.product_type == "configurable";
    let combinations: Vec<(Option<String>, Option<String>)> = if configurable {
        colours
            .iter()
            .flat_map(|colour| {
                let sizes: Vec<Option<String>> = if sizes.is_empty() {
                    vec![None]
                } else {
                    sizes.iter().cloned().map(Some).collect()
                };
                sizes.into_iter().map(|size| (Some(colour.clone()), size))
            })
            .collect()
    } else {
        vec![(colours.first().cloned(), None)]
    };
    if configurable && combinations.len() != row.variants {
        return Err(fail("wrong number of variants"));
    }
    let has_own_promotions = exceptions.iter().any(|o| o.rule == "promotion");
    let mut used = vec![false; exceptions.len()];
    let mut sellables = Vec::with_capacity(combinations.len());
    for (colour, size) in combinations {
        let mut sellable = Sellable {
            sku: if configurable {
                std::iter::once(sku.clone())
                    .chain(colour.iter().chain(size.iter()).map(|p| sku_part(p)))
                    .collect::<Vec<_>>()
                    .join("-")
            } else {
                sku.clone()
            },
            stock: Decimal::from(DEFAULT_STOCK),
            price: row.price_ttc,
            tiers: Vec::new(),
            promotions: match row.promo_ttc {
                Some(price) if !has_own_promotions => vec![Promotion {
                    price,
                    from_days_ago: PROMOTION_STARTED_DAYS_AGO,
                    to_days_ago: None,
                }],
                _ => Vec::new(),
            },
            colour,
            size,
        };
        for (index, exception) in exceptions.iter().enumerate() {
            let applies = |wanted: &str, actual: &Option<String>| {
                wanted.is_empty() || actual.as_deref() == Some(wanted)
            };
            if !applies(&exception.colour, &sellable.colour)
                || !applies(&exception.size, &sellable.size)
            {
                continue;
            }
            used[index] = true;
            match (exception.rule.as_str(), exception.min_qty) {
                ("stock", None) => sellable.stock = exception.value,
                ("price", None) => sellable.price = exception.value,
                ("tier_price", Some(min_qty)) => sellable.tiers.push((min_qty, exception.value)),
                ("promotion", None) => sellable.promotions.push(Promotion {
                    price: exception.value,
                    from_days_ago: exception
                        .from_days_ago
                        .ok_or_else(|| fail("undated promotion"))?,
                    to_days_ago: exception.to_days_ago,
                }),
                _ => return Err(fail("invalid exception")),
            }
        }
        let mut free_from = row.published_days_ago;
        for promotion in &sellable.promotions {
            let end = promotion.to_days_ago.unwrap_or(0);
            if promotion.price >= sellable.price
                || promotion.from_days_ago > free_from
                || end >= promotion.from_days_ago
            {
                return Err(fail("invalid promotion"));
            }
            free_from = end;
        }
        sellables.push(sellable);
    }
    if used.contains(&false) {
        return Err(fail("an exception matches no variant"));
    }
    // The headline promotion of `products.csv` must be a running one.
    let running = |s: &Sellable| {
        s.promotions
            .iter()
            .find(|p| p.to_days_ago.is_none())
            .map(|p| p.price)
    };
    if row.promo_ttc != sellables.iter().find_map(running) {
        return Err(fail("the running promotion differs from products.csv"));
    }
    let reduced_vat = match row.vat_rate.as_str() {
        "20" => false,
        "5.5" => true,
        _ => return Err(fail("unknown VAT rate")),
    };
    Ok(Product {
        name: row.name_fr,
        slug: row.slug,
        category: row.category,
        product_type: row.product_type,
        axes,
        reduced_vat,
        composition: row.composition_fr,
        care,
        material: some(row.material),
        season: row.season,
        weight_grams: row.weight_g,
        unit: some(row.unit_measure).zip(row.unit_quantity),
        published_days_ago: row.published_days_ago,
        short_description: row.short_description_fr,
        description,
        related,
        sellables,
        sku,
    })
}

fn pair(raw: &str, separator: char) -> Option<(u32, u32)> {
    let (a, b) = raw.split_once(separator)?;
    let (a, b) = (a.parse().ok()?, b.parse().ok()?);
    (a > 0 && b > 0).then_some((a, b))
}

/// The 276 expected photos, in the order they are shown: packshot, worn, setting, detail.
pub(super) fn load_photos() -> Result<Vec<DemoPhoto>, GelyanError> {
    let rows: Vec<PhotoRow> = parse("photos.csv", PHOTOS_CSV)?;
    let mut photos = rows
        .into_iter()
        .map(|row| {
            let fail = |what: &str| data_err(format!("{}: {what}", row.file));
            if row.file.contains(['/', '\\']) || !row.file.ends_with(".jpg") {
                return Err(fail("invalid file name"));
            }
            Ok(DemoPhoto {
                ratio: pair(&row.ratio, ':').ok_or_else(|| fail("invalid ratio"))?,
                min_size: pair(&row.min_size, 'x').ok_or_else(|| fail("invalid size"))?,
                accepted: match row.status.as_str() {
                    "supplied" => true,
                    "to_generate" => false,
                    _ => return Err(fail("invalid status")),
                },
                file: row.file,
                sku: some(row.sku),
                colour: some(row.colour),
                kind: row.kind,
                documented_date: some(row.documented_date),
                alt: row.alt_fr,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let rank = |kind: &str| {
        ["packshot", "worn", "ambiance", "detail"]
            .iter()
            .position(|k| *k == kind)
    };
    // Stable: the site photos and the products keep the order of the file.
    photos.sort_by_key(|p| rank(&p.kind));
    let files: BTreeSet<&str> = photos.iter().map(|p| p.file.as_str()).collect();
    if files.len() != photos.len() {
        return Err(data_err("photos.csv: duplicate file name"));
    }
    Ok(photos)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn d8_the_embedded_catalogue_is_complete() {
        let products = load_products().expect("valid data");
        assert_eq!(products.len(), 100);
        let configurable: Vec<_> = products.iter().filter(|p| p.is_configurable()).collect();
        assert_eq!(configurable.len(), 80);
        assert_eq!(
            configurable
                .iter()
                .map(|p| p.sellables.len())
                .sum::<usize>(),
            598
        );
        let sku = |parent: &str, index: usize| {
            products
                .iter()
                .find(|p| p.sku == parent)
                .map(|p| p.sellables[index].sku.clone())
                .expect("sellable")
        };
        assert_eq!(sku("KPG-SKARV", 1), "KPG-SKARV-VERTFORET-M");
        assert_eq!(sku("KPG-LYNGS", 0), "KPG-LYNGS-GRISGRANIT-3638");
        assert_eq!(sku("KPG-VOTT", 0), "KPG-VOTT-GRISGRANIT-SM");
        // No new product has a promotion (§5.1).
        let recent: Vec<_> = products
            .iter()
            .filter(|p| p.published_days_ago == 7)
            .collect();
        assert_eq!(recent.len(), 8);
        assert!(
            recent
                .iter()
                .all(|p| p.sellables.iter().all(|s| s.promotions.is_empty()))
        );
        for p in &products {
            let words = p
                .description
                .split_whitespace()
                .filter(|w| w.chars().any(char::is_alphanumeric))
                .count();
            assert!((40..=80).contains(&words), "{}: {words} words", p.sku);
        }
    }

    #[test]
    fn every_photo_belongs_to_a_colour_of_its_product() {
        let products = load_products().expect("products");
        let photos = load_photos().expect("photos");
        assert_eq!(photos.len(), 276);
        assert!(photos.iter().all(|p| p.accepted));
        for photo in photos.iter().filter(|p| p.sku.is_some()) {
            let product = products
                .iter()
                .find(|p| Some(&p.sku) == photo.sku.as_ref())
                .expect("known product");
            assert!(
                product.sellables.iter().any(|s| s.colour == photo.colour),
                "{}",
                photo.file
            );
            // The file name says the same thing as the columns.
            let mut parts = vec![product.sku.to_lowercase()];
            parts.extend(photo.colour.clone());
            parts.push(photo.kind.clone());
            assert_eq!(photo.file, format!("{}.jpg", parts.join("__")));
        }
    }
}

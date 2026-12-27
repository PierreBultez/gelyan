//! Seller, pages, coupon and home page of the demo shop.

use std::collections::BTreeMap;

use gelyan_types::GelyanError;
use rust_decimal::Decimal;
use sqlx::{PgPool, Postgres, Transaction};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use super::catalog::db_err;
use crate::cms::{CmsDraftInput, create_cms_page_tx, publish_cms_version_tx, save_cms_draft_tx};
use crate::promotions::{
    Announcement, CouponMode, RuleActionType, RuleConditions, UpsertSalesRuleInput,
    create_sales_rule,
};
use crate::seed::SeedSummary;
use crate::store_home::{
    HomeCampaign, HomeDepartments, HomeEditorial, HomeLink, HomeNewProducts, HomeSections,
    HomeSharing, SaveHomeContentInput, save_home_content,
};

/// Public code of the demo: 10 % on accessories.
pub const DEMO_COUPON_CODE: &str = "KOPANG10";

struct Page {
    slug: &'static str,
    title: &'static str,
    body: &'static str,
    meta: &'static str,
}

const FREE_PAGES: &[Page] = &[
    Page {
        slug: "notre-histoire",
        title: "Notre histoire",
        body: include_str!("../../data/demo/pages/notre-histoire.html"),
        meta: "Kopang est une marque fictive, créée pour montrer ce que fait Gelyan.",
    },
    Page {
        slug: "guide-des-tailles",
        title: "Guide des tailles",
        body: include_str!("../../data/demo/pages/guide-des-tailles.html"),
        meta: "Les mesures en centimètres pour choisir vêtements, chaussures, gants et ceintures.",
    },
];

const DELIVERY_PAGE: Page = Page {
    slug: "aide/livraison-retours",
    title: "Livraison et retours",
    body: include_str!("../../data/demo/pages/livraison-retours.html"),
    meta: "Livraison, droit de rétractation et garantie légale de la boutique Kopang.",
};

/// A clearly fictional seller, for the legal pages and the invoices. The seller screen counts
/// nil registration numbers as missing, so this is written in SQL.
pub(super) async fn write_seller_tx(
    tx: &mut Transaction<'_, Postgres>,
    baseline: &SeedSummary,
) -> Result<(), GelyanError> {
    sqlx::query(
        r#"UPDATE legal_entities
           SET legal_name = 'Kopang — Démonstration', siren = '000000000',
               siret = '00000000000000', vat_number = 'FR12000000000',
               legal_form = 'SAS fictive', share_capital_display = '10 000 €',
               registration = 'RCS Paris 000 000 000', public_phone = '01 99 00 00 01',
               publication_director = 'Léa Exemple', hosting_provider = 'Hébergement fictif',
               hosting_address = '2 rue de la Démonstration, 75001 Paris, France',
               hosting_phone = '01 99 00 00 02',
               privacy_recipients = 'Équipe de démonstration, paiement et messagerie simulés, moteur de recherche local.',
               privacy_transfers = 'Aucun transfert hors Espace économique européen dans cette simulation.',
               legal_address = '{"street_line1":"1 rue de la Démonstration","city":"Paris","postcode":"75001","country_code":"FR"}'::jsonb
           WHERE id = $1 AND legal_name = 'Default Legal Entity'
             AND siren IS NULL AND siret IS NULL AND vat_number IS NULL"#,
    )
    .bind(baseline.legal_entity_id)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Publish the pages. Returns how many.
pub(super) async fn write_pages_tx(
    tx: &mut Transaction<'_, Postgres>,
    baseline: &SeedSummary,
) -> Result<usize, GelyanError> {
    let draft = |page: &Page| CmsDraftInput {
        title: page.title.to_owned(),
        body_html: page.body.to_owned(),
        meta_title: None,
        meta_description: Some(page.meta.to_owned()),
    };
    for page in FREE_PAGES {
        let (page_id, version_id) =
            create_cms_page_tx(tx, baseline.store_id, page.slug, &draft(page), None).await?;
        publish_cms_version_tx(tx, page_id, version_id, None).await?;
    }
    let (page_id, current): (Uuid, Option<Uuid>) = sqlx::query_as(
        "SELECT id, current_version_id FROM cms_pages
         WHERE store_id = $1 AND page_key = 'delivery_returns'",
    )
    .bind(baseline.store_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_err)?;
    let version_id = save_cms_draft_tx(tx, page_id, &draft(&DELIVERY_PAGE), None).await?;
    publish_cms_version_tx(tx, page_id, version_id, current).await?;
    Ok(FREE_PAGES.len() + 1)
}

/// Create the public coupon. Announcing a reduction needs 30 full days of recorded prices, and a
/// new channel has none: like for any merchant, the campaign starts at the first allowed date.
pub(super) async fn create_coupon(
    pool: &PgPool,
    baseline: &SeedSummary,
    accessories: Uuid,
) -> Result<OffsetDateTime, GelyanError> {
    let starts_at: OffsetDateTime = sqlx::query_scalar(
        "SELECT cart_offer_coverage_at(o.trusted_since, le.timezone)
         FROM cart_offer_channels o
         JOIN channels ch ON ch.id = o.channel_id
         JOIN legal_entities le ON le.id = ch.legal_entity_id
         WHERE o.channel_id = $1",
    )
    .bind(baseline.channel_id)
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    let customer_group_ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM customer_groups")
        .fetch_all(pool)
        .await
        .map_err(db_err)?;
    create_sales_rule(
        pool,
        &UpsertSalesRuleInput {
            channel_id: baseline.channel_id,
            name: "KOPANG10 — accessoires".to_owned(),
            label_i18n: BTreeMap::from([(
                "fr".to_owned(),
                "10\u{202f}% sur les accessoires".to_owned(),
            )]),
            is_active: true,
            valid_from: starts_at
                .format(&Rfc3339)
                .map_err(|err| GelyanError::Internal {
                    message: format!("demo coupon date: {err}"),
                })?,
            valid_to: None,
            coupon_mode: CouponMode::SingleCode,
            announcement: Some(Announcement::Public),
            personal_reason: None,
            individual_distribution_confirmed: false,
            progressive_steps: Vec::new(),
            priority: 10,
            stop_further_rules: false,
            action_type: RuleActionType::Percent,
            action_value: Decimal::TEN,
            max_discounted_units: None,
            applies_to_shipping: false,
            free_shipping_methods: Vec::new(),
            conditions: RuleConditions {
                include_category_ids: vec![accessories],
                ..RuleConditions::default()
            },
            customer_group_ids,
            uses_per_customer: None,
            uses_per_guest_email: None,
            single_coupon_code: Some(DEMO_COUPON_CODE.to_owned()),
            single_coupon_usage_limit: None,
            expected_updated_at: None,
            publication_token: None,
        },
        &[],
    )
    .await?;
    Ok(starts_at)
}

/// Save the home page. `media` holds the uploaded site photos, by photo kind.
pub(super) async fn write_home(
    pool: &PgPool,
    baseline: &SeedSummary,
    media: &BTreeMap<String, (Uuid, String)>,
) -> Result<(), GelyanError> {
    let id = |kind: &str| media.get(kind).map(|(id, _)| *id);
    let alt = |kind: &str| {
        media
            .get(kind)
            .map_or_else(String::new, |(_, alt)| alt.clone())
    };
    let link = |label: &str, path: &str| HomeLink {
        label: label.to_owned(),
        path: path.to_owned(),
    };
    save_home_content(
        pool,
        baseline.store_id,
        SaveHomeContentInput {
            keep_sharing: false,
            expected_revision: 0,
            layout_key: "campaign".to_owned(),
            sections: HomeSections {
                campaign: HomeCampaign {
                    enabled: true,
                    wide_media_id: id("accueil-campagne"),
                    mobile_media_id: id("accueil-campagne-mobile"),
                    alt: alt("accueil-campagne"),
                    overline: "N° 01 — Nord · Automne-hiver".to_owned(),
                    title: "Taillé pour le froid".to_owned(),
                    text: "Laine bouillie, loden, cuir de bœuf. Des pièces épaisses, cousues pour durer dix hivers.".to_owned(),
                    links: vec![
                        link("Voir la collection", "/c/homme"),
                        link("Notre histoire", "/notre-histoire"),
                    ],
                },
                departments: HomeDepartments { enabled: true },
                new_products: HomeNewProducts {
                    enabled: true,
                    title: "Nouveautés".to_owned(),
                    count: 8,
                },
                editorial: HomeEditorial {
                    enabled: true,
                    media_id: id("bandeau-atelier"),
                    alt: alt("bandeau-atelier"),
                    title: "Réparer plutôt que remplacer".to_owned(),
                    text: "Une heure en ligne pour apprendre à entretenir la laine et le cuir.".to_owned(),
                    link: Some(link(
                        "Voir l’atelier",
                        "/p/atelier-en-ligne-stell-entretenir-la-laine-et-le-cuir",
                    )),
                },
                sharing: HomeSharing {
                    media_id: id("partage"),
                },
            },
        },
    )
    .await?;
    Ok(())
}

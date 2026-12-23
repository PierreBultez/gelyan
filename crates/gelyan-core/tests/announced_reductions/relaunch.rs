//! One answer to "is this campaign in force now?" for the class, the publication preview and its
//! token (sixth review of PR #76, P14I-088, P14I-090 and P14I-091), and a threshold judged store by
//! store (P14I-089). A used-up campaign put off is no scheduled one (seventh review, P14I-092), and a
//! scheduled campaign launches with the class of that day (P14I-093).
//!
//! The regional rates below only tell the branches of the calculation apart: they are not legal
//! rates.

use std::collections::BTreeSet;

use gelyan_core::promotions::{
    CouponFormat, CouponMode, GenerateCouponsInput, PublicationPreview, RuleActionType,
    UpsertSalesRuleInput, enqueue_coupon_batch, preview_coupon_batch_publication,
    preview_sales_rule_publication, run_coupon_batch_generation,
};
use gelyan_types::GelyanError;
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{Shop, dec, merchandise};

async fn preview(
    shop: &Shop,
    rule: Option<Uuid>,
    draft: &UpsertSalesRuleInput,
) -> PublicationPreview {
    preview_sales_rule_publication(&shop.app, rule, draft, &shop.carriers)
        .await
        .expect("preview")
}

fn is_unconfirmed(err: &GelyanError) -> bool {
    matches!(err, GelyanError::Conflict { code, .. } if code == "sales_rule_publication_changed")
}

/// One use of `code` on one `product`, ordered; paid when `paid`.
async fn use_code(shop: &Shop, product: Uuid, code: &str, paid: bool) -> Uuid {
    let basket = shop.basket(&[(product, 1)], Some(code)).await;
    let basket = shop.ship(&basket).await;
    let order = shop.place(&shop.checkout(&basket)).await.expect("order");
    if paid {
        let transfer = gelyan_core::orders::ConfirmBankTransferInput {
            received_amount: order.grand_total,
            bank_reference: None,
            received_at: None,
            comment: None,
            admin_id: None,
        };
        gelyan_core::orders::confirm_bank_transfer(&shop.app, order.order_id, &transfer)
            .await
            .expect("paid");
    }
    shop.project().await;
    order.order_id
}

/// Total of an accepted order of two `product`.
async fn pair(shop: &Shop, product: Uuid, code: &str) -> Decimal {
    let basket = shop.basket(&[(product, 2)], Some(code)).await;
    let basket = shop.ship(&basket).await;
    let placed = shop.place(&shop.checkout(&basket)).await.expect("order");
    placed.grand_total.amount
}

async fn class(shop: &Shop, rule: Uuid) -> String {
    sqlx::query_scalar("SELECT offer_class FROM sales_rules WHERE id = $1")
        .bind(rule)
        .fetch_one(&shop.owner)
        .await
        .expect("class")
}

async fn times_launched(shop: &Shop, rule: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT count(DISTINCT launched_at) FROM cart_offer_launches WHERE rule_id = $1",
    )
    .bind(rule)
    .fetch_one(&shop.owner)
    .await
    .expect("launches")
}

/// Day 32: PULL at 100 € with a low of 50 € on days 20 to 22, GANTS at 300 €.
async fn shop_with_gloves(owner: PgPool) -> (Shop, Uuid, Uuid) {
    let shop = Shop::open(owner).await;
    let pull = shop.product("PULL", "100").await;
    let gloves = shop.product("GANTS", "300").await;
    shop.at_day(20).await;
    shop.price(pull, "50").await;
    shop.at_day(22).await;
    shop.price(pull, "100").await;
    shop.at_day(32).await;
    shop.project().await;
    (shop, pull, gloves)
}

/// -20 % from 150 € outside sales, on days 32 to 60: GANTS alone reaches it until its sale.
fn threshold(shop: &Shop, code: Option<&str>, uses: Option<i32>) -> UpsertSalesRuleInput {
    let mut draft = shop.draft("Seuil", 10, code, RuleActionType::Percent, "20");
    draft.valid_from = shop.day(32);
    draft.valid_to = Some(shop.day(60));
    draft.single_coupon_usage_limit = uses;
    draft.conditions.min_subtotal = Some(dec("150"));
    draft.conditions.exclude_on_sale = true;
    draft
}

/// One code that can be used once.
fn one_code(token: Option<String>) -> GenerateCouponsInput {
    GenerateCouponsInput {
        quantity: 1,
        code_length: None,
        format: CouponFormat::Alphanumeric,
        prefix: None,
        suffix: None,
        dash_every: None,
        usage_limit: Some(1),
        publication_token: token,
    }
}

async fn batch(shop: &Shop, rule: Uuid, token: Option<String>) -> Result<String, GelyanError> {
    let batch = enqueue_coupon_batch(&shop.app, rule, &one_code(token)).await?;
    run_coupon_batch_generation(&shop.app, batch.id)
        .await
        .expect("generated");
    shop.project().await;
    Ok(
        sqlx::query_scalar("SELECT code_normalized FROM sales_rule_coupons WHERE batch_id = $1")
            .bind(batch.id)
            .fetch_one(&shop.owner)
            .await
            .expect("code"),
    )
}

/// P14I-088: the only use of SEUIL20 is paid on day 33, GANTS goes on sale on day 34, and the limit
/// is raised on day 36. No single unit reaches 150 € any more: 165 € for two PULL, never 85 €.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_used_up_campaign_is_judged_again(owner: PgPool) {
    let (shop, pull, gloves) = shop_with_gloves(owner).await;
    let mut code = threshold(&shop, Some("SEUIL20"), Some(1));
    let rule = shop.create(&code).await.id;
    assert_eq!(class(&shop, rule).await, "announced");
    shop.project().await;
    shop.at_day(33).await;
    use_code(&shop, gloves, "SEUIL20", true).await;
    shop.sale(gloves, "200", 34, 70).await;
    shop.at_day(36).await;
    shop.project().await;
    code.single_coupon_usage_limit = Some(100);
    let seen = preview(&shop, Some(rule), &code).await;
    assert_eq!(seen.classification.as_str(), "conditional");
    code.publication_token = Some(seen.confirmation_token);
    shop.update(rule, &code).await;
    assert_eq!(class(&shop, rule).await, "conditional");
    shop.at_day(37).await;
    shop.project().await;
    assert_eq!(pair(&shop, pull, "SEUIL20").await, dec("165"));
}

/// P14I-088, controls: the limit raised while a use is left, or while the last one is only reserved,
/// then given back. The campaign goes on with its class and the 50 € it froze.
#[sqlx::test(migrations = "./migrations")]
async fn a16_a_campaign_with_a_use_left_or_reserved_goes_on(owner: PgPool) {
    let (shop, pull, gloves) = shop_with_gloves(owner).await;
    let mut code = threshold(&shop, Some("SEUIL20"), Some(2));
    let rule = shop.create(&code).await.id;
    shop.project().await;
    shop.at_day(33).await;
    use_code(&shop, gloves, "SEUIL20", true).await;
    let reserved = use_code(&shop, gloves, "SEUIL20", false).await;
    shop.sale(gloves, "200", 34, 70).await;
    shop.at_day(36).await;
    shop.project().await;
    code.name = "Seuil renommé".to_owned();
    for limit in [2, 100] {
        code.single_coupon_usage_limit = Some(limit);
        let seen = preview(&shop, Some(rule), &code).await;
        assert_eq!(seen.classification.as_str(), "announced", "{limit}");
        assert!(!seen.needs_confirmation, "{limit}");
    }
    gelyan_core::orders::cancel_order(&shop.app, reserved, None, None)
        .await
        .expect("cancelled");
    shop.project().await;
    shop.update(rule, &code).await;
    shop.project().await;
    assert_eq!(class(&shop, rule).await, "announced");
    assert_eq!(shop.references(rule, pull).await, vec![dec("50")]);
    assert_eq!(times_launched(&shop, rule).await, 1);
}

/// P14I-088, P14I-090: a public campaign with generated codes. Its first batch starts it, a second
/// one while a code is left changes nothing, and the one that follows the last use is judged again.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_new_batch_is_judged_like_a_new_campaign(owner: PgPool) {
    let (shop, pull, gloves) = shop_with_gloves(owner).await;
    let mut code = threshold(&shop, None, None);
    code.coupon_mode = CouponMode::Generated;
    let rule = shop.create(&code).await.id;
    let first = preview_coupon_batch_publication(&shop.app, rule)
        .await
        .expect("preview");
    assert!(
        first.needs_confirmation,
        "the first codes start the campaign"
    );
    let one = batch(&shop, rule, Some(first.confirmation_token))
        .await
        .expect("batch");
    let more = preview_coupon_batch_publication(&shop.app, rule)
        .await
        .expect("preview");
    assert_eq!(
        (more.classification.as_str(), more.needs_confirmation),
        ("announced", false)
    );
    let two = batch(&shop, rule, Some(more.confirmation_token))
        .await
        .expect("batch");
    assert_eq!(times_launched(&shop, rule).await, 1);
    shop.at_day(33).await;
    use_code(&shop, gloves, &one, true).await;
    use_code(&shop, gloves, &two, true).await;
    shop.sale(gloves, "200", 34, 70).await;
    shop.at_day(36).await;
    shop.project().await;
    let three = batch(&shop, rule, None).await.expect("batch");
    assert_eq!(class(&shop, rule).await, "conditional");
    shop.at_day(37).await;
    shop.project().await;
    assert_eq!(pair(&shop, pull, &three).await, dec("165"));
}

/// P14I-090: -20 % without a threshold. After the last use, new codes launch again from 80 €: the
/// merchant confirms it, by the limit or by a batch. A name alone starts nothing.
async fn used_up(owner: PgPool, generated: bool) {
    let shop = Shop::open(owner).await;
    let pull = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let single = (!generated).then_some("PULL20");
    let mut code = shop.draft("Pull", 10, single, RuleActionType::Percent, "20");
    code.single_coupon_usage_limit = single.map(|_| 1);
    if generated {
        code.coupon_mode = CouponMode::Generated;
    }
    let rule = shop.create(&code).await.id;
    let first = if generated {
        batch(&shop, rule, None).await.expect("batch")
    } else {
        shop.project().await;
        "PULL20".to_owned()
    };
    // Before the last use, a higher limit is the same campaign.
    if !generated {
        let mut higher = code.clone();
        higher.single_coupon_usage_limit = Some(5);
        assert!(!preview(&shop, Some(rule), &higher).await.needs_confirmation);
    }
    shop.at_day(33).await;
    use_code(&shop, pull, &first, true).await;
    shop.at_day(36).await;
    shop.project().await;
    let mut renamed = code.clone();
    renamed.name = "Pull d’hiver".to_owned();
    assert!(
        !preview(&shop, Some(rule), &renamed)
            .await
            .needs_confirmation
    );

    let stale = Some("0".repeat(64));
    let again = if generated {
        let seen = preview_coupon_batch_publication(&shop.app, rule)
            .await
            .expect("preview");
        assert!(seen.needs_confirmation);
        assert_eq!((seen.new_count, seen.scope.verified_count), (1, Some(1)));
        let refused = batch(&shop, rule, stale).await.expect_err("not confirmed");
        assert!(is_unconfirmed(&refused), "{refused:?}");
        batch(&shop, rule, Some(seen.confirmation_token))
            .await
            .expect("batch")
    } else {
        code.single_coupon_usage_limit = Some(100);
        let seen = preview(&shop, Some(rule), &code).await;
        assert!(seen.needs_confirmation);
        assert_eq!((seen.new_count, seen.scope.verified_count), (1, Some(1)));
        let current = gelyan_core::promotions::get_sales_rule(&shop.app, rule)
            .await
            .expect("rule");
        code.expected_updated_at = Some(current.updated_at);
        code.publication_token = stale;
        let refused =
            gelyan_core::promotions::update_sales_rule(&shop.app, rule, &code, &shop.carriers)
                .await
                .expect_err("not confirmed");
        assert!(is_unconfirmed(&refused), "{refused:?}");
        code.publication_token = Some(seen.confirmation_token);
        shop.update(rule, &code).await;
        shop.project().await;
        first
    };
    assert_eq!(
        shop.references(rule, pull).await,
        vec![dec("100"), dec("80")]
    );
    assert_eq!(shop.pays(pull, Some(&again)).await, dec("64"));
}

#[sqlx::test(migrations = "./migrations")]
async fn a28_a_higher_limit_after_the_last_use_needs_a_confirmation(owner: PgPool) {
    used_up(owner, false).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn a28_a_batch_after_the_last_use_needs_a_confirmation(owner: PgPool) {
    used_up(owner, true).await;
}

/// A progressive reduction whose new codes would no longer make it announced has no steps to
/// follow: the batch is refused before any job is queued.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_progressive_campaign_that_became_conditional_takes_no_codes(owner: PgPool) {
    use gelyan_core::promotions::ProgressiveStepInput;
    let (shop, _, gloves) = shop_with_gloves(owner).await;
    let mut code = threshold(&shop, None, None);
    code.coupon_mode = CouponMode::Generated;
    code.progressive_steps = [(32, 50, "20"), (50, 60, "30")]
        .map(|(from, to, value)| ProgressiveStepInput {
            starts_at: shop.day(from),
            ends_at: shop.day(to),
            action_value: dec(value),
        })
        .to_vec();
    let rule = shop.create(&code).await.id;
    shop.sale(gloves, "200", 34, 70).await;
    shop.at_day(36).await;
    shop.project().await;
    let refused = batch(&shop, rule, None)
        .await
        .expect_err("no step to follow");
    assert!(
        matches!(&refused, GelyanError::Validation { fields, .. }
            if fields.contains_key("progressive_steps")),
        "{refused:?}"
    );
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM sales_rule_coupon_batches")
        .fetch_one(&shop.owner)
        .await
        .expect("batches");
    assert_eq!(queued, 0);
}

/// P14I-091: PULL20 is confirmed on day 32 for day 40, then brought forward to day 33, while the
/// 50 € of days 8 and 9 are still in the window. A name or another later date starts nothing.
#[sqlx::test(migrations = "./migrations")]
async fn a28_a_start_brought_forward_needs_a_confirmation(owner: PgPool) {
    let shop = Shop::open_with_shipping(owner, dec("0")).await;
    let pull = shop.product("PULL", "100").await;
    shop.at_day(8).await;
    shop.price(pull, "50").await;
    shop.at_day(9).await;
    shop.price(pull, "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut code = shop.draft("PULL20", 10, Some("PULL20"), RuleActionType::Percent, "20");
    code.valid_from = shop.day(40);
    code.valid_to = Some(shop.day(60));
    let rule = shop.create(&code).await.id;
    shop.at_day(33).await;
    shop.project().await;
    let mut waiting = code.clone();
    waiting.name = "Pull d’hiver".to_owned();
    assert!(
        !preview(&shop, Some(rule), &waiting)
            .await
            .needs_confirmation
    );
    waiting.valid_from = shop.day(41);
    assert!(
        !preview(&shop, Some(rule), &waiting)
            .await
            .needs_confirmation
    );

    code.valid_from = shop.day(33);
    let seen = preview(&shop, Some(rule), &code).await;
    assert!(seen.needs_confirmation);
    assert_eq!(seen.scope.verified_count, Some(1));
    let current = gelyan_core::promotions::get_sales_rule(&shop.app, rule)
        .await
        .expect("rule");
    code.expected_updated_at = Some(current.updated_at);
    code.publication_token = Some("0".repeat(64));
    let refused =
        gelyan_core::promotions::update_sales_rule(&shop.app, rule, &code, &shop.carriers)
            .await
            .expect_err("not confirmed");
    assert!(is_unconfirmed(&refused), "{refused:?}");
    code.publication_token = Some(seen.confirmation_token);
    shop.update(rule, &code).await;
    shop.project().await;
    assert_eq!(shop.references(rule, pull).await, vec![dec("50")]);
}

/// P14I-091: launched on day 32, put off on day 36 until day 40, and taken up again on day 37. Both
/// writes need a confirmation.
#[sqlx::test(migrations = "./migrations")]
async fn a28_a_campaign_put_off_then_taken_up_is_confirmed_twice(owner: PgPool) {
    let shop = Shop::open_with_shipping(owner, dec("0")).await;
    let pull = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut code = shop.draft("PULL20", 10, Some("PULL20"), RuleActionType::Percent, "20");
    code.valid_from = shop.day(32);
    let rule = shop.create(&code).await.id;
    shop.project().await;
    for (day, from) in [(36, 40), (37, 32)] {
        shop.at_day(day).await;
        code.valid_from = shop.day(from);
        let seen = preview(&shop, Some(rule), &code).await;
        assert!(seen.needs_confirmation, "day {day}");
        code.publication_token = Some(seen.confirmation_token);
        shop.update(rule, &code).await;
        shop.project().await;
    }
    assert_eq!(
        shop.references(rule, pull).await,
        vec![dec("100"), dec("80")]
    );
}

/// Refuses `draft` with a token nobody was shown, then writes it with the one of its preview.
async fn confirm(shop: &Shop, rule: Uuid, draft: &mut UpsertSalesRuleInput) {
    let seen = preview(shop, Some(rule), draft).await;
    assert!(seen.needs_confirmation);
    assert_eq!(seen.new_count, 1);
    let current = gelyan_core::promotions::get_sales_rule(&shop.app, rule)
        .await
        .expect("rule");
    draft.expected_updated_at = Some(current.updated_at);
    draft.publication_token = Some("0".repeat(64));
    let refused =
        gelyan_core::promotions::update_sales_rule(&shop.app, rule, draft, &shop.carriers)
            .await
            .expect_err("not confirmed");
    assert!(is_unconfirmed(&refused), "{refused:?}");
    draft.publication_token = Some(seen.confirmation_token);
    shop.update(rule, draft).await;
    shop.project().await;
}

/// P14I-092: PULL20 is used up on day 33. On day 36 its start is put off to day 38, and it gets new
/// codes: in the same write, or by a batch afterwards. The second launch is confirmed either way.
/// Put off without a code, or saved again once confirmed, it starts nothing more.
async fn used_up_then_put_off(owner: PgPool, generated: bool) {
    let shop = Shop::open(owner).await;
    let pull = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let single = (!generated).then_some("PULL20");
    let mut code = shop.draft("Pull", 10, single, RuleActionType::Percent, "20");
    code.single_coupon_usage_limit = single.map(|_| 1);
    if generated {
        code.coupon_mode = CouponMode::Generated;
    }
    let rule = shop.create(&code).await.id;
    let first = if generated {
        batch(&shop, rule, None).await.expect("batch")
    } else {
        shop.project().await;
        "PULL20".to_owned()
    };
    shop.at_day(33).await;
    use_code(&shop, pull, &first, true).await;
    shop.at_day(36).await;
    shop.project().await;

    code.valid_from = shop.day(38);
    assert!(!preview(&shop, Some(rule), &code).await.needs_confirmation);
    let again = if generated {
        shop.update(rule, &code).await;
        shop.project().await;
        let seen = preview_coupon_batch_publication(&shop.app, rule)
            .await
            .expect("preview");
        assert!(seen.needs_confirmation);
        assert_eq!(seen.new_count, 1);
        let refused = batch(&shop, rule, Some("0".repeat(64)))
            .await
            .expect_err("not confirmed");
        assert!(is_unconfirmed(&refused), "{refused:?}");
        let again = batch(&shop, rule, Some(seen.confirmation_token))
            .await
            .expect("batch");
        let more = preview_coupon_batch_publication(&shop.app, rule)
            .await
            .expect("preview");
        assert!(!more.needs_confirmation, "confirmed, waiting for its date");
        again
    } else {
        // The start alone first, then the limit: the same launch, asked for once.
        shop.update(rule, &code).await;
        shop.project().await;
        code.single_coupon_usage_limit = Some(100);
        confirm(&shop, rule, &mut code).await;
        first
    };
    let mut waiting = code.clone();
    waiting.name = "Pull d’hiver".to_owned();
    waiting.valid_from = shop.day(39);
    assert!(
        !preview(&shop, Some(rule), &waiting)
            .await
            .needs_confirmation
    );
    shop.at_day(40).await;
    shop.project().await;
    assert_eq!(
        shop.references(rule, pull).await,
        vec![dec("100"), dec("80")]
    );
    assert_eq!(shop.pays(pull, Some(&again)).await, dec("64"));
}

#[sqlx::test(migrations = "./migrations")]
async fn a28_a_used_up_code_put_off_needs_a_confirmation(owner: PgPool) {
    used_up_then_put_off(owner, false).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn a28_a_batch_for_a_used_up_campaign_put_off_needs_a_confirmation(owner: PgPool) {
    used_up_then_put_off(owner, true).await;
}

/// P14I-092: the limit and the start in one write. A projector that has not recorded the first
/// launch changes nothing.
#[sqlx::test(migrations = "./migrations")]
async fn a28_a_higher_limit_with_a_later_start_needs_a_confirmation(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let pull = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut code = shop.draft("Pull", 10, Some("PULL20"), RuleActionType::Percent, "20");
    code.single_coupon_usage_limit = Some(1);
    let rule = shop.create(&code).await.id;
    shop.project().await;
    shop.at_day(33).await;
    use_code(&shop, pull, "PULL20", true).await;
    shop.at_day(36).await;
    code.single_coupon_usage_limit = Some(100);
    code.valid_from = shop.day(37);
    confirm(&shop, rule, &mut code).await;
}

/// P14I-092, control: a campaign that never started, with or without codes, waits for its date.
#[sqlx::test(migrations = "./migrations")]
async fn a28_the_codes_of_a_campaign_to_come_need_no_confirmation(owner: PgPool) {
    let shop = Shop::open(owner).await;
    shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut code = shop.draft("Pull", 10, None, RuleActionType::Percent, "20");
    code.coupon_mode = CouponMode::Generated;
    code.valid_from = shop.day(40);
    let rule = shop.create(&code).await.id;
    shop.at_day(33).await;
    for _ in 0..2 {
        let seen = preview_coupon_batch_publication(&shop.app, rule)
            .await
            .expect("preview");
        assert!(!seen.needs_confirmation);
        batch(&shop, rule, Some(seen.confirmation_token))
            .await
            .expect("batch");
    }
    code.name = "Pull d’hiver".to_owned();
    code.valid_from = shop.day(41);
    assert!(!preview(&shop, Some(rule), &code).await.needs_confirmation);
}

/// P14I-094: the history restarts on day 36, after the last use. A higher limit or a new batch would
/// launch without 30 days of prices: refused with the first possible date, like another campaign.
#[sqlx::test(migrations = "./migrations")]
async fn a13_a_relaunch_needs_the_history_of_any_start(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let pull = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut code = shop.draft("Pull", 10, Some("PULL20"), RuleActionType::Percent, "20");
    code.single_coupon_usage_limit = Some(1);
    let single = shop.create(&code).await.id;
    let mut lot = shop.draft("Lot", 20, None, RuleActionType::Percent, "20");
    lot.coupon_mode = CouponMode::Generated;
    let generated = shop.create(&lot).await.id;
    // Queued without a token, like a script: written once the history restarted, it fails.
    let input = one_code(None);
    let queued = enqueue_coupon_batch(&shop.app, generated, &input)
        .await
        .expect("queued");
    shop.project().await;
    shop.at_day(33).await;
    use_code(&shop, pull, "PULL20", true).await;
    shop.at_day(36).await;
    shop.sql(&format!(
        "BEGIN; SELECT cart_offer_restart_coverage('{}'); COMMIT;",
        shop.channel
    ))
    .await;
    shop.project().await;

    let refusals = |err: GelyanError| match err {
        GelyanError::Validation { fields, .. } => fields["valid_from"].concat(),
        other => panic!("{other:?}"),
    };
    run_coupon_batch_generation(&shop.app, queued.id)
        .await
        .expect("no retry");
    let failed = gelyan_core::promotions::get_coupon_batch(&shop.app, generated, queued.id)
        .await
        .expect("batch");
    assert_eq!(
        (failed.status.as_str(), failed.generated_qty),
        ("failed", 0)
    );
    assert!(
        failed
            .error_message
            .is_some_and(|m| m.starts_with("Historique incomplet"))
    );
    let refused = refusals(batch(&shop, generated, None).await.expect_err("no history"));
    assert!(
        refused.contains("Choisissez un début à partir du"),
        "{refused}"
    );

    let current = gelyan_core::promotions::get_sales_rule(&shop.app, single)
        .await
        .expect("rule");
    code.expected_updated_at = Some(current.updated_at);
    code.name = "Pull d’hiver".to_owned();
    let renamed =
        gelyan_core::promotions::update_sales_rule(&shop.app, single, &code, &shop.carriers)
            .await
            .expect("a name starts nothing");
    code.expected_updated_at = Some(renamed.updated_at);
    code.single_coupon_usage_limit = Some(100);
    let refused = refusals(
        gelyan_core::promotions::update_sales_rule(&shop.app, single, &code, &shop.carriers)
            .await
            .expect_err("no history"),
    );
    assert!(
        refused.contains("Choisissez un début à partir du"),
        "{refused}"
    );

    shop.at_day(68).await;
    shop.project().await;
    shop.update(single, &code).await;
    shop.project().await;
    assert_eq!(times_launched(&shop, single).await, 2);
}

/// P14I-095: a second batch is queued while a code is left, so nothing is confirmed, and written
/// after the last use. It fails instead of launching. One written while the last use is reserved, or
/// queued by a client that never confirms, goes on.
#[sqlx::test(migrations = "./migrations")]
async fn a28_a_batch_written_after_the_last_use_launches_nothing(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let pull = shop.product("PULL", "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut code = shop.draft("Pull", 10, None, RuleActionType::Percent, "20");
    code.coupon_mode = CouponMode::Generated;
    let rule = shop.create(&code).await.id;
    let seen = preview_coupon_batch_publication(&shop.app, rule)
        .await
        .expect("preview");
    let first = batch(&shop, rule, Some(seen.confirmation_token))
        .await
        .expect("batch");
    let mut queued = Vec::new();
    for token in [Some(()), Some(()), None] {
        let seen = preview_coupon_batch_publication(&shop.app, rule)
            .await
            .expect("preview");
        assert!(!seen.needs_confirmation);
        let input = one_code(token.map(|()| seen.confirmation_token));
        let queue = enqueue_coupon_batch(&shop.app, rule, &input);
        queued.push(queue.await.expect("queued").id);
    }
    let write = async |id: Uuid| {
        run_coupon_batch_generation(&shop.app, id)
            .await
            .expect("written or failed");
        shop.project().await;
        let written = gelyan_core::promotions::get_coupon_batch(&shop.app, rule, id)
            .await
            .expect("batch");
        (written.status.as_str(), written.generated_qty)
    };
    shop.at_day(33).await;
    use_code(&shop, pull, &first, false).await;
    assert_eq!(write(queued[0]).await, ("completed", 1), "reserved");
    sqlx::query("DELETE FROM sales_rule_coupons WHERE batch_id = $1")
        .bind(queued[0])
        .execute(&shop.owner)
        .await
        .expect("removed");
    shop.sql(
        "UPDATE sales_rule_usages SET status = 'consumed'
         WHERE status = 'reserved'",
    )
    .await;
    shop.project().await;
    assert_eq!(write(queued[1]).await, ("failed", 0));
    assert_eq!(times_launched(&shop, rule).await, 1);
    assert_eq!(write(queued[2]).await, ("completed", 1), "no token");
}

async fn state(shop: &Shop, rule: Uuid) -> (bool, String, Option<String>) {
    sqlx::query_as("SELECT is_active, offer_class, review_reason FROM sales_rules WHERE id = $1")
        .bind(rule)
        .fetch_one(&shop.owner)
        .await
        .expect("rule")
}

/// P14I-093: confirmed on day 32 for day 40, when GANTS reaches 150 € alone. A sale recorded before
/// the start takes that away: the campaign launches as conditional, 165 € for two PULL, never 85 €.
async fn judged_at_its_launch(owner: PgPool, generated: bool) {
    let (shop, pull, gloves) = shop_with_gloves(owner).await;
    let mut code = threshold(&shop, (!generated).then_some("SEUIL20"), None);
    code.valid_from = shop.day(40);
    if generated {
        code.coupon_mode = CouponMode::Generated;
    }
    let rule = shop.create(&code).await.id;
    assert_eq!(class(&shop, rule).await, "announced");
    shop.sale(gloves, "200", 34, 70).await;
    assert_eq!(state(&shop, rule).await, (true, "conditional".into(), None));
    shop.at_day(35).await;
    shop.project().await;
    let used = if generated {
        let seen = preview_coupon_batch_publication(&shop.app, rule)
            .await
            .expect("preview");
        assert_eq!(seen.classification.as_str(), "conditional");
        batch(&shop, rule, Some(seen.confirmation_token))
            .await
            .expect("batch")
    } else {
        "SEUIL20".to_owned()
    };
    shop.at_day(41).await;
    shop.project().await;
    assert_eq!(class(&shop, rule).await, "conditional");
    assert_eq!(times_launched(&shop, rule).await, 0);
    assert_eq!(pair(&shop, pull, &used).await, dec("165"));
}

#[sqlx::test(migrations = "./migrations")]
async fn a21_a_scheduled_code_is_judged_at_its_launch(owner: PgPool) {
    judged_at_its_launch(owner, false).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn a21_scheduled_generated_codes_are_judged_at_their_launch(owner: PgPool) {
    judged_at_its_launch(owner, true).await;
}

/// P14I-093, controls: a sale over before the start changes nothing, nor does one recorded after it.
/// GANTS leaving the shop counts like its sale.
#[sqlx::test(migrations = "./migrations")]
async fn a21_only_what_holds_at_the_launch_counts(owner: PgPool) {
    let (shop, pull, gloves) = shop_with_gloves(owner).await;
    let mut code = threshold(&shop, Some("SEUIL20"), None);
    code.valid_from = shop.day(40);
    let rule = shop.create(&code).await.id;
    let mut other = threshold(&shop, Some("AUTRE20"), None);
    other.valid_from = shop.day(50);
    other.priority = 20;
    let later = shop.create(&other).await.id;
    shop.sale(gloves, "200", 34, 39).await;
    assert_eq!(class(&shop, rule).await, "announced");
    shop.at_day(41).await;
    shop.project().await;
    assert_eq!(times_launched(&shop, rule).await, 1);
    shop.sql(&format!(
        "DELETE FROM product_channels WHERE product_id = '{gloves}'"
    ))
    .await;
    shop.project().await;
    assert_eq!(state(&shop, rule).await, (true, "announced".into(), None));
    assert_eq!(
        state(&shop, later).await,
        (true, "conditional".into(), None)
    );
    assert_eq!(shop.references(rule, pull).await, vec![dec("50")]);
}

/// P14I-093: a progressive reduction has no steps without its announcement. The price is recorded
/// and the campaign waits for a review. So does one that would become announced again.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_scheduled_campaign_nobody_confirmed_waits_for_a_review(owner: PgPool) {
    use gelyan_core::promotions::ProgressiveStepInput;
    let (shop, _, gloves) = shop_with_gloves(owner).await;
    let mut plain = threshold(&shop, Some("SEUIL20"), None);
    plain.valid_from = shop.day(40);
    let plain = shop.create(&plain).await.id;
    let mut stepped = threshold(&shop, Some("PALIER20"), None);
    stepped.valid_from = shop.day(40);
    stepped.priority = 20;
    stepped.progressive_steps = [(40, 50, "20"), (50, 60, "30")]
        .map(|(from, to, value)| ProgressiveStepInput {
            starts_at: shop.day(from),
            ends_at: shop.day(to),
            action_value: dec(value),
        })
        .to_vec();
    let stepped = shop.create(&stepped).await.id;
    let review = Some("ambiguous_threshold".to_owned());
    shop.price(gloves, "120").await;
    assert_eq!(
        state(&shop, plain).await,
        (true, "conditional".into(), None)
    );
    assert_eq!(
        state(&shop, stepped).await,
        (false, "conditional".into(), review.clone())
    );
    shop.price(gloves, "300").await;
    assert_eq!(
        state(&shop, plain).await,
        (false, "announced".into(), review)
    );
}

/// A second active store. `product` becomes a variant whose parent is translated in the first store,
/// and in the second one too when `both`: a cart there finds it only then.
async fn second_store(shop: &Shop, product: Uuid, both: bool) -> (Uuid, Uuid) {
    let first: Uuid = sqlx::query_scalar("SELECT id FROM stores WHERE channel_id = $1")
        .bind(shop.channel)
        .fetch_one(&shop.owner)
        .await
        .expect("store");
    let (second, parent, channel) = (Uuid::now_v7(), Uuid::now_v7(), shop.channel);
    let sold_in = if both { "('A'), ('B')" } else { "('A')" };
    shop.sql(&format!(
        "BEGIN;
         SELECT cart_offer_take_guard(NULL);
         INSERT INTO stores (id, channel_id, code, name, locale, base_url, is_active, is_default)
         SELECT '{second}', channel_id, 'second', 'Seconde boutique', locale, base_url, TRUE, FALSE
         FROM stores WHERE id = '{first}';
         INSERT INTO products (id, sku, product_type, attribute_set_id, status, tax_class_id, attributes)
         SELECT '{parent}', 'PARENT', 'configurable', attribute_set_id, 'active', tax_class_id, '{{}}'
         FROM products WHERE id = '{product}';
         INSERT INTO product_translations (product_id, store_id, name, slug, short_description)
         SELECT '{parent}', CASE place WHEN 'A' THEN '{first}'::uuid ELSE '{second}'::uuid END,
                'Parent', 'parent-' || lower(place), ''
         FROM (VALUES {sold_in}) AS sold (place);
         INSERT INTO product_channels (product_id, channel_id) VALUES ('{parent}', '{channel}');
         UPDATE products SET parent_id = '{parent}', visibility = 'not_visible',
                variant_combination_key = 'taille=m'
         WHERE id = '{product}';
         COMMIT;"
    ))
    .await;
    (first, second)
}

/// SQL that records a retail rate since 2020.
fn rate(country: &str, postcode: &str, value: u64, priority: u64) -> String {
    format!(
        "INSERT INTO tax_rules (product_tax_class_id, customer_tax_class_id, country_code,
             region_code, postcode_pattern, rate, name, priority, valid_period)
         SELECT p.id, c.id, '{country}', '', '{postcode}', {value}, 'Tirage', {priority},
                tstzrange('2020-01-01T00:00:00Z'::timestamptz, NULL, '[)')
         FROM tax_classes p, tax_classes c
         WHERE p.code = 'product_standard' AND c.code = 'customer_retail';"
    )
}

fn store_settings(store: Uuid, net: bool, oss: bool) -> String {
    let policy = if net { "fixed_net" } else { "fixed_gross" };
    format!(
        "INSERT INTO config_values (scope_type, scope_id, module_id, path, value_json)
         VALUES ('store', '{store}', 'core', 'tax.oss_opted_in', '{oss}'),
                ('store', '{store}', 'core', 'tax.eu_cross_border_pricing_policy', '\"{policy}\"');"
    )
}

/// P14I-089: Belgium at 26 %, and a second store that keeps the price before tax. PULL costs 100 €
/// in the first store and 105 € in the second. -20 % from 104 € is announced only if the second
/// sells PULL, and a new setting there touches the offer only then.
#[sqlx::test(migrations = "./migrations")]
async fn a21_a_store_that_does_not_sell_the_product_never_counts(owner: PgPool) {
    let shop = Shop::open_with_shipping(owner, dec("0")).await;
    let pull = shop.product("PULL", "100").await;
    let (first, second) = second_store(&shop, pull, false).await;
    shop.sql(&rate("BE", "", 26, 2)).await;
    shop.sql(&store_settings(first, false, true)).await;
    shop.at_day(20).await;
    shop.price(pull, "50").await;
    shop.at_day(22).await;
    shop.price(pull, "100").await;
    shop.at_day(32).await;
    shop.project().await;
    let mut code = shop.draft("Seuil", 10, Some("SEUIL20"), RuleActionType::Percent, "20");
    code.conditions.destination_countries = vec!["BE".to_owned()];
    code.conditions.min_subtotal = Some(dec("104"));
    let rule = shop.create(&code).await.id;
    let state = async || -> (bool, String) {
        sqlx::query_as("SELECT is_active, offer_class FROM sales_rules WHERE id = $1")
            .bind(rule)
            .fetch_one(&shop.owner)
            .await
            .expect("rule")
    };
    assert_eq!(state().await, (true, "conditional".to_owned()));
    shop.sql(&store_settings(second, true, true)).await;
    assert_eq!(state().await, (true, "conditional".to_owned()));
    shop.project().await;
    let basket = shop
        .basket_to(&[(pull, 2)], Some("SEUIL20"), "BE", "1000")
        .await;
    let basket = shop.ship(&basket).await;
    let placed = shop.place(&shop.checkout(&basket)).await.expect("order");
    assert_eq!(placed.grand_total.amount, dec("160"));

    // Once the second store sells it, one unit reaches the minimum: the offer waits for a review.
    shop.sql(&format!(
        "INSERT INTO product_translations (product_id, store_id, name, slug, short_description)
         SELECT parent_id, '{second}', 'Parent', 'parent-b', '' FROM products WHERE id = '{pull}'"
    ))
    .await;
    assert_eq!(state().await, (false, "announced".to_owned()));
}

/// P14I-089: random settings of two stores and random rates, PULL sold in one store or in both. The
/// history records the lowest price their carts pay, and the class starts at the highest.
async fn two_stores_agree(owner: PgPool, both: bool) {
    let shop = Shop::open_with_shipping(owner, dec("0")).await;
    let pull = shop.product("PULL", "100").await;
    let (first, second) = second_store(&shop, pull, both).await;
    shop.project().await;
    let mut carts = Vec::new();
    for store in [None, Some("second")] {
        let added = gelyan_core::add_cart_item_for_customer(
            &shop.app,
            None,
            store,
            pull,
            Decimal::ONE,
            serde_json::json!({}),
            None,
            &shop.carriers,
            &[],
        )
        .await;
        carts.extend(added.ok().and_then(|added| added.cart_token));
    }
    assert_eq!(carts.len(), if both { 2 } else { 1 });
    let mut state = 77_u64;
    let mut roll = |sides: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) % sides
    };
    let mut compared = 0;
    for round in 0..30 {
        let oss = [roll(4) > 0, roll(4) > 0];
        let mut setup = store_settings(first, roll(2) == 0, oss[0]);
        setup.push_str(&store_settings(second, roll(2) == 0, oss[1]));
        for (country, postcode) in [("FR", "75*"), ("FR", "97*"), ("BE", ""), ("BE", "1*")] {
            if roll(3) > 0 {
                let value = [8, 20, 26][usize::try_from(roll(3)).expect("rate")];
                setup.push_str(&rate(country, postcode, value, roll(3)));
            }
        }
        shop.sql(&format!(
            "BEGIN;
             SELECT cart_offer_take_guard(NULL);
             DELETE FROM tax_rules WHERE name = 'Tirage';
             DELETE FROM config_values WHERE path LIKE 'tax.%';
             {setup}
             COMMIT;"
        ))
        .await;
        shop.project().await;
        for (country, postcodes) in [("FR", ["75011", "69001"]), ("BE", ["1000", "4000"])] {
            // Without the OSS option of a store that sells it, a cart below the yearly threshold
            // says nothing of the rate above it.
            if country == "BE" && !(oss[0] && (oss[1] || !both)) {
                continue;
            }
            let mut paid = BTreeSet::new();
            for cart in &carts {
                for postcode in postcodes {
                    let quoted = gelyan_core::update_cart_destination_with_services(
                        &shop.app,
                        Some(cart),
                        None,
                        country,
                        Some(postcode),
                        &shop.carriers,
                        &[],
                    )
                    .await;
                    paid.extend(quoted.ok().map(|quoted| merchandise(&quoted.cart)));
                }
            }
            let what = format!("round {round}, {country}, {paid:?}: {setup}");
            let (recorded, several): (Option<Decimal>, bool) = sqlx::query_as(
                "SELECT i.unit_amount, (p.state ->> 'several_prices')::boolean
                 FROM cart_offer_market_members m
                 JOIN cart_offer_progress p USING (market_id, customer_group_id)
                 LEFT JOIN cart_offer_intervals i ON i.market_id = m.market_id
                      AND i.customer_group_id = m.customer_group_id
                      AND i.product_id = p.product_id AND upper_inf(i.validity)
                 WHERE m.destination = $1 AND m.customer_group_id = $2 AND p.product_id = $3
                   AND upper_inf(m.valid_during)",
            )
            .bind(country)
            .bind(shop.guest)
            .bind(pull)
            .fetch_one(&shop.owner)
            .await
            .expect("history");
            assert_eq!(recorded, paid.first().copied(), "{what}");
            assert_eq!(several, paid.len() > 1, "{what}");
            let Some(highest) = paid.last() else { continue };
            for (cents, expected) in [(0, "announced"), (1, "conditional")] {
                let mut draft =
                    shop.draft("Seuil", 10, Some("SEUIL"), RuleActionType::Percent, "20");
                draft.conditions.destination_countries = vec![country.to_owned()];
                draft.conditions.min_subtotal = Some(*highest + Decimal::new(cents, 2));
                draft.is_active = false;
                let class = preview(&shop, None, &draft).await.classification;
                assert_eq!(class.as_str(), expected, "{highest}: {what}");
                compared += 1;
            }
        }
    }
    assert!(compared > 80, "{compared}");
}

#[sqlx::test(migrations = "./migrations")]
async fn a21_a_product_of_one_store_agrees_with_its_carts(owner: PgPool) {
    two_stores_agree(owner, false).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn a21_a_product_of_both_stores_agrees_with_its_carts(owner: PgPool) {
    two_stores_agree(owner, true).await;
}

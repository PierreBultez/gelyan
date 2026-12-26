#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Sprint 4 Lot D integration tests on native PostgreSQL 18+:
//! - `gelyan-shipping-standard` Flat Rate, Free Shipping threshold, and EU Table Rates (country/weight/amount)
//! - Cart rate quoting & shipping method selection (`quote_cart_shipping_rates` / `select_cart_shipping_method`)
//! - Shipping VAT integration (20% FR vs 0% G for DOM GP vs 0% E under Art. 293 B)
//! - Threshold drop clearing ineligible `free_shipping` on cart item removal
//! - `place_order_with_services` persisting shipping snapshot onto `orders`.

use std::str::FromStr;
use std::sync::Arc;

use gelyan_core::{
    DEMO_LOOKBOOK_SKU, DEMO_PRODUCT_SKU, PlaceOrderInput, add_cart_item_with_services,
    get_admin_order_detail, install_test_catalog, place_order_with_services,
    quote_cart_shipping_rates, remove_cart_item_with_services, select_cart_shipping_method,
    update_cart_destination_with_services, update_legal_entity_tax_regime,
};
use gelyan_ext::ShippingCarrier;
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_shipping_standard::{
    METHOD_FLAT_RATE, METHOD_FREE_SHIPPING, SHIPPING_STANDARD_CARRIER_CODE, StandardShippingCarrier,
};
use gelyan_types::{Address, VatCategoryCode};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

/// Build a pool where EVERY connection runs `SET ROLE gelyan_app`, so the code under test is
/// exercised with the least-privilege runtime grants (`checkout-and-payment-state-machine.md §8`).
async fn connect_as_gelyan_app(migrator_pool: &PgPool) -> PgPool {
    let connect_options = (*migrator_pool.connect_options()).clone();
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(16)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(connect_options)
        .await
        .expect("failed to build gelyan_app pool")
}

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn address(country_code: &str, postcode: &str) -> Address {
    Address {
        first_name: "Lucas".to_owned(),
        last_name: "Moreau".to_owned(),
        company: None,
        street_line1: "4 avenue Gambetta".to_owned(),
        street_line2: None,
        city: "Lyon".to_owned(),
        region: None,
        postcode: postcode.to_owned(),
        country_code: country_code.to_owned(),
        phone: None,
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn shipping_rates_selection_vat_threshold_drop_and_order_snapshot(migrator_pool: PgPool) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    let report = install_test_catalog(&pool).await.expect("demo install");
    let carriers: Vec<Arc<dyn ShippingCarrier>> =
        vec![Arc::new(StandardShippingCarrier::with_defaults())];
    let payment = BankTransferProvider::demo();

    let hoodie_id: Uuid = sqlx::query_scalar("SELECT id FROM products WHERE sku = $1")
        .bind(DEMO_PRODUCT_SKU)
        .fetch_one(&pool)
        .await
        .expect("hoodie");
    let lookbook_id: Uuid = sqlx::query_scalar("SELECT id FROM products WHERE sku = $1")
        .bind(DEMO_LOOKBOOK_SKU)
        .fetch_one(&pool)
        .await
        .expect("lookbook");

    // 1. Add Lookbook (18.00 EUR < 80.00 free shipping threshold)
    let c1 = add_cart_item_with_services(
        &pool,
        None,
        None,
        lookbook_id,
        Decimal::ONE,
        json!({}),
        &carriers,
        &[],
    )
    .await
    .expect("add lookbook");
    let token = c1.cart_token.expect("token");

    let rates_below = quote_cart_shipping_rates(&pool, &token, &carriers)
        .await
        .expect("quote below threshold");
    assert!(
        rates_below
            .iter()
            .all(|r| r.method_code != METHOD_FREE_SHIPPING),
        "free shipping must not be offered below 80.00 EUR"
    );
    let flat = rates_below
        .iter()
        .find(|r| r.method_code == METHOD_FLAT_RATE)
        .expect("flat_rate offered");
    assert_eq!(flat.amount.amount, dec("6.90"));
    assert_eq!(flat.amount_display, "6,90\u{202F}€");

    // 2. Select Flat Rate (6.90 EUR TTC @ 20% FR VAT -> 5.75 HT + 1.15 VAT) on top of 5.5% Lookbook (18.00 TTC)
    let with_flat = select_cart_shipping_method(
        &pool,
        &token,
        SHIPPING_STANDARD_CARRIER_CODE,
        METHOD_FLAT_RATE,
        &carriers,
        &[],
    )
    .await
    .expect("select flat_rate");
    assert_eq!(
        with_flat.cart.shipping_carrier_code.as_deref(),
        Some(SHIPPING_STANDARD_CARRIER_CODE)
    );
    assert_eq!(
        with_flat.cart.shipping_method_code.as_deref(),
        Some(METHOD_FLAT_RATE)
    );
    assert_eq!(with_flat.cart.shipping_excl_tax.amount, dec("5.75"));
    assert_eq!(with_flat.cart.shipping_incl_tax.amount, dec("6.90"));
    assert_eq!(with_flat.cart.shipping_incl_tax_display, "6,90\u{202F}€");
    assert_eq!(with_flat.cart.grand_total.amount, dec("24.90"));
    // Breakdown has BOTH 20% (for shipping!) and 5.5% (for lookbook)!
    assert_eq!(with_flat.cart.tax_breakdown.len(), 2);
    assert_eq!(with_flat.cart.tax_breakdown[0].rate, "20.0000");
    assert_eq!(with_flat.cart.tax_breakdown[0].taxable_amount, "5.75");
    assert_eq!(with_flat.cart.tax_breakdown[0].vat_amount, "1.15");
    assert_eq!(with_flat.cart.tax_breakdown[1].rate, "5.5000");

    // 3. Switch destination to DOM Guadeloupe (`GP`): the domestic flat rate is restricted to
    //    `FR`/`MC` (`M14`), so the saved selection is cleared instead of shipping to DOM at 6.90.
    let gp_cart = update_cart_destination_with_services(
        &pool,
        Some(&token),
        None,
        "GP",
        Some("97100"),
        &carriers,
        &[],
    )
    .await
    .expect("dest GP");
    assert!(gp_cart.cart.shipping_carrier_code.is_none());
    assert_eq!(gp_cart.cart.shipping_incl_tax.amount, dec("0.00"));
    let gp_rates = quote_cart_shipping_rates(&pool, &token, &carriers)
        .await
        .expect("GP rates");
    assert!(gp_rates.iter().all(|r| r.method_code != METHOD_FLAT_RATE));
    assert!(gp_rates.iter().any(|r| r.method_code == "dom_outremer"));

    // DOM table rate (16.90 EUR TTC) strips 20% FR VAT -> 14.08 EUR @ 0% (G, export Art. 294 CGI).
    let gp_dom = select_cart_shipping_method(
        &pool,
        &token,
        SHIPPING_STANDARD_CARRIER_CODE,
        "dom_outremer",
        &carriers,
        &[],
    )
    .await
    .expect("select dom_outremer");
    assert_eq!(gp_dom.cart.shipping_excl_tax.amount, dec("14.08"));
    assert_eq!(gp_dom.cart.shipping_incl_tax.amount, dec("14.08"));
    assert_eq!(gp_dom.cart.tax_amount.amount, dec("0.00"));
    assert_eq!(
        gp_dom.cart.tax_breakdown[0].vat_category_code,
        VatCategoryCode::G
    );

    // Switch back to FR and add Hoodie (89.90 EUR -> total > 80.00 EUR) -> unlocks Free Shipping!
    let _ = update_cart_destination_with_services(
        &pool,
        Some(&token),
        None,
        "FR",
        Some("69001"),
        &carriers,
        &[],
    )
    .await
    .expect("dest FR");
    let c2 = add_cart_item_with_services(
        &pool,
        Some(&token),
        None,
        hoodie_id,
        Decimal::ONE,
        json!({}),
        &carriers,
        &[],
    )
    .await
    .expect("add hoodie");
    let hoodie_item_id = c2
        .cart
        .items
        .iter()
        .find(|i| i.product_id == hoodie_id)
        .unwrap()
        .id;

    let with_free = select_cart_shipping_method(
        &pool,
        &token,
        SHIPPING_STANDARD_CARRIER_CODE,
        METHOD_FREE_SHIPPING,
        &carriers,
        &[],
    )
    .await
    .expect("select free_shipping");
    assert_eq!(with_free.cart.shipping_incl_tax.amount, dec("0.00"));
    assert_eq!(with_free.cart.grand_total.amount, dec("107.90"));

    // 4. Removing the Hoodie drops cart back to 18.00 EUR < 80.00 EUR -> ineligible `free_shipping`
    //    MUST be cleared automatically!
    let dropped = remove_cart_item_with_services(&pool, &token, hoodie_item_id, &carriers, &[])
        .await
        .expect("remove hoodie");
    assert!(dropped.cart.shipping_carrier_code.is_none());
    assert!(dropped.cart.shipping_method_code.is_none());

    // 5. Re-select `fr_colis_suivi` (5.90 EUR) and place order -> order snapshots carrier/method/description!
    let with_colis = select_cart_shipping_method(
        &pool,
        &token,
        SHIPPING_STANDARD_CARRIER_CODE,
        "fr_colis_suivi",
        &carriers,
        &[],
    )
    .await
    .expect("select fr_colis_suivi");
    assert_eq!(with_colis.cart.shipping_incl_tax.amount, dec("5.90"));
    assert_eq!(with_colis.cart.grand_total.amount, dec("23.90"));

    let fr_addr = address("FR", "69001");
    let placed = place_order_with_services(
        &pool,
        &PlaceOrderInput {
            pricing_revision: None,
            cart_token: token,
            customer_email: "shipping@example.invalid".to_owned(),
            customer_first_name: "Lucas".to_owned(),
            customer_last_name: "Moreau".to_owned(),
            billing_address: fr_addr.clone(),
            shipping_address: Some(fr_addr),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: with_colis.cart.grand_total,
        },
        &payment,
        &carriers,
        None,
        &[],
    )
    .await
    .expect("place order with shipping");

    let detail = get_admin_order_detail(&pool, placed.order_id)
        .await
        .expect("order detail");
    assert_eq!(
        detail.shipping_carrier_code.as_deref(),
        Some(SHIPPING_STANDARD_CARRIER_CODE)
    );
    assert_eq!(
        detail.shipping_method_code.as_deref(),
        Some("fr_colis_suivi")
    );
    assert!(
        detail
            .shipping_description
            .as_deref()
            .is_some_and(|d| d.contains("Colis suivi"))
    );
    assert_eq!(detail.shipping_incl_tax.amount, dec("5.90"));
    assert_eq!(detail.grand_total.amount, dec("23.90"));

    // 6. Art. 293 B franchise also applies 0% VAT to shipping without stripping notional VAT!
    update_legal_entity_tax_regime(
        &pool,
        report.baseline.legal_entity_id,
        true,
        Some("TVA non applicable, art. 293 B du CGI"),
    )
    .await
    .expect("enable 293 B");
    let c_293b = add_cart_item_with_services(
        &pool,
        None,
        None,
        lookbook_id,
        Decimal::ONE,
        json!({}),
        &carriers,
        &[],
    )
    .await
    .expect("add under 293 B");
    let tok_293b = c_293b.cart_token.expect("tok 293b");
    let ship_293b = select_cart_shipping_method(
        &pool,
        &tok_293b,
        SHIPPING_STANDARD_CARRIER_CODE,
        METHOD_FLAT_RATE,
        &carriers,
        &[],
    )
    .await
    .expect("select flat_rate under 293 B");
    assert_eq!(ship_293b.cart.shipping_excl_tax.amount, dec("6.90"));
    assert_eq!(ship_293b.cart.shipping_incl_tax.amount, dec("6.90"));
    assert_eq!(ship_293b.cart.tax_amount.amount, dec("0.00"));
    assert_eq!(ship_293b.cart.grand_total.amount, dec("24.90"));
}

/// `C3`: physical goods can NEVER be ordered without a shipping method while a carrier is active,
/// and the domestic flat rate / free shipping are never offered outside `FR`/`MC` (`M14`).
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn place_order_requires_shipping_for_physical_goods_and_flat_rate_is_domestic_only(
    migrator_pool: PgPool,
) {
    let pool = connect_as_gelyan_app(&migrator_pool).await;
    install_test_catalog(&pool).await.expect("demo install");
    let carriers: Vec<Arc<dyn ShippingCarrier>> =
        vec![Arc::new(StandardShippingCarrier::with_defaults())];
    let payment = BankTransferProvider::demo();
    let hoodie_id: Uuid = sqlx::query_scalar("SELECT id FROM products WHERE sku = $1")
        .bind(DEMO_PRODUCT_SKU)
        .fetch_one(&pool)
        .await
        .expect("hoodie");

    let cart = add_cart_item_with_services(
        &pool,
        None,
        None,
        hoodie_id,
        Decimal::ONE,
        json!({}),
        &carriers,
        &[],
    )
    .await
    .expect("add hoodie");
    // The storefront reads these flags to make the shipping step mandatory and to show the
    // Art. L221-28 notice per line (Sprint 4 Lot G).
    assert!(cart.cart.requires_shipping, "a hoodie is a physical good");
    assert!(cart.cart.items[0].requires_shipping);
    assert!(!cart.cart.items[0].is_withdrawal_excluded);
    let token = cart.cart_token.expect("token");
    let fr_addr = address("FR", "69001");

    let err = place_order_with_services(
        &pool,
        &PlaceOrderInput {
            pricing_revision: None,
            cart_token: token.clone(),
            customer_email: "noship@example.invalid".to_owned(),
            customer_first_name: "Lucas".to_owned(),
            customer_last_name: "Moreau".to_owned(),
            billing_address: fr_addr.clone(),
            shipping_address: Some(fr_addr),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: cart.cart.grand_total,
        },
        &payment,
        &carriers,
        None,
        &[],
    )
    .await
    .expect_err("physical order without shipping must be refused");
    assert!(matches!(
        err,
        gelyan_types::GelyanError::Validation { ref code, .. } if code == "shipping_method_required"
    ));
    let orders: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orders")
        .fetch_one(&pool)
        .await
        .expect("count orders");
    assert_eq!(
        orders, 0,
        "zero order and zero stock reservation on refusal"
    );

    // `M14`: a US destination is offered neither the 6.90 domestic flat rate nor free shipping.
    let us_cart = update_cart_destination_with_services(
        &pool,
        Some(&token),
        None,
        "US",
        None,
        &carriers,
        &[],
    )
    .await
    .expect("dest US");
    assert!(us_cart.cart.shipping_carrier_code.is_none());
    let us_rates = quote_cart_shipping_rates(&pool, &token, &carriers)
        .await
        .expect("US rates");
    assert!(
        us_rates
            .iter()
            .all(|r| r.method_code != METHOD_FLAT_RATE && r.method_code != METHOD_FREE_SHIPPING)
    );
    assert!(
        us_rates
            .iter()
            .any(|r| r.method_code == "international_standard")
    );
}

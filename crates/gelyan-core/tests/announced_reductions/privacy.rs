//! Decision 27: the access export shows what the customer saw, and nothing internal.

use gelyan_core::privacy::export::attach_cart_reductions;
use gelyan_core::{CreateAdminInput, create_admin_user};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::Shop;

pub(crate) async fn verified_request(shop: &Shop, orders: &[Uuid]) -> (Uuid, Uuid) {
    let admin = create_admin_user(
        &shop.owner,
        &CreateAdminInput {
            email: format!("dpo-{}@example.test", Uuid::now_v7()),
            password: "StrongPassword123!".to_owned(),
            first_name: "Ada".to_owned(),
            last_name: "Lovelace".to_owned(),
            role_code: "super_admin".to_owned(),
        },
    )
    .await
    .expect("admin")
    .id;
    sqlx::query(
        "INSERT INTO privacy_access_grants (admin_user_id, channel_id, granted_by, reason)
         VALUES ($1, $2, $1, 'P1.4i export test')",
    )
    .bind(admin)
    .bind(shop.channel)
    .execute(&shop.owner)
    .await
    .expect("grant");
    let request: Uuid = sqlx::query_scalar(
        "INSERT INTO privacy_requests (legal_entity_id, channel_id, store_id, rights, origin,
                                       filed_by, given_name, family_name, reply_email, status,
                                       response_due_at)
         SELECT ch.legal_entity_id, ch.id, s.id, ARRAY['access','portability'], 'assisted', $2,
                'Camille', 'Dupont', 'camille@example.test', 'received', now() + interval '30 days'
         FROM channels ch JOIN stores s ON s.channel_id = ch.id
         WHERE ch.id = $1 ORDER BY s.is_default DESC LIMIT 1
         RETURNING id",
    )
    .bind(shop.channel)
    .bind(admin)
    .fetch_one(&shop.owner)
    .await
    .expect("request");
    sqlx::query(
        "UPDATE privacy_requests SET status = 'verified', verified_at = now(),
                verification_method = 'assisted', verified_by = $2, revision = revision + 1
         WHERE id = $1",
    )
    .bind(request)
    .bind(admin)
    .execute(&shop.owner)
    .await
    .expect("verify");
    for order in orders {
        sqlx::query(
            "INSERT INTO privacy_request_records (request_id, record_type, record_id, basis,
                                                  decision, decided_by, decided_at)
             VALUES ($1, 'order', $2, 'email_and_name', 'included', $3, now())",
        )
        .bind(request)
        .bind(order)
        .bind(admin)
        .execute(&shop.owner)
        .await
        .expect("record");
    }
    (request, admin)
}

#[sqlx::test(migrations = "./migrations")]
async fn a24_access_export_lists_line_reductions(owner: PgPool) {
    let shop = Shop::open(owner).await;
    let product = shop.product("PULL", "100").await;
    let other = shop.product("LIVRE", "20").await;
    shop.at_day(32).await;
    // A line without any announced reduction, before the campaign: empty, like legacy orders.
    let plain = shop.ship(&shop.basket(&[(other, 1)], None).await).await;
    let plain = shop
        .place(&shop.checkout(&plain))
        .await
        .expect("plain order");
    shop.percent(10, Some("NOEL20"), "20").await;
    shop.project().await;
    let basket = shop
        .ship(
            &shop
                .basket(&[(product, 1), (other, 1)], Some("NOEL20"))
                .await,
        )
        .await;
    let order = shop.place(&shop.checkout(&basket)).await.expect("order");
    let (request, admin) = verified_request(&shop, &[plain.order_id, order.order_id]).await;

    let mut tx = shop.owner.begin().await.expect("tx");
    sqlx::query("SET LOCAL ROLE gelyan_privacy")
        .execute(&mut *tx)
        .await
        .expect("privacy role");
    let mut data: Value = sqlx::query_scalar("SELECT privacy_subject_data($1, $2)")
        .bind(request)
        .bind(admin)
        .fetch_one(&mut *tx)
        .await
        .expect("subject data");
    let reductions: Value = sqlx::query_scalar("SELECT privacy_subject_cart_reductions($1, $2)")
        .bind(request)
        .bind(admin)
        .fetch_one(&mut *tx)
        .await
        .expect("reductions");
    tx.commit().await.expect("commit");
    attach_cart_reductions(&mut data, &reductions);

    let orders = data["orders"].as_array().expect("orders");
    assert_eq!(orders.len(), 2);
    let mut seen = 0;
    for exported in orders {
        for item in exported["items"].as_array().expect("items") {
            let lines = item["cart_reductions"].as_array().expect("cart_reductions");
            if exported["order_number"] == order.order_number && item["sku"] == "PULL" {
                assert_eq!(lines.len(), 1, "{item}");
                assert_eq!(lines[0]["label"], "NOEL20");
                assert_eq!(lines[0]["reference_unit_price"], "100.00");
                assert_eq!(lines[0]["discount_amount"], "20.00");
                assert_eq!(lines[0]["resulting_line_amount"], "80.00");
                assert_eq!(lines[0]["currency"], "EUR");
                seen += 1;
            } else if item["sku"] == "LIVRE" && exported["order_number"] == order.order_number {
                assert_eq!(lines.len(), 1, "the code also reduced the book: {item}");
            } else {
                assert!(lines.is_empty(), "{item}");
            }
        }
    }
    assert_eq!(seen, 1);
    let text = reductions.to_string();
    for internal in ["launch_id", "item_id", "rule_id", "witness", "subject"] {
        assert!(!text.contains(internal), "{internal} leaked: {text}");
    }

    // The application role cannot call the export routine.
    let refused = sqlx::query_scalar::<_, Value>("SELECT privacy_subject_cart_reductions($1, $2)")
        .bind(request)
        .bind(admin)
        .fetch_one(&shop.app)
        .await;
    assert!(refused.is_err());
}

//! P14A-047: a customer downloads their sealed invoice and credit memo from the account area,
//! and a guest their invoice with the tracking link; the bytes served are the sealed bytes
//! (SHA-256), another account, no session, a foreign document or an archived order get nothing.

mod shipping_fixture;

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use gelyan_api::build_app_router;
use gelyan_core::accounts::{AccountKeys, TokenPurpose};
use gelyan_payment_bank_transfer::BankTransferProvider;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const ORIGIN: &str = "http://localhost:4200";
const EMAIL: &str = "camille.http@example.test";
const PASSWORD: &str = "Kopang-Granit-2026";

async fn open_link(
    pool: &PgPool,
    keys: &AccountKeys,
    email: &str,
    purpose: TokenPurpose,
) -> String {
    let id: Uuid = sqlx::query_scalar(
        "SELECT t.id FROM customer_tokens t JOIN customers c ON c.id = t.customer_id
          WHERE LOWER(c.email) = LOWER($1) AND t.purpose = $2 AND t.consumed_at IS NULL",
    )
    .bind(email)
    .bind(purpose.db_purpose())
    .fetch_one(pool)
    .await
    .expect("open link");
    keys.tokens.issue(purpose, id).expose().to_owned()
}

// ----------------------------------------------------------------------------
// P14A-047: sealed documents through the customer area and the tracking link
// ----------------------------------------------------------------------------

struct Pdf {
    status: StatusCode,
    headers: HeaderMap,
    bytes: Vec<u8>,
}

async fn fetch_pdf(
    app: &axum::Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> Pdf {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::ORIGIN, ORIGIN);
    if let Some(c) = cookie {
        b = b.header(header::COOKIE, c);
    }
    let request = match body {
        Some(body) => b
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string())),
        None => b.body(Body::empty()),
    }
    .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 16 << 20)
        .await
        .expect("body")
        .to_vec();
    Pdf {
        status,
        headers,
        bytes,
    }
}

async fn paid_order(
    pool: &PgPool,
    email: &str,
    account: &gelyan_core::orders::CheckoutAccount,
) -> Uuid {
    use gelyan_core::{
        ConfirmBankTransferInput, add_cart_item, confirm_bank_transfer,
        select_cart_shipping_method, update_cart_destination,
    };
    let carriers: Vec<Arc<dyn gelyan_ext::ShippingCarrier>> =
        vec![Arc::new(shipping_fixture::TestShipping)];
    let product: Uuid = sqlx::query_scalar(
        "SELECT p.id FROM products p JOIN inventory_items ii ON ii.product_id = p.id
          WHERE p.status = 'active' AND p.product_type = 'simple'
            AND ii.quantity - ii.reserved_qty >= 5
          ORDER BY p.id LIMIT 1",
    )
    .fetch_one(pool)
    .await
    .expect("product");
    let token = add_cart_item(
        pool,
        None,
        None,
        product,
        rust_decimal::Decimal::from(2),
        json!({}),
    )
    .await
    .expect("cart")
    .cart_token
    .expect("token");
    update_cart_destination(pool, Some(&token), None, "FR", Some("75004"))
        .await
        .expect("destination");
    let cart =
        select_cart_shipping_method(pool, &token, "test_shipping", "standard", &carriers, &[])
            .await
            .expect("shipping");
    let address = gelyan_types::Address {
        first_name: "Camille".to_owned(),
        last_name: "Dupont".to_owned(),
        company: None,
        street_line1: "14 Rue de Rivoli".to_owned(),
        street_line2: None,
        city: "Paris".to_owned(),
        region: None,
        postcode: "75004".to_owned(),
        country_code: "FR".to_owned(),
        phone: None,
    };
    let placed = gelyan_core::orders::place_order_for_storefront(
        pool,
        &gelyan_core::PlaceOrderInput {
            pricing_revision: None,
            cart_token: token,
            customer_email: email.to_owned(),
            customer_first_name: "Camille".to_owned(),
            customer_last_name: "Dupont".to_owned(),
            billing_address: address.clone(),
            shipping_address: Some(address),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: cart.cart.grand_total,
        },
        &BankTransferProvider::demo(),
        &carriers,
        None,
        &[],
        account,
    )
    .await
    .expect("place");
    confirm_bank_transfer(
        pool,
        placed.order_id,
        &ConfirmBankTransferInput {
            received_amount: placed.grand_total,
            bank_reference: Some("VIR-TEST".to_owned()),
            received_at: None,
            comment: None,
            admin_id: None,
        },
    )
    .await
    .expect("paid");
    placed.order_id
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn customer_and_tracking_downloads_serve_the_sealed_bytes(owner: PgPool) {
    use gelyan_core::orders::CheckoutAccount;
    use gelyan_core::{
        AsyncWorker, CreateCreditMemoInput, CreditMemoItemInput, RefundMode, WorkerConfig,
        create_credit_memo, list_order_invoices,
    };
    use sha2::Digest;

    gelyan_core::install_test_catalog(&owner)
        .await
        .expect("demo");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*owner.connect_options()).clone())
        .await
        .expect("app pool");
    let root = std::env::temp_dir().join(format!("gelyan-p14a-docs-{}", Uuid::now_v7()));
    let storage: Arc<dyn gelyan_ext::MediaStorage> =
        Arc::new(gelyan_core::LocalMediaStorage::new(&root));
    let state = shipping_fixture::checkout_state_with(pool.clone(), Some(storage));
    let accounts = state.accounts.clone();
    let registry = state.registry.clone();
    let app = build_app_router(state, &[], None);

    // Two verified accounts; Camille orders signed in, and as a guest with a tracking link.
    let scope = gelyan_core::accounts::resolve_store_scope(&pool, None)
        .await
        .expect("scope");
    let mut sessions = Vec::new();
    for email in [EMAIL, "other.http@example.test"] {
        accounts
            .register(
                &scope,
                &gelyan_core::accounts::lifecycle::RegistrationInput {
                    email: email.to_owned(),
                    password: PASSWORD.to_owned(),
                    first_name: "Camille".to_owned(),
                    last_name: "Dupont".to_owned(),
                    company_name: None,
                    siren: None,
                    vat_number: None,
                    order_id: None,
                    order_token: None,
                },
            )
            .await
            .expect("register");
        let link = open_link(
            &pool,
            accounts.keys(),
            email,
            TokenPurpose::EmailVerification,
        )
        .await;
        let signed = accounts
            .verify_email(
                &scope,
                &link,
                PASSWORD,
                &gelyan_core::accounts::sessions::ClientInfo {
                    ip: None,
                    user_agent: None,
                },
            )
            .await
            .expect("verify");
        sessions.push(format!("__Host-gelyan_customer={}", signed.token.expose()));
    }
    let customer: Uuid = sqlx::query_scalar("SELECT id FROM customers WHERE email = $1")
        .bind(EMAIL)
        .fetch_one(&pool)
        .await
        .expect("customer");
    let signed_order = paid_order(
        &pool,
        EMAIL,
        &CheckoutAccount {
            customer_id: Some(customer),
            tracking_key: None,
            coupon_subject_key: None,
        },
    )
    .await;
    let guest_order = paid_order(
        &pool,
        "guest.http@example.test",
        &CheckoutAccount {
            customer_id: None,
            tracking_key: Some(accounts.keys().tokens.clone()),
            coupon_subject_key: None,
        },
    )
    .await;
    let invoice = list_order_invoices(&pool, signed_order)
        .await
        .expect("invoices")[0]
        .clone();
    let credit = create_credit_memo(
        &pool,
        &registry,
        signed_order,
        &CreateCreditMemoInput {
            invoice_id: invoice.id,
            items: vec![CreditMemoItemInput {
                order_item_id: invoice.items[0].order_item_id,
                qty: rust_decimal::Decimal::ONE,
                return_to_stock: false,
            }],
            shipping_refund_excl_tax: rust_decimal::Decimal::ZERO,
            adjustment: None,
            refund_mode: RefundMode::Offline,
            mark_offline_settled: false,
            bank_reference: None,
            reason: Some("Retour partiel".to_owned()),
            actor_admin_id: None,
            actor_name: None,
        },
    )
    .await
    .expect("credit memo");
    let guest_invoice = list_order_invoices(&pool, guest_order)
        .await
        .expect("invoices")[0]
        .clone();
    let link_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM order_tracking_tokens WHERE order_id = $1 AND revoked_at IS NULL",
    )
    .bind(guest_order)
    .fetch_one(&pool)
    .await
    .expect("tracking link");
    let tracking = accounts
        .keys()
        .tokens
        .issue(TokenPurpose::OrderTracking, link_id)
        .expose()
        .to_owned();
    let invoice_uri = format!("/api/store/v1/customer/invoices/{}/pdf", invoice.id);
    let credit_uri = format!("/api/store/v1/customer/credit-memos/{}/pdf", credit.id);
    let tracked_uri = format!(
        "/api/store/v1/order-tracking/documents/{}",
        guest_invoice.id
    );

    // Before sealing: not ready, never a partial file.
    let early = fetch_pdf(&app, Method::GET, &invoice_uri, Some(&sessions[0]), None).await;
    assert_eq!(early.status, StatusCode::CONFLICT);
    assert!(String::from_utf8_lossy(&early.bytes).contains("pdf_not_ready"));

    // Seal everything.
    gelyan_core::accounting::facturx::recover_unsealed_documents(&pool)
        .await
        .expect("recover");
    let worker = AsyncWorker::new(pool.clone(), WorkerConfig::default(), &registry);
    for _ in 0..50 {
        if matches!(
            worker.process_one().await.expect("worker"),
            gelyan_core::WorkerStepOutcome::Idle
        ) {
            break;
        }
    }
    let sealed = |table: &'static str, id: Uuid| {
        let owner = owner.clone();
        async move {
            let sql = if table == "invoices" {
                "SELECT pdf_sha256 FROM invoices WHERE id = $1"
            } else {
                "SELECT pdf_sha256 FROM credit_memos WHERE id = $1"
            };
            sqlx::query_scalar::<_, Option<String>>(sql)
                .bind(id)
                .fetch_one(&owner)
                .await
                .expect("digest")
                .expect("sealed")
        }
    };
    for (uri, table, id) in [
        (&invoice_uri, "invoices", invoice.id),
        (&credit_uri, "credit_memos", credit.id),
    ] {
        let pdf = fetch_pdf(&app, Method::GET, uri, Some(&sessions[0]), None).await;
        assert_eq!(pdf.status, StatusCode::OK, "{uri}");
        assert_eq!(pdf.headers[header::CONTENT_TYPE], "application/pdf");
        assert!(
            pdf.headers[header::CACHE_CONTROL]
                .to_str()
                .is_ok_and(|v| v.contains("no-store")),
            "{uri}"
        );
        assert_eq!(
            hex::encode(sha2::Sha256::digest(&pdf.bytes)),
            sealed(table, id).await
        );
        // Another customer, or no session: nothing.
        let other = fetch_pdf(&app, Method::GET, uri, Some(&sessions[1]), None).await;
        assert_eq!(other.status, StatusCode::NOT_FOUND, "{uri}");
        let anonymous = fetch_pdf(&app, Method::GET, uri, None, None).await;
        assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED, "{uri}");
    }

    // The tracking link serves its own order's invoice, byte for byte, and nothing else.
    let tracked = fetch_pdf(
        &app,
        Method::POST,
        &tracked_uri,
        None,
        Some(json!({"token": tracking, "kind": "invoice"})),
    )
    .await;
    assert_eq!(tracked.status, StatusCode::OK);
    assert_eq!(tracked.headers[header::CONTENT_TYPE], "application/pdf");
    assert_eq!(
        hex::encode(sha2::Sha256::digest(&tracked.bytes)),
        sealed("invoices", guest_invoice.id).await
    );
    let foreign = fetch_pdf(
        &app,
        Method::POST,
        &format!("/api/store/v1/order-tracking/documents/{}", invoice.id),
        None,
        Some(json!({"token": tracking, "kind": "invoice"})),
    )
    .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);
    assert!(String::from_utf8_lossy(&foreign.bytes).contains("tracking_link_invalid"));

    // Once the guest order is archived the link opens nothing.
    sqlx::query(
        "UPDATE orders SET restricted_at = now(), restriction_reason = 'erasure' WHERE id = $1",
    )
    .bind(guest_order)
    .execute(&owner)
    .await
    .expect("restrict");
    let archived = fetch_pdf(
        &app,
        Method::POST,
        &tracked_uri,
        None,
        Some(json!({"token": tracking, "kind": "invoice"})),
    )
    .await;
    assert_eq!(archived.status, StatusCode::NOT_FOUND);
    let _ = std::fs::remove_dir_all(root);
}

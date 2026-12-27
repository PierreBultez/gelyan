//! P1.3c acceptance — G1 (two channels, two people sharing an address) and G2 (restricted
//! archive, due-record disposal, failures and replay). Privacy actions use `gelyan_privacy`. The archive
//! is tested with the ordinary runtime and owner-only test fixtures use the migrator.

use super::*;

pub(super) async fn connect_as_privacy(owner: &PgPool) -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(8)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_privacy").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*owner.connect_options()).clone())
        .await
        .unwrap()
}
use gelyan_core::privacy::{
    PrivacyRequestInput, PrivacyRight, confirm_verification, disposal, export,
    handling::{self, Handler},
    submit_request,
};

const SHARED: &str = "foyer@example.invalid";

fn request(rights: &[PrivacyRight], first: &str, last: &str, email: &str) -> PrivacyRequestInput {
    PrivacyRequestInput {
        rights: rights.to_vec(),
        given_name: first.into(),
        family_name: last.into(),
        reply_email: email.into(),
        order_references: None,
        details: None,
    }
}

pub(super) async fn grant(app: &PgPool, admin: Uuid) {
    let email: String = sqlx::query_scalar("SELECT email FROM admin_users WHERE id = $1")
        .bind(admin)
        .fetch_one(app)
        .await
        .unwrap();
    handling::grant_privacy_access(
        app,
        admin,
        &email,
        None,
        "Délégué à la protection des données",
    )
    .await
    .expect("grant");
}

pub(super) async fn approve_record(
    app: &PgPool,
    handler: Handler,
    request_id: Uuid,
    kind: &str,
    record_id: Uuid,
) {
    handling::decide_record(
        app,
        handler,
        request_id,
        revision(app, request_id).await,
        handling::RecordDecision {
            record_type: kind,
            record_id,
            include: true,
            note: "Synthetic evidence verified by the test handler",
        },
    )
    .await
    .unwrap();
}

pub(super) async fn latest_request(pool: &PgPool, email: &str) -> Uuid {
    sqlx::query_scalar(
        "SELECT id FROM privacy_requests WHERE reply_email = $1 ORDER BY received_at DESC, id DESC LIMIT 1",
    )
    .bind(email)
    .fetch_one(pool)
    .await
    .unwrap()
}

pub(super) async fn latest_intent(app: &PgPool, template: &str, request_id: Uuid) -> Uuid {
    sqlx::query_scalar(
        "SELECT id FROM email_outbox WHERE template_id = $1 AND payload ->> 'privacy_request_id' = $2
         ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(template)
    .bind(request_id.to_string())
    .fetch_one(app)
    .await
    .expect("privacy intent")
}

/// Deliver the latest message of `template` and return the token in its link fragment.
async fn deliver_token(
    service: &Arc<MailService>,
    spy: &Arc<SpyTransport>,
    app: &PgPool,
    template: &str,
    request_id: Uuid,
    path: &str,
) -> String {
    let email_id = latest_intent(app, template, request_id).await;
    run_email_job(service, app, email_id)
        .await
        .expect("delivered");
    let sent = spy.sent.lock().unwrap();
    let body = &sent.last().expect("a message").1.text_body;
    let marker = format!("{path}#");
    body.split(&marker)
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .expect("link with a fragment token")
        .to_owned()
}

pub(super) async fn revision(app: &PgPool, id: Uuid) -> i32 {
    sqlx::query_scalar("SELECT revision FROM privacy_requests WHERE id = $1")
        .bind(id)
        .fetch_one(app)
        .await
        .unwrap()
}

async fn default_scope(pool: &PgPool) -> (Uuid, Uuid) {
    sqlx::query_as(
        "SELECT s.channel_id, s.id FROM stores s WHERE s.is_active ORDER BY s.created_at, s.id LIMIT 1",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Owner-side fixture: an account with an address, an open cart and a session.
pub(super) async fn account(pool: &PgPool, email: &str, first: &str, last: &str) -> Uuid {
    let (channel, store) = default_scope(pool).await;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO customers (channel_id, group_id, email, password_hash, first_name, last_name, phone)
         VALUES ($1, (SELECT id FROM customer_groups ORDER BY id LIMIT 1), $2, 'argon2-test', $3, $4, '+33600000000')
         RETURNING id",
    )
    .bind(channel)
    .bind(email)
    .bind(first)
    .bind(last)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO customer_addresses (customer_id, first_name, last_name, street_line1, city, postcode, country_code)
         VALUES ($1, $2, $3, '3 rue des Lilas', 'Lyon', '69003', 'FR')",
    )
    .bind(id)
    .bind(first)
    .bind(last)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO carts (channel_id, store_id, customer_id, currency_code, customer_email, expires_at)
         VALUES ($1, $2, $3, 'EUR', $4, now() + interval '30 days')",
    )
    .bind(channel)
    .bind(store)
    .bind(id)
    .bind(email)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sessions (token_hash, subject_type, subject_id, expires_at)
         VALUES (sha256(gen_random_uuid()::text::bytea), 'customer', $1, now() + interval '1 day')",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    id
}

/// Owner-side fixture: an open guest cart carrying an address and a name.
async fn guest_cart(pool: &PgPool, email: &str, first: &str, last: &str) -> Uuid {
    let (channel, store) = default_scope(pool).await;
    sqlx::query_scalar(
        "INSERT INTO carts (channel_id, store_id, currency_code, customer_email, billing_address, expires_at)
         VALUES ($1, $2, 'EUR', $3, jsonb_build_object('first_name', $4::text, 'last_name', $5::text), now() + interval '30 days')
         RETURNING id",
    )
    .bind(channel)
    .bind(store)
    .bind(email)
    .bind(first)
    .bind(last)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn place_named_order(
    app: &PgPool,
    email: &str,
    first: &str,
    last: &str,
) -> (Uuid, String, Money) {
    let product_id = first_physical_product(app).await;
    let out = add_cart_item(app, None, None, product_id, Decimal::ONE, json!({}))
        .await
        .expect("add cart item");
    let total = out.cart.grand_total;
    let mut address = fr_addr();
    address.first_name = first.into();
    address.last_name = last.into();
    let placed = place_order(
        app,
        &PlaceOrderInput {
            pricing_revision: None,
            cart_token: out.cart_token.expect("cart token"),
            customer_email: email.to_owned(),
            customer_first_name: first.to_owned(),
            customer_last_name: last.to_owned(),
            billing_address: address.clone(),
            shipping_address: Some(address),
            buyer_company_name: None,
            buyer_siren: None,
            buyer_vat_number: None,
            payment_provider_code: "bank_transfer".to_owned(),
            terms_accepted: true,
            terms_version: "v1.0-fr".to_owned(),
            expected_grand_total: total,
        },
        &BankTransferProvider::demo(),
    )
    .await
    .expect("place order");
    (placed.order_id, placed.order_number, placed.grand_total)
}

async fn visible(app: &PgPool, sql: &str, id: Uuid) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
        .bind(id)
        .fetch_one(app)
        .await
        .unwrap()
}

fn code_of(err: &GelyanError) -> String {
    match err {
        GelyanError::Conflict { code, .. } | GelyanError::ForbiddenCode { code, .. } => {
            code.clone()
        }
        GelyanError::Validation { code, .. } => code.clone(),
        GelyanError::NotFound { .. } => "not_found".into(),
        other => format!("{other:?}"),
    }
}

// ============================================================================
// G1 — two people sharing one address; export and erasure isolation
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn g1_shared_address_export_and_erasure_are_isolated(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool).await.unwrap();
    let app = connect_as_privacy(&pool).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let admin = create_test_admin(&pool).await;
    let outsider = create_test_admin(&pool).await;
    grant(&app, admin).await;
    let h = Handler { admin_id: admin };
    let media_dir = std::env::temp_dir().join(format!("gelyan-privacy-test-{}", Uuid::now_v7()));
    let storage: Arc<dyn MediaStorage> = Arc::new(LocalMediaStorage::new(media_dir.clone()));

    // Léa holds an account; Hugo shares the address; both placed guest orders.
    let lea = account(&pool, SHARED, "Léa", "Martin").await;
    let other_channel: Uuid = sqlx::query_scalar(
        "INSERT INTO channels (legal_entity_id, code, name, base_currency, default_country)
         SELECT legal_entity_id, 'privacy-secondary', 'Secondary channel', base_currency, default_country
         FROM channels ORDER BY created_at, id LIMIT 1 RETURNING id",
    ).fetch_one(&pool).await.unwrap();
    let other_account: Uuid = sqlx::query_scalar(
        "INSERT INTO customers (channel_id, group_id, email, password_hash, first_name, last_name)
         SELECT $1, group_id, email, password_hash, first_name, last_name FROM customers WHERE id = $2 RETURNING id",
    ).bind(other_channel).bind(lea).fetch_one(&pool).await.unwrap();
    let (lea_order, lea_number, lea_total) = place_named_order(&app, SHARED, "Léa", "Martin").await;
    let (hugo_order, hugo_number, _) = place_named_order(&app, SHARED, "Hugo", "Bernard").await;
    pay_order(&app, lea_order, lea_total, admin).await;
    let lea_guest_cart = guest_cart(&pool, SHARED, "Léa", "Martin").await;
    let hugo_cart = guest_cart(&pool, SHARED, "Hugo", "Bernard").await;
    let admin_session: Uuid = sqlx::query_scalar(
        "INSERT INTO sessions (token_hash, subject_type, subject_id, expires_at)
         VALUES (sha256(gen_random_uuid()::text::bytea), 'admin', $1, now() + interval '1 day') RETURNING id",
    )
    .bind(admin)
    .fetch_one(&pool)
    .await
    .unwrap();
    let confirmation = intent_of(&app, "order_confirmation", "order_id", lea_order).await;
    // P1.3e: Léa withdrew, and the receipt was also handed over by post.
    let withdrawal = gelyan_core::withdrawals::submit(
        &app,
        Uuid::new_v4(),
        gelyan_core::withdrawals::Declaration {
            given_name: "Léa".into(),
            family_name: "Martin".into(),
            submitted_order_reference: "Commande inconnue".into(),
            receipt_email: SHARED.into(),
            requested_items: None,
            reason: None,
        },
    )
    .await
    .unwrap()
    .case_reference;
    gelyan_core::withdrawals::review::record_handoff(
        &app,
        withdrawal,
        None,
        admin,
        "post",
        OffsetDateTime::now_utc(),
        "Note interne du dossier",
    )
    .await
    .unwrap();

    // Intake: the same generic acknowledgment whether or not anything exists.
    let known = submit_request(
        &app,
        request(
            &[PrivacyRight::Access, PrivacyRight::Erasure],
            "Léa",
            "Martin",
            SHARED,
        ),
    )
    .await
    .unwrap();
    let unknown = submit_request(
        &app,
        request(
            &[PrivacyRight::Access],
            "Nina",
            "Petit",
            "personne@example.invalid",
        ),
    )
    .await
    .unwrap();
    assert_eq!(known.verification_minutes, unknown.verification_minutes);
    assert!(known.response_due_at > known.received_at);
    let id = latest_request(&pool, SHARED).await;

    let spy = SpyTransport::new("smtp", "smtp:global:relay.example:587:starttls");
    let config = mail_config(&app, "smtp").await;
    let key = config.privacy_capability_key();
    let service = Arc::new(service_with(
        &app,
        config.clone(),
        vec![spy.clone()],
        false,
        Some(storage.clone()),
    ));

    // A superseded link stops working; the fresh one is single use.
    let stale = deliver_token(
        &service,
        &spy,
        &app,
        "privacy_verification",
        id,
        "/confidentialite/verification",
    )
    .await;
    handling::resend_verification(&app, h, id, revision(&app, id).await)
        .await
        .unwrap();
    let token = deliver_token(
        &service,
        &spy,
        &app,
        "privacy_verification",
        id,
        "/confidentialite/verification",
    )
    .await;
    assert_ne!(stale, token);
    assert_eq!(
        code_of(&confirm_verification(&app, &key, &stale).await.unwrap_err()),
        "privacy_link_unavailable"
    );
    assert!(
        confirm_verification(&app, &key, "forged-token")
            .await
            .is_err()
    );
    confirm_verification(&app, &key, &token).await.unwrap();
    assert_eq!(
        code_of(&confirm_verification(&app, &key, &token).await.unwrap_err()),
        "privacy_link_unavailable"
    );

    // An expired link (owner-side clock shift of 31 minutes) is refused.
    submit_request(
        &app,
        request(
            &[PrivacyRight::Access],
            "Léa",
            "Martin",
            "autre@example.invalid",
        ),
    )
    .await
    .unwrap();
    let other = latest_request(&pool, "autre@example.invalid").await;
    let expired = deliver_token(
        &service,
        &spy,
        &app,
        "privacy_verification",
        other,
        "/confidentialite/verification",
    )
    .await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("ALTER TABLE privacy_verification_challenges DISABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE privacy_verification_challenges SET issued_at = issued_at - interval '31 minutes', expires_at = expires_at - interval '31 minutes' WHERE request_id = $1")
        .bind(other).execute(&mut *tx).await.unwrap();
    sqlx::query("ALTER TABLE privacy_verification_challenges ENABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        code_of(
            &confirm_verification(&app, &key, &expired)
                .await
                .unwrap_err()
        ),
        "privacy_link_unavailable"
    );

    // Linkage: every candidate waits for a record-specific decision.
    let detail = handling::get_request(&app, h, id).await.unwrap();
    assert_eq!(detail.summary.identity_status, "ambiguous");
    let decision = |rid: Uuid| {
        detail
            .records
            .iter()
            .find(|r| r.record_id == rid)
            .map(|r| (r.basis.clone(), r.decision.clone()))
    };
    assert_eq!(
        decision(lea),
        Some(("account_email".into(), "pending".into()))
    );
    assert_eq!(
        decision(lea_order),
        Some(("email_and_name".into(), "pending".into()))
    );
    assert_eq!(
        decision(hugo_order),
        Some(("email_only".into(), "pending".into()))
    );
    assert_eq!(
        decision(other_account),
        None,
        "records from the secondary channel stay outside the request"
    );
    // A handler without the privacy grant sees nothing.
    assert!(
        handling::list_requests(&app, Handler { admin_id: outsider }, &Default::default())
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        handling::get_request(&app, Handler { admin_id: outsider }, id)
            .await
            .is_err()
    );

    // No export or erasure while identity is ambiguous; no erasure before the frozen copy.
    let err = export::prepare_export(&app, storage.as_ref(), h, id, revision(&app, id).await)
        .await
        .unwrap_err();
    assert_eq!(code_of(&err), "privacy_request_not_ready");
    handling::decide_record(
        &app,
        h,
        id,
        revision(&app, id).await,
        handling::RecordDecision {
            record_type: "order",
            record_id: hugo_order,
            include: false,
            note: "Autre personne du foyer : prénom et nom différents",
        },
    )
    .await
    .unwrap();
    approve_record(&app, h, id, "customer", lea).await;
    approve_record(&app, h, id, "order", lea_order).await;
    approve_record(&app, h, id, "cart", lea_guest_cart).await;
    approve_record(&app, h, id, "withdrawal", withdrawal).await;
    let err = handling::execute_erasure(&app, h, id, revision(&app, id).await)
        .await
        .unwrap_err();
    assert_eq!(code_of(&err), "privacy_export_required_first");

    // Export: private, verified requester only, no other person's data, no credentials.
    export::prepare_export(&app, storage.as_ref(), h, id, revision(&app, id).await)
        .await
        .unwrap();
    assert!(
        handling::get_request(&app, h, id)
            .await
            .unwrap()
            .exports
            .len()
            == 1
    );
    let dl = deliver_token(
        &service,
        &spy,
        &app,
        "privacy_export_ready",
        id,
        "/confidentialite/telechargement",
    )
    .await;
    assert!(
        export::download_export(&app, storage.as_ref(), &key, &token)
            .await
            .is_err(),
        "a verify token never downloads"
    );
    let file = export::download_export(&app, storage.as_ref(), &key, &dl)
        .await
        .unwrap();
    let text = String::from_utf8(file.bytes.clone()).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&file.bytes).unwrap();
    assert_eq!(doc["format_version"], json!(export::FORMAT_VERSION));
    // P1.3e: the messages of the included records, without identifiers of the provider.
    let messages = doc["access"]["messages"].as_array().unwrap();
    let handoffs = doc["access"]["receipt_handoffs"].as_array().unwrap();
    assert_eq!(handoffs.len(), 1);
    assert_eq!(handoffs[0]["withdrawal_id"], json!(withdrawal));
    assert_eq!(handoffs[0]["channel"], "post");
    assert!(!text.contains("Note interne du dossier"));
    assert!(
        messages
            .iter()
            .any(|m| m["message"] == "order_confirmation")
    );
    assert!(
        messages
            .iter()
            .any(|m| m["message"] == "privacy_verification")
    );
    assert_eq!(
        messages
            .iter()
            .filter(|m| m["message"] == "order_confirmation")
            .count(),
        1,
        "nothing about the other person of this address"
    );
    assert!(
        doc.get("context").is_some()
            && doc.get("access").is_some()
            && doc.get("portability").is_none()
    );
    assert!(text.contains(&lea_number));
    assert!(
        !text.contains(&hugo_number),
        "the other household member's order never appears"
    );
    assert!(!text.contains("Hugo"));
    // The copy may say when the password changed (`password_changed_at`), never the password.
    for secret in [
        "password_hash",
        "\"password\"",
        "argon2",
        "token_hash",
        "provider_transaction_id",
    ] {
        assert!(!text.contains(secret), "{secret} leaked into the export");
    }

    // Erasure, twice concurrently: one effect, same summary.
    let rev = revision(&app, id).await;
    let (a, b) = tokio::join!(
        handling::execute_erasure(&app, h, id, rev),
        handling::execute_erasure(&app, h, id, rev)
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a, b);
    assert_eq!(a["erased"]["sessions_revoked"], json!(1));
    assert_eq!(a["erased"]["addresses"], json!(1));
    assert_eq!(a["erased"]["carts"], json!(2));
    assert_eq!(a["restricted_orders"], json!(1));
    assert_eq!(
        a["retained"]["orders"][0]["order_number"],
        json!(lea_number)
    );
    assert!(a["retained"]["orders"][0]["retained_until"].is_string());
    assert_eq!(
        handling::execute_erasure(&app, h, id, 0).await.unwrap(),
        a,
        "replay is idempotent"
    );

    // Exact subject only: Léa's profile, cart and session go; Hugo and the Admin stay.
    let (email, anonymized): (String, Option<OffsetDateTime>) =
        sqlx::query_as("SELECT email, anonymized_at FROM customers WHERE id = $1")
            .bind(lea)
            .fetch_one(&app)
            .await
            .unwrap();
    assert!(email.starts_with("erased-") && anonymized.is_some());
    assert_eq!(
        visible(
            &app,
            "SELECT COUNT(*) FROM customer_addresses WHERE customer_id = $1",
            lea
        )
        .await,
        0
    );
    assert_eq!(
        visible(
            &app,
            "SELECT COUNT(*) FROM carts WHERE id = $1",
            lea_guest_cart
        )
        .await,
        0
    );
    assert_eq!(
        visible(&app, "SELECT COUNT(*) FROM carts WHERE id = $1", hugo_cart).await,
        1
    );
    assert_eq!(
        visible(
            &app,
            "SELECT COUNT(*) FROM sessions WHERE subject_id = $1 AND revoked_at IS NULL",
            lea
        )
        .await,
        0
    );
    assert_eq!(
        visible(
            &app,
            "SELECT COUNT(*) FROM sessions WHERE id = $1 AND revoked_at IS NULL",
            admin_session
        )
        .await,
        1
    );
    assert_eq!(
        visible(
            &app,
            "SELECT COUNT(*) FROM orders WHERE id = $1",
            hugo_order
        )
        .await,
        1
    );
    // Léa's order is restricted. Its delivery is still open, so a minimal, temporary
    // exception keeps it reachable for that purpose only; closing it archives the order.
    let (restricted, reason): (Option<OffsetDateTime>, Option<String>) =
        sqlx::query_as("SELECT restricted_at, restriction_reason FROM orders WHERE id = $1")
            .bind(lea_order)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(restricted.is_some());
    assert_eq!(reason.as_deref(), Some("erasure"));
    let open: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, purpose FROM archive_access_exceptions WHERE order_id = $1 AND closed_at IS NULL",
    ).bind(lea_order).fetch_all(&app).await.unwrap();
    let mut purposes: Vec<&str> = open.iter().map(|(_, p)| p.as_str()).collect();
    purposes.sort_unstable();
    // Delivery still open, and the invoice issued on payment is not sealed yet.
    assert_eq!(purposes, vec!["document_sealing", "open_delivery"]);
    assert_eq!(
        visible(&app, "SELECT COUNT(*) FROM orders WHERE id = $1", lea_order).await,
        0
    );
    let mut delivery = app.begin().await.unwrap();
    sqlx::query("SELECT privacy_begin_archive_target($1, 'order', 'open_delivery', $2)")
        .bind(lea_order)
        .bind(admin)
        .execute(&mut *delivery)
        .await
        .unwrap();
    let working_count: i64 = sqlx::query_scalar("SELECT count(*) FROM orders WHERE id = $1")
        .bind(lea_order)
        .fetch_one(&mut *delivery)
        .await
        .unwrap();
    assert_eq!(working_count, 1);
    delivery.commit().await.unwrap();
    assert_eq!(
        visible(&app, "SELECT COUNT(*) FROM orders WHERE id = $1", lea_order).await,
        0
    );
    for (x, _) in &open {
        handling::close_exception(&app, h, *x, "Finalité close")
            .await
            .unwrap();
    }
    // Archived: closed to ordinary reads, still counted by fiscal projections.
    assert_eq!(
        visible(&app, "SELECT COUNT(*) FROM orders WHERE id = $1", lea_order).await,
        0
    );
    assert_eq!(
        visible(
            &app,
            "SELECT COUNT(*) FROM order_items WHERE order_id = $1",
            lea_order
        )
        .await,
        0
    );
    assert_eq!(
        visible(
            &app,
            "SELECT COUNT(*) FROM order_fiscal_facts WHERE id = $1",
            lea_order
        )
        .await,
        1
    );
    assert_eq!(
        recipient_copy(&app, confirmation).await,
        None,
        "queued mail copy erased"
    );
    let (token_hash, customer): (Option<Vec<u8>>, Option<Uuid>) =
        sqlx::query_as("SELECT tracking_token_hash, customer_id FROM orders WHERE id = $1")
            .bind(lea_order)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(token_hash.is_none() && customer.is_none());

    // The answer explains what is kept, why and until when; it goes to the reply address only.
    handling::record_recipient_notice(
        &app,
        h,
        id,
        "Prestataire d'envoi de courriels",
        "not_required",
        "Copie d'adresse effacée de la file d'envoi",
    )
    .await
    .unwrap();
    handling::close_request(
        &app,
        h,
        id,
        revision(&app, id).await,
        "partially_fulfilled",
        "Votre compte est effacé ; la commande et sa facture restent en archive restreinte.",
    )
    .await
    .unwrap();
    let response = latest_intent(&app, "privacy_response", id).await;
    run_email_job(&service, &app, response).await.unwrap();
    let sent = spy.sent.lock().unwrap();
    let (_, msg) = sent.last().unwrap();
    assert_eq!(msg.to, SHARED);
    assert!(msg.text_body.contains("archive restreinte"));
    assert!(msg.text_body.contains(&format!("Commande {lea_number}")));
    assert!(msg.text_body.contains("jusqu'au"));
    assert!(msg.text_body.contains("CNIL"));
    drop(sent);
    let _ = std::fs::remove_dir_all(media_dir);
}

// ============================================================================
// G2 — restricted archive closed to ordinary paths, audited access and exceptions
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn g2a_restricted_archive_is_unreachable_by_ordinary_paths(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool).await.unwrap();
    let app = connect_as_gelyan_app(&pool).await;
    let privacy = connect_as_privacy(&pool).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let admin = create_test_admin(&pool).await;
    grant(&privacy, admin).await;
    let h = Handler { admin_id: admin };
    let (order, number, total) =
        place_named_order(&app, "archive@example.invalid", "Inès", "Roux").await;
    pay_order(&app, order, total, admin).await;
    let invoice = invoice_of(&app, order, admin).await;
    let media_dir = std::env::temp_dir().join(format!("gelyan-privacy-test-{}", Uuid::now_v7()));
    let storage: Arc<dyn MediaStorage> = Arc::new(LocalMediaStorage::new(media_dir.clone()));
    render_pending(&app, &storage, invoice.id).await;
    let stale = intent_of(&app, "invoice", "invoice_id", invoice.id).await;
    let kind = gelyan_ext::AccountingDocumentKind::Invoice;
    let sealed =
        gelyan_core::accounting::facturx::download_pdf(&app, storage.as_ref(), kind, invoice.id)
            .await
            .unwrap();
    let ctx = gelyan_core::DashboardContext {
        demo_mode: false,
        search_engine: None,
        stripe_provider: None,
        worker_heartbeat: None,
    };
    let before = gelyan_core::get_admin_dashboard(&app, &ctx)
        .await
        .unwrap()
        .activity_7d
        .orders_count;

    // Restriction by the routine (purpose ended), clock-independent fixture through SQL.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE orders SET restricted_at = transaction_timestamp(), restriction_reason = 'purpose_ended' WHERE id = $1")
        .bind(order).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();

    for sql in [
        "SELECT COUNT(*) FROM orders WHERE id = $1",
        "SELECT COUNT(*) FROM order_items WHERE order_id = $1",
        "SELECT COUNT(*) FROM order_payments WHERE order_id = $1",
        "SELECT COUNT(*) FROM order_status_history WHERE order_id = $1",
        "SELECT COUNT(*) FROM invoices WHERE order_id = $1",
        "SELECT COUNT(*) FROM shipments WHERE order_id = $1",
        "SELECT COUNT(*) FROM invoice_items ii JOIN invoices i ON i.id = ii.invoice_id WHERE i.order_id = $1",
    ] {
        assert_eq!(visible(&app, sql, order).await, 0, "{sql}");
    }
    assert!(
        gelyan_core::get_admin_order_detail(&app, order)
            .await
            .is_err()
    );
    assert!(gelyan_core::get_invoice(&app, invoice.id).await.is_err());
    let filter = gelyan_core::AdminOrderListFilter {
        q: Some(number.clone()),
        ..Default::default()
    };
    assert_eq!(
        gelyan_core::list_admin_orders(&app, &filter)
            .await
            .unwrap()
            .1,
        0
    );
    let export = gelyan_core::AdminOrderExport::prepare(&app, &filter)
        .await
        .unwrap();
    let (sender, mut rows) = tokio::sync::mpsc::channel(10);
    export.stream(&sender).await.unwrap();
    drop(sender);
    assert!(rows.recv().await.is_none());
    assert!(
        gelyan_core::accounting::facturx::download_pdf(&app, storage.as_ref(), kind, invoice.id)
            .await
            .is_err()
    );
    let archived = gelyan_core::accounting::facturx::download_archived_pdf(
        &privacy,
        storage.as_ref(),
        kind,
        invoice.id,
        admin,
        "Synthetic archive inspection",
    )
    .await
    .unwrap();
    assert_eq!(archived.bytes, sealed.bytes);
    let spy = SpyTransport::new("smtp", "smtp:global:relay.example:587:starttls");
    let service = Arc::new(service_with(
        &app,
        mail_config(&app, "smtp").await,
        vec![spy.clone()],
        false,
        Some(storage),
    ));
    run_email_job(&service, &app, stale).await.unwrap();
    assert!(spy.sent.lock().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(media_dir);
    // Writes are refused too (no row is reachable).
    let touched = sqlx::query("UPDATE orders SET updated_at = now() WHERE id = $1")
        .bind(order)
        .execute(&app)
        .await
        .unwrap();
    assert_eq!(touched.rows_affected(), 0);
    // Fiscal aggregates still count it.
    let after = gelyan_core::get_admin_dashboard(&app, &ctx)
        .await
        .unwrap()
        .activity_7d
        .orders_count;
    assert_eq!(before, after);

    // Audited archive read by number with a purpose; nothing for a handler without grant.
    let other = create_test_admin(&pool).await;
    assert!(
        handling::find_archived_order(&privacy, Handler { admin_id: other }, &number, "contrôle")
            .await
            .is_err()
    );
    assert!(
        handling::find_archived_order(&privacy, h, &number, " ")
            .await
            .is_err()
    );
    let record = handling::find_archived_order(&privacy, h, &number, "Contrôle fiscal du 12/12")
        .await
        .unwrap();
    assert_eq!(record["order_number"], json!(number));
    let display = record["grand_total_display"]
        .as_str()
        .expect("server-side display");
    assert!(
        display.ends_with("\u{202f}€") && display.contains(','),
        "{display}"
    );
    assert_eq!(visible(&privacy, "SELECT COUNT(*) FROM privacy_audit_events WHERE action = 'archive_read' AND target_id = $1", order).await, 1);

    // A temporary exception never opens ordinary SQL reads.
    let x = handling::open_exception(
        &privacy,
        h,
        order,
        "dispute",
        "Litige ouvert par le client",
        14,
    )
    .await
    .unwrap();
    assert!(
        handling::open_exception(&privacy, h, order, "marketing", "x", 14)
            .await
            .is_err()
    );
    assert!(
        handling::open_exception(&privacy, h, order, "dispute", "x", 365)
            .await
            .is_err()
    );
    assert_eq!(
        visible(&app, "SELECT COUNT(*) FROM orders WHERE id = $1", order).await,
        0
    );
    assert_eq!(
        visible(
            &app,
            "SELECT COUNT(*) FROM invoices WHERE order_id = $1",
            order
        )
        .await,
        0
    );
    handling::close_exception(&privacy, h, x, "Litige clos")
        .await
        .unwrap();
    assert_eq!(
        visible(&app, "SELECT COUNT(*) FROM orders WHERE id = $1", order).await,
        0
    );

    // The restriction is one-way and the runtime cannot dispose, delete audit or grant itself.
    let mut tx = pool.begin().await.unwrap();
    assert!(
        sqlx::query(
            "UPDATE orders SET restricted_at = NULL, restriction_reason = NULL WHERE id = $1"
        )
        .bind(order)
        .execute(&mut *tx)
        .await
        .is_err()
    );
    tx.rollback().await.unwrap();
    assert!(
        sqlx::query("DELETE FROM privacy_audit_events")
            .execute(&app)
            .await
            .is_err()
    );
    assert!(sqlx::query("INSERT INTO privacy_erasure_journal (action, target_id) VALUES ('order_restricted', $1)")
        .bind(order).execute(&app).await.is_err());
    assert!(
        sqlx::query("UPDATE archive_access_exceptions SET ends_at = now() + interval '1 year'")
            .execute(&app)
            .await
            .is_err()
    );
    // Ordinary connections cannot read dossiers, grant access, or assume the privacy login.
    let rejected: (bool, bool, bool, bool) = sqlx::query_as(
        "SELECT has_table_privilege('gelyan_app', 'privacy_requests', 'SELECT'),
                has_function_privilege('gelyan_app', 'privacy_grant_access(uuid,uuid,uuid,text)', 'EXECUTE'),
                has_function_privilege('gelyan_app', 'privacy_begin_archive_target(uuid,text,text,uuid)', 'EXECUTE'),
                pg_has_role('gelyan_app', 'gelyan_privacy', 'MEMBER')",
    ).fetch_one(&app).await.unwrap();
    assert_eq!(rejected, (false, false, false, false));
    let privileges: Vec<(String, String)> = sqlx::query_as(
        "SELECT table_name::text, privilege_type::text FROM information_schema.role_table_grants
         WHERE grantee = 'gelyan_privacy' AND table_name IN ('privacy_erasure_journal', 'privacy_audit_events', 'privacy_requests')
         ORDER BY 1, 2",
    ).fetch_all(&pool).await.unwrap();
    assert_eq!(
        privileges,
        vec![
            ("privacy_audit_events".into(), "INSERT".into()),
            ("privacy_audit_events".into(), "SELECT".into()),
            ("privacy_erasure_journal".into(), "SELECT".into()),
            ("privacy_requests".into(), "INSERT".into()),
            ("privacy_requests".into(), "SELECT".into()),
        ]
    );

    let (unpaid, _, _) = place_named_order(&app, "expired@example.invalid", "Marc", "Roux").await;
    sqlx::query(
        "UPDATE orders SET restricted_at = transaction_timestamp(), restriction_reason = 'erasure',
         expires_at = transaction_timestamp() - interval '1 minute', tracking_token_hash = NULL
         WHERE id = $1",
    )
    .bind(unpaid)
    .execute(&pool)
    .await
    .unwrap();
    handling::open_exception(&privacy, h, unpaid, "open_payment", "Pending payment", 2)
        .await
        .unwrap();
    assert_eq!(
        gelyan_core::sweep_expired_unpaid_orders(&app, 10)
            .await
            .unwrap()
            .expired,
        0
    );
    assert_eq!(
        gelyan_core::sweep_expired_unpaid_orders(&privacy, 10)
            .await
            .unwrap()
            .expired,
        1
    );
}

// ============================================================================
// G2 — retention boundaries (fiscal year, DST, leap year, deferred delivery, younger memo)
// ============================================================================

async fn retention_at(pool: &PgPool, at: &str) -> String {
    sqlx::query_scalar(
        "SELECT to_char(compute_statutory_retention_until((SELECT id FROM legal_entities ORDER BY created_at LIMIT 1), $1::timestamptz) AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')",
    )
    .bind(at)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn set_fiscal_year_end(pool: &PgPool, month: i16, day: i16) {
    sqlx::query("UPDATE legal_entities SET timezone = 'Europe/Paris', fiscal_year_end_month = $1, fiscal_year_end_day = $2")
        .bind(month).bind(day).execute(pool).await.unwrap();
}

/// Owner-side clock fixture: make an order's retention end `offset` from the DB clock.
async fn shift_retention(pool: &PgPool, table: &str, id: Uuid, offset: &str) {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "ALTER TABLE {table} DISABLE TRIGGER USER"
    )))
    .execute(&mut *tx)
    .await
    .unwrap();
    let created = if table == "orders" {
        "created_at"
    } else {
        "issued_at"
    };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {table} SET {created} = now() + $2::interval - interval '11 years', retention_until = now() + $2::interval WHERE id = $1"
    )))
        .bind(id).bind(offset).execute(&mut *tx).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "ALTER TABLE {table} ENABLE TRIGGER USER"
    )))
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn g2b_retention_boundaries_are_exact(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool).await.unwrap();
    // Fiscal year ending 31 December, Paris: the last local minute belongs to the old year.
    set_fiscal_year_end(&pool, 12, 31).await;
    assert_eq!(
        retention_at(&pool, "2026-12-31T22:59:59Z").await,
        "2036-12-31T23:00:00Z"
    );
    assert_eq!(
        retention_at(&pool, "2026-12-31T23:00:00Z").await,
        "2037-12-31T23:00:00Z"
    );
    // A retention end falling on the spring DST change (Sunday 29 March 2037) is local midnight.
    set_fiscal_year_end(&pool, 3, 28).await;
    assert_eq!(
        retention_at(&pool, "2026-06-01T10:00:00Z").await,
        "2037-03-28T23:00:00Z"
    );
    // Fiscal year ending 29 February: 28 Feb in common years, 29 Feb in leap years.
    set_fiscal_year_end(&pool, 2, 29).await;
    assert_eq!(
        retention_at(&pool, "2027-01-10T10:00:00Z").await,
        "2037-02-28T23:00:00Z"
    );
    assert_eq!(
        retention_at(&pool, "2029-12-01T10:00:00Z").await,
        "2040-02-29T23:00:00Z"
    );
    set_fiscal_year_end(&pool, 12, 31).await;

    let app = connect_as_privacy(&pool).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let admin = create_test_admin(&pool).await;
    let (order, _, total) =
        place_named_order(&app, "boundary@example.invalid", "Paul", "Henry").await;
    pay_order(&app, order, total, admin).await;
    let invoice = invoice_of(&app, order, admin).await;

    let media_dir = std::env::temp_dir().join(format!("gelyan-cooldown-{}", Uuid::now_v7()));
    let storage: Arc<dyn MediaStorage> = Arc::new(LocalMediaStorage::new(media_dir.clone()));
    render_pending(&app, &storage, invoice.id).await;

    // The disposal login cannot bypass the deadline through the routine or an update.
    let due: bool = sqlx::query_scalar("SELECT privacy_anonymize_order($1)")
        .bind(order)
        .fetch_one(&app)
        .await
        .unwrap();
    assert!(!due);
    assert!(sqlx::query(
        "UPDATE orders SET anonymized_at = now(), contract_snapshot = '{\"anonymized\": true}'::jsonb,
            customer_email = 'anonymized@invalid', customer_first_name = 'ANONYMIZED', customer_last_name = 'ANONYMIZED',
            billing_address_snapshot = '{\"anonymized\": true}'::jsonb, shipping_address_snapshot = '{\"anonymized\": true}'::jsonb,
            tracking_token_hash = NULL, extension_data = '{}'::jsonb WHERE id = $1")
        .bind(order).execute(&app).await.is_err());

    // One hour before: not due. At the exact boundary (same transaction clock): due.
    shift_retention(&pool, "orders", order, "1 hour").await;
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT privacy_anonymize_order($1)")
            .bind(order)
            .fetch_one(&app)
            .await
            .unwrap()
    );
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("ALTER TABLE orders DISABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE orders SET created_at = transaction_timestamp() - interval '11 years', retention_until = transaction_timestamp() WHERE id = $1").bind(order).execute(&mut *tx).await.unwrap();
    sqlx::query("ALTER TABLE orders ENABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("SET LOCAL ROLE gelyan_privacy")
        .execute(&mut *tx)
        .await
        .unwrap();
    let at_boundary: bool = sqlx::query_scalar("SELECT privacy_anonymize_order($1)")
        .bind(order)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(at_boundary, "due exactly at retention_until");
    tx.rollback().await.unwrap();

    // Deferred delivery extends the order's retention: a due order becomes not due.
    shift_retention(&pool, "orders", order, "-1 second").await;
    let shipment = gelyan_core::create_shipment(
        &app,
        order,
        &CreateShipmentInput {
            items: None,
            source_code: None,
            carrier_code: Some("colissimo".into()),
            method_code: None,
            mark_as_shipped: true,
            tracks: vec![],
            comment: None,
            actor_admin_id: Some(admin),
            actor_name: Some("Admin".into()),
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE shipments SET delivered_at = now() WHERE id = $1")
        .bind(shipment.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT privacy_anonymize_order($1)")
            .bind(order)
            .fetch_one(&app)
            .await
            .unwrap()
    );

    // The order becomes due; its younger credit memo keeps its own deadline and stays personal.
    let registry = GelyanBuilder::new().build().expect("registry");
    let credit = gelyan_core::create_credit_memo(
        &app,
        &registry,
        order,
        &gelyan_core::CreateCreditMemoInput {
            invoice_id: invoice.id,
            items: vec![gelyan_core::CreditMemoItemInput {
                order_item_id: invoice.items[0].order_item_id,
                qty: Decimal::ONE,
                return_to_stock: false,
            }],
            shipping_refund_excl_tax: Decimal::ZERO,
            adjustment: None,
            refund_mode: gelyan_core::RefundMode::Offline,
            mark_offline_settled: false,
            bank_reference: None,
            reason: Some("Geste commercial pour Paul Henry".into()),
            actor_admin_id: Some(admin),
            actor_name: Some("Admin".into()),
        },
    )
    .await
    .expect("credit memo")
    .id;
    shift_retention(&pool, "orders", order, "-1 second").await;
    shift_retention(&pool, "invoices", invoice.id, "-1 second").await;
    let mut report = disposal::DisposalReport::default();
    disposal::dispose_due_records(&app, 100, &mut report)
        .await
        .unwrap();
    assert_eq!(report.orders_anonymized, 1);
    assert_eq!(report.documents_anonymized, 1);
    // Keep created_at recent in both cases. Recovery must use the scheduled
    // attempt, suppress active jobs and enqueue exactly once after cooldown.
    let mut tx = pool.begin().await.unwrap();
    let update = "UPDATE async_jobs SET status=$2,run_at=now()-make_interval(mins=>$3)
          WHERE job_type='accounting.purge_facturx_pdf' AND payload->>'document_id'=$1";
    let count = "SELECT count(*) FROM async_jobs WHERE job_type='accounting.purge_facturx_pdf'
          AND payload->>'document_id'=$1 AND status='pending'";
    for (status, minutes, expected) in [("pending", 120, 1_i64), ("dead", 30, 0), ("dead", 120, 1)]
    {
        let changed = sqlx::query(update)
            .bind(invoice.id.to_string())
            .bind(status)
            .bind(minutes)
            .execute(&mut *tx)
            .await
            .unwrap();
        assert_eq!(changed.rows_affected(), 1);
        sqlx::query("SET LOCAL ROLE gelyan_privacy")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("SELECT privacy_recover_facturx_purges(20)")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("RESET ROLE").execute(&mut *tx).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>(count)
                .bind(invoice.id.to_string())
                .fetch_one(&mut *tx)
                .await
                .unwrap(),
            expected
        );
    }
    tx.rollback().await.unwrap();
    std::fs::remove_dir_all(media_dir).unwrap();
    let (email, notes): (String, Option<String>) = sqlx::query_as(
        "SELECT o.customer_email, i.notes FROM orders o JOIN invoices i ON i.order_id = o.id WHERE o.id = $1",
    ).bind(order).fetch_one(&pool).await.unwrap();
    assert_eq!(email, "anonymized@invalid");
    assert!(notes.is_none() || notes.as_deref() == Some("[REDACTED]"));
    {
        let memo: (Option<OffsetDateTime>, Option<String>) =
            sqlx::query_as("SELECT anonymized_at, reason FROM credit_memos WHERE id = $1")
                .bind(credit)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(
            memo.0.is_none(),
            "a younger credit memo keeps its own deadline"
        );
        assert!(memo.1.unwrap_or_default().contains("Paul Henry"));
    }
    // History free text is redacted; amounts and numbers are preserved.
    let comments: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM order_status_history WHERE order_id = $1 AND comment IS NOT NULL AND comment_redacted_at IS NULL",
    ).bind(order).fetch_one(&pool).await.unwrap();
    assert_eq!(comments, 0);
    let (grand_total, number): (Decimal, String) =
        sqlx::query_as("SELECT grand_total, order_number FROM orders WHERE id = $1")
            .bind(order)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(grand_total, total.amount);
    assert!(!number.is_empty());
}

// ============================================================================
// G2 — injected mid-scrub failure, file deletion retry, restore then replay
// ============================================================================

struct FailingDelete;

#[async_trait]
impl MediaStorage for FailingDelete {
    async fn put(&self, _key: &str, _bytes: Vec<u8>, _mime: &str) -> Result<(), GelyanError> {
        Ok(())
    }
    async fn get(&self, _key: &str) -> Result<Option<Vec<u8>>, GelyanError> {
        Ok(None)
    }
    async fn delete(&self, _key: &str) -> Result<(), GelyanError> {
        Err(GelyanError::Internal {
            message: "disk unavailable".into(),
        })
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn g2c_failures_roll_back_and_replay_after_restore(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool).await.unwrap();
    let app = connect_as_privacy(&pool).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let admin = create_test_admin(&pool).await;
    grant(&app, admin).await;
    let h = Handler { admin_id: admin };
    let (order, _, total) = place_named_order(&app, "scrub@example.invalid", "Zoé", "Morel").await;
    pay_order(&app, order, total, admin).await;
    gelyan_core::add_order_comment(
        &app,
        order,
        "Client joignable au 06 00 00 00 00",
        Some(admin),
    )
    .await
    .ok();
    shift_retention(&pool, "orders", order, "-1 second").await;

    // Injected failure in the middle of the scrub: everything rolls back, nothing journaled.
    sqlx::query("CREATE FUNCTION test_fail_scrub() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'injected'; END $$")
        .execute(&pool).await.unwrap();
    sqlx::query("CREATE TRIGGER test_fail_scrub BEFORE UPDATE ON order_payments FOR EACH ROW EXECUTE FUNCTION test_fail_scrub()")
        .execute(&pool).await.unwrap();
    sqlx::query("CREATE TRIGGER test_fail_scrub_history BEFORE UPDATE ON order_status_history FOR EACH ROW EXECUTE FUNCTION test_fail_scrub()")
        .execute(&pool).await.unwrap();
    let mut report = disposal::DisposalReport::default();
    disposal::dispose_due_records(&app, 100, &mut report)
        .await
        .unwrap();
    assert_eq!(report.failures, 1);
    assert_eq!(report.orders_anonymized, 0);
    let (email, anonymized): (String, Option<OffsetDateTime>) =
        sqlx::query_as("SELECT customer_email, anonymized_at FROM orders WHERE id = $1")
            .bind(order)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(email, "scrub@example.invalid");
    assert!(anonymized.is_none());
    assert_eq!(
        visible(
            &pool,
            "SELECT COUNT(*) FROM privacy_erasure_journal WHERE target_id = $1",
            order
        )
        .await,
        0
    );
    sqlx::query("DROP TRIGGER test_fail_scrub ON order_payments")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DROP TRIGGER test_fail_scrub_history ON order_status_history")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE privacy_disposal_retries SET retry_at = clock_timestamp() WHERE record_type = 'order' AND record_id = $1")
        .bind(order).execute(&app).await.unwrap();
    let mut report = disposal::DisposalReport::default();
    disposal::dispose_due_records(&app, 100, &mut report)
        .await
        .unwrap();
    assert_eq!(report.orders_anonymized, 1, "replayed on the next run");

    // Export file deletion failure stays observable and is retried.
    let lea = account(&pool, "export@example.invalid", "Ana", "Lopez").await;
    let _ = lea;
    submit_request(
        &app,
        request(
            &[PrivacyRight::Portability, PrivacyRight::Erasure],
            "Ana",
            "Lopez",
            "export@example.invalid",
        ),
    )
    .await
    .unwrap();
    let id = latest_request(&pool, "export@example.invalid").await;
    handling::verify_assisted(
        &app,
        h,
        id,
        revision(&app, id).await,
        "Appel au numéro du compte, code reçu par SMS",
    )
    .await
    .unwrap();
    handling::verify_reply_address(
        &app,
        h,
        id,
        revision(&app, id).await,
        "Confirmed control of the reply mailbox in the synthetic assisted workflow",
    )
    .await
    .unwrap();
    approve_record(&app, h, id, "customer", lea).await;
    let media_dir = std::env::temp_dir().join(format!("gelyan-privacy-test-{}", Uuid::now_v7()));
    let storage: Arc<dyn MediaStorage> = Arc::new(LocalMediaStorage::new(media_dir.clone()));
    let export_id = export::prepare_export(&app, storage.as_ref(), h, id, revision(&app, id).await)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("ALTER TABLE privacy_exports DISABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE privacy_exports SET created_at = created_at - interval '25 hours', expires_at = expires_at - interval '25 hours' WHERE id = $1")
        .bind(export_id).execute(&mut *tx).await.unwrap();
    sqlx::query("ALTER TABLE privacy_exports ENABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut report = disposal::DisposalReport::default();
    disposal::expire_exports(&app, Some(&FailingDelete), 10, &mut report)
        .await
        .unwrap();
    assert_eq!(report.export_delete_failures, 1);
    let health = disposal::disposal_health(&app).await.unwrap();
    assert_eq!(health["export_delete_failures"], json!(1));
    sqlx::query("UPDATE privacy_exports SET delete_retry_at = now() WHERE id = $1")
        .bind(export_id)
        .execute(&app)
        .await
        .unwrap();
    let mut report = disposal::DisposalReport::default();
    disposal::expire_exports(&app, Some(storage.as_ref()), 10, &mut report)
        .await
        .unwrap();
    assert_eq!(report.exports_deleted, 1);
    let key: String = sqlx::query_scalar("SELECT storage_key FROM privacy_exports WHERE id = $1")
        .bind(export_id)
        .fetch_one(&app)
        .await
        .unwrap();
    assert!(
        storage.get(&key).await.unwrap().is_none(),
        "object removed even though never downloaded"
    );

    let export_retry = handling::execute_erasure(&app, h, id, revision(&app, id).await).await;
    assert_eq!(
        code_of(&export_retry.unwrap_err()),
        "privacy_export_required_first"
    );
    let next_export =
        export::prepare_export(&app, storage.as_ref(), h, id, revision(&app, id).await)
            .await
            .unwrap();
    let key_for_download = gelyan_core::privacy::CapabilityKey::new([2; 32]);
    let download = key_for_download.issue(
        gelyan_core::privacy::CapabilityPurpose::Download,
        next_export,
    );
    export::download_export(&app, storage.as_ref(), &key_for_download, &download)
        .await
        .unwrap();
    // Erasure, then a restore from a backup that predates it, then journal replay.
    handling::execute_erasure(&app, h, id, revision(&app, id).await)
        .await
        .unwrap();
    storage
        .put(
            &key,
            b"synthetic restored copy".to_vec(),
            "application/json",
        )
        .await
        .unwrap();
    let journal = disposal::read_journal(&app).await.unwrap();
    assert!(
        journal
            .iter()
            .any(|e| e.action == "customer_erased" && e.target_id == lea)
    );
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("ALTER TABLE customers DISABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE customers SET email = 'export@example.invalid', first_name = 'Ana', last_name = 'Lopez', anonymized_at = NULL, is_active = TRUE WHERE id = $1")
        .bind(lea).execute(&mut *tx).await.unwrap();
    sqlx::query("ALTER TABLE customers ENABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO customer_addresses (customer_id, first_name, last_name, street_line1, city, postcode, country_code) VALUES ($1, 'Ana', 'Lopez', '1 rue', 'Nice', '06000', 'FR')")
        .bind(lea).execute(&mut *tx).await.unwrap();
    sqlx::query("UPDATE sessions SET revoked_at = NULL WHERE subject_id = $1")
        .bind(lea)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let applied = disposal::replay_journal(&pool, storage.as_ref(), &journal)
        .await
        .unwrap();
    assert!(applied >= 1);
    assert!(storage.get(&key).await.unwrap().is_none());
    let email: String = sqlx::query_scalar("SELECT email FROM customers WHERE id = $1")
        .bind(lea)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(email.starts_with("erased-"));
    assert_eq!(
        visible(
            &pool,
            "SELECT COUNT(*) FROM customer_addresses WHERE customer_id = $1",
            lea
        )
        .await,
        0
    );
    assert_eq!(
        visible(
            &pool,
            "SELECT COUNT(*) FROM sessions WHERE subject_id = $1 AND revoked_at IS NULL",
            lea
        )
        .await,
        0
    );
    // Replaying twice changes nothing more.
    let again = disposal::replay_journal(&pool, storage.as_ref(), &journal)
        .await
        .unwrap();
    let email2: String = sqlx::query_scalar("SELECT email FROM customers WHERE id = $1")
        .bind(lea)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(email, email2);
    let _ = again;
    let _ = std::fs::remove_dir_all(media_dir);
}

// ============================================================================
// G2 — finite evidence periods, reviewed holds and controlled disposal
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn g2d_holds_and_evidence_periods_bound_disposal(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool).await.unwrap();
    let app = connect_as_privacy(&pool).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let admin = create_test_admin(&pool).await;
    grant(&app, admin).await;
    let h = Handler { admin_id: admin };
    let (order, _, total) = place_named_order(&app, "hold@example.invalid", "Eva", "Blanc").await;
    pay_order(&app, order, total, admin).await;
    shift_retention(&pool, "orders", order, "-1 second").await;

    // A reasoned hold with a review date stops disposal; releasing it lets disposal run.
    assert!(
        handling::place_hold(&app, h, "order", order, "Contentieux", 400)
            .await
            .is_err()
    );
    let hold = handling::place_hold(
        &app,
        h,
        "order",
        order,
        "Contentieux prud'homal en cours",
        90,
    )
    .await
    .unwrap();
    let mut report = disposal::DisposalReport::default();
    disposal::dispose_due_records(&app, 100, &mut report)
        .await
        .unwrap();
    assert_eq!(report.orders_anonymized, 0);
    assert_eq!(handling::list_holds(&app, h).await.unwrap().len(), 1);
    handling::release_hold(&app, h, hold, "Contentieux clos")
        .await
        .unwrap();
    disposal::dispose_due_records(&app, 100, &mut report)
        .await
        .unwrap();
    assert_eq!(report.orders_anonymized, 1);

    // Evidence periods are finite and justified; the runtime cannot set an out-of-range value.
    let policies = handling::list_retention_policies(&app, h).await.unwrap();
    assert_eq!(policies.len(), 3);
    assert!(
        policies
            .iter()
            .all(|p| (30..=3650).contains(&p.retention_days) && !p.justification.is_empty())
    );
    assert!(
        handling::update_retention_policy(&app, h, "privacy_request", 10, "trop court")
            .await
            .is_err()
    );
    handling::update_retention_policy(
        &app,
        h,
        "privacy_request",
        1095,
        "Trois ans validés par le DPO",
    )
    .await
    .unwrap();

    // A closed privacy file past its period is disposed; the skeleton keeps no personal data.
    submit_request(
        &app,
        request(
            &[PrivacyRight::Access],
            "Eva",
            "Blanc",
            "hold@example.invalid",
        ),
    )
    .await
    .unwrap();
    let id = latest_request(&pool, "hold@example.invalid").await;
    handling::close_request(
        &app,
        h,
        id,
        revision(&app, id).await,
        "refused",
        "Identité non vérifiée dans le délai",
    )
    .await
    .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("ALTER TABLE privacy_requests DISABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE privacy_requests SET closed_at = closed_at - interval '1100 days' WHERE id = $1",
    )
    .bind(id)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("ALTER TABLE privacy_requests ENABLE TRIGGER USER")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(
        sqlx::query(
            "UPDATE privacy_requests SET disposed_at = now(), revision = revision + 1 WHERE id = $1"
        )
        .bind(id)
        .execute(&app)
        .await
        .is_err(),
        "the runtime never disposes directly"
    );
    let mut report = disposal::DisposalReport::default();
    disposal::dispose_due_records(&app, 100, &mut report)
        .await
        .unwrap();
    assert_eq!(report.privacy_requests_disposed, 1);
    let (email, name): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT reply_email, given_name FROM privacy_requests WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(email.is_none() && name.is_none());
    let copies: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM email_outbox_recipients r JOIN email_outbox e ON e.id = r.email_id
         WHERE e.payload ->> 'privacy_request_id' = $1 AND r.recipient_email IS NOT NULL",
    )
    .bind(id.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(copies, 0);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn l2_worker_completes_the_entire_privacy_sweep(pool: PgPool) {
    let runtime = connect_as_privacy(&pool).await;
    disposal::run_disposal(&runtime, None, disposal::DisposalConfig::default())
        .await
        .unwrap();
}

// ============================================================================
// P1.4a — account messages and activity in the access copy; erasure ends tracking
// (review PR #58: P14A-027, P14A-028, P14A-055)
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p14a_account_copy_and_erasure_end_to_end(pool: PgPool) {
    use gelyan_core::accounts::lifecycle::RegistrationInput;
    use gelyan_core::accounts::sessions::ClientInfo;
    use gelyan_core::accounts::{AccountError, AccountsService, TokenPurpose, resolve_store_scope};

    const EMAIL: &str = "compte@example.invalid";
    const PASSWORD: &str = "Kopang-Granit-2026";
    gelyan_core::install_test_catalog(&pool).await.unwrap();
    let app = connect_as_privacy(&pool).await;
    let runtime = connect_as_gelyan_app(&pool).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let admin = create_test_admin(&pool).await;
    grant(&app, admin).await;
    let h = Handler { admin_id: admin };
    let media_dir = std::env::temp_dir().join(format!("gelyan-privacy-p14a-{}", Uuid::now_v7()));
    let storage: Arc<dyn MediaStorage> = Arc::new(LocalMediaStorage::new(media_dir.clone()));
    let spy = SpyTransport::new("smtp", "smtp:global:relay.example:587:starttls");
    let config = mail_config(&app, "smtp").await;
    let key = config.privacy_capability_key();
    let service = Arc::new(service_with(
        &app,
        config.clone(),
        vec![spy.clone()],
        false,
        Some(storage.clone()),
    ));

    // A verified account that signed in, and a guest order of the same person with its link.
    let accounts = AccountsService::new(runtime.clone(), config.account_keys());
    let scope = resolve_store_scope(&runtime, None).await.unwrap();
    accounts
        .register(
            &scope,
            &RegistrationInput {
                email: EMAIL.to_owned(),
                password: PASSWORD.to_owned(),
                first_name: "Léa".to_owned(),
                last_name: "Martin".to_owned(),
                company_name: None,
                siren: None,
                vat_number: None,
                order_id: None,
                order_token: None,
            },
        )
        .await
        .unwrap();
    let customer: Uuid = sqlx::query_scalar("SELECT id FROM customers WHERE email = $1")
        .bind(EMAIL)
        .fetch_one(&runtime)
        .await
        .unwrap();
    let token_row: Uuid =
        sqlx::query_scalar("SELECT id FROM customer_tokens WHERE customer_id = $1")
            .bind(customer)
            .fetch_one(&runtime)
            .await
            .unwrap();
    let link = accounts
        .keys()
        .tokens
        .issue(TokenPurpose::EmailVerification, token_row);
    let client = ClientInfo {
        ip: None,
        user_agent: Some("Navigateur de test".to_owned()),
    };
    accounts
        .verify_email(&scope, link.expose(), PASSWORD, &client)
        .await
        .unwrap();
    let (order, number, _) = place_named_order(&app, EMAIL, "Léa", "Martin").await;
    accounts
        .request_tracking_link(&scope, &number, EMAIL, None)
        .await
        .unwrap();
    let link_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM order_tracking_tokens WHERE order_id = $1 AND revoked_at IS NULL",
    )
    .bind(order)
    .fetch_one(&runtime)
    .await
    .unwrap();
    let tracking = accounts
        .keys()
        .tokens
        .issue(TokenPurpose::OrderTracking, link_id);
    accounts.tracking_lookup(tracking.expose()).await.unwrap();

    // A second account, not included, has its own messages.
    accounts
        .register(
            &scope,
            &RegistrationInput {
                email: "autre-compte@example.invalid".to_owned(),
                password: PASSWORD.to_owned(),
                first_name: "Hugo".to_owned(),
                last_name: "Bernard".to_owned(),
                company_name: None,
                siren: None,
                vat_number: None,
                order_id: None,
                order_token: None,
            },
        )
        .await
        .unwrap();

    // Access + erasure request, verified, records reviewed.
    submit_request(
        &app,
        request(
            &[PrivacyRight::Access, PrivacyRight::Erasure],
            "Léa",
            "Martin",
            EMAIL,
        ),
    )
    .await
    .unwrap();
    let id = latest_request(&pool, EMAIL).await;
    let token = deliver_token(
        &service,
        &spy,
        &app,
        "privacy_verification",
        id,
        "/confidentialite/verification",
    )
    .await;
    confirm_verification(&app, &key, &token).await.unwrap();
    let detail = handling::get_request(&app, h, id).await.unwrap();
    for record in &detail.records {
        if record.decision == "pending" {
            approve_record(&app, h, id, &record.record_type, record.record_id).await;
        }
    }
    assert!(detail.records.iter().any(|r| r.record_id == customer));
    assert!(detail.records.iter().any(|r| r.record_id == order));

    export::prepare_export(&app, storage.as_ref(), h, id, revision(&app, id).await)
        .await
        .unwrap();
    let dl = deliver_token(
        &service,
        &spy,
        &app,
        "privacy_export_ready",
        id,
        "/confidentialite/telechargement",
    )
    .await;
    let file = export::download_export(&app, storage.as_ref(), &key, &dl)
        .await
        .unwrap();
    let text = String::from_utf8(file.bytes.clone()).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&file.bytes).unwrap();
    assert_eq!(doc["format_version"], json!("2.6"));
    // P14A-027: the account's own messages are listed (metadata only).
    let messages = doc["access"]["messages"].as_array().unwrap();
    let verification: Vec<_> = messages
        .iter()
        .filter(|m| m["message"] == "email_verification")
        .collect();
    assert_eq!(verification.len(), 1, "only the included account's message");
    assert!(
        messages
            .iter()
            .any(|m| m["message"] == "guest_tracking_link")
    );
    // P14A-028: account activity, access only.
    let activity = doc["access"]["account_activity"].as_array().unwrap();
    assert_eq!(activity.len(), 1);
    assert_eq!(activity[0]["email"], EMAIL);
    for date in ["created_at", "email_verified_at", "last_login_at"] {
        assert!(activity[0][date].is_string(), "{date}");
    }
    assert!(activity[0]["password_changed_at"].is_null());
    let sessions = activity[0]["open_sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["device"], "Navigateur de test");
    assert!(doc.get("portability").is_none());
    let portable = export::portable_subset(&doc["access"]);
    assert!(portable.get("account_activity").is_none());
    for secret in [
        "autre-compte",
        "Hugo",
        "token_hash",
        "argon2",
        "#t=",
        link.expose(),
        tracking.expose(),
    ] {
        assert!(!text.contains(secret), "{secret} leaked into the export");
    }

    // P14A-021: the throttle rows of the included account are found and deleted, never those
    // of another person (the API does this before and after the erasure).
    for address in [EMAIL, "autre-compte@example.invalid"] {
        let _ = accounts
            .login(&scope, address, "not-the-password", &client)
            .await;
    }
    let throttles = || async {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM customer_login_throttles")
            .fetch_one(&runtime)
            .await
            .unwrap()
    };
    // Léa: her login and tracking-link counters; Hugo: his login counter.
    assert_eq!(throttles().await, 3);
    let subjects = gelyan_core::accounts::throttle::subjects_of_privacy_request(
        &app,
        &runtime,
        &config.account_throttle_key(),
        id,
    )
    .await
    .unwrap();
    assert!(!subjects.is_empty());
    assert_eq!(
        gelyan_core::accounts::throttle::forget(&runtime, &subjects)
            .await
            .unwrap(),
        2
    );
    assert_eq!(throttles().await, 1, "the other person's counter stays");
    assert_eq!(
        gelyan_core::accounts::throttle::forget(&runtime, &subjects)
            .await
            .unwrap(),
        0,
        "idempotent"
    );

    // P14A-055: erasure through the P1.3c routine ends tracking and the account.
    handling::execute_erasure(&app, h, id, revision(&app, id).await)
        .await
        .unwrap();
    assert!(matches!(
        accounts.tracking_lookup(tracking.expose()).await,
        Err(AccountError::TrackingLinkInvalid)
    ));
    assert!(matches!(
        accounts.login(&scope, EMAIL, PASSWORD, &client).await,
        Err(AccountError::InvalidCredentials)
    ));
    let (restricted, owner): (bool, Option<Uuid>) =
        sqlx::query_as("SELECT restricted_at IS NOT NULL, customer_id FROM orders WHERE id = $1")
            .bind(order)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(restricted, "the order is kept in the restricted archive");
    assert_eq!(owner, None);
    assert_eq!(
        visible(
            &runtime,
            "SELECT COUNT(*) FROM customer_tokens WHERE customer_id = $1",
            customer
        )
        .await,
        0
    );
    // A new request for a new link is silent and sends nothing for an archived order.
    accounts
        .request_tracking_link(&scope, &number, EMAIL, None)
        .await
        .unwrap();
    assert_eq!(
        visible(
            &runtime,
            "SELECT COUNT(*) FROM order_tracking_tokens WHERE order_id = $1 AND revoked_at IS NULL",
            order
        )
        .await,
        0
    );
    let _ = std::fs::remove_dir_all(media_dir);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p1_4g_contact_messages_are_exported_and_erased_by_address(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool).await.unwrap();
    let app = connect_as_gelyan_app(&pool).await;
    let privacy = connect_as_privacy(&pool).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let admin = create_test_admin(&pool).await;
    grant(&privacy, admin).await;
    let h = Handler { admin_id: admin };
    let store_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM stores WHERE is_active ORDER BY is_default DESC, created_at, id LIMIT 1",
    )
    .fetch_one(&app)
    .await
    .unwrap();
    let _included_account = account(&pool, "compte@example.invalid", "Léa", "Martin").await;
    let lea_message = Uuid::now_v7();
    let other_message = Uuid::now_v7();
    let account_message = Uuid::now_v7();
    let second_store: Uuid = sqlx::query_scalar(
        "INSERT INTO stores (channel_id, code, name, locale, base_url, is_default, is_active)
         SELECT channel_id, 'p14g_privacy_second_store', name, locale, base_url, FALSE, TRUE
         FROM stores WHERE id = $1 RETURNING id",
    )
    .bind(store_id)
    .fetch_one(&app)
    .await
    .unwrap();
    let other_store_message = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO contact_messages (id, store_id, name, email, subject, message, created_at)
         VALUES ($1, $2, 'Léa', 'lea@example.invalid', 'product', 'Question export E2E', now()),
                ($3, $2, 'Hugo', 'hugo@example.invalid', 'other', 'Autre message', now()),
                ($4, $2, 'Léa', 'compte@example.invalid', 'other', 'Question compte E2E', now()),
                ($5, $6, 'Léa', 'lea@example.invalid', 'other', 'Autre vendeur', now())",
    )
    .bind(lea_message)
    .bind(store_id)
    .bind(other_message)
    .bind(account_message)
    .bind(other_store_message)
    .bind(second_store)
    .execute(&app)
    .await
    .unwrap();
    let direct_delete = sqlx::query("DELETE FROM contact_messages WHERE id = $1")
        .bind(lea_message)
        .execute(&privacy)
        .await;
    assert!(
        direct_delete.is_err(),
        "the privacy role deletes contact messages only through the journaled helper"
    );
    let direct_purge = sqlx::query_scalar::<_, i64>("SELECT contact_purge_messages($1)")
        .bind(store_id)
        .fetch_one(&privacy)
        .await;
    assert!(
        direct_purge.is_err(),
        "the privacy role cannot invoke the unjournaled housekeeping purge"
    );
    let helper_exists: bool = sqlx::query_scalar(
        "SELECT to_regprocedure('privacy_erase_contact_messages(uuid,text[])') IS NOT NULL",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        !helper_exists,
        "the unguarded, caller-supplied-address helper must not exist"
    );
    let null_request = sqlx::query("SELECT privacy_execute_erasure(NULL, $1)")
        .bind(admin)
        .execute(&privacy)
        .await;
    assert!(
        null_request.is_err(),
        "the privacy role cannot erase without an authorised request"
    );
    let media_dir = std::env::temp_dir().join(format!("gelyan-privacy-p14g-{}", Uuid::now_v7()));
    let storage: Arc<dyn MediaStorage> = Arc::new(LocalMediaStorage::new(media_dir.clone()));

    submit_request(
        &privacy,
        request(
            &[PrivacyRight::Access],
            "Léa",
            "Martin",
            "lea@example.invalid",
        ),
    )
    .await
    .unwrap();
    let access_id = latest_request(&pool, "lea@example.invalid").await;
    handling::verify_assisted(
        &privacy,
        h,
        access_id,
        revision(&privacy, access_id).await,
        "Synthetic assisted identity evidence",
    )
    .await
    .unwrap();
    handling::verify_reply_address(
        &privacy,
        h,
        access_id,
        revision(&privacy, access_id).await,
        "Synthetic confirmation of the reply mailbox",
    )
    .await
    .unwrap();
    let export_id = export::prepare_export(
        &privacy,
        storage.as_ref(),
        h,
        access_id,
        revision(&privacy, access_id).await,
    )
    .await
    .unwrap();
    let key = gelyan_core::privacy::CapabilityKey::new([9; 32]);
    let token = key.issue(gelyan_core::privacy::CapabilityPurpose::Download, export_id);
    let file = export::download_export(&privacy, storage.as_ref(), &key, &token)
        .await
        .unwrap();
    let document: serde_json::Value = serde_json::from_slice(&file.bytes).unwrap();
    let messages = document["access"]["contact_messages"]
        .as_array()
        .expect("contact_messages array");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["email"], json!("lea@example.invalid"));
    assert_eq!(messages[0]["message"], json!("Question export E2E"));
    assert_eq!(
        document["format_version"],
        json!(gelyan_core::privacy::export::FORMAT_VERSION)
    );

    submit_request(
        &privacy,
        request(
            &[PrivacyRight::Erasure],
            "Léa",
            "Martin",
            "lea@example.invalid",
        ),
    )
    .await
    .unwrap();
    let erasure_id = sqlx::query_scalar(
        "SELECT id FROM privacy_requests WHERE reply_email = 'lea@example.invalid'
         ORDER BY received_at DESC, id DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    handling::verify_assisted(
        &privacy,
        h,
        erasure_id,
        revision(&privacy, erasure_id).await,
        "Synthetic assisted identity evidence",
    )
    .await
    .unwrap();
    handling::verify_reply_address(
        &privacy,
        h,
        erasure_id,
        revision(&privacy, erasure_id).await,
        "Synthetic confirmation of the reply mailbox for erasure",
    )
    .await
    .unwrap();
    handling::add_record(
        &privacy,
        h,
        erasure_id,
        revision(&privacy, erasure_id).await,
        "customer",
        "compte@example.invalid",
        "Included account of the same requester",
    )
    .await
    .unwrap();
    handling::execute_erasure(
        &privacy,
        h,
        erasure_id,
        revision(&privacy, erasure_id).await,
    )
    .await
    .unwrap();
    let remaining: Vec<String> =
        sqlx::query_scalar("SELECT email FROM contact_messages WHERE store_id = $1 ORDER BY email")
            .bind(store_id)
            .fetch_all(&app)
            .await
            .unwrap();
    assert_eq!(remaining, vec!["hugo@example.invalid".to_owned()]);
    let other_store_remaining: Vec<String> =
        sqlx::query_scalar("SELECT email FROM contact_messages WHERE store_id = $1 ORDER BY email")
            .bind(second_store)
            .fetch_all(&app)
            .await
            .unwrap();
    assert_eq!(
        other_store_remaining,
        vec!["lea@example.invalid".to_owned()],
        "erasure in one store must not erase the same address at another store"
    );

    // Simulate a restore from a backup taken before the erasure: the messages come back, the
    // journal replay must erase them again and report the state satisfied.
    sqlx::query(
        "INSERT INTO contact_messages (id, store_id, name, email, subject, message, created_at)
         VALUES ($1, $2, 'Léa', 'lea@example.invalid', 'product', 'Question export E2E', now()),
                ($3, $2, 'Léa', 'compte@example.invalid', 'other', 'Question compte E2E', now())",
    )
    .bind(lea_message)
    .bind(store_id)
    .bind(account_message)
    .execute(&app)
    .await
    .unwrap();
    let contact_journal: Vec<_> = disposal::read_journal(&pool)
        .await
        .unwrap()
        .into_iter()
        .filter(|entry| entry.action == "contact_message_deleted")
        .collect();
    assert_eq!(contact_journal.len(), 2, "both addresses are journaled");
    let applied = disposal::replay_journal(&pool, storage.as_ref(), &contact_journal)
        .await
        .unwrap();
    assert_eq!(applied, 2);
    let remaining: Vec<String> =
        sqlx::query_scalar("SELECT email FROM contact_messages WHERE store_id = $1 ORDER BY email")
            .bind(store_id)
            .fetch_all(&app)
            .await
            .unwrap();
    assert_eq!(remaining, vec!["hugo@example.invalid".to_owned()]);
    let other_store_remaining: Vec<String> =
        sqlx::query_scalar("SELECT email FROM contact_messages WHERE store_id = $1 ORDER BY email")
            .bind(second_store)
            .fetch_all(&app)
            .await
            .unwrap();
    assert_eq!(
        other_store_remaining,
        vec!["lea@example.invalid".to_owned()],
        "journal replay also stays inside the request store"
    );

    // An assisted identity check proves the person, not the reply address. Erasing an unverified
    // reply address must not delete a third party's messages.
    let unverified_email = "sans-preuve-adresse@example.invalid";
    let unverified_message = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO contact_messages (id, store_id, name, email, subject, message, created_at)
         VALUES ($1, $2, 'Léa', $3, 'other', 'Adresse non vérifiée', now())",
    )
    .bind(unverified_message)
    .bind(store_id)
    .bind(unverified_email)
    .execute(&app)
    .await
    .unwrap();
    submit_request(
        &privacy,
        request(&[PrivacyRight::Erasure], "Léa", "Martin", unverified_email),
    )
    .await
    .unwrap();
    let unverified_id = latest_request(&pool, unverified_email).await;
    handling::verify_assisted(
        &privacy,
        h,
        unverified_id,
        revision(&privacy, unverified_id).await,
        "Identity assistance without proof of control of the reply address",
    )
    .await
    .unwrap();
    let reply_verified: Option<time::OffsetDateTime> =
        sqlx::query_scalar("SELECT reply_verified_at FROM privacy_requests WHERE id = $1")
            .bind(unverified_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        reply_verified.is_none(),
        "assisted identity verification does not verify the reply address"
    );
    handling::execute_erasure(
        &privacy,
        h,
        unverified_id,
        revision(&privacy, unverified_id).await,
    )
    .await
    .unwrap();
    let unverified_still_there: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM contact_messages WHERE id = $1)")
            .bind(unverified_message)
            .fetch_one(&app)
            .await
            .unwrap();
    assert!(
        unverified_still_there,
        "an unverified reply address must not cause third-party deletion"
    );
    let _ = std::fs::remove_dir_all(media_dir);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn p1_4g_contact_order_link_is_scoped_to_store_and_address(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool).await.unwrap();
    let app = connect_as_gelyan_app(&pool).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let store_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM stores WHERE is_active ORDER BY is_default DESC, created_at, id LIMIT 1",
    )
    .fetch_one(&app)
    .await
    .unwrap();
    let second_store: Uuid = sqlx::query_scalar(
        "INSERT INTO stores (channel_id, code, name, locale, base_url, is_default, is_active)
         SELECT channel_id, 'p14g_privacy_second', name, locale, base_url, FALSE, TRUE
         FROM stores WHERE id = $1 RETURNING id",
    )
    .bind(store_id)
    .fetch_one(&app)
    .await
    .unwrap();
    let (order_id, order_number, _) =
        place_named_order(&app, "commande@example.invalid", "Léa", "Martin").await;
    sqlx::query(
        "INSERT INTO contact_messages (id, store_id, name, email, subject, order_reference, message, created_at)
         VALUES (uuidv7(), $1, 'Léa', 'commande@example.invalid', 'order', $2, 'Bonne commande', now()),
                (uuidv7(), $1, 'Léa', 'autre@example.invalid', 'order', $2, 'Même référence, autre adresse', now()),
                (uuidv7(), $3, 'Léa', 'commande@example.invalid', 'order', $2, 'Autre boutique', now())",
    )
    .bind(store_id)
    .bind(&order_number)
    .bind(second_store)
    .execute(&app)
    .await
    .unwrap();

    let default_page =
        gelyan_core::contact::list_contact_messages(&app, store_id, "admin", 1, None, None)
            .await
            .unwrap();
    let linked = default_page
        .messages
        .iter()
        .find(|m| m.email == "commande@example.invalid")
        .expect("linked message");
    assert_eq!(linked.order_id, Some(order_id));
    let other_address = default_page
        .messages
        .iter()
        .find(|m| m.email == "autre@example.invalid")
        .expect("other address message");
    assert_eq!(
        other_address.order_id, None,
        "another address is never linked"
    );
    let other_store =
        gelyan_core::contact::list_contact_messages(&app, second_store, "admin", 1, None, None)
            .await
            .unwrap();
    assert_eq!(other_store.messages.len(), 1);
    assert_eq!(
        other_store.messages[0].order_id, None,
        "an order in another store is never linked"
    );
}

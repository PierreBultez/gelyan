use super::*;
use gelyan_core::invoicing::{
    CreateCreditMemoInput, CreditMemoItemInput, RefundMode, create_credit_memo_for_case,
};
use gelyan_core::withdrawals::{Declaration, RequestedItem, review, submit};

fn declaration(reference: &str) -> Declaration {
    Declaration {
        given_name: "Léa".into(),
        family_name: "Martin".into(),
        submitted_order_reference: reference.into(),
        receipt_email: "adresse-choisie@example.invalid".into(),
        requested_items: None,
        reason: None,
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn w1_receipt_survives_concurrent_replay_and_transport_outage(pool: PgPool) {
    gelyan_core::seed_baseline(&pool).await.unwrap();
    let app = connect_as_gelyan_app(&pool).await;
    let key = Uuid::new_v4();
    let mut statement = declaration("Référence inconnue\n<éléments complémentaires>");
    statement.requested_items = Some(vec![RequestedItem {
        description: "Pull bleu".into(),
        qty: 2,
    }]);
    statement.reason = Some("Motif fourni\nDeuxième ligne".into());

    let (a, b) = tokio::join!(
        submit(&app, key, statement.clone()),
        submit(&app, key, statement.clone())
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a.case_reference, b.case_reference);
    assert_eq!(a.confirmed_at, b.confirmed_at);
    let id = a.case_reference;
    let email_id = intent_of(&app, "withdrawal_acknowledgment", "withdrawal_id", id).await;
    assert_eq!(
        recipient_copy(&app, email_id).await.as_deref(),
        Some(statement.receipt_email.as_str())
    );
    assert_eq!(job_status(&app, email_id).await, vec!["pending".to_owned()]);
    assert_eq!(
        sqlx::query_scalar::<_, i16>(
            "SELECT priority FROM async_jobs WHERE payload ->> 'email_id' = $1"
        )
        .bind(email_id.to_string())
        .fetch_one(&app)
        .await
        .unwrap(),
        1
    );
    assert!(
        sqlx::query(
            "UPDATE withdrawal_requests SET confirmed_at = now(), reason = 'changed' WHERE id = $1"
        )
        .bind(id)
        .execute(&app)
        .await
        .is_err()
    );
    assert!(
        sqlx::query("DELETE FROM withdrawal_requests WHERE id = $1")
            .bind(id)
            .execute(&app)
            .await
            .is_err()
    );

    // A forged timestamp is replaced even if the request bypasses the Rust service.
    // The deferred check then refuses to commit a declaration without a receipt and review.
    let mut orphan = app.begin().await.unwrap();
    let stamped: bool = sqlx::query_scalar(
        "INSERT INTO withdrawal_requests (id, store_id, submission_key, given_name, family_name,
            submitted_order_reference, customer_email, confirmed_at, durable_receipt_content)
         SELECT $2, store_id, $3, given_name, family_name, submitted_order_reference, customer_email,
            '2000-01-01'::timestamptz, durable_receipt_content FROM withdrawal_requests WHERE id = $1
         RETURNING confirmed_at = transaction_timestamp()",
    ).bind(id).bind(Uuid::new_v4()).bind(Uuid::new_v4())
        .fetch_one(&mut *orphan).await.unwrap();
    assert!(stamped);
    let error = orphan.commit().await.unwrap_err();
    assert_eq!(
        error.as_database_error().unwrap().code().as_deref(),
        Some("23514")
    );

    let mut changed = statement.clone();
    changed.receipt_email = "different@example.invalid".into();
    assert!(
        matches!(submit(&app, key, changed).await, Err(GelyanError::Conflict { code, .. }) if code == "withdrawal_submission_changed")
    );

    let spy = SpyTransport::new("smtp", "smtp:global:relay.example:587:starttls");
    spy.script(Err(EmailTransportError::transient("smtp_connect_failed")));
    spy.script(Err(EmailTransportError::uncertain("smtp_outcome_unknown")));
    let service = Arc::new(service_with(
        &app,
        mail_config(&app, "smtp").await,
        vec![spy.clone()],
        false,
        None,
    ));
    assert!(run_email_job(&service, &app, email_id).await.is_err());
    // An independent declaration remains possible while delivery is degraded.
    assert_ne!(
        submit(&app, Uuid::new_v4(), declaration("Autre contrat"))
            .await
            .unwrap()
            .case_reference,
        id
    );
    run_email_job(&service, &app, email_id).await.unwrap();
    assert_eq!(state(&app, email_id).await.status, "uncertain");
    let admin_id = create_test_admin(&pool).await;
    retry_email_outbox(&app, email_id, admin_id, false, None)
        .await
        .unwrap();
    run_email_job(&service, &app, email_id).await.unwrap();
    let state = state(&app, email_id).await;
    assert_eq!(state.status, "sent");
    assert!(state.accepted_at.unwrap() >= a.confirmed_at);
    let file = review::detail(&app, id, None).await.unwrap();
    assert_eq!(file.email_history.last().unwrap().status, "sent");
    let sent = spy.sent.lock().unwrap();
    let first = &sent[0].1;
    let last = &sent.last().unwrap().1;
    assert_eq!(first.message_id, last.message_id);
    assert_eq!(first.text_body, last.text_body);
    assert_eq!(first.html_body, last.html_body);
    assert_eq!(first.to, statement.receipt_email);
    assert!(
        first
            .text_body
            .contains(&statement.submitted_order_reference)
    );
    assert!(first.text_body.contains(&a.confirmed_at_display));
    assert!(first.text_body.contains("UTC+"));
    assert!(first.text_body.contains("Pull bleu × 2"));
    assert!(
        first
            .html_body
            .as_ref()
            .unwrap()
            .contains("&lt;éléments complémentaires&gt;")
    );
}

fn command(id: Uuid, actor_id: Uuid, revision: i32) -> review::Command {
    review::Command {
        id,
        actor_id,
        channel: None,
        revision,
        reason: "Revue documentée".into(),
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn w2_concurrent_matching_credit_and_restock_are_single_effect(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool).await.unwrap();
    let app = connect_as_gelyan_app(&pool).await;
    let admin = create_test_admin(&app).await;
    let other_admin = create_test_admin(&app).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let (order, number, total) = place_bank_order(&app, "buyer@example.invalid", "v1.0-fr").await;
    pay_order(&app, order, total, admin).await;
    let invoice = invoice_of(&app, order, admin).await;
    let order_item_id = invoice.items[0].order_item_id;
    let id = submit(&app, Uuid::new_v4(), declaration(&number))
        .await
        .unwrap()
        .case_reference;
    let (first, second) = tokio::join!(
        review::match_order(
            &app,
            command(id, admin, 0),
            Some(&number),
            "Bon de commande"
        ),
        review::match_order(
            &app,
            command(id, other_admin, 0),
            Some(&number),
            "Date de commande"
        ),
    );
    assert_ne!(first.is_ok(), second.is_ok());
    let file = review::detail(&app, id, None).await.unwrap();
    assert!(
        file.summary
            .review_flags
            .iter()
            .any(|flag| flag == "missing_delivery")
    );

    let lines = || {
        vec![review::LineDecision {
            order_item_id,
            accepted_qty: 1,
            rejected_qty: 0,
            reason: "Article accepté".into(),
        }]
    };
    review::decide(&app, command(id, admin, 1), lines(), None)
        .await
        .unwrap();
    assert!(
        matches!(review::complete(&app, command(id, admin, 2), "Retour reçu").await,
        Err(GelyanError::Conflict { code, .. }) if code == "withdrawal_refund_pending")
    );

    let credit = |actor| CreateCreditMemoInput {
        invoice_id: invoice.id,
        items: vec![CreditMemoItemInput {
            order_item_id,
            qty: Decimal::ONE,
            return_to_stock: true,
        }],
        shipping_refund_excl_tax: Decimal::ZERO,
        adjustment: None,
        refund_mode: RefundMode::Offline,
        mark_offline_settled: true,
        bank_reference: Some("VIR-RETOUR-EXEMPLE".into()),
        reason: Some("Rétractation enregistrée".into()),
        actor_admin_id: Some(actor),
        actor_name: Some("Gestionnaire de test".into()),
    };
    let registry = GelyanBuilder::new().build().unwrap();
    let (credit_a, credit_b) = (credit(admin), credit(other_admin));
    let (first, second) = tokio::join!(
        create_credit_memo_for_case(&app, &registry, order, &credit_a, Some((id, None))),
        create_credit_memo_for_case(&app, &registry, order, &credit_b, Some((id, None))),
    );
    assert_ne!(first.is_ok(), second.is_ok(), "{first:?} / {second:?}");
    let file = review::detail(&app, id, None).await.unwrap();
    assert_eq!(file.credits.len(), 1);
    assert_eq!(file.credits[0].refund_status.as_deref(), Some("succeeded"));
    assert_eq!(file.credits[0].refund_mode.as_deref(), Some("offline"));
    let (credits, refunded): (i64, Decimal) =
        sqlx::query_as("SELECT count(*), sum(qty) FROM credit_memo_items WHERE order_item_id = $1")
            .bind(order_item_id)
            .fetch_one(&app)
            .await
            .unwrap();
    assert_eq!((credits, refunded), (1, Decimal::ONE));
    let released: Decimal =
        sqlx::query_scalar("SELECT qty_released_by_credit FROM order_items WHERE id = $1")
            .bind(order_item_id)
            .fetch_one(&app)
            .await
            .unwrap();
    assert_eq!(released, Decimal::ONE);
    review::complete(
        &app,
        command(id, admin, 2),
        "Expédition encore en préparation",
    )
    .await
    .unwrap();
    assert_eq!(
        review::detail(&app, id, None).await.unwrap().summary.status,
        "completed"
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn w2_mixed_basket_and_cross_merchant_case_require_review(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool).await.unwrap();
    let app = connect_as_gelyan_app(&pool).await;
    let admin = create_test_admin(&app).await;
    let first = first_physical_product(&app).await;
    let second: Uuid = sqlx::query_scalar(
        "SELECT p.id FROM products p JOIN inventory_items ii ON ii.product_id = p.id
         WHERE p.id <> $1 AND p.product_type = 'simple' AND p.status = 'active'
           AND NOT p.is_withdrawal_excluded AND ii.quantity - ii.reserved_qty >= 5
         ORDER BY p.id LIMIT 1",
    )
    .bind(first)
    .fetch_one(&app)
    .await
    .unwrap();
    sqlx::query("UPDATE products SET is_withdrawal_excluded = true, withdrawal_exclusion_reason = 'Personnalisé' WHERE id = $1")
        .bind(second).execute(&pool).await.unwrap();
    sqlx::query("UPDATE products SET is_withdrawal_excluded = false, withdrawal_exclusion_reason = NULL WHERE id = $1")
        .bind(first).execute(&pool).await.unwrap();
    let cart = add_cart_item(&app, None, None, first, Decimal::ONE, json!({}))
        .await
        .unwrap();
    let mut cart_with_both = add_cart_item(
        &app,
        cart.cart_token.as_deref(),
        None,
        second,
        Decimal::ONE,
        json!({}),
    )
    .await
    .unwrap();
    // Existing carts keep their original token.
    cart_with_both.cart_token = cart.cart_token;
    let (order, number, total) = place_bank_order_from_cart(
        &app,
        "mixte@example.invalid",
        "missing-information",
        cart_with_both,
    )
    .await;
    pay_order(&app, order, total, admin).await;
    let id = submit(&app, Uuid::new_v4(), declaration(&number))
        .await
        .unwrap()
        .case_reference;
    review::match_order(
        &app,
        command(id, admin, 0),
        Some(&number),
        "Bon et adresse vérifiés",
    )
    .await
    .unwrap();
    let file = review::detail(&app, id, None).await.unwrap();
    for flag in ["mixed_basket", "missing_information", "missing_delivery"] {
        assert!(
            file.summary.review_flags.iter().any(|value| value == flag),
            "{flag}"
        );
    }
    assert!(file.summary.deadline.is_none());
    // Two receipt dates fixed by the fixture. The second arrives after matching and is
    // authoritative even though the saved match had no deadline.
    for (index, line) in file.order_lines.iter().enumerate() {
        let delivered = if index == 0 {
            time::macros::datetime!(2026-04-15 10:00 UTC)
        } else {
            time::macros::datetime!(2026-04-17 10:00 UTC)
        };
        sqlx::query(
            "WITH shipment AS (
                INSERT INTO shipments (shipment_number, order_id, legal_entity_id, carrier_code,
                    method_code, shipping_address_snapshot, status, shipped_at, delivered_at)
                SELECT $2, id, legal_entity_id, 'standard', 'standard', shipping_address_snapshot,
                    'delivered', $3, $3 FROM orders WHERE id = $1 RETURNING id
             )
             INSERT INTO shipment_items (shipment_id, order_item_id, qty)
             SELECT id, $4, 1 FROM shipment",
        )
        .bind(order)
        .bind(format!("SPLIT-{index}"))
        .bind(delivered)
        .bind(line.id)
        .execute(&pool)
        .await
        .unwrap();
        if index == 0 {
            assert!(
                review::detail(&app, id, None)
                    .await
                    .unwrap()
                    .summary
                    .deadline
                    .is_none()
            );
        }
    }
    let file = review::detail(&app, id, None).await.unwrap();
    assert_eq!(
        file.summary.deadline,
        Some(time::macros::date!(2027 - 05 - 04))
    );
    assert!(
        file.summary
            .review_flags
            .iter()
            .any(|flag| flag == "non_working_day")
    );
    assert!(
        !file
            .summary
            .review_flags
            .iter()
            .any(|flag| flag == "missing_delivery")
    );

    let decisions = file
        .order_lines
        .iter()
        .map(|line| review::LineDecision {
            order_item_id: line.id,
            accepted_qty: i32::from(line.exclusion_reason.is_none()),
            rejected_qty: i32::from(line.exclusion_reason.is_some()),
            reason: line
                .exclusion_reason
                .clone()
                .unwrap_or_else(|| "Article retournable".into()),
        })
        .collect();
    review::decide(&app, command(id, admin, 1), decisions, None)
        .await
        .unwrap();
    assert_eq!(
        review::detail(&app, id, None).await.unwrap().summary.status,
        "approved"
    );

    let (original_channel, original_store): (Uuid, Uuid) =
        sqlx::query_as("SELECT channel_id, store_id FROM orders WHERE id = $1")
            .bind(order)
            .fetch_one(&app)
            .await
            .unwrap();
    let (foreign_channel, foreign_store): (Uuid, Uuid) = sqlx::query_as(
        "WITH le AS (
            INSERT INTO legal_entities (code, legal_name, contact_email)
            VALUES ('other', 'Other merchant', 'shop@example.invalid') RETURNING id
         ), c AS (
            INSERT INTO channels (legal_entity_id, code, name, base_currency, default_country)
            SELECT id, 'other', 'Other merchant', 'EUR', 'FR' FROM le RETURNING id
         )
         INSERT INTO stores (channel_id, code, name, base_url, is_default)
         SELECT id, 'other_fr', 'Other shop', 'https://other.example.invalid', true FROM c
         RETURNING channel_id, id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE stores SET is_active = false WHERE id <> $1")
        .bind(foreign_store)
        .execute(&pool)
        .await
        .unwrap();
    let other = submit(&app, Uuid::new_v4(), declaration(&number))
        .await
        .unwrap()
        .case_reference;
    assert!(
        review::detail(&app, other, Some(original_channel))
            .await
            .is_err()
    );
    assert!(
        review::detail(&app, other, Some(foreign_channel))
            .await
            .is_ok()
    );
    assert!(
        matches!(review::match_order(&app, command(other, admin, 0), Some(&number), "Vérification").await,
        Err(GelyanError::Conflict { code, .. }) if code == "withdrawal_order_unavailable")
    );
    let mut tx = app.begin().await.unwrap();
    sqlx::query("INSERT INTO withdrawal_actions (withdrawal_id, revision, actor_id, kind, reason) VALUES ($1, 1, $2, 'match', 'Vérification')")
        .bind(other).bind(admin).execute(&mut *tx).await.unwrap();
    let err = sqlx::query("UPDATE withdrawal_reviews SET order_id = $1, status = 'matched', revision = 1 WHERE withdrawal_id = $2")
        .bind(order).bind(other).execute(&mut *tx).await.unwrap_err();
    assert_eq!(
        err.as_database_error().unwrap().code().as_deref(),
        Some("23503")
    );
    tx.rollback().await.unwrap();
    assert!(
        sqlx::query("UPDATE withdrawal_reviews SET store_id = $1 WHERE withdrawal_id = $2")
            .bind(original_store)
            .bind(other)
            .execute(&app)
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn e2_withdrawal_recovers_from_a_real_loopback_smtp_refusal(pool: PgPool) {
    gelyan_core::seed_baseline(&pool).await.unwrap();
    let app = connect_as_gelyan_app(&pool).await;
    let receipt = submit(&app, Uuid::new_v4(), declaration("INCONNU-E2"))
        .await
        .unwrap();
    let id = intent_of(
        &app,
        "withdrawal_acknowledgment",
        "withdrawal_id",
        receipt.case_reference,
    )
    .await;
    let config = mail_config(&app, "smtp").await;
    let (port, _) = spawn_loopback_smtp(SmtpMode::TempFailMail451).await;
    let transport = |port| {
        Arc::new(SmtpEmailTransport::new(Arc::new(LoopbackProfile {
            port,
            calls: AtomicUsize::new(0),
        })))
    };
    let offline = Arc::new(service_with(
        &app,
        config.clone(),
        vec![transport(port)],
        false,
        None,
    ));
    assert!(run_email_job(&offline, &app, id).await.is_err());
    assert_eq!(state(&app, id).await.status, "pending");
    let health = gelyan_core::mail::mail_delivery_health(&app).await.unwrap();
    assert_eq!(health.status, gelyan_core::mail::MailHealthStatus::Degraded);
    assert_eq!(health.outstanding_receipts, 1);
    assert!(health.oldest_receipt_seconds.is_some());
    // Force scheduled attempts without sleeping through the exponential delays.
    for attempt in 2..=10 {
        let (port, _) = spawn_loopback_smtp(SmtpMode::TempFailMail451).await;
        let offline = Arc::new(service_with(
            &app,
            config.clone(),
            vec![transport(port)],
            false,
            None,
        ));
        assert!(run_email_job(&offline, &app, id).await.is_err());
        let waiting = state(&app, id).await;
        assert_eq!(waiting.attempts, attempt);
        assert_eq!(waiting.status, "pending");
    }
    let original: String = sqlx::query_scalar("SELECT message_id FROM email_outbox WHERE id=$1")
        .bind(id)
        .fetch_one(&app)
        .await
        .unwrap();
    let (port, mut messages) = spawn_loopback_smtp(SmtpMode::Accept).await;
    let restored = Arc::new(service_with(
        &app,
        config,
        vec![transport(port)],
        false,
        None,
    ));
    run_email_job(&restored, &app, id).await.unwrap();
    let message = messages.recv().await.unwrap();
    assert_eq!(
        gelyan_core::mail::mail_delivery_health(&app)
            .await
            .unwrap()
            .outstanding_receipts,
        0
    );
    assert!(message.contains("INCONNU-E2"));
    assert!(message.contains(&original));
    assert!(message.contains("To: adresse-choisie@example.invalid"));
    assert!(message.contains(&receipt.case_reference.to_string()));
    assert!(message.contains("UTC+"));
    assert_eq!(state(&app, id).await.status, "sent");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn unpaid_withdrawal_completion_preserves_cancellation_invariants(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool).await.unwrap();
    let app = connect_as_gelyan_app(&pool).await;
    let admin = create_test_admin(&app).await;
    let product = first_physical_product(&app).await;
    let reserved = || {
        sqlx::query_scalar::<_, Decimal>(
            "SELECT COALESCE(SUM(reserved_qty), 0) FROM inventory_items WHERE product_id = $1",
        )
        .bind(product)
        .fetch_one(&app)
    };
    for (accepted, already_canceled) in [(2, false), (1, false), (2, true)] {
        let baseline = reserved().await.unwrap();
        let cart = add_cart_item(&app, None, None, product, Decimal::TWO, json!({}))
            .await
            .unwrap();
        let (order, number, _) =
            place_bank_order_from_cart(&app, "unpaid@example.invalid", "v1.0-fr", cart).await;
        assert_eq!(reserved().await.unwrap(), baseline + Decimal::TWO);
        let id = submit(&app, Uuid::new_v4(), declaration(&number))
            .await
            .unwrap()
            .case_reference;
        review::match_order(
            &app,
            command(id, admin, 0),
            Some(&number),
            "Confirmation de la commande",
        )
        .await
        .unwrap();
        let file = review::detail(&app, id, None).await.unwrap();
        review::decide(
            &app,
            command(id, admin, 1),
            vec![review::LineDecision {
                order_item_id: file.order_lines[0].id,
                accepted_qty: accepted,
                rejected_qty: 0,
                reason: "Rétractation avant paiement".into(),
            }],
            None,
        )
        .await
        .unwrap();
        if already_canceled {
            gelyan_core::orders::cancel_order(
                &app,
                order,
                Some("Annulation manuelle"),
                Some(admin),
            )
            .await
            .unwrap();
            assert_eq!(reserved().await.unwrap(), baseline);
        }
        let result = review::complete(&app, command(id, admin, 2), "Aucun colis expédié").await;
        let status: String = sqlx::query_scalar("SELECT order_status FROM orders WHERE id = $1")
            .bind(order)
            .fetch_one(&app)
            .await
            .unwrap();
        let file = review::detail(&app, id, None).await.unwrap();
        if accepted == 1 {
            assert!(
                matches!(result, Err(GelyanError::Conflict { code, .. }) if code == "withdrawal_unpaid_partial")
            );
            assert_eq!(status, "pending");
            assert_eq!(file.summary.status, "approved");
            assert_eq!(file.revision, 2);
            assert_eq!(reserved().await.unwrap(), baseline + Decimal::TWO);
        } else {
            result.unwrap();
            assert_eq!(status, "canceled");
            assert_eq!(file.summary.status, "completed");
            assert_eq!(reserved().await.unwrap(), baseline);
            let cancellations: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM order_status_history WHERE order_id = $1 AND order_status = 'canceled'",
            ).bind(order).fetch_one(&app).await.unwrap();
            assert_eq!(cancellations, 1);
        }
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn invalid_store_origin_disables_filing_without_disclosing_configuration(pool: PgPool) {
    gelyan_core::seed_baseline(&pool).await.unwrap();
    let app = connect_as_gelyan_app(&pool).await;
    assert!(
        gelyan_core::withdrawals::default_filing_store_id(&app)
            .await
            .unwrap()
            .is_some()
    );
    sqlx::query("UPDATE stores SET base_url = 'http://shop.example.invalid/private-config'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        gelyan_core::withdrawals::default_filing_store_id(&app)
            .await
            .unwrap()
            .is_none()
    );
    let result = submit(&app, Uuid::new_v4(), declaration("INCONNU")).await;
    assert!(
        matches!(result, Err(GelyanError::ServiceUnavailable { message }) if message == "withdrawal intake is unavailable")
    );
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM withdrawal_requests")
        .fetch_one(&app)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn deadline_queue_filters_live_deliveries_before_paginating(pool: PgPool) {
    gelyan_core::install_test_catalog(&pool).await.unwrap();
    let app = connect_as_gelyan_app(&pool).await;
    let admin = create_test_admin(&app).await;
    register_terms(&app, "v1.0-fr", TERMS_V1).await;
    let mut due = Vec::new();
    for days in [14_i32, 60, 14] {
        let (order, number, _) = place_bank_order(&app, "buyer@example.invalid", "v1.0-fr").await;
        let id = submit(&app, Uuid::new_v4(), declaration(&number))
            .await
            .unwrap()
            .case_reference;
        review::match_order(
            &app,
            command(id, admin, 0),
            Some(&number),
            "Confirmation de la commande",
        )
        .await
        .unwrap();
        let file = review::detail(&app, id, None).await.unwrap();
        assert!(file.summary.deadline.is_none());
        sqlx::query(
            "WITH shipment AS (
                INSERT INTO shipments (shipment_number, order_id, legal_entity_id, carrier_code,
                    method_code, shipping_address_snapshot, status, shipped_at, delivered_at)
                SELECT o.order_number, o.id, o.legal_entity_id, 'standard', 'standard', o.shipping_address_snapshot,
                       'delivered', receipt.day, receipt.day
                FROM orders o JOIN legal_entities le ON le.id = o.legal_entity_id
                CROSS JOIN LATERAL (
                    SELECT ((now() AT TIME ZONE le.timezone)::date - $2)::timestamp AT TIME ZONE le.timezone AS day
                ) receipt
                WHERE o.id = $1 RETURNING id
             )
             INSERT INTO shipment_items (shipment_id, order_item_id, qty)
             SELECT id, $3, 1 FROM shipment",
        ).bind(order).bind(days).bind(file.order_lines[0].id).execute(&pool).await.unwrap();
        if days == 14 {
            due.push(id);
        }
    }

    let mut filter = review::Filter {
        due_soon: true,
        ..Default::default()
    };
    let page = review::list(&app, &filter).await.unwrap();
    assert_eq!(
        page.iter().map(|row| row.id).collect::<Vec<_>>(),
        [due[1], due[0]]
    );
    assert!(page.iter().all(|row| row.deadline.is_some()));
    filter.offset = 1;
    assert_eq!(review::list(&app, &filter).await.unwrap()[0].id, due[0]);
    filter.offset = 2;
    assert!(review::list(&app, &filter).await.unwrap().is_empty());
}

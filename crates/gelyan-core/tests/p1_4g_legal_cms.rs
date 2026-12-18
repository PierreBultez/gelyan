//! Sprint P1.4g — legal CMS, seller information, terms publication, contact messages, sitemap
//! and robots (`docs/specs/legal-cms-sitemap-and-contact.md`).
//!
//! All runtime paths run under the least-privilege **`gelyan_app`** role; the migrator pool is
//! only used to install demo fixtures.

use std::collections::HashMap;
use std::process::Command;
use std::sync::{Arc, Mutex};

use gelyan_core::cms::{
    CmsDraftInput, PublishTermsInput, copy_cms_version_to_draft, create_cms_page, get_cms_page,
    publish_cms_version, publish_terms_from_admin, resolve_cms_page, save_cms_draft,
    update_cms_page_settings,
};
use gelyan_core::contact::{
    ContactMessageInput, ContactSubject, create_contact_message, list_contact_messages,
    mark_contact_message_handled, purge_contact_messages, validate_contact_message,
};
use gelyan_core::mail::contract::sha256_hex;
use gelyan_core::mail::outbox::JOB_TYPE_EMAIL_DELIVER;
use gelyan_core::mail::service::subject_of;
use gelyan_core::mail::settings::{
    CONFIG_MAIL_SENDER_EMAIL, CONFIG_MAIL_TRANSPORT, MAIL_MODULE_ID,
};
use gelyan_core::mail::{MailJobHandler, MailService, core_mail_config_section_with_metadata};
use gelyan_core::seller::{
    UpdateSellerInfoInput, load_seller_info_for_store, seller_gaps, update_seller_info,
};
use gelyan_core::sitemap::{
    build_and_store_sitemap, build_sitemap_files, collect_store_urls, enqueue_sitemap_build,
    is_valid_sitemap_file_name,
};
use gelyan_core::terms::{
    MediatorBlock, TermsCache, append_mediator_block, latest_terms_version, load_terms_text,
};
use gelyan_core::worker::{ClaimedAsyncJob, complete_job};
use gelyan_core::{
    AsyncJobHandler, ConfigService, CreateAdminInput, MasterKey, create_admin_user,
    install_demo_data,
};
use gelyan_ext::{CaptureEmailTransport, GelyanBuilder, MediaStorage};
use gelyan_types::GelyanError;
use serde_json::json;
use sqlx::PgPool;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

async fn app_pool(migrator: &PgPool) -> PgPool {
    let options = (*migrator.connect_options()).clone();
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(8)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await
        .expect("gelyan_app pool")
}

async fn admin_id(pool: &PgPool) -> Uuid {
    create_admin_user(
        pool,
        &CreateAdminInput {
            email: format!("cms-admin-{}@example.test", Uuid::now_v7()),
            password: "StrongPassword123!".to_owned(),
            first_name: "Admin".to_owned(),
            last_name: "Cms".to_owned(),
            role_code: "super_admin".to_owned(),
        },
    )
    .await
    .expect("admin")
    .id
}

fn mediator() -> MediatorBlock {
    MediatorBlock {
        name: "Médiateur Exemple".to_owned(),
        contact: "1 rue Exemple, 75001 Paris".to_owned(),
        website: "https://mediateur.example.org".to_owned(),
    }
}

async fn publish_terms(
    app: &PgPool,
    store_id: Uuid,
    actor: Uuid,
    block: &MediatorBlock,
    version: &str,
) {
    publish_terms_from_admin(
        app,
        &PublishTermsInput {
            store_id,
            version: version.to_owned(),
            text: format!("Texte {version}"),
        },
        actor,
        block,
        false,
    )
    .await
    .expect("publish");
}

fn draft(title: &str, body: &str) -> CmsDraftInput {
    CmsDraftInput {
        title: title.to_owned(),
        body_html: body.to_owned(),
        meta_title: None,
        meta_description: None,
    }
}

// ============================================================================
// Schema & invariants
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn schema_seeds_system_pages_and_protects_published_versions(owner: PgPool) {
    let report = install_demo_data(&owner).await.expect("demo");
    let app = app_pool(&owner).await;
    let store_id = report.baseline.store_id;

    let pages: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM cms_pages WHERE store_id = $1 AND page_key IS NOT NULL",
    )
    .bind(store_id)
    .fetch_one(&app)
    .await
    .expect("pages");
    assert_eq!(pages, 7, "seven system pages are seeded");
    let aliases: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM route_aliases WHERE store_id = $1 AND target_type = 'cms_page' AND http_status = 200",
    )
    .bind(store_id)
    .fetch_one(&app)
    .await
    .expect("aliases");
    assert_eq!(aliases, 7);
    for slug in [
        "legal/mentions-legales",
        "legal/cgv",
        "legal/donnees-personnelles",
        "legal/cookies",
        "aide/livraison-retours",
        "aide/garanties-legales",
        "aide/contact",
    ] {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM route_aliases WHERE store_id = $1 AND path = $2 AND target_type = 'cms_page')",
        )
        .bind(store_id)
        .bind(slug)
        .fetch_one(&app)
        .await
        .expect("slug check");
        assert!(exists, "missing footer slug {slug}");
    }

    // A new store receives its seven system pages automatically.
    let new_store: Uuid = sqlx::query_scalar(
        "INSERT INTO stores (channel_id, code, name, base_url)
         SELECT channel_id, 'second-store', 'Second', 'https://second.example.org' FROM stores WHERE id = $1
         RETURNING id",
    )
    .bind(store_id)
    .fetch_one(&app)
    .await
    .expect("second store");
    let second_pages: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM cms_pages WHERE store_id = $1 AND page_key IS NOT NULL",
    )
    .bind(new_store)
    .fetch_one(&app)
    .await
    .expect("new store pages");
    assert_eq!(second_pages, 7);

    let (page_id, terms_page_id): (Uuid, Uuid) = sqlx::query_as(
        "SELECT (SELECT id FROM cms_pages WHERE store_id=$1 AND page_key='legal_notice'),
                (SELECT id FROM cms_pages WHERE store_id=$1 AND page_key='terms_of_sale')",
    )
    .bind(store_id)
    .fetch_one(&app)
    .await
    .expect("legal page ids");

    // Sequential version numbers, assigned by the trigger.
    let (v1, n1): (Uuid, i32) = sqlx::query_as(
        "INSERT INTO cms_page_versions (page_id, version_number, title, body_html)
         VALUES ($1, 0, 'Notice', '<p>Texte marchand</p>') RETURNING id, version_number",
    )
    .bind(page_id)
    .fetch_one(&app)
    .await
    .expect("v1");
    assert_eq!(n1, 1);
    let (v2, n2): (Uuid, i32) = sqlx::query_as(
        "INSERT INTO cms_page_versions (page_id, version_number, title, body_html)
         VALUES ($1, 0, 'Notice v2', '<p>Texte 2</p>') RETURNING id, version_number",
    )
    .bind(page_id)
    .fetch_one(&app)
    .await
    .expect("v2");
    assert_eq!(n2, 2);

    // body_text is reserved to terms_of_sale; current_version_id must point to a published version.
    let wrong_body = sqlx::query(
        "INSERT INTO cms_page_versions (page_id, version_number, title, body_text)
         VALUES ($1, 0, 'Interdit', 'texte')",
    )
    .bind(page_id)
    .execute(&app)
    .await;
    assert!(
        wrong_body.is_err(),
        "body_text refused outside terms_of_sale"
    );
    let draft_pointer = sqlx::query("UPDATE cms_pages SET current_version_id = $1 WHERE id = $2")
        .bind(v1)
        .bind(page_id)
        .execute(&app)
        .await;
    assert!(
        draft_pointer.is_err(),
        "current_version_id must be published"
    );

    // Publish v1, then the trigger refuses every modification.
    sqlx::query("UPDATE cms_page_versions SET published_at = now() WHERE id = $1")
        .bind(v1)
        .execute(&app)
        .await
        .expect("publish v1");
    sqlx::query("UPDATE cms_pages SET current_version_id = $1, status = 'published' WHERE id = $2")
        .bind(v1)
        .bind(page_id)
        .execute(&app)
        .await
        .expect("current");
    let modified = sqlx::query("UPDATE cms_page_versions SET title = 'modifié' WHERE id = $1")
        .bind(v1)
        .execute(&app)
        .await;
    assert!(modified.is_err(), "published version is immutable");

    // gelyan_app has no DELETE on versions (even on a draft), and system pages cannot be deleted.
    let delete_version = sqlx::query("DELETE FROM cms_page_versions WHERE id = $1")
        .bind(v2)
        .execute(&app)
        .await;
    assert!(
        delete_version.is_err(),
        "runtime role cannot delete versions"
    );
    let delete_system = sqlx::query("DELETE FROM cms_pages WHERE id = $1")
        .bind(page_id)
        .execute(&app)
        .await;
    assert!(delete_system.is_err(), "system page cannot be deleted");

    // A system key is unique per store; the slug is unique across every alias of the store.
    let duplicate_key =
        sqlx::query("INSERT INTO cms_pages (store_id, page_key) VALUES ($1, 'legal_notice')")
            .bind(store_id)
            .execute(&app)
            .await;
    assert!(duplicate_key.is_err(), "system key unique per store");
    let duplicate_slug = sqlx::query(
        "INSERT INTO route_aliases (store_id, path, target_type, target_id, http_status)
         VALUES ($1, 'legal/mentions-legales', 'cms_page', $2, 200)",
    )
    .bind(store_id)
    .bind(terms_page_id)
    .execute(&app)
    .await;
    assert!(
        duplicate_slug.is_err(),
        "slug unique among all store aliases"
    );

    // A published terms version needs a frozen contract document.
    let terms_without_document = sqlx::query(
        "INSERT INTO cms_page_versions (page_id, version_number, title, body_text, published_at)
         VALUES ($1, 0, 'CGV', 'Texte', now())",
    )
    .bind(terms_page_id)
    .execute(&app)
    .await;
    assert!(
        terms_without_document.is_err(),
        "published terms version requires contract_document_id"
    );
    let contract_id: Uuid = sqlx::query_scalar(
        "INSERT INTO contract_documents (kind, version, content_text, content_sha256)
         VALUES ('terms', 'invariant-test', 'Texte', encode(sha256(convert_to('Texte', 'UTF8')), 'hex'))
         RETURNING id",
    )
    .fetch_one(&app)
    .await
    .expect("contract document");
    let non_terms_contract = sqlx::query(
        "INSERT INTO cms_page_versions (page_id, version_number, title, body_html, contract_document_id)
         VALUES ($1, 0, 'X', '<p>x</p>', $2)",
    )
    .bind(page_id)
    .bind(contract_id)
    .execute(&app)
    .await;
    assert!(
        non_terms_contract.is_err(),
        "contract link reserved to terms_of_sale"
    );

    // The same invariants hold when a draft is updated or published through the runtime role.
    let terms_draft: Uuid = sqlx::query_scalar(
        "INSERT INTO cms_page_versions (page_id, version_number, title, body_text)
         VALUES ($1, 0, 'CGV brouillon', 'Texte brouillon') RETURNING id",
    )
    .bind(terms_page_id)
    .fetch_one(&app)
    .await
    .expect("terms draft");
    let publish_without_contract =
        sqlx::query("UPDATE cms_page_versions SET published_at = now() WHERE id = $1")
            .bind(terms_draft)
            .execute(&app)
            .await;
    assert!(
        publish_without_contract.is_err(),
        "publishing a terms draft by update still requires its contract document"
    );
    let body_family =
        sqlx::query("UPDATE cms_page_versions SET body_html = NULL, body_text = 'x' WHERE id = $1")
            .bind(v2)
            .execute(&app)
            .await;
    assert!(
        body_family.is_err(),
        "a non-terms draft cannot acquire body_text"
    );
    let terms_body_html = sqlx::query(
        "UPDATE cms_page_versions SET body_html = '<p>x</p>', body_text = NULL WHERE id = $1",
    )
    .bind(terms_draft)
    .execute(&app)
    .await;
    assert!(
        terms_body_html.is_err(),
        "a terms draft cannot acquire body_html"
    );
    sqlx::query(
        "UPDATE cms_page_versions SET contract_document_id = $2, published_at = now() WHERE id = $1",
    )
    .bind(terms_draft)
    .bind(contract_id)
    .execute(&app)
    .await
    .expect("a terms draft with its contract document can be published");
}

// ============================================================================
// CMS versions and publication
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn cms_versions_sanitise_publish_conflict_and_keep_slug_alias(owner: PgPool) {
    let report = install_demo_data(&owner).await.expect("demo");
    let app = app_pool(&owner).await;
    let store_id = report.baseline.store_id;
    let actor = admin_id(&app).await;

    let created = create_cms_page(
        &app,
        store_id,
        "notre-histoire",
        &draft(
            "Notre histoire",
            "<p>Bonjour</p><script>alert(1)</script><iframe src=\"https://evil.example\"></iframe><p style=\"color:red\">Texte</p><a href=\"javascript:alert(1)\">lien</a>",
        ),
        actor,
    )
    .await
    .expect("create free page");
    let page_id = created.summary.id;
    let initial = created.versions.first().expect("initial draft");
    let stored = initial.body_html.as_deref().expect("html");
    for forbidden in ["<script", "<iframe", "style=", "javascript:"] {
        assert!(!stored.to_ascii_lowercase().contains(forbidden), "{stored}");
    }
    assert!(stored.contains("Bonjour") && stored.contains("lien"));
    assert!(
        resolve_cms_page(&app, store_id, page_id)
            .await
            .expect("resolve")
            .is_none(),
        "a draft is never served"
    );

    let v2 = save_cms_draft(
        &app,
        page_id,
        &draft("Notre histoire", "<p>Version 2</p>"),
        actor,
    )
    .await
    .expect("draft v2");
    assert_eq!(v2.version_number, 2);
    let published = publish_cms_version(&app, page_id, v2.id, None)
        .await
        .expect("publish v2");
    assert_eq!(published.summary.current_version_id, Some(v2.id));
    let resolved = resolve_cms_page(&app, store_id, page_id)
        .await
        .expect("resolve")
        .expect("published page");
    assert_eq!(resolved.body_html.as_deref(), Some("<p>Version 2</p>"));

    let v3 = save_cms_draft(
        &app,
        page_id,
        &draft("Notre histoire", "<p>Version 3</p>"),
        actor,
    )
    .await
    .expect("draft v3");
    let stale = publish_cms_version(&app, page_id, v3.id, None).await;
    assert!(
        matches!(stale, Err(GelyanError::Conflict { ref code, .. }) if code == "cms_publish_conflict"),
        "{stale:?}"
    );
    publish_cms_version(&app, page_id, v3.id, Some(v2.id))
        .await
        .expect("conditional publish succeeds");
    assert_eq!(
        resolve_cms_page(&app, store_id, page_id)
            .await
            .expect("resolve")
            .expect("page")
            .body_html
            .as_deref(),
        Some("<p>Version 3</p>")
    );

    // Copy an older version into a new draft without rewriting history.
    let copied = gelyan_core::cms::copy_cms_version_to_draft(&app, v2.id, actor)
        .await
        .expect("copy");
    assert_eq!(copied.version_number, 4);
    assert!(copied.published_at.is_none());

    // Changing the slug keeps a 301 alias from the old address.
    update_cms_page_settings(&app, page_id, Some("notre-marque"), None)
        .await
        .expect("slug change");
    let old_alias: (i16, Option<String>) = sqlx::query_as(
        "SELECT http_status, redirect_to FROM route_aliases
         WHERE store_id = $1 AND path = 'notre-histoire' AND target_type = 'cms_page'",
    )
    .bind(store_id)
    .fetch_one(&app)
    .await
    .expect("old alias");
    assert_eq!(old_alias, (301, Some("notre-marque".to_owned())));
    let canonical: i16 = sqlx::query_scalar(
        "SELECT http_status FROM route_aliases
         WHERE store_id = $1 AND path = 'notre-marque' AND target_type = 'cms_page'",
    )
    .bind(store_id)
    .fetch_one(&app)
    .await
    .expect("canonical");
    assert_eq!(canonical, 200);

    // noindex is a page setting served by /resolve.
    let summary = update_cms_page_settings(&app, page_id, None, Some(true))
        .await
        .expect("noindex");
    assert!(summary.noindex);
    assert!(
        resolve_cms_page(&app, store_id, page_id)
            .await
            .expect("resolve")
            .expect("page")
            .noindex
    );
    let detail = get_cms_page(&app, page_id).await.expect("detail");
    assert_eq!(detail.versions.len(), 4);
}

// ============================================================================
// Sale terms
// ============================================================================

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn terms_published_from_admin_freeze_contract_documents_and_respect_deployment(
    owner: PgPool,
) {
    let report = install_demo_data(&owner).await.expect("demo");
    let app = app_pool(&owner).await;
    let store_id = report.baseline.store_id;
    let actor = admin_id(&app).await;
    let block = mediator();
    let raw = "Article 1 — Prix\nArticle 2 — Livraison";

    let published = publish_terms_from_admin(
        &app,
        &PublishTermsInput {
            store_id,
            version: "cgv-v2".to_owned(),
            text: raw.to_owned(),
        },
        actor,
        &block,
        false,
    )
    .await
    .expect("publish terms");
    assert_eq!(published.version, "cgv-v2");
    let copied = copy_cms_version_to_draft(&app, published.page_version_id, actor).await;
    assert!(
        matches!(copied, Err(GelyanError::Conflict { ref code, .. })
            if code == "terms_publication_requires_terms_screen"),
        "terms versions stay on the plain-text terms screen"
    );
    assert_eq!(
        latest_terms_version(&app).await.expect("latest"),
        Some("cgv-v2".to_owned())
    );
    let frozen = load_terms_text(&app, "cgv-v2")
        .await
        .expect("text")
        .expect("row");
    assert_eq!(
        frozen,
        append_mediator_block(raw, &block.name, &block.contact, &block.website)
    );
    let stored_hash: String =
        sqlx::query_scalar("SELECT content_sha256 FROM contract_documents WHERE id = $1")
            .bind(published.contract_document_id)
            .fetch_one(&app)
            .await
            .expect("hash");
    assert_eq!(stored_hash, sha256_hex(&frozen));

    let terms_page: (Option<Uuid>, Option<String>, Option<String>, Option<Uuid>) = sqlx::query_as(
        "SELECT p.current_version_id, v.body_text, v.body_html, v.contract_document_id
         FROM cms_pages p JOIN cms_page_versions v ON v.id = p.current_version_id
         WHERE p.store_id = $1 AND p.page_key = 'terms_of_sale'",
    )
    .bind(store_id)
    .fetch_one(&app)
    .await
    .expect("terms page");
    assert_eq!(terms_page.0, Some(published.page_version_id));
    assert_eq!(terms_page.1.as_deref(), Some(raw));
    assert_eq!(terms_page.2, None);
    assert_eq!(terms_page.3, Some(published.contract_document_id));

    // Deployment-managed terms win and publication is refused.
    let managed = publish_terms_from_admin(
        &app,
        &PublishTermsInput {
            store_id,
            version: "cgv-v3".to_owned(),
            text: "Autre".to_owned(),
        },
        actor,
        &block,
        true,
    )
    .await;
    assert!(
        matches!(managed, Err(GelyanError::Conflict { ref code, .. }) if code == "terms_managed_by_deployment"),
        "{managed:?}"
    );
    // Reusing a version with different text is refused.
    let reused = publish_terms_from_admin(
        &app,
        &PublishTermsInput {
            store_id,
            version: "cgv-v2".to_owned(),
            text: "Texte différent".to_owned(),
        },
        actor,
        &block,
        false,
    )
    .await;
    assert!(
        matches!(reused, Err(GelyanError::Conflict { ref code, .. }) if code == "contract_document_version_reused"),
        "{reused:?}"
    );
    // The general CMS publish path never publishes the terms page.
    let terms_page_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM cms_pages WHERE store_id = $1 AND page_key = 'terms_of_sale'",
    )
    .bind(store_id)
    .fetch_one(&app)
    .await
    .expect("page id");
    let through_cms = publish_cms_version(
        &app,
        terms_page_id,
        published.page_version_id,
        Some(published.page_version_id),
    )
    .await;
    assert!(
        matches!(through_cms, Err(GelyanError::Conflict { ref code, .. }) if code == "terms_publication_requires_terms_screen"),
        "{through_cms:?}"
    );
    // Published terms versions stay immutable for the runtime role.
    let modified = sqlx::query("UPDATE cms_page_versions SET body_text = 'modifié' WHERE id = $1")
        .bind(published.page_version_id)
        .execute(&app)
        .await;
    assert!(modified.is_err());
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn terms_cache_converges_within_its_ttl_and_invalidates_locally(owner: PgPool) {
    let report = install_demo_data(&owner).await.expect("demo");
    let app = app_pool(&owner).await;
    let store_id = report.baseline.store_id;
    let actor = admin_id(&app).await;
    let block = mediator();
    publish_terms(&app, store_id, actor, &block, "v1").await;
    let cache = TermsCache::new(std::time::Duration::from_millis(30));
    assert_eq!(
        cache.current_version(&app).await.expect("read"),
        Some("v1".to_owned())
    );
    publish_terms(&app, store_id, actor, &block, "v2").await;
    assert_eq!(
        cache.current_version(&app).await.expect("cached"),
        Some("v1".to_owned()),
        "the other instance still serves its bounded cache"
    );
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(
        cache.current_version(&app).await.expect("converged"),
        Some("v2".to_owned()),
        "another instance converges within the documented TTL"
    );
    publish_terms(&app, store_id, actor, &block, "v3").await;
    cache.invalidate();
    assert_eq!(
        cache.current_version(&app).await.expect("invalidated"),
        Some("v3".to_owned())
    );
}

// ============================================================================
// Seller information
// ============================================================================

fn complete_seller() -> UpdateSellerInfoInput {
    UpdateSellerInfoInput {
        legal_name: "Atelier Nord SAS".to_owned(),
        legal_form: Some("SAS".to_owned()),
        share_capital_display: Some("10 000 €".to_owned()),
        siren: Some("123456789".to_owned()),
        siret: Some("12345678900011".to_owned()),
        vat_number: Some("FR12123456789".to_owned()),
        registration: Some("RCS Paris 123 456 789".to_owned()),
        public_phone: Some("01 02 03 04 05".to_owned()),
        publication_director: Some("Léa Martin".to_owned()),
        hosting_provider: Some("Hébergeur".to_owned()),
        hosting_address: Some("1 rue Exemple, Paris".to_owned()),
        hosting_phone: Some("01 02 03 04 06".to_owned()),
        dpo_contact: Some("dpo@atelier-nord.fr".to_owned()),
        privacy_recipients: Some("Paiement et livraison".to_owned()),
        privacy_transfers: Some("Aucun transfert hors EEE".to_owned()),
        contact_email: "contact@atelier-nord.fr".to_owned(),
        street_line1: Some("1 rue Exemple".to_owned()),
        street_line2: None,
        postcode: Some("75001".to_owned()),
        city: Some("Paris".to_owned()),
        country_code: Some("FR".to_owned()),
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn seller_update_uses_validation_and_reports_missing_fields(owner: PgPool) {
    let report = install_demo_data(&owner).await.expect("demo");
    let app = app_pool(&owner).await;
    let store_id = report.baseline.store_id;
    let info = load_seller_info_for_store(&app, store_id)
        .await
        .expect("info");
    let input = complete_seller();
    let updated = update_seller_info(&app, info.legal_entity_id, &input)
        .await
        .expect("update");
    assert!(!updated.changed_fields.is_empty());
    assert!(
        seller_gaps(&app, info.legal_entity_id)
            .await
            .expect("gaps")
            .is_empty(),
        "complete seller has no gaps"
    );

    let mut cleared = input.clone();
    cleared.publication_director = None;
    let updated = update_seller_info(&app, info.legal_entity_id, &cleared)
        .await
        .expect("clear director");
    assert!(
        updated
            .changed_fields
            .contains(&"publication_director".to_owned())
    );
    let gaps = seller_gaps(&app, info.legal_entity_id).await.expect("gaps");
    assert!(
        gaps.iter().any(|gap| gap.field == "publication_director"),
        "{gaps:?}"
    );

    let mut invalid = complete_seller();
    invalid.siren = Some("123".to_owned());
    let refused = update_seller_info(&app, info.legal_entity_id, &invalid).await;
    assert!(
        matches!(refused, Err(GelyanError::Validation { ref code, .. }) if code == "invalid_seller_info")
    );
    let mut invalid = complete_seller();
    invalid.contact_email = "pas-une-adresse".to_owned();
    let refused = update_seller_info(&app, info.legal_entity_id, &invalid).await;
    assert!(matches!(refused, Err(GelyanError::Validation { .. })));
}

// ============================================================================
// Contact messages, retention and mail
// ============================================================================

fn contact_input(email: &str) -> ContactMessageInput {
    ContactMessageInput {
        name: "Léa Martin".to_owned(),
        email: email.to_owned(),
        subject: ContactSubject::Product,
        order_reference: Some("K-1048".to_owned()),
        message: "Bonjour, une question sur la laine.".to_owned(),
    }
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn contact_message_creates_one_merchant_intent_masks_and_purges(owner: PgPool) {
    let report = install_demo_data(&owner).await.expect("demo");
    let app = app_pool(&owner).await;
    let store_id = report.baseline.store_id;
    sqlx::query(
        "UPDATE legal_entities SET contact_email = 'contact@atelier-nord.fr' WHERE id = $1",
    )
    .bind(report.baseline.legal_entity_id)
    .execute(&app)
    .await
    .expect("merchant email");
    let now = OffsetDateTime::from_unix_timestamp(1_800_000_000).expect("timestamp");
    let validated = validate_contact_message(&contact_input("lea@example.invalid")).expect("valid");
    let message_id = create_contact_message(&app, store_id, &validated, now)
        .await
        .expect("store message");
    let outbox: (String, String, serde_json::Value) = sqlx::query_as(
        "SELECT template_id, recipient_role, payload FROM email_outbox
         WHERE payload ->> 'contact_message_id' = $1",
    )
    .bind(message_id.to_string())
    .fetch_one(&app)
    .await
    .expect("outbox intent");
    assert_eq!(outbox.0, "contact_message");
    assert_eq!(outbox.1, "merchant_contact");
    assert_eq!(outbox.2, json!({ "contact_message_id": message_id }));
    let recipient: String = sqlx::query_scalar(
        "SELECT r.recipient_email FROM email_outbox_recipients r JOIN email_outbox e ON e.id = r.email_id
         WHERE e.payload ->> 'contact_message_id' = $1",
    )
    .bind(message_id.to_string())
    .fetch_one(&app)
    .await
    .expect("recipient");
    assert_eq!(recipient, "contact@atelier-nord.fr");

    let operator_page = list_contact_messages(&app, store_id, "operator", 1, None, None)
        .await
        .expect("operator list");
    assert!(!operator_page.can_see_addresses);
    assert!(operator_page.messages[0].email_masked);
    assert_eq!(operator_page.messages[0].email, "l•••@example.invalid");
    let admin_page = list_contact_messages(&app, store_id, "admin", 1, None, None)
        .await
        .expect("admin list");
    assert!(admin_page.can_see_addresses);
    assert_eq!(admin_page.messages[0].email, "lea@example.invalid");

    let actor = admin_id(&app).await;
    let handled = mark_contact_message_handled(&app, store_id, message_id, true, actor, "admin")
        .await
        .expect("mark handled");
    assert!(handled.handled_at.is_some());
    let reopened = mark_contact_message_handled(&app, store_id, message_id, false, actor, "admin")
        .await
        .expect("reopen");
    assert!(reopened.handled_at.is_none());

    // Store settings drive the retention deadlines.
    sqlx::query(
        "INSERT INTO config_values (scope_type, scope_id, module_id, path, value_json)
         VALUES ('store', $1, 'core_cms', 'contact.retention_handled_days', '30'),
                ('store', $1, 'core_cms', 'contact.retention_unhandled_days', '60')",
    )
    .bind(store_id)
    .execute(&app)
    .await
    .expect("retention settings");
    let keep_handled = Uuid::now_v7();
    let delete_handled = Uuid::now_v7();
    let keep_unhandled = Uuid::now_v7();
    let delete_unhandled = Uuid::now_v7();
    for (id, created, handled_at) in [
        (
            keep_handled,
            now - Duration::days(50),
            Some(now - Duration::days(29)),
        ),
        (
            delete_handled,
            now - Duration::days(50),
            Some(now - Duration::days(31)),
        ),
        (keep_unhandled, now - Duration::days(59), None),
        (delete_unhandled, now - Duration::days(61), None),
    ] {
        sqlx::query(
            "INSERT INTO contact_messages (id, store_id, name, email, subject, message, created_at, handled_at, handled_by_admin_id)
             VALUES ($1, $2, 'Léa', 'lea@example.invalid', 'other', 'Message ancien', $3, $4, CASE WHEN $4 IS NULL THEN NULL ELSE $5 END)",
        )
        .bind(id)
        .bind(store_id)
        .bind(created)
        .bind(handled_at)
        .bind(actor)
        .execute(&app)
        .await
        .expect("aged message");
    }
    let deleted = purge_contact_messages(&app, now).await.expect("purge");
    assert_eq!(deleted, 2);
    for (id, present) in [
        (keep_handled, true),
        (delete_handled, false),
        (keep_unhandled, true),
        (delete_unhandled, false),
    ] {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM contact_messages WHERE id = $1)")
                .bind(id)
                .fetch_one(&app)
                .await
                .expect("exists");
        assert_eq!(exists, present, "{id}");
    }
}

async fn set_mail_value(app: &PgPool, path: &str, value: serde_json::Value) {
    sqlx::query(
        "INSERT INTO config_values (scope_type, module_id, path, value_json)
         VALUES ('global', $1, $2, $3)
         ON CONFLICT (scope_type, COALESCE(scope_id, '00000000-0000-0000-0000-000000000000'::uuid), module_id, path)
         DO UPDATE SET value_json = EXCLUDED.value_json",
    )
    .bind(MAIL_MODULE_ID)
    .bind(path)
    .bind(value)
    .execute(app)
    .await
    .expect("mail config");
}

async fn claim_email_job(app: &PgPool, email_id: Uuid) -> Option<ClaimedAsyncJob> {
    let row: Option<(
        Uuid,
        String,
        String,
        serde_json::Value,
        i32,
        i32,
        OffsetDateTime,
    )> = sqlx::query_as(
        "UPDATE async_jobs SET status = 'processing', attempts = attempts + 1, locked_at = now()
         WHERE id = (SELECT active_job_id FROM email_outbox WHERE id = $1)
           AND status IN ('pending', 'processing')
         RETURNING id, queue, job_type, payload, attempts, max_attempts, locked_at",
    )
    .bind(email_id)
    .fetch_optional(app)
    .await
    .expect("claim email job");
    row.map(
        |(id, queue, job_type, payload, attempts, max_attempts, locked_at)| ClaimedAsyncJob {
            id,
            queue,
            job_type,
            payload,
            attempts,
            max_attempts,
            locked_at,
        },
    )
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn contact_email_reaches_capture_with_reply_to_and_no_acknowledgement(owner: PgPool) {
    let report = install_demo_data(&owner).await.expect("demo");
    let app = app_pool(&owner).await;
    let store_id = report.baseline.store_id;
    sqlx::query(
        "UPDATE legal_entities SET contact_email = 'contact@atelier-nord.fr' WHERE id = $1",
    )
    .bind(report.baseline.legal_entity_id)
    .execute(&app)
    .await
    .expect("merchant email");
    let config = Arc::new(
        ConfigService::new_with_metadata(
            app.clone(),
            MasterKey::generate(),
            vec![core_mail_config_section_with_metadata()],
        )
        .expect("config"),
    );
    set_mail_value(
        &app,
        CONFIG_MAIL_SENDER_EMAIL,
        json!("no-reply@kopang.test"),
    )
    .await;
    set_mail_value(&app, CONFIG_MAIL_TRANSPORT, json!("capture")).await;
    let capture = Arc::new(CaptureEmailTransport::new());
    let registry = Arc::new(
        GelyanBuilder::new()
            .with_email_transport(capture.clone())
            .build()
            .expect("registry"),
    );
    let service = Arc::new(MailService::new(app.clone(), config, registry, false, None));
    let validated = validate_contact_message(&contact_input("lea@example.invalid")).expect("valid");
    let message_id = create_contact_message(&app, store_id, &validated, OffsetDateTime::now_utc())
        .await
        .expect("message");
    let email_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM email_outbox WHERE payload ->> 'contact_message_id' = $1",
    )
    .bind(message_id.to_string())
    .fetch_one(&app)
    .await
    .expect("email");
    let job = claim_email_job(&app, email_id).await.expect("job");
    assert_eq!(job.job_type, JOB_TYPE_EMAIL_DELIVER);
    MailJobHandler::new(service)
        .handle(&job)
        .await
        .expect("dispatch");
    complete_job(&app, &job).await.expect("complete");
    let messages = capture.messages();
    assert_eq!(
        messages.len(),
        1,
        "no acknowledgement is sent to the shopper"
    );
    let message = &messages[0];
    assert_eq!(message.to, "contact@atelier-nord.fr");
    assert_eq!(message.reply_to.as_deref(), Some("lea@example.invalid"));
    assert!(message.subject.starts_with("Nouveau message de contact"));
    assert!(message.text_body.contains("Léa Martin"));
    assert!(
        message
            .text_body
            .contains("Bonjour, une question sur la laine.")
    );
    assert!(
        !message.to.contains("lea@example.invalid"),
        "the shopper never receives a copy"
    );

    // The subject builder is fixed-label based and never echoes an arbitrary header value.
    let subject = subject_of(
        gelyan_core::mail::outbox::EmailTemplateId::ContactMessage,
        &json!({
            "shop": { "name": "Kopang" },
            "contact": { "subject_label": "Un produit" }
        }),
    );
    assert_eq!(
        subject,
        "Nouveau message de contact « Un produit » — Kopang"
    );
}

// ============================================================================
// Sitemap and robots
// ============================================================================

#[derive(Default)]
struct MemoryStorage {
    files: Mutex<HashMap<String, Vec<u8>>>,
}

#[async_trait::async_trait]
impl MediaStorage for MemoryStorage {
    async fn put(&self, key: &str, bytes: Vec<u8>, _mime: &str) -> Result<(), GelyanError> {
        self.files
            .lock()
            .expect("lock")
            .insert(key.to_owned(), bytes);
        Ok(())
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, GelyanError> {
        Ok(self.files.lock().expect("lock").get(key).cloned())
    }

    async fn delete(&self, key: &str) -> Result<(), GelyanError> {
        self.files.lock().expect("lock").remove(key);
        Ok(())
    }
}

struct FailingStorage {
    inner: Arc<MemoryStorage>,
}

#[async_trait::async_trait]
impl MediaStorage for FailingStorage {
    async fn put(&self, _key: &str, _bytes: Vec<u8>, _mime: &str) -> Result<(), GelyanError> {
        Err(GelyanError::Internal {
            message: "simulated storage failure".to_owned(),
        })
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, GelyanError> {
        self.inner.get(key).await
    }

    async fn delete(&self, key: &str) -> Result<(), GelyanError> {
        self.inner.delete(key).await
    }
}

fn assert_xsd(xsd: &str, xml: &[u8]) {
    let dir = std::env::temp_dir();
    let id = Uuid::now_v7();
    let xml_path = dir.join(format!("gelyan-sitemap-{id}.xml"));
    std::fs::write(&xml_path, xml).expect("write xml");
    let xsd_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/sitemaps")
        .join(xsd);
    let script = "import sys\nfrom lxml import etree\nschema = etree.XMLSchema(etree.parse(sys.argv[1]))\ndoc = etree.parse(sys.argv[2])\nschema.assertValid(doc)\n";
    let output = Command::new("python3")
        .arg("-c")
        .arg(script)
        .arg(&xsd_path)
        .arg(&xml_path)
        .output()
        .expect("python3 with lxml is required to validate the sitemap schemas");
    let _ = std::fs::remove_file(&xml_path);
    assert!(
        output.status.success(),
        "XSD validation failed for {xsd}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn sitemap_lists_only_indexable_urls_splits_and_keeps_old_files_on_failure(owner: PgPool) {
    let report = install_demo_data(&owner).await.expect("demo");
    let app = app_pool(&owner).await;
    let store_id = report.baseline.store_id;
    let actor = admin_id(&app).await;

    let free = create_cms_page(
        &app,
        store_id,
        "notre-histoire",
        &draft("Notre histoire", "<p>Texte</p>"),
        actor,
    )
    .await
    .expect("draft page");
    let free_id = free.summary.id;
    let draft_v = free.versions[0].id;
    let (base_url, urls) = collect_store_urls(&app, store_id).await.expect("urls");
    assert!(base_url.starts_with("http"));
    assert!(
        urls.iter()
            .any(|u| u.loc == format!("{}/", base_url.trim_end_matches('/')))
    );
    assert!(urls.iter().any(|u| u.loc.contains("/c/")));
    assert!(urls.iter().any(|u| u.loc.contains("/p/")));
    assert!(urls.iter().any(|u| u.loc.ends_with("/legal/cgv")));
    assert!(
        urls.iter().all(|u| !u.loc.contains("notre-histoire")),
        "draft page excluded"
    );
    let legal_before = urls
        .iter()
        .find(|u| u.loc.ends_with("/legal/mentions-legales"))
        .expect("legal notice page")
        .lastmod;
    let future = OffsetDateTime::now_utc() + Duration::hours(2);
    let legal_entity_id: Uuid = sqlx::query_scalar(
        "SELECT c.legal_entity_id FROM stores s JOIN channels c ON c.id = s.channel_id WHERE s.id = $1",
    )
    .bind(store_id)
    .fetch_one(&app)
    .await
    .expect("store legal entity");
    sqlx::query("UPDATE legal_entities SET updated_at = $2 WHERE id = $1")
        .bind(legal_entity_id)
        .bind(future)
        .execute(&app)
        .await
        .expect("seller timestamp");
    let (_, urls) = collect_store_urls(&app, store_id).await.expect("urls");
    let legal_lastmod = urls
        .iter()
        .find(|u| u.loc.ends_with("/legal/mentions-legales"))
        .expect("legal notice page")
        .lastmod;
    let stored_future: OffsetDateTime =
        sqlx::query_scalar("SELECT updated_at FROM legal_entities WHERE id = $1")
            .bind(legal_entity_id)
            .fetch_one(&app)
            .await
            .expect("stored seller timestamp");
    assert!(
        legal_lastmod > legal_before && legal_lastmod == stored_future,
        "generated legal blocks follow the seller update"
    );
    // An unrelated configuration change (mail) and a terms publication do not bump
    // unrelated CMS pages; the terms page follows the terms document.
    let mail_time = future + Duration::hours(1);
    sqlx::query(
        "INSERT INTO config_values (scope_type, module_id, path, value_json, updated_at)
         VALUES ('global', 'core_mail', 'p1_4g_sitemap_test', '{}'::jsonb, $1)",
    )
    .bind(mail_time)
    .execute(&app)
    .await
    .expect("mail config timestamp");
    let (_, urls) = collect_store_urls(&app, store_id).await.expect("urls");
    let legal_after_mail = urls
        .iter()
        .find(|u| u.loc.ends_with("/legal/mentions-legales"))
        .expect("legal notice page")
        .lastmod;
    assert_eq!(
        legal_after_mail, legal_lastmod,
        "unrelated mail configuration does not change legal pages"
    );
    let terms_before = urls
        .iter()
        .find(|u| u.loc.ends_with("/legal/cgv"))
        .expect("terms page")
        .lastmod;
    let terms_time = mail_time + Duration::hours(1);
    sqlx::query(
        "INSERT INTO contract_documents (kind, version, content_text, content_sha256, created_at)
         VALUES ('terms', 'p1_4g_sitemap_terms', 'Texte', encode(sha256(convert_to('Texte', 'UTF8')), 'hex'), $1)",
    )
    .bind(terms_time)
    .execute(&app)
    .await
    .expect("terms publication timestamp");
    let (_, urls) = collect_store_urls(&app, store_id).await.expect("urls");
    let terms_after = urls
        .iter()
        .find(|u| u.loc.ends_with("/legal/cgv"))
        .expect("terms page")
        .lastmod;
    assert!(
        terms_after > terms_before,
        "the terms page follows a terms publication"
    );
    let legal_after_terms = urls
        .iter()
        .find(|u| u.loc.ends_with("/legal/mentions-legales"))
        .expect("legal notice page")
        .lastmod;
    assert_eq!(
        legal_after_terms, legal_lastmod,
        "a terms publication does not change other legal pages"
    );

    publish_cms_version(&app, free_id, draft_v, None)
        .await
        .expect("publish free page");
    let (_, urls) = collect_store_urls(&app, store_id).await.expect("urls");
    assert!(urls.iter().any(|u| u.loc.ends_with("/notre-histoire")));
    update_cms_page_settings(&app, free_id, None, Some(true))
        .await
        .expect("noindex");
    let (_, urls) = collect_store_urls(&app, store_id).await.expect("urls");
    assert!(urls.iter().all(|u| !u.loc.ends_with("/notre-histoire")));

    // A product set to not_visible leaves the sitemap even though its alias still exists.
    let product: (Uuid, String) = sqlx::query_as(
        "SELECT p.id, ra.path FROM route_aliases ra JOIN products p ON p.id = ra.target_id
         WHERE ra.store_id = $1 AND ra.target_type = 'product' AND ra.http_status = 200
           AND p.visibility IN ('catalog_search','catalog','search') LIMIT 1",
    )
    .bind(store_id)
    .fetch_one(&app)
    .await
    .expect("product");
    sqlx::query("UPDATE products SET visibility = 'not_visible' WHERE id = $1")
        .bind(product.0)
        .execute(&app)
        .await
        .expect("not visible");
    let (_, urls) = collect_store_urls(&app, store_id).await.expect("urls");
    assert!(
        urls.iter()
            .all(|u| !u.loc.ends_with(&format!("/p/{}", product.1)))
    );

    let storage = Arc::new(MemoryStorage::default());
    let now = OffsetDateTime::now_utc();
    let result = build_and_store_sitemap(&app, storage.as_ref(), store_id, now)
        .await
        .expect("sitemap");
    assert!(result.url_count > 0);
    assert!(result.file_count >= 2);
    let store_code: String = sqlx::query_scalar("SELECT code FROM stores WHERE id = $1")
        .bind(store_id)
        .fetch_one(&app)
        .await
        .expect("code");
    let files = storage.files.lock().expect("lock").clone();
    let index = files
        .get(&format!("sitemaps/{store_code}/sitemap.xml"))
        .expect("index");
    assert_xsd("siteindex.xsd", index);
    let mut children = 0;
    for (key, bytes) in &files {
        if key.ends_with(".xml") && !key.ends_with("/sitemap.xml") {
            children += 1;
            assert_xsd("sitemap-with-image.xsd", bytes);
        }
    }
    assert_eq!(children as i64, result.file_count - 1);
    for name in &result.file_names {
        if name != "sitemap.xml" {
            assert!(is_valid_sitemap_file_name(name));
        }
    }

    let run_status: Vec<String> = sqlx::query_scalar(
        "SELECT status FROM sitemap_runs WHERE store_id = $1 ORDER BY started_at",
    )
    .bind(store_id)
    .fetch_all(&app)
    .await
    .expect("runs");
    assert_eq!(run_status, vec!["succeeded".to_owned()]);

    let failing = FailingStorage {
        inner: Arc::clone(&storage),
    };
    let failed =
        build_and_store_sitemap(&app, &failing, store_id, now + Duration::minutes(20)).await;
    assert!(failed.is_err());
    let after = storage.files.lock().expect("lock").clone();
    assert_eq!(
        after.get(&format!("sitemaps/{store_code}/sitemap.xml")),
        files.get(&format!("sitemaps/{store_code}/sitemap.xml")),
        "the old index stays in place"
    );
    let statuses: Vec<String> = sqlx::query_scalar(
        "SELECT status FROM sitemap_runs WHERE store_id = $1 ORDER BY started_at",
    )
    .bind(store_id)
    .fetch_all(&app)
    .await
    .expect("runs");
    assert_eq!(statuses, vec!["succeeded".to_owned(), "failed".to_owned()]);
    let queued = enqueue_sitemap_build(&app, store_id, now + Duration::minutes(21))
        .await
        .expect("enqueue");
    assert!(!queued, "a build within 15 minutes is deduplicated");
}

#[test]
fn sitemap_file_builder_enforces_the_45k_split_and_escapes_xml() {
    let entry = |path: &str| gelyan_core::sitemap::SitemapUrl {
        loc: format!("https://shop.example/{path}"),
        lastmod: OffsetDateTime::UNIX_EPOCH,
        image: None,
    };
    let entries: Vec<_> = (0..45_001).map(|i| entry(&format!("p/{i}"))).collect();
    let files = build_sitemap_files("https://shop.example", &entries, Uuid::now_v7());
    assert_eq!(files.iter().filter(|f| f.name != "sitemap.xml").count(), 2);
    assert_xsd("sitemap-with-image.xsd", &files[0].bytes);
    let mut escaped = entry("a&b");
    escaped.loc = "https://shop.example/a&b<c>".to_owned();
    let xml = build_sitemap_files("https://shop.example", &[escaped], Uuid::now_v7());
    let text = String::from_utf8(xml[0].bytes.clone()).expect("utf8");
    assert!(text.contains("https://shop.example/a&amp;b&lt;c&gt;"));
}

#[test]
fn robots_demo_and_real_block_follow_the_spec() {
    let demo = gelyan_core::robots::render_robots_txt("https://shop.example", &[], true);
    assert_eq!(demo, "User-agent: *\nDisallow: /\n");
    let real = gelyan_core::robots::render_robots_txt(
        "https://shop.example/",
        &["Disallow: /promotions".to_owned()],
        false,
    );
    assert!(real.contains("Disallow: /confidentialite/\n"));
    assert!(real.contains("Disallow: /promotions\n"));
    assert!(real.contains("Sitemap: https://shop.example/sitemap.xml\n"));
}

#[test]
fn cms_slug_and_robots_extra_lines_are_validated() {
    assert!(gelyan_core::cms::is_valid_cms_slug("legal/cgv"));
    assert!(!gelyan_core::cms::is_valid_cms_slug("p/produit"));
    let lines = gelyan_core::cms::validate_robots_extra_lines("Allow: /promos\nDisallow: /tmp\n")
        .expect("valid");
    assert_eq!(
        lines,
        vec!["Allow: /promos".to_owned(), "Disallow: /tmp".to_owned()]
    );
    assert!(gelyan_core::cms::validate_robots_extra_lines("User-agent: *").is_err());
    assert!(gelyan_core::cms::validate_robots_extra_lines("Disallow: relative").is_err());
    assert!(gelyan_core::cms::validate_robots_extra_lines("Disallow: /a\n<script>").is_err());
}

#[test]
fn contact_validation_rejects_controls_and_long_values() {
    let mut input = contact_input("lea@example.invalid");
    assert!(validate_contact_message(&input).is_ok());
    input.name = "a".repeat(101);
    assert!(validate_contact_message(&input).is_err());
    let mut input = contact_input("lea@example.invalid");
    input.message = "a".repeat(5001);
    assert!(validate_contact_message(&input).is_err());
    let input = contact_input("lea@example.invalid\r\nBcc: x@example.invalid");
    assert!(validate_contact_message(&input).is_err());
}

#[sqlx::test(migrations = false)]
async fn migration_36_seeds_system_pages_on_a_populated_store(pool: PgPool) {
    gelyan_core::MIGRATOR
        .run_to(20260101000035, &pool)
        .await
        .expect("apply migrations through 35");
    gelyan_core::seed_baseline(&pool)
        .await
        .expect("pre-36 baseline");
    let store_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM stores WHERE is_active ORDER BY is_default DESC, created_at, id LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .expect("existing store");

    let mut conn = pool.acquire().await.expect("migration connection");
    gelyan_core::MIGRATOR
        .run(&mut *conn)
        .await
        .expect("migration 36 applies to a populated store");
    drop(conn);

    let pages: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM cms_pages WHERE store_id = $1 AND page_key IS NOT NULL",
    )
    .bind(store_id)
    .fetch_one(&pool)
    .await
    .expect("seeded pages");
    assert_eq!(pages, 7);
    let aliases: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM route_aliases ra
         JOIN cms_pages p ON p.id = ra.target_id AND p.store_id = ra.store_id
         WHERE ra.store_id = $1 AND ra.target_type = 'cms_page' AND ra.http_status = 200
           AND p.page_key IS NOT NULL",
    )
    .bind(store_id)
    .fetch_one(&pool)
    .await
    .expect("seeded aliases");
    assert_eq!(aliases, 7);
}

#[sqlx::test(migrations = false)]
async fn migration_36_refuses_a_conflicting_footer_alias_on_a_populated_store(pool: PgPool) {
    gelyan_core::MIGRATOR
        .run_to(20260101000035, &pool)
        .await
        .expect("apply migrations through 35");
    gelyan_core::seed_baseline(&pool)
        .await
        .expect("pre-36 baseline");
    let store_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM stores WHERE is_active ORDER BY is_default DESC, created_at, id LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .expect("existing store");
    sqlx::query(
        "INSERT INTO route_aliases (store_id, path, target_type, target_id, http_status)
         VALUES ($1, 'legal/cgv', 'category', NULL, 200)",
    )
    .bind(store_id)
    .execute(&pool)
    .await
    .expect("conflicting route");

    let mut conn = pool.acquire().await.expect("migration connection");
    let error = gelyan_core::MIGRATOR
        .run(&mut *conn)
        .await
        .expect_err("a conflicting footer route must fail the migration");
    let text = error.to_string();
    assert!(
        text.contains("legal/cgv"),
        "the diagnostic names the conflicting path: {text}"
    );
}

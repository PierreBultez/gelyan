//! Sprint P1.5a — store content over HTTP: menu (D1), home page (D2), « À porter avec » (D3) and
//! one photo per colour (D4). `docs/specs/demo-storefront.md` §8.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use gelyan_api::{AppState, AppStateConfig, CSRF_CLIENT_HEADER, build_app_router};
use gelyan_core::accounts::{AccountKeys, TokenPurpose};
use gelyan_core::{
    AttributeSetItemInput, ConfigService, CreateAdminInput, CreateAdminProductInput,
    CreateAttributeDefinitionInput, CreateAttributeOptionInput, CreateAttributeSetInput,
    CreateProductPriceInput, GenerateVariantAxisInput, GenerateVariantsInput, MasterKey,
    ProductChannelInput, ProductInventoryInput, ProductTranslationInput, UpdateAdminProductInput,
    VariantAxisInput, VariantImageRule, VariantPriceRule, VariantStockRule, VariantWeightRule,
    attach_product_variants, build_search_document_for_store, create_admin_product,
    create_admin_user, create_attribute_definition, create_attribute_option, create_attribute_set,
    generate_product_variants, install_test_catalog, set_product_variant_axes,
    update_admin_product,
};
use gelyan_ext::{GelyanBuilder, MediaStorage};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{CurrencyCode, GelyanError};
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::PgPool;
use time::OffsetDateTime;
use tower::ServiceExt;
use uuid::Uuid;

mod shipping_fixture;
use shipping_fixture::TestShipping;

const ADMIN_PASSWORD: &str = "P15AAdmin!2026";
const JPEG_BOUNDARY: &str = "gelyan-p15a";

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

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
    raw: Vec<u8>,
}

impl Reply {
    fn code(&self) -> &str {
        self.body["type"]
            .as_str()
            .and_then(|t| t.strip_prefix("urn:gelyan:error:"))
            .unwrap_or("")
    }
    fn header(&self, name: header::HeaderName) -> &str {
        self.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    }
    fn raw_contains(&self, text: &str) -> bool {
        String::from_utf8_lossy(&self.raw).contains(text)
    }
    fn session_cookie(&self) -> String {
        self.header(header::SET_COOKIE)
            .split(';')
            .next()
            .expect("cookie")
            .to_owned()
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the HTTP test helper mirrors one request with optional cookie, CSRF, origin, body and headers"
)]
async fn send(
    app: &axum::Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    csrf: bool,
    origin: Option<&str>,
    body: Option<Value>,
    extra_headers: &[(&str, &str)],
) -> Reply {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(origin) = origin {
        builder = builder.header(header::ORIGIN, origin);
    }
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    if csrf {
        builder = builder.header(CSRF_CLIENT_HEADER, "gelyan-admin-test");
    }
    for (name, value) in extra_headers {
        builder = builder.header(*name, *value);
    }
    let request = match body {
        Some(body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string())),
        None => builder.body(Body::empty()),
    }
    .expect("request");
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let headers = response.headers().clone();
    let raw = to_bytes(response.into_body(), 8 << 20)
        .await
        .expect("bytes")
        .to_vec();
    let body = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    Reply {
        status,
        headers,
        body,
        raw,
    }
}

async fn place_test_order(app: &axum::Router, token: &str, terms_version: &str) -> Reply {
    let cart = send(
        app,
        Method::GET,
        "/api/store/v1/cart",
        None,
        false,
        None,
        None,
        &[("X-Cart-Token", token)],
    )
    .await;
    assert_eq!(cart.status, StatusCode::OK, "cart: {}", cart.body);
    let expected_grand_total = cart.body["cart"]["grand_total"].clone();
    send(
        app,
        Method::POST,
        "/api/store/v1/checkout/place-order",
        None,
        false,
        None,
        Some(json!({
            "customer_email": "lea-order@example.invalid",
            "customer_first_name": "Léa",
            "customer_last_name": "Martin",
            "billing_address": {
                "first_name": "Léa", "last_name": "Martin",
                "street_line1": "10 rue de Rivoli", "city": "Paris",
                "postcode": "75001", "country_code": "FR"
            },
            "shipping_address": {
                "first_name": "Léa", "last_name": "Martin",
                "street_line1": "10 rue de Rivoli", "city": "Paris",
                "postcode": "75001", "country_code": "FR"
            },
            "shipping_carrier_code": "test_shipping",
            "shipping_method_code": "standard",
            "payment_provider_code": "bank_transfer",
            "terms_accepted": true,
            "terms_version": terms_version,
            "expected_grand_total": expected_grand_total
        })),
        &[("X-Cart-Token", token)],
    )
    .await
}

async fn admin_login(app: &axum::Router, email: &str) -> String {
    let reply = send(
        app,
        Method::POST,
        "/api/admin/v1/auth/login",
        None,
        true,
        None,
        Some(json!({ "email": email, "password": ADMIN_PASSWORD })),
        &[],
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    reply.session_cookie()
}

async fn get(app: &axum::Router, uri: &str) -> Reply {
    send(app, Method::GET, uri, None, false, None, None, &[]).await
}

struct Env {
    app: axum::Router,
    pool: PgPool,
    store_id: Uuid,
    channel_id: Uuid,
    root_id: Uuid,
    set_id: Uuid,
    tax_class_id: Uuid,
    admin: String,
    operator: String,
    keys: AccountKeys,
}

async fn build_env(owner: &PgPool) -> Env {
    let demo = install_test_catalog(owner).await.expect("demo");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(12)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE gelyan_app").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*owner.connect_options()).clone())
        .await
        .expect("gelyan_app pool");
    for (email, role) in [
        ("p15a-admin@gelyan.local", "admin"),
        ("p15a-ops@gelyan.local", "operator"),
    ] {
        create_admin_user(
            &pool,
            &CreateAdminInput {
                email: email.to_owned(),
                password: ADMIN_PASSWORD.to_owned(),
                first_name: "Test".to_owned(),
                last_name: role.to_owned(),
                role_code: role.to_owned(),
            },
        )
        .await
        .expect("admin");
    }
    // The demo categories would mix with the ones each test creates.
    sqlx::query("UPDATE categories SET include_in_menu = FALSE")
        .execute(&pool)
        .await
        .expect("empty menu");
    let registry = Arc::new(
        GelyanBuilder::new()
            .with_media_storage(Arc::new(MemoryStorage::default()))
            .register_payment_provider(Arc::new(BankTransferProvider::demo()))
            .register_shipping_carrier(Arc::new(TestShipping))
            .build()
            .expect("registry"),
    );
    let config = Arc::new(
        ConfigService::new_with_metadata(
            pool.clone(),
            MasterKey::generate(),
            gelyan_core::core_config_sections_with_metadata(),
        )
        .expect("config"),
    );
    let state = AppState::new(
        pool.clone(),
        registry,
        config,
        AppStateConfig {
            demo_mode: true,
            terms_version: Some("2026-v1".to_owned()),
            ..AppStateConfig::default()
        },
    );
    let keys = state.accounts.keys().clone();
    let app = build_app_router(state, &[], None);
    let (set_id, tax_class_id) =
        sqlx::query_as("SELECT attribute_set_id, tax_class_id FROM products WHERE id = $1")
            .bind(demo.demo_product_id)
            .fetch_one(&pool)
            .await
            .expect("demo product");
    Env {
        admin: admin_login(&app, "p15a-admin@gelyan.local").await,
        operator: admin_login(&app, "p15a-ops@gelyan.local").await,
        app,
        pool,
        keys,
        store_id: demo.baseline.store_id,
        channel_id: demo.baseline.channel_id,
        root_id: demo.baseline.root_category_id,
        set_id,
        tax_class_id,
    }
}

impl Env {
    async fn admin(&self, method: Method, path: &str, body: Option<Value>) -> Reply {
        send(
            &self.app,
            method,
            &format!("/api/admin/v1{path}"),
            Some(&self.admin),
            true,
            None,
            body,
            &[],
        )
        .await
    }

    async fn upload(&self, method: Method, path: &str, cookie: &str, image: Vec<u8>) -> Reply {
        let mut body = format!(
            "--{JPEG_BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.png\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .into_bytes();
        body.extend(image);
        body.extend(format!("\r\n--{JPEG_BOUNDARY}--\r\n").into_bytes());
        let response = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(format!("/api/admin/v1{path}"))
                    .header(header::COOKIE, cookie)
                    .header(CSRF_CLIENT_HEADER, "gelyan-admin-test")
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={JPEG_BOUNDARY}"),
                    )
                    .body(Body::from(body))
                    .expect("request"),
            )
            .await
            .expect("response");
        let status = response.status();
        let headers = response.headers().clone();
        let raw = to_bytes(response.into_body(), 8 << 20)
            .await
            .expect("bytes")
            .to_vec();
        Reply {
            status,
            headers,
            body: serde_json::from_slice(&raw).unwrap_or(Value::Null),
            raw,
        }
    }

    async fn category(&self, parent: Uuid, name: &str, position: i32) -> Uuid {
        let reply = self
            .admin(
                Method::POST,
                "/categories",
                Some(json!({
                    "store_id": self.store_id, "parent_id": parent, "position": position,
                    "is_active": true, "include_in_menu": true,
                    "name": name, "slug": name.to_lowercase(),
                })),
            )
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
        reply.body["id"]
            .as_str()
            .expect("id")
            .parse()
            .expect("uuid")
    }

    async fn patch_category(&self, id: Uuid, mut patch: Value) {
        patch["store_id"] = json!(self.store_id);
        let reply = self
            .admin(Method::PATCH, &format!("/categories/{id}"), Some(patch))
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    }

    /// Menu as `label` or `label>child,child`.
    async fn menu(&self) -> Vec<String> {
        let boot = get(&self.app, "/api/store/v1/bootstrap").await;
        assert_eq!(boot.status, StatusCode::OK, "{}", boot.body);
        boot.body["main_menu"]
            .as_array()
            .expect("main_menu")
            .iter()
            .map(|entry| {
                let children: Vec<&str> = entry["children"]
                    .as_array()
                    .expect("children")
                    .iter()
                    .map(|child| child["label"].as_str().expect("label"))
                    .collect();
                let label = entry["label"].as_str().expect("label");
                if children.is_empty() {
                    label.to_owned()
                } else {
                    format!("{label}>{}", children.join(","))
                }
            })
            .collect()
    }

    async fn home(&self) -> Value {
        let reply = get(&self.app, "/api/store/v1/home").await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        reply.body
    }

    async fn save_home(&self, revision: i64, sections: &Value) -> Reply {
        self.admin(
            Method::PUT,
            &format!("/stores/{}/home", self.store_id),
            Some(json!({
                "expected_revision": revision, "layout_key": "campaign", "sections": sections,
            })),
        )
        .await
    }

    fn product_input(&self, sku: &str, product_type: &str) -> CreateAdminProductInput {
        CreateAdminProductInput {
            rapidly_perishable: false,
            sku: sku.to_owned(),
            product_type: Some(product_type.to_owned()),
            attribute_set_id: self.set_id,
            tax_class_id: self.tax_class_id,
            status: "draft".to_owned(),
            visibility: "catalog_search".to_owned(),
            weight_grams: (product_type == "simple").then_some(300),
            unit_measure: None,
            unit_quantity: None,
            is_withdrawal_excluded: false,
            withdrawal_exclusion_reason: None,
            gpsr_manufacturer: Some(json!({
                "name": "Fabricant Test", "address": "10 rue du Nord, 75001 Paris",
                "email": "gpsr@example.invalid"
            })),
            gpsr_eu_responsible: None,
            gpsr_safety_warnings_i18n: None,
            attributes: json!({}),
            channels: vec![ProductChannelInput {
                channel_id: self.channel_id,
                is_enabled: true,
            }],
            translations: vec![ProductTranslationInput {
                store_id: self.store_id,
                name: format!("Produit {sku}"),
                slug: sku.to_lowercase(),
                short_description: None,
                description: None,
                meta_title: None,
                meta_description: None,
                attributes_i18n: json!({}),
            }],
            category_ids: vec![],
            inventory: None,
            initial_price: None,
        }
    }

    async fn simple(&self, sku: &str, price: Option<i64>, quantity: i64) -> Uuid {
        let id = create_admin_product(
            &self.pool,
            &CreateAdminProductInput {
                inventory: Some(ProductInventoryInput {
                    quantity: Decimal::from(quantity),
                    manage_stock: true,
                    allow_backorder: false,
                    low_stock_threshold: None,
                }),
                initial_price: price.map(|price| CreateProductPriceInput {
                    channel_id: self.channel_id,
                    customer_group_id: None,
                    min_qty: Decimal::ONE,
                    currency_code: CurrencyCode::EUR,
                    tax_included: true,
                    price: Decimal::from(price),
                    valid_from: OffsetDateTime::now_utc(),
                    valid_to: None,
                    close_overlapping_open: true,
                }),
                ..self.product_input(sku, "simple")
            },
        )
        .await
        .expect("simple product")
        .id;
        self.patch_product(id, "active", "catalog_search").await;
        id
    }

    async fn patch_product(&self, id: Uuid, status: &str, visibility: &str) {
        update_admin_product(
            &self.pool,
            id,
            &UpdateAdminProductInput {
                status: Some(status.to_owned()),
                visibility: Some(visibility.to_owned()),
                ..Default::default()
            },
        )
        .await
        .expect("update product");
    }

    /// Products with a search job since the last call, which are then forgotten.
    async fn reindexed(&self) -> Vec<Uuid> {
        let mut ids: Vec<Uuid> = sqlx::query_scalar(
            "DELETE FROM async_jobs WHERE job_type = 'search.upsert_product'
             RETURNING (payload->>'product_id')::uuid",
        )
        .fetch_all(&self.pool)
        .await
        .expect("search jobs");
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// First photo of each variant of `slug`, by `(colour, size)`.
    async fn variant_photos(&self, slug: &str) -> BTreeMap<(String, String), Value> {
        self.resolve(slug).await["configurable"]["variants"]
            .as_array()
            .expect("variants")
            .iter()
            .map(|row| {
                let option = |axis: &str| {
                    row["option_values"][axis]
                        .as_str()
                        .expect("option")
                        .to_owned()
                };
                (
                    (option("p15a_color"), option("p15a_size")),
                    row["media"][0]["url"].clone(),
                )
            })
            .collect()
    }

    async fn photo(&self, id: Uuid) -> Value {
        let reply = self
            .upload(
                Method::POST,
                &format!("/products/{id}/media"),
                &self.admin,
                png(160, 200),
            )
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
        reply.body["url"].clone()
    }

    async fn resolve(&self, slug: &str) -> Value {
        let reply = get(&self.app, &format!("/api/store/v1/resolve?path={slug}")).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        reply.body["product"].clone()
    }

    async fn related(&self, slug: &str) -> Vec<String> {
        self.resolve(slug).await["related_products"]
            .as_array()
            .expect("related_products")
            .iter()
            .map(|card| card["sku"].as_str().expect("sku").to_owned())
            .collect()
    }

    async fn set_links(&self, id: Uuid, links: &[Uuid]) -> Reply {
        self.admin(
            Method::PUT,
            &format!("/products/{id}/links"),
            Some(json!({ "linked_product_ids": links })),
        )
        .await
    }

    /// Active configurable `sku` with variants for every colour and size, by `(colour, size)`.
    async fn configurable(
        &self,
        sku: &str,
        colors: &[&str],
        sizes: &[&str],
    ) -> (Uuid, BTreeMap<(String, String), Uuid>) {
        let mut axes = Vec::new();
        for (code, options, preview, order) in [
            ("p15a_color", colors, true, 1),
            ("p15a_size", sizes, false, 2),
        ] {
            let attribute = create_attribute_definition(
                &self.pool,
                &CreateAttributeDefinitionInput {
                    code: code.to_owned(),
                    label_i18n: json!({ "fr-FR": code }),
                    data_type: "select".to_owned(),
                    is_translatable: false,
                    is_filterable: true,
                    is_filterable_in_search: None,
                    facet_position: None,
                    is_searchable: true,
                    is_variant_axis: true,
                    is_required: true,
                    display_mode: Some("text_swatch".to_owned()),
                    update_preview_image: preview,
                    use_product_image_for_swatch: false,
                    show_in_product_list: preview,
                    sort_order: order,
                },
            )
            .await
            .expect("axis");
            for (rank, option) in options.iter().enumerate() {
                create_attribute_option(
                    &self.pool,
                    attribute.id,
                    &CreateAttributeOptionInput {
                        code: (*option).to_owned(),
                        label_i18n: json!({ "fr-FR": option }),
                        swatch_type: "text".to_owned(),
                        swatch_value: Some((*option).to_owned()),
                        sort_order: i32::try_from(rank).expect("rank"),
                    },
                )
                .await
                .expect("option");
            }
            axes.push((
                attribute.id,
                options
                    .iter()
                    .map(|o| (*o).to_owned())
                    .collect::<Vec<String>>(),
            ));
        }
        let set = create_attribute_set(
            &self.pool,
            &CreateAttributeSetInput {
                code: "p15a_set".to_owned(),
                name: "P1.5a".to_owned(),
                items: axes
                    .iter()
                    .enumerate()
                    .map(|(rank, (attribute_id, _))| AttributeSetItemInput {
                        attribute_id: *attribute_id,
                        group_name: "general".to_owned(),
                        sort_order: i32::try_from(rank).expect("rank"),
                    })
                    .collect(),
            },
        )
        .await
        .expect("set");
        let parent = create_admin_product(
            &self.pool,
            &CreateAdminProductInput {
                attribute_set_id: set.id,
                ..self.product_input(sku, "configurable")
            },
        )
        .await
        .expect("configurable")
        .id;
        let positioned = || {
            axes.iter()
                .enumerate()
                .map(|(rank, axis)| (i32::try_from(rank).expect("rank"), axis))
        };
        set_product_variant_axes(
            &self.pool,
            parent,
            &positioned()
                .map(|(position, (attribute_id, _))| VariantAxisInput {
                    attribute_id: *attribute_id,
                    position,
                })
                .collect::<Vec<_>>(),
        )
        .await
        .expect("axes");
        let generated = generate_product_variants(
            &self.pool,
            None,
            parent,
            &GenerateVariantsInput {
                axes: positioned()
                    .map(
                        |(position, (attribute_id, codes))| GenerateVariantAxisInput {
                            attribute_id: *attribute_id,
                            position,
                            option_codes: codes.clone(),
                        },
                    )
                    .collect(),
                variant_product_type: "simple".to_owned(),
                default_status: "active".to_owned(),
                default_visibility: "not_visible".to_owned(),
                price_rule: VariantPriceRule::Single {
                    price: Decimal::from(79),
                    tax_included: true,
                    currency_code: CurrencyCode::EUR,
                },
                stock_rule: VariantStockRule::Single {
                    quantity: Decimal::from(5),
                    manage_stock: true,
                    allow_backorder: false,
                    low_stock_threshold: None,
                },
                weight_rule: VariantWeightRule::Single { weight_grams: 420 },
                image_rule: VariantImageRule::None,
                overrides: vec![],
            },
        )
        .await
        .expect("variants");
        self.patch_product(parent, "active", "catalog_search").await;
        let variants = generated
            .created_variants
            .iter()
            .map(|v| {
                (
                    (
                        v.option_values["p15a_color"].clone(),
                        v.option_values["p15a_size"].clone(),
                    ),
                    v.id,
                )
            })
            .collect();
        (parent, variants)
    }
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(RgbImage::from_pixel(width, height, Rgb([90, 110, 130])))
        .write_to(&mut out, ImageFormat::Png)
        .expect("png");
    out.into_inner()
}

/// Every section off.
fn empty_sections() -> Value {
    json!({
        "campaign": {
            "enabled": false, "alt": "", "overline": "", "title": "", "text": "", "links": []
        },
        "departments": { "enabled": false },
        "new_products": { "enabled": false, "title": "Nouveautés", "count": 4 },
        "editorial": { "enabled": false, "alt": "", "title": "", "text": "" },
    })
}

fn campaign_link(path: &str) -> Value {
    let mut sections = empty_sections();
    sections["campaign"]["enabled"] = json!(true);
    sections["campaign"]["title"] = json!("Campagne");
    sections["campaign"]["links"] = json!([{ "label": "Voir", "path": path }]);
    sections
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn d1_menu_follows_the_categories_on_two_levels(owner: PgPool) {
    let env = build_env(&owner).await;
    assert!(env.menu().await.is_empty());
    let women = env.category(env.root_id, "Femme", 0).await;
    let men = env.category(env.root_id, "Homme", 1).await;
    let shirts = env.category(men, "Chemises", 0).await;
    env.category(men, "Pantalons", 1).await;
    env.category(shirts, "Lin", 0).await;
    assert_eq!(env.menu().await, ["Femme", "Homme>Chemises,Pantalons"]);
    let boot = get(&env.app, "/api/store/v1/bootstrap").await.body;
    assert_eq!(
        boot["main_menu"][1]["children"][0]["path"],
        "homme/chemises"
    );

    // Moving changes the order.
    let moved = env
        .admin(
            Method::POST,
            &format!("/categories/{men}/move"),
            Some(json!({
                "store_id": env.store_id, "new_parent_id": env.root_id, "new_position": 0
            })),
        )
        .await;
    assert_eq!(moved.status, StatusCode::OK, "{}", moved.body);
    env.patch_category(women, json!({ "position": 1 })).await;
    assert_eq!(env.menu().await, ["Homme>Chemises,Pantalons", "Femme"]);

    // Hiding a category takes its children with it, by either switch.
    env.patch_category(men, json!({ "include_in_menu": false }))
        .await;
    assert_eq!(env.menu().await, ["Femme"]);
    env.patch_category(men, json!({ "include_in_menu": true, "is_active": false }))
        .await;
    assert_eq!(env.menu().await, ["Femme"]);
    env.patch_category(men, json!({ "is_active": true })).await;
    env.patch_category(shirts, json!({ "is_active": false }))
        .await;
    assert_eq!(env.menu().await, ["Homme>Pantalons", "Femme"]);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn category_image_is_shown_replaced_and_removed(owner: PgPool) {
    let env = build_env(&owner).await;
    let women = env.category(env.root_id, "Femme", 0).await;
    let path = format!("/categories/{women}/image");
    let first = env
        .upload(Method::PUT, &path, &env.operator, png(400, 500))
        .await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    let second = env
        .upload(Method::PUT, &path, &env.admin, png(800, 1000))
        .await;
    assert_eq!(second.body["width"], 800);
    assert_ne!(first.body["url"], second.body["url"]);

    let home = env.home().await;
    assert_eq!(home["departments"][0]["image"]["url"], second.body["url"]);
    let tree = env
        .admin(
            Method::GET,
            &format!(
                "/categories/tree?store_id={}&include_all=true",
                env.store_id
            ),
            None,
        )
        .await;
    assert!(String::from_utf8_lossy(&tree.raw).contains(second.body["url"].as_str().expect("url")));
    // The replaced files are deleted later, once cached pages have expired.
    let delayed: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM async_jobs
         WHERE payload::text LIKE '%categories/%' AND run_at > now() + INTERVAL '10 minutes'",
    )
    .fetch_one(&env.pool)
    .await
    .expect("cleanup");
    assert_eq!(delayed, 1);

    assert_eq!(
        env.admin(Method::DELETE, &path, None).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        env.admin(Method::DELETE, &path, None).await.status,
        StatusCode::NOT_FOUND
    );
    assert!(env.home().await["departments"][0]["image"].is_null());
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn home_defaults_fallback_and_cache(owner: PgPool) {
    let env = build_env(&owner).await;
    // Before any save: departments (none here) and new products.
    let first = get(&env.app, "/api/store/v1/home").await;
    assert_eq!(first.body["layout_key"], "campaign");
    assert_eq!(first.body["is_fallback"], false);
    assert!(first.body["campaign"].is_null() && first.body["departments"].is_null());
    assert_eq!(first.body["new_products"]["title"], "Nouveautés");
    assert!(first.header(header::SET_COOKIE).is_empty());
    let etag = first.header(header::ETAG).to_owned();
    let again = send(
        &env.app,
        Method::GET,
        "/api/store/v1/home",
        None,
        false,
        None,
        None,
        &[("If-None-Match", &etag)],
    )
    .await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);

    // The newest product comes first, whatever its last edit.
    let old = env.simple("OLD-1", Some(20), 5).await;
    env.simple("NEW-1", Some(20), 5).await;
    env.patch_product(old, "active", "catalog").await;
    let home = env.home().await;
    let skus: Vec<&str> = home["new_products"]["products"]
        .as_array()
        .expect("products")
        .iter()
        .map(|p| p["sku"].as_str().expect("sku"))
        .collect();
    assert_eq!(skus[..2], ["NEW-1", "OLD-1"]);

    // Everything off: the store name and its new products, never a blank page.
    let saved = env.save_home(0, &empty_sections()).await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
    assert_eq!(saved.body["revision"], 1);
    let home = env.home().await;
    assert_eq!(home["is_fallback"], true);
    assert!(!home["store_name"].as_str().expect("name").is_empty());
    assert_eq!(home["new_products"]["products"][0]["sku"], "NEW-1");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn d2_a_stale_home_save_is_refused_and_changes_nothing(owner: PgPool) {
    let env = build_env(&owner).await;
    let mut mine = empty_sections();
    mine["new_products"] = json!({ "enabled": true, "title": "Première", "count": 8 });
    assert_eq!(env.save_home(0, &mine).await.status, StatusCode::OK);
    let mut other = mine.clone();
    other["new_products"]["title"] = json!("Seconde");
    for (stale, current) in [(0, 1), (7, 1)] {
        let refused = env.save_home(stale, &other).await;
        assert_eq!(refused.status, StatusCode::CONFLICT);
        assert_eq!(refused.code(), "home_content_conflict");
        assert_eq!(refused.body["current_revision"], current);
    }
    assert_eq!(env.home().await["new_products"]["title"], "Première");

    // Two saves from the same revision at the same time: exactly one wins.
    let (a, b) = tokio::join!(env.save_home(1, &mine), env.save_home(1, &other));
    let mut statuses = [a.status, b.status];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT]);

    // The same when one save keeps the image that the other one replaces.
    let media = format!("/stores/{}/home/media", env.store_id);
    let mut kept = Value::Null;
    for revision in 2..14 {
        let image = env
            .upload(Method::POST, &media, &env.admin, png(40, 40))
            .await;
        assert_eq!(image.status, StatusCode::CREATED, "{}", image.body);
        let (mut keep, mut replace) = (campaign_link("/"), campaign_link("/"));
        for (sections, id) in [(&mut keep, &kept), (&mut replace, &image.body["id"])] {
            sections["campaign"]["links"] = json!([]);
            sections["campaign"]["wide_media_id"] = id.clone();
        }
        let (a, b) = tokio::join!(
            env.save_home(revision, &keep),
            env.save_home(revision, &replace)
        );
        let mut statuses = [a.status, b.status];
        statuses.sort();
        assert_eq!(
            statuses,
            [StatusCode::OK, StatusCode::CONFLICT],
            "{} {}",
            a.body,
            b.body
        );
        kept = if a.status == StatusCode::OK { a } else { b }.body["sections"]["campaign"]
            ["wide_media_id"]
            .clone();
    }

    let forbidden = send(
        &env.app,
        Method::PUT,
        &format!("/api/admin/v1/stores/{}/home", env.store_id),
        Some(&env.operator),
        true,
        None,
        Some(json!({ "expected_revision": 2, "layout_key": "story", "sections": mine })),
        &[],
    )
    .await;
    assert_eq!(forbidden.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn d2_home_links_stay_inside_the_store_and_follow_their_page(owner: PgPool) {
    let env = build_env(&owner).await;
    for refused in [
        "https://evil.example",
        "//evil.example",
        "javascript:alert(1)",
        "/c/absente",
        "/p/absent",
        "/page-absente",
        "/c/femme?x=1",
    ] {
        let reply = env.save_home(0, &campaign_link(refused)).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(reply.code(), "invalid_internal_link", "{refused}");
        assert!(
            reply.body["errors"]["campaign.links.0.path"].is_array(),
            "{}",
            reply.body
        );
    }

    // A content page is a target only once published.
    let page = env
        .admin(
            Method::POST,
            "/cms/pages",
            Some(json!({
                "store_id": env.store_id, "slug": "notre-histoire",
                "title": "Notre histoire", "body_html": "<p>Bonjour</p>"
            })),
        )
        .await;
    assert_eq!(page.status, StatusCode::CREATED, "{}", page.body);
    assert_eq!(
        env.save_home(0, &campaign_link("/notre-histoire"))
            .await
            .code(),
        "invalid_internal_link"
    );

    let women = env.category(env.root_id, "Femme", 0).await;
    let saved = env.save_home(0, &campaign_link("/c/femme")).await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
    assert_eq!(env.home().await["campaign"]["links"][0]["path"], "/c/femme");

    // Renamed: the link follows. Unpublished: it leaves the shop and the Admin says so.
    env.patch_category(women, json!({ "slug": "collection-femme" }))
        .await;
    assert_eq!(
        env.home().await["campaign"]["links"][0]["path"],
        "/c/collection-femme"
    );
    env.patch_category(women, json!({ "is_active": false }))
        .await;
    let home = env.home().await;
    assert_eq!(home["campaign"]["title"], "Campagne");
    assert_eq!(home["campaign"]["links"], json!([]));
    let admin = env
        .admin(Method::GET, &format!("/stores/{}/home", env.store_id), None)
        .await;
    assert_eq!(admin.body["broken_link_paths"], json!(["/c/femme"]));

    // The rest of the page can still be saved with that link in place.
    let mut edited = campaign_link("/c/femme");
    edited["campaign"]["title"] = json!("Autre titre");
    let saved = env.save_home(1, &edited).await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn home_images_belong_to_the_store_and_unused_ones_are_removed(owner: PgPool) {
    let env = build_env(&owner).await;
    let path = format!("/stores/{}/home/media", env.store_id);
    assert_eq!(
        env.upload(Method::POST, &path, &env.operator, png(40, 40))
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    let image = env
        .upload(Method::POST, &path, &env.admin, png(2520, 1080))
        .await;
    assert_eq!(image.status, StatusCode::CREATED, "{}", image.body);
    assert_eq!(image.body["image"]["width"], 2520);

    let mut sections = empty_sections();
    sections["editorial"] = json!({
        "enabled": true, "media_id": image.body["id"], "alt": "Atelier",
        "title": "", "text": "", "link": null
    });
    let saved = env.save_home(0, &sections).await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
    assert_eq!(
        env.home().await["editorial"]["image"]["url"],
        image.body["image"]["url"]
    );

    let mut unknown = sections.clone();
    unknown["editorial"]["media_id"] = json!(Uuid::now_v7());
    assert_eq!(
        env.save_home(1, &unknown).await.code(),
        "unknown_home_media"
    );

    sections["editorial"]["media_id"] = Value::Null;
    sections["editorial"]["title"] = json!("Sans image");
    let saved = env.save_home(1, &sections).await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM store_media")
        .fetch_one(&env.pool)
        .await
        .expect("count");
    assert_eq!(left, 0);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn d3_only_products_on_sale_are_shown_as_related(owner: PgPool) {
    let env = build_env(&owner).await;
    let source = env.simple("SRC", Some(50), 5).await;
    let archived = env.simple("ARCHIVED", Some(10), 5).await;
    let hidden = env.simple("HIDDEN", Some(10), 5).await;
    let unpriced = env.simple("UNPRICED", None, 5).await;
    let sold_out = env.simple("SOLDOUT", Some(10), 0).await;
    let mut wanted = vec![archived, hidden, unpriced, sold_out];
    for sku in ["R1", "R2", "R3", "R4"] {
        wanted.push(env.simple(sku, Some(10), 5).await);
    }
    let saved = env.set_links(source, &wanted).await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
    assert_eq!(saved.body.as_array().expect("links").len(), 8);
    env.patch_product(archived, "archived", "catalog_search")
        .await;
    env.patch_product(hidden, "active", "not_visible").await;
    assert_eq!(env.related("src").await, ["SOLDOUT", "R1", "R2", "R3"]);

    // A new order replaces the list; refused lists change nothing.
    let reordered = [wanted[7], wanted[4]];
    assert_eq!(
        env.set_links(source, &reordered).await.status,
        StatusCode::OK
    );
    assert_eq!(env.related("src").await, ["R4", "R1"]);
    let (parent, variants) = env.configurable("CFG", &["noir"], &["s"]).await;
    let variant = variants[&("noir".to_owned(), "s".to_owned())];
    for (from, links, code) in [
        (
            source,
            vec![variant],
            "product_link_requires_listed_product",
        ),
        (
            variant,
            vec![source],
            "product_link_requires_listed_product",
        ),
        (source, vec![source], "validation_failed"),
        (source, vec![wanted[4], wanted[4]], "validation_failed"),
        (source, vec![Uuid::now_v7()], "validation_failed"),
    ] {
        let reply = env.set_links(from, &links).await;
        assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(reply.code(), code);
    }
    let too_many: Vec<Uuid> = wanted.iter().copied().chain([parent]).collect();
    assert_eq!(
        env.set_links(source, &too_many).await.code(),
        "validation_failed"
    );
    assert_eq!(env.related("src").await, ["R4", "R1"]);

    // A linked product attached to a configurable since is hidden, and blocks no other edit.
    sqlx::query(
        "UPDATE products v
         SET parent_id = p.id, attribute_set_id = p.attribute_set_id, variant_combination_key = 'x=y'
         FROM products p WHERE v.id = $1 AND p.id = $2",
    )
    .bind(wanted[7])
    .bind(parent)
    .execute(&owner)
    .await
    .expect("attach");
    let edited = env
        .set_links(source, &[wanted[5], wanted[7], wanted[4]])
        .await;
    assert_eq!(edited.status, StatusCode::OK, "{}", edited.body);
    assert_eq!(edited.body[1]["is_variant"], true);
    assert_eq!(env.related("src").await, ["R2", "R1"]);
    assert_eq!(
        env.set_links(source, &[wanted[7], variant]).await.code(),
        "product_link_requires_listed_product"
    );
    assert_eq!(
        env.set_links(source, &[wanted[5]]).await.status,
        StatusCode::OK
    );
    assert_eq!(
        env.set_links(source, &[wanted[7]]).await.code(),
        "product_link_requires_listed_product",
        "once removed, it is a new link again"
    );

    // Deleting a product removes its links, both ways.
    let draft = create_admin_product(&env.pool, &env.product_input("DRAFT", "simple"))
        .await
        .expect("draft")
        .id;
    assert_eq!(env.set_links(source, &[draft]).await.status, StatusCode::OK);
    assert_eq!(env.set_links(draft, &[source]).await.status, StatusCode::OK);
    assert!(env.related("src").await.is_empty(), "a draft is not public");
    let deleted = env
        .admin(Method::DELETE, &format!("/products/{draft}"), None)
        .await;
    assert!(deleted.status.is_success(), "{}", deleted.body);
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM product_links")
        .fetch_one(&env.pool)
        .await
        .expect("count");
    assert_eq!(left, 0);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn d4_one_photo_per_colour_reaches_every_size_everywhere(owner: PgPool) {
    let env = build_env(&owner).await;
    let (parent, variants) = env
        .configurable("PHOTO", &["noir", "ecru", "bleu"], &["s", "m", "l"])
        .await;
    let variant = |color: &str, size: &str| variants[&(color.to_owned(), size.to_owned())];
    let mut photo = BTreeMap::new();
    for (key, id) in [
        ("parent", parent),
        ("noir", variant("noir", "s")),
        ("ecru", variant("ecru", "s")),
    ] {
        let reply = env
            .upload(
                Method::POST,
                &format!("/products/{id}/media"),
                &env.admin,
                png(160, 200),
            )
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{}", reply.body);
        photo.insert(key, reply.body["url"].as_str().expect("url").to_owned());
    }

    // Product page: each size shows its colour; a colour without a photo shows the parent's.
    let product = env.resolve("photo").await;
    let rows = product["configurable"]["variants"]
        .as_array()
        .expect("variants");
    assert_eq!(rows.len(), 9);
    for row in rows {
        let color = row["option_values"]["p15a_color"].as_str().expect("color");
        let expected = photo.get(color).unwrap_or(&photo["parent"]);
        assert_eq!(row["media"][0]["url"], **expected, "{row}");
    }

    // Card, with one swatch photo per photographed colour.
    let home = env.home().await;
    let card = home["new_products"]["products"]
        .as_array()
        .expect("cards")
        .iter()
        .find(|card| card["sku"] == "PHOTO")
        .expect("card");
    assert_eq!(card["image_url"], *photo["parent"]);
    let swatches = card["list_swatches"].to_string();
    assert!(swatches.contains(&photo["noir"]) && swatches.contains(&photo["ecru"]));

    // Search index, before the parent has any other source.
    let document = build_search_document_for_store(&env.pool, env.store_id, parent)
        .await
        .expect("search")
        .expect("indexed");
    let document = serde_json::to_string(&document).expect("json");
    assert!(document.contains(&photo["parent"]) && document.contains(&photo["ecru"]));

    // Cart, then order, on a size that has no photo of its own.
    let added = send(
        &env.app,
        Method::POST,
        "/api/store/v1/cart/items",
        None,
        false,
        None,
        Some(json!({ "product_id": variant("ecru", "l"), "qty": "1" })),
        &[],
    )
    .await;
    assert_eq!(added.status, StatusCode::OK, "{}", added.body);
    assert_eq!(added.body["cart"]["items"][0]["image_url"], *photo["ecru"]);
    let token = added.body["cart_token"].as_str().expect("token");
    let destination = send(
        &env.app,
        Method::PATCH,
        "/api/store/v1/cart/destination",
        None,
        false,
        None,
        Some(json!({ "country_code": "FR", "postcode": "75001" })),
        &[("X-Cart-Token", token)],
    )
    .await;
    assert_eq!(destination.status, StatusCode::OK, "{}", destination.body);
    let placed = place_test_order(&env.app, token, "2026-v1").await;
    assert!(placed.status.is_success(), "{}", placed.body);
    let order_id = placed.body["order_id"].as_str().expect("order id");
    let order = env
        .admin(Method::GET, &format!("/orders/{order_id}"), None)
        .await;
    assert_eq!(
        order.body["items"][0]["image_url"], *photo["ecru"],
        "{}",
        order.body
    );

    // The shopper's own view of the order: same loader for the account and the tracking link.
    let link: Uuid = sqlx::query_scalar(
        "SELECT id FROM order_tracking_tokens WHERE order_id = $1 AND revoked_at IS NULL",
    )
    .bind(order_id.parse::<Uuid>().expect("uuid"))
    .fetch_one(&env.pool)
    .await
    .expect("tracking link");
    let tracked = send(
        &env.app,
        Method::POST,
        "/api/store/v1/order-tracking/lookup",
        None,
        false,
        Some("http://localhost:4200"),
        Some(json!({
            "token": env.keys.tokens.issue(TokenPurpose::OrderTracking, link).expose()
        })),
        &[],
    )
    .await;
    assert_eq!(tracked.status, StatusCode::OK, "{}", tracked.body);
    assert!(
        tracked.raw_contains(photo["ecru"].as_str()),
        "{}",
        tracked.body
    );

    // The order keeps its photo when the colour gets another one.
    let newer = env
        .upload(
            Method::POST,
            &format!("/products/{}/media", variant("ecru", "l")),
            &env.admin,
            png(160, 200),
        )
        .await;
    assert_eq!(newer.status, StatusCode::CREATED);
    let order = env
        .admin(Method::GET, &format!("/orders/{order_id}"), None)
        .await;
    assert_eq!(order.body["items"][0]["image_url"], *photo["ecru"]);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn d4_archived_lends_draft_does_not_and_every_preview_axis_must_match(owner: PgPool) {
    let env = build_env(&owner).await;
    let (parent, variants) = env
        .configurable("LEND", &["noir", "ecru"], &["s", "m"])
        .await;
    let key = |color: &str, size: &str| (color.to_owned(), size.to_owned());
    let generic = env.photo(parent).await;
    let noir = env.photo(variants[&key("noir", "s")]).await;
    let ecru = env.photo(variants[&key("ecru", "s")]).await;

    env.patch_product(variants[&key("noir", "s")], "archived", "not_visible")
        .await;
    sqlx::query("UPDATE products SET status = 'draft' WHERE id = $1")
        .bind(variants[&key("ecru", "s")])
        .execute(&owner)
        .await
        .expect("draft");
    let shown = env.variant_photos("lend").await;
    assert_eq!(shown.len(), 2, "only the variants on sale");
    assert_eq!(shown[&key("noir", "m")], noir, "archived sibling");
    assert_eq!(shown[&key("ecru", "m")], generic, "draft sibling");

    env.patch_product(variants[&key("ecru", "s")], "active", "not_visible")
        .await;
    assert_eq!(env.variant_photos("lend").await[&key("ecru", "m")], ecru);

    // With the size also marked, the photo of size S no longer stands for size M.
    sqlx::query(
        "UPDATE attribute_definitions SET update_preview_image = TRUE WHERE code = 'p15a_size'",
    )
    .execute(&owner)
    .await
    .expect("second preview axis");
    let shown = env.variant_photos("lend").await;
    assert_eq!(shown[&key("ecru", "s")], ecru);
    assert_eq!(shown[&key("ecru", "m")], generic);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn d4_search_follows_every_change_of_the_photo_or_sale_of_a_variant(owner: PgPool) {
    let env = build_env(&owner).await;
    let (parent, variants) = env.configurable("FIND", &["noir"], &["s", "m", "l"]).await;
    let variant = |size: &str| variants[&("noir".to_owned(), size.to_owned())];
    let (lender, listed, hidden) = (variant("s"), variant("m"), variant("l"));
    env.patch_product(listed, "active", "catalog_search").await;
    sqlx::query("UPDATE products SET status = 'draft' WHERE id = $1")
        .bind(lender)
        .execute(&owner)
        .await
        .expect("draft");
    let photo = env.photo(lender).await;
    env.reindexed().await;
    let shows_photo = async || {
        let document = build_search_document_for_store(&env.pool, env.store_id, listed)
            .await
            .expect("search")
            .expect("indexed");
        document.image_url.as_deref() == photo.as_str()
    };
    assert!(!shows_photo().await);

    // On sale but not listed: the parent (price, stock, swatches) and the listed sibling follow.
    env.patch_product(lender, "active", "not_visible").await;
    assert!(shows_photo().await);
    let jobs = env.reindexed().await;
    assert!(jobs.contains(&parent) && jobs.contains(&listed), "{jobs:?}");
    assert!(!jobs.contains(&hidden), "{jobs:?}");

    // A save that changes neither its sale nor its options leaves the siblings alone.
    env.patch_product(lender, "active", "not_visible").await;
    assert!(!env.reindexed().await.contains(&listed));

    // Leaving the family takes the photo away, coming back returns it.
    let detached = env
        .admin(
            Method::DELETE,
            &format!("/products/{parent}/variants/{lender}"),
            None,
        )
        .await;
    assert!(detached.status.is_success(), "{}", detached.body);
    assert!(!shows_photo().await);
    let jobs = env.reindexed().await;
    assert!(jobs.contains(&parent) && jobs.contains(&listed), "{jobs:?}");
    attach_product_variants(&env.pool, parent, &[lender])
        .await
        .expect("attach");
    assert!(shows_photo().await);
    let jobs = env.reindexed().await;
    assert!(jobs.contains(&parent) && jobs.contains(&listed), "{jobs:?}");
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn the_bootstrap_gives_the_sharing_image_and_the_size_guide_of_the_merchant(owner: PgPool) {
    let env = build_env(&owner).await;
    let bootstrap = async || {
        let reply = get(&env.app, "/api/store/v1/bootstrap").await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        reply.body
    };
    // A new shop has neither: a theme must never borrow the image of another brand.
    let empty = bootstrap().await;
    assert!(empty.get("sharing_image").is_none(), "{empty}");
    assert!(empty.get("size_guide_path").is_none(), "{empty}");

    let image = env
        .upload(
            Method::POST,
            &format!("/stores/{}/home/media", env.store_id),
            &env.admin,
            png(2400, 1260),
        )
        .await;
    assert_eq!(image.status, StatusCode::CREATED, "{}", image.body);
    let mut sections = empty_sections();
    sections["sharing"] = json!({ "media_id": image.body["id"] });
    let saved = env.save_home(0, &sections).await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
    assert_eq!(
        saved.body["sections"]["sharing"]["media_id"],
        image.body["id"]
    );
    assert_eq!(saved.body["media"][0]["id"], image.body["id"]);
    assert_eq!(
        bootstrap().await["sharing_image"]["url"],
        image.body["image"]["url"]
    );
    // A client that does not know the section keeps the image (P15D-011).
    let saved = env.save_home(1, &empty_sections()).await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
    assert_eq!(
        bootstrap().await["sharing_image"]["url"],
        image.body["image"]["url"]
    );
    // Removed by the merchant: no image again.
    sections["sharing"] = json!({ "media_id": null });
    let saved = env.save_home(2, &sections).await;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.body);
    assert!(bootstrap().await.get("sharing_image").is_none());

    // The guide appears once published.
    let page = env
        .admin(
            Method::POST,
            "/cms/pages",
            Some(json!({
                "store_id": env.store_id, "slug": "guide-des-tailles",
                "title": "Guide des tailles", "body_html": "<p>Mesures</p>"
            })),
        )
        .await;
    assert_eq!(page.status, StatusCode::CREATED, "{}", page.body);
    assert!(bootstrap().await.get("size_guide_path").is_none(), "draft");
    let page_id = &page.body["summary"]["id"].as_str().expect("page id");
    let version = &page.body["versions"][0]["id"].as_str().expect("version id");
    let published = env
        .admin(
            Method::POST,
            &format!("/cms/pages/{page_id}/versions/{version}/publish"),
            Some(json!({ "expected_current_version_id": null })),
        )
        .await;
    assert_eq!(published.status, StatusCode::OK, "{}", published.body);
    assert_eq!(bootstrap().await["size_guide_path"], "/guide-des-tailles");
}

/// The settings of the shop feed every page: content of the home page that this version cannot read
/// must not take the shop down (P15D-004).
#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn an_unreadable_home_page_leaves_the_shop_open(owner: PgPool) {
    let env = build_env(&owner).await;
    for (revision, sharing) in [
        (1_i64, json!({ "media_id": null, "future": 1 })),
        (2, json!({ "media_id": 12 })),
        (3, json!("later")),
    ] {
        sqlx::query(
            "INSERT INTO store_home_content (store_id, revision, layout_key, sections)
             VALUES ($1, $2, 'campaign', $3)
             ON CONFLICT (store_id) DO UPDATE SET revision = $2, sections = $3",
        )
        .bind(env.store_id)
        .bind(revision)
        .bind(json!({ "sharing": sharing }))
        .execute(&owner)
        .await
        .expect("content of another version");
        let reply = get(&env.app, "/api/store/v1/bootstrap").await;
        assert_eq!(reply.status, StatusCode::OK, "{sharing}: {}", reply.body);
        assert!(reply.body.get("sharing_image").is_none());
    }
}

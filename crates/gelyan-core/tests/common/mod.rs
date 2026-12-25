//! Helpers shared by several test suites.

use gelyan_core::{ResolvedStorefrontRoute, StorefrontProductSummary, resolve_storefront_path};
use sqlx::PgPool;
use uuid::Uuid;

/// The demo hoodie as a product card: what the category page of the storefront lists.
pub async fn demo_card(pool: &PgPool, product_id: Uuid) -> StorefrontProductSummary {
    match resolve_storefront_path(pool, "vetements/hauts-hoodies", None)
        .await
        .expect("resolve category")
    {
        ResolvedStorefrontRoute::Category { category, .. } => category
            .products
            .into_iter()
            .find(|p| p.id == product_id)
            .expect("demo hoodie in its category"),
        other => panic!("expected Category route, got {other:?}"),
    }
}

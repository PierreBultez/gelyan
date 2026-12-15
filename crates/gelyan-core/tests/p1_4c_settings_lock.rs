//! P14C-001: an order relying on a version of a carrier's settings holds them until it commits.

use gelyan_core::pickup::{LOCK_MODULE_SETTINGS_SQL, lock_pickup_contract_version};
use sqlx::PgPool;
use uuid::Uuid;

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn a_save_waits_for_an_order_relying_on_the_settings(pool: PgPool) {
    let (channel, store) = (Uuid::nil(), Uuid::nil());
    let mut order = pool.begin().await.unwrap();
    let version = lock_pickup_contract_version(&mut order, "shipping_chronopost", channel, store)
        .await
        .unwrap();
    assert!(version.is_some());

    let try_save = |pool: PgPool| async move {
        let mut save = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL lock_timeout = '200ms'")
            .execute(&mut *save)
            .await
            .unwrap();
        sqlx::query(LOCK_MODULE_SETTINGS_SQL)
            .bind("shipping_chronopost")
            .execute(&mut *save)
            .await
            .is_ok()
    };
    assert!(
        !try_save(pool.clone()).await,
        "a save must wait for the order"
    );
    // Another module is never held.
    let mut other = pool.begin().await.unwrap();
    sqlx::query(LOCK_MODULE_SETTINGS_SQL)
        .bind("shipping_mondial_relay")
        .execute(&mut *other)
        .await
        .unwrap();
    other.rollback().await.unwrap();

    order.commit().await.unwrap();
    assert!(
        try_save(pool).await,
        "the save proceeds once the order is committed"
    );
}

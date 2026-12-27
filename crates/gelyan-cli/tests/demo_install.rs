//! `demo install` and `seed` from the command line (P1.5c, case D11): the refusal when
//! the photo pack cannot be downloaded, and the proof that the offline choices open no other connection.

use std::io::ErrorKind;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};

use sqlx::PgPool;

/// Run the CLI on the test database, with every proxy variable pointing at `proxy`.
fn cli(pool: &PgPool, media: &Path, proxy: &str, args: &[&str]) -> Output {
    let options = pool.connect_options();
    let base = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    let (server, _) = base.rsplit_once('/').expect("database URL");
    let url = format!("{server}/{}", options.get_database().expect("database"));
    let mut command = Command::new(env!("CARGO_BIN_EXE_gelyan-cli"));
    command
        .args(args)
        .current_dir(media)
        .env("DATABASE_URL", &url)
        .env("MIGRATOR_DATABASE_URL", &url)
        .env("GELYAN_MEDIA_DIR", media)
        .env_remove("NO_PROXY")
        .env_remove("no_proxy");
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
        command.env(name, proxy).env(name.to_lowercase(), proxy);
    }
    command.output().expect("gelyan-cli")
}

/// A local proxy that only waits for connections.
fn witness() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    listener.set_nonblocking(true).expect("non-blocking");
    let url = format!("http://{}", listener.local_addr().expect("address"));
    (listener, url)
}

fn assert_no_connection(listener: &TcpListener) {
    let err = listener.accept().expect_err("a connection was opened");
    assert_eq!(err.kind(), ErrorKind::WouldBlock);
}

async fn count(pool: &PgPool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql)
        .fetch_one(pool)
        .await
        .expect("count")
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn d11_without_the_photo_pack_nothing_is_written(pool: PgPool) {
    let media = tempfile::tempdir().expect("media");
    // Nobody listens at this address any more: the download fails at once.
    let (listener, proxy) = witness();
    drop(listener);
    let output = cli(&pool, media.path(), &proxy, &["demo", "install"]);
    assert!(!output.status.success());
    let message = String::from_utf8_lossy(&output.stderr);
    for expected in ["could not be downloaded", "--without-photos", "--photos"] {
        assert!(message.contains(expected), "{expected}: {message}");
    }
    assert_eq!(count(&pool, "SELECT count(*) FROM channels").await, 0);
    assert_eq!(count(&pool, "SELECT count(*) FROM products").await, 0);
    // Only the empty cache folder: no media, no partial pack.
    let cache = media.path().join("var/cache/demo-assets");
    assert_eq!(std::fs::read_dir(cache).expect("cache").count(), 0);
    assert_eq!(std::fs::read_dir(media.path()).expect("folder").count(), 1);
}

#[sqlx::test(migrator = "gelyan_core::MIGRATOR")]
async fn d11_the_offline_choices_open_no_network_connection(pool: PgPool) {
    let media = tempfile::tempdir().expect("media");
    let (listener, proxy) = witness();
    let output = cli(&pool, media.path(), &proxy, &["seed"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(count(&pool, "SELECT count(*) FROM channels").await, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM products").await, 0);

    // `seed` leaves the base data only: the demo shop may follow.
    let output = cli(
        &pool,
        media.path(),
        &proxy,
        &["demo", "install", "--without-photos"],
    );
    assert!(output.status.success(), "{output:?}");
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON report");
    assert_eq!(report["products"], 100);
    assert_eq!(report["variants"], 598);
    assert_eq!(report["missing_photos"].as_array().map(Vec::len), Some(276));
    assert_no_connection(&listener);

    let output = cli(
        &pool,
        media.path(),
        &proxy,
        &["demo", "install", "--without-photos"],
    );
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("empty"),
        "{output:?}"
    );
}

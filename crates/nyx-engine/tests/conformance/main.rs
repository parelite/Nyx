//! The same requests against every backend must give the same answers.
//!
//! Memory, JSON and SQLite always run. Postgres and Scylla run when `NYX_TEST_POSTGRES` or
//! `NYX_TEST_SCYLLA` hold a URL; tables get a unique prefix, so a shared server is fine.

mod concurrency;
mod keys;
mod migrations;
mod records;
mod relations;
mod support;
mod transactions;
mod values;

use nyx_engine::{Database, DbError};
use serde_json::Value;

use support::{schema, server_url, temp_path, warn_model};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn memory() {
    records::check("memory://").await;
    keys::check("memory://").await;
    relations::check("memory://").await;
    values::check("memory://").await;
    concurrency::check("memory://").await;
    transactions::check("memory://").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn json_file() {
    let path = temp_path("db.json");
    records::check(&format!("json://{path}")).await;
    keys::check(&format!("json://{path}")).await;
    relations::check(&format!("json://{path}")).await;
    let document: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(document["format"], "nyx");
    assert_eq!(document["tables"].as_object().unwrap().len(), 6, "tables of other schemas are kept");

    let url = format!("json://{}", temp_path("edges.json"));
    values::check(&url).await;
    concurrency::check(&url).await;
    transactions::check(&url).await;
    migrations::check(&url).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sqlite_file() {
    let path = temp_path("db.sqlite");
    let url = format!("sqlite://{path}");
    records::check(&url).await;
    keys::check(&url).await;
    relations::check(&url).await;
    values::check(&url).await;
    concurrency::check(&url).await;
    transactions::check(&url).await;
    migrations::check(&url).await;
}

#[tokio::test]
async fn sqlite_memory() {
    keys::check("sqlite::memory:").await;
    values::check("sqlite::memory:").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn postgres() {
    let Some(url) = server_url("NYX_TEST_POSTGRES") else { return };
    records::check(&url).await;
    keys::check(&url).await;
    relations::check(&url).await;
    values::check(&url).await;
    concurrency::check(&url).await;
    transactions::check(&url).await;
    migrations::check(&url).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scylla() {
    let Some(url) = server_url("NYX_TEST_SCYLLA") else { return };
    records::check(&url).await;
    relations::check(&url).await;
    values::check(&url).await;
    concurrency::check(&url).await;
    migrations::check(&url).await;
}

#[tokio::test]
async fn scylla_refuses_what_it_cannot_enforce() {
    let warnings = schema(&[warn_model("x")]);
    let err = Database::connect("scylla://127.0.0.1:1/ks", warnings).await.unwrap_err();
    assert!(matches!(err, DbError::Schema(_)), "{err:?}");
}

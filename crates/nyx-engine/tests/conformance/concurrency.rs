use super::support::*;
use nyx_engine::{Database, DbError};
use serde_json::{Value, json};

fn counter_model(prefix: &str) -> Value {
    json!({
        "name": "Counter", "table": format!("{prefix}_counters"), "primary_key": ["name"],
        "fields": [{"name": "name", "column": "name", "kind": "text"}, {"name": "hits", "column": "hits", "kind": "int", "default": 0}],
    })
}

/// Sends `request` from several tasks at once.
async fn race(db: &Database, writers: usize, request: &Value) -> Vec<Result<Value, DbError>> {
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..writers {
        let (db, request) = (db.clone(), request.clone());
        tasks.spawn(async move { run(&db, request).await });
    }
    tasks.join_all().await
}

/// Writers racing on one record: atomic increments lose nothing and exactly one create wins.
pub async fn check(url: &str) {
    const WRITERS: usize = 12;
    let db = Database::connect(url, schema(&[counter_model(&prefix())])).await.unwrap();
    db.push().await.unwrap();
    let counter = |op: &str, args: Value| request("Counter", op, args);

    let upsert = counter(
        "upsert",
        json!({"where": {"name": "a"}, "create": {"name": "a", "hits": 1}, "update": {"hits": {"increment": 1}}}),
    );
    for result in race(&db, WRITERS, &upsert).await {
        result.unwrap_or_else(|error| panic!("{}: {error}", db.backend()));
    }
    let upserted = ok(&db, counter("find_unique", json!({"where": {"name": "a"}}))).await;
    assert_eq!(upserted["hits"], WRITERS, "{}: concurrent upserts", db.backend());

    let results = race(&db, WRITERS, &counter("create", json!({"data": {"name": "b"}}))).await;
    assert_eq!(
        results.iter().filter(|result| result.is_ok()).count(),
        1,
        "{}: one create wins: {results:?}",
        db.backend()
    );
    assert!(results.iter().all(|result| matches!(result, Ok(_) | Err(DbError::UniqueViolation { .. }))), "{results:?}");

    let update = counter("update", json!({"where": {"name": "b"}, "data": {"hits": {"increment": 2}}}));
    for result in race(&db, WRITERS, &update).await {
        result.unwrap_or_else(|error| panic!("{}: {error}", db.backend()));
    }
    let update_many = counter("update_many", json!({"where": {"name": "b"}, "data": {"hits": {"decrement": 1}}}));
    for result in race(&db, WRITERS, &update_many).await {
        result.unwrap_or_else(|error| panic!("{}: {error}", db.backend()));
    }
    let updated = ok(&db, counter("find_unique", json!({"where": {"name": "b"}}))).await;
    assert_eq!(updated["hits"], WRITERS, "{}: concurrent updates", db.backend());
    db.close().await.unwrap();
}

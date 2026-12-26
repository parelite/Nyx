use super::support::*;
use nyx_engine::{Database, DbError};
use serde_json::{Value, json};

/// Auto ids, secondary unique keys and transactions.
pub async fn check(url: &str) {
    let prefix = prefix();
    let db = Database::connect(url, schema(&[warn_model(&prefix)])).await.unwrap();
    db.push().await.unwrap();
    let warn = |operation: &str, args: Value| {
        let mut request = json!({"model": "Warn", "op": operation});
        request.as_object_mut().unwrap().extend(args.as_object().unwrap().clone());
        request
    };
    let ids: Vec<i64> = create_three(&db, &warn).await;
    assert_eq!(ids, [1, 2, 3]);
    let duplicate =
        run(&db, warn("create", json!({"data": {"id": 0, "guild_id": 1, "case": 1, "reason": null}}))).await;
    assert!(
        matches!(duplicate, Err(DbError::UniqueViolation { ref fields, .. }) if fields == &["guild_id", "case"]),
        "{duplicate:?}"
    );

    ok(&db, warn("delete", json!({"where": {"id": 3}}))).await;
    let next = ok(&db, warn("create", json!({"data": {"guild_id": 1, "case": 9}}))).await;
    // Postgres sequences can skip a value after a failed insert, so only check for reuse.
    assert!(next["id"].as_i64().unwrap() > 3, "ids of deleted rows are not reused");
    let explicit = ok(&db, warn("create", json!({"data": {"id": 50, "guild_id": 2, "case": 1}}))).await;
    assert_eq!(explicit["id"], 50);
    let after_explicit = ok(&db, warn("create", json!({"data": {"guild_id": 2, "case": 2}}))).await;
    assert_eq!(after_explicit["id"], 51);

    let by_case = ok(&db, warn("find_unique", json!({"where": {"guild_id": 1, "case": 2}}))).await;
    assert_eq!(by_case["id"], 2);
    let upserted = ok(&db, warn("upsert", json!({"where": {"guild_id": 1, "case": 2}, "create": {"guild_id": 1, "case": 2}, "update": {"reason": "edited"}}))).await;
    assert_eq!((upserted["id"].as_i64(), upserted["reason"].as_str()), (Some(2), Some("edited")));
    let collide = run(&db, warn("update", json!({"where": {"id": 2}, "data": {"case": 1}}))).await;
    assert!(matches!(collide, Err(DbError::UniqueViolation { .. })), "{collide:?}");

    let transaction = db.begin().await.unwrap();
    transaction
        .run(&serde_json::to_vec(&warn("create", json!({"data": {"guild_id": 7, "case": 1}}))).unwrap())
        .await
        .unwrap();
    transaction.rollback().await.unwrap();
    assert!(matches!(transaction.commit().await, Err(DbError::TransactionClosed)));
    assert_eq!(ok(&db, warn("count", json!({"where": {"guild_id": 7}}))).await, 0);

    let transaction = db.begin().await.unwrap();
    transaction
        .run(&serde_json::to_vec(&warn("create", json!({"data": {"guild_id": 7, "case": 1}}))).unwrap())
        .await
        .unwrap();
    transaction
        .run(
            &serde_json::to_vec(&warn("update_many", json!({"where": {"guild_id": 1}, "data": {"reason": "tx"}})))
                .unwrap(),
        )
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    assert_eq!(ok(&db, warn("count", json!({"where": {"reason": "tx"}}))).await, 3);
    assert_eq!(ok(&db, warn("count", json!({"where": {"guild_id": 7}}))).await, 1);
    db.close().await.unwrap();
}

async fn create_three(db: &Database, warn: &impl Fn(&str, Value) -> Value) -> Vec<i64> {
    let mut ids = Vec::new();
    for case in 1..=3 {
        let row = ok(db, warn("create", json!({"data": {"id": 0, "guild_id": 1, "case": case, "reason": null}}))).await;
        ids.push(row["id"].as_i64().unwrap());
    }
    ids
}

// Edge cases where backends can drift apart: nulls, text, number bounds, time, bytes and the
// corners of the query language. Every backend runs them, Scylla included.

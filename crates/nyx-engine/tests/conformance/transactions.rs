use super::support::*;
use nyx_engine::{Database, DbError};
use serde_json::{Value, json};

/// Every request inside a transaction is atomic, and a failed one leaves the transaction usable.
pub async fn check(url: &str) {
    let db = Database::connect(url, schema(&[warn_model(&prefix())])).await.unwrap();
    db.push().await.unwrap();
    let warn = |operation: &str, args: Value| serde_json::to_vec(&request("Warn", operation, args)).unwrap();
    let cases = |rows: &[u8]| -> Vec<i64> {
        let rows: Value = serde_json::from_slice(rows).unwrap();
        rows.as_array().unwrap().iter().map(|row| row["case"].as_i64().unwrap()).collect()
    };
    let all = warn("find_many", json!({"order_by": {"case": "asc"}}));

    let transaction = db.begin().await.unwrap();
    transaction.run(&warn("create", json!({"data": {"guild_id": 1, "case": 1}}))).await.unwrap();
    let duplicate = transaction.run(&warn("create", json!({"data": {"guild_id": 1, "case": 1}}))).await;
    assert!(matches!(duplicate, Err(DbError::UniqueViolation { .. })), "{duplicate:?}");
    let partial = transaction
        .run(&warn("create_many", json!({"data": [{"guild_id": 1, "case": 2}, {"guild_id": 1, "case": 1}]})))
        .await;
    assert!(matches!(partial, Err(DbError::UniqueViolation { .. })), "{partial:?}");
    transaction.run(&warn("create", json!({"data": {"guild_id": i64::MAX, "case": 3}}))).await.unwrap();
    let overflow = transaction.run(&warn("update_many", json!({"data": {"guild_id": {"increment": 1}}}))).await;
    assert!(matches!(overflow, Err(DbError::Query(_))), "{overflow:?}");
    transaction.run(&warn("create", json!({"data": {"guild_id": 1, "case": 4}}))).await.unwrap();
    assert_eq!(
        cases(&transaction.run(&all).await.unwrap()),
        [1, 3, 4],
        "{}: the transaction reads its own writes, not the failed ones",
        db.backend()
    );
    assert_eq!(cases(&db.run(&all).await.unwrap()), Vec::<i64>::new(), "others do not see uncommitted writes");
    transaction.commit().await.unwrap();
    assert_eq!(
        cases(&db.run(&all).await.unwrap()),
        [1, 3, 4],
        "{}: the failures did not abort the transaction",
        db.backend()
    );
    assert!(matches!(transaction.run(&warn("count", json!({}))).await, Err(DbError::TransactionClosed)));
    assert!(matches!(transaction.rollback().await, Err(DbError::TransactionClosed)));

    let transaction = db.begin().await.unwrap();
    transaction.run(&warn("update_many", json!({"data": {"reason": "gone"}}))).await.unwrap();
    transaction.run(&warn("delete_many", json!({"where": {"case": {"gt": 1}}}))).await.unwrap();
    transaction.rollback().await.unwrap();
    assert_eq!(cases(&db.run(&all).await.unwrap()), [1, 3, 4]);
    assert_eq!(
        db.run(&warn("count", json!({"where": {"reason": "gone"}}))).await.unwrap(),
        b"0",
        "a rolled back update is undone"
    );

    let transaction = db.begin().await.unwrap();
    transaction.run(&warn("create", json!({"data": {"guild_id": 9, "case": 9}}))).await.unwrap();
    drop(transaction);
    assert_eq!(cases(&db.run(&all).await.unwrap()), [1, 3, 4], "dropping a transaction rolls it back");
    db.run(&warn("create", json!({"data": {"guild_id": 9, "case": 9}}))).await.unwrap();
    db.close().await.unwrap();
}

#[tokio::test]
async fn json_transactions_conflict_instead_of_losing_writes() {
    let db = Database::connect("memory://", schema(&[warn_model("c")])).await.unwrap();
    let create = |case: i64| {
        serde_json::to_vec(&json!({"model": "Warn", "op": "create", "data": {"guild_id": 1, "case": case}})).unwrap()
    };
    let transaction = db.begin().await.unwrap();
    transaction.run(&create(1)).await.unwrap();
    db.run(&create(2)).await.unwrap();
    assert!(matches!(transaction.commit().await, Err(DbError::Conflict(_))));
    let count = db.run(br#"{"model": "Warn", "op": "count"}"#).await.unwrap();
    assert_eq!(count, b"1");
}

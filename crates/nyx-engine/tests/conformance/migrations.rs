use super::support::*;
use super::values::ids;
use nyx_engine::{Database, DbError};
use serde_json::{Value, json};

fn profile_model(prefix: &str, version: u8) -> Value {
    let field = |name: &str, kind: &str| json!({"name": name, "column": name, "kind": kind});
    let with_default = |name: &str, kind: &str, default: Value| json!({"name": name, "column": name, "kind": kind, "default": default});
    let mut fields = vec![field("id", "int"), field("name", "text")];
    let mut indexes = vec![];
    let mut unique = vec![];
    if version >= 2 {
        fields.extend([
            json!({"name": "nick", "column": "nick", "kind": "text", "nullable": true}),
            with_default("level", "int", json!(1)),
            with_default("score", "float", json!(0.5)),
            with_default("verified", "bool", json!(false)),
            with_default("since", "timestamp", json!("2026-01-01T00:00:00+02:00")),
            with_default("prefs", "json", json!({"lang": "en", "quote": "it's"})),
            with_default("avatar", "bytes", json!("AQI=")),
            with_default("motto", "text", json!("it's \"fine\"")),
        ]);
        indexes.push(json!(["level"]));
    }
    match version {
        3 => fields.push(field("required", "text")),
        4 => unique.push(json!(["name"])),
        _ => {}
    }
    json!({
        "name": "Profile", "table": format!("{prefix}_profiles"), "primary_key": ["id"],
        "fields": fields, "indexes": indexes, "unique": unique,
    })
}

/// `push()` on a table that already holds rows: new columns are filled with their defaults on
/// every backend, and changes existing rows cannot satisfy are refused.
pub async fn check(url: &str) {
    let prefix = prefix();
    let profile = |operation: &str, args: Value| request("Profile", operation, args);
    let db = Database::connect(url, schema(&[profile_model(&prefix, 1)])).await.unwrap();
    db.push().await.unwrap();
    for id in [1, 2] {
        ok(&db, profile("create", json!({"data": {"id": id, "name": "same"}}))).await;
    }
    db.close().await.unwrap();

    let db = Database::connect(url, schema(&[profile_model(&prefix, 2)])).await.unwrap();
    let pushed = db.push().await.unwrap();
    if db.backend() != "json" {
        assert_eq!(pushed.iter().filter(|change| change.starts_with("added column")).count(), 8, "{pushed:?}");
        assert!(pushed.iter().any(|change| change.starts_with("created index")), "{pushed:?}");
        assert_eq!(db.push().await.unwrap(), Vec::<String>::new(), "push is idempotent");
    }
    let old = ok(&db, profile("find_unique", json!({"where": {"id": 1}}))).await;
    let expected = json!({
        "id": 1, "name": "same", "nick": null, "level": 1, "score": 0.5, "verified": false,
        "since": "2025-12-31T22:00:00.000000Z", "prefs": {"lang": "en", "quote": "it's"}, "avatar": "AQI=",
        "motto": "it's \"fine\"",
    });
    assert_eq!(old, expected, "{}: old rows read with the new defaults", db.backend());
    ok(&db, profile("create", json!({"data": {"id": 3, "name": "new", "level": 5}}))).await;
    assert_eq!(
        ids(&ok(&db, profile("find_many", json!({"where": {"level": 1}}))).await),
        [1, 2],
        "{}: old rows match their default",
        db.backend()
    );
    assert_eq!(ok(&db, profile("count", json!({"where": {"level": 1}}))).await, 2, "{}", db.backend());
    assert_eq!(ids(&ok(&db, profile("find_many", json!({"where": {"level": 5}}))).await), [3]);
    assert_eq!(ids(&ok(&db, profile("find_many", json!({"where": {"level": {"in": [1, 5]}}}))).await), [1, 2, 3]);
    assert_eq!(
        ids(&ok(&db, profile("find_many", json!({"where": {"verified": false, "nick": null}}))).await),
        [1, 2, 3]
    );
    let bumped = ok(&db, profile("update", json!({"where": {"id": 2}, "data": {"level": {"increment": 1}}}))).await;
    assert_eq!(bumped["level"], 2, "{}: arithmetic starts from the default", db.backend());
    db.close().await.unwrap();

    for version in [3, 4] {
        let result = match Database::connect(url, schema(&[profile_model(&prefix, version)])).await {
            Ok(db) => db.push().await.map(drop),
            Err(error) => Err(error),
        };
        assert!(matches!(result, Err(DbError::Schema(_))), "v{version} on {url}: {result:?}");
    }
}

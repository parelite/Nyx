use super::support::*;
use nyx_engine::{Database, DbError};
use serde_json::{Value, json};

fn member_model(prefix: &str, extra_field: bool) -> Value {
    let mut fields = vec![
        json!({"name": "guild_id", "column": "guild_id", "kind": "int"}),
        json!({"name": "user_id", "column": "user_id", "kind": "int"}),
        json!({"name": "name", "column": "name", "kind": "text"}),
        json!({"name": "xp", "column": "xp", "kind": "int", "default": 0}),
        json!({"name": "ratio", "column": "ratio", "kind": "float", "default": 1.0}),
        json!({"name": "tags", "column": "tags", "kind": "json"}),
        json!({"name": "joined", "column": "joined", "kind": "timestamp"}),
        json!({"name": "note", "column": "note", "kind": "text", "nullable": true}),
        json!({"name": "avatar", "column": "avatar", "kind": "bytes", "nullable": true}),
        json!({"name": "uid", "column": "uid", "kind": "uuid", "nullable": true}),
    ];
    if extra_field {
        fields.push(json!({"name": "rank", "column": "rank", "kind": "text", "default": "member"}));
    }
    json!({
        "name": "Member", "table": format!("{prefix}_members"),
        "primary_key": ["guild_id", "user_id"], "indexes": [["name"]], "fields": fields,
    })
}

fn member(guild: i64, user: i64, name: &str, xp: i64) -> Value {
    json!({
        "guild_id": guild, "user_id": user, "name": name, "xp": xp, "ratio": 0.5,
        "tags": {"roles": [1, 2]}, "joined": format!("2026-01-0{user}T00:00:00Z"),
        "note": null, "avatar": null, "uid": null,
    })
}

fn users(rows: &Value) -> Vec<i64> {
    rows.as_array().unwrap().iter().map(|row| row["user_id"].as_i64().unwrap()).collect()
}

/// Everything a Scylla-compatible model supports.
#[expect(clippy::too_many_lines, reason = "one linear script per backend reads better than split helpers")]
pub async fn check(url: &str) {
    let prefix = prefix();
    let db = Database::connect(url, schema(&[member_model(&prefix, false)])).await.unwrap();
    let pushed = db.push().await.unwrap();
    if !matches!(db.backend(), "memory" | "json") {
        assert!(pushed.iter().any(|change| change.contains("created table")), "{pushed:?}");
        assert!(db.push().await.unwrap().is_empty(), "push is idempotent");
    }
    let without_arguments = |operation: &str| json!({"model": "Member", "op": operation});
    let with = |operation: &str, args: Value| {
        let mut request = without_arguments(operation);
        request.as_object_mut().unwrap().extend(args.as_object().unwrap().clone());
        request
    };

    for (user, name, xp) in [(1, "Alice", 30), (2, "bob", 10), (3, "Carol", 20)] {
        let created = ok(&db, with("create", json!({"data": member(1, user, name, xp)}))).await;
        assert_eq!(created["name"], name);
    }
    ok(&db, with("create", json!({"data": member(2, 1, "dave", 5)}))).await;
    let dup = run(&db, with("create", json!({"data": member(1, 1, "again", 0)}))).await;
    assert!(matches!(dup, Err(DbError::UniqueViolation { .. })), "{dup:?}");

    let found = ok(&db, with("find_unique", json!({"where": {"guild_id": 1, "user_id": 2}}))).await;
    assert_eq!(found["name"], "bob");
    assert_eq!(found["tags"], json!({"roles": [1, 2]}));
    assert_eq!(found["joined"], "2026-01-02T00:00:00.000000Z");
    assert_eq!(ok(&db, with("find_unique", json!({"where": {"guild_id": 1, "user_id": 9}}))).await, Value::Null);
    let not_unique = run(&db, with("find_unique", json!({"where": {"guild_id": 1}}))).await;
    assert!(matches!(not_unique, Err(DbError::Query(_))));

    let by_xp = ok(&db, with("find_many", json!({"where": {"guild_id": 1}, "order_by": {"xp": "desc"}}))).await;
    assert_eq!(users(&by_xp), [1, 3, 2]);
    let page = ok(&db, with("find_many", json!({"where": {"guild_id": 1}, "skip": 1, "take": 1}))).await;
    assert_eq!(users(&page), [2]);
    let first = ok(&db, with("find_first", json!({"order_by": [{"xp": "asc"}]}))).await;
    assert_eq!(first["name"], "dave");

    let cases = [
        (json!({"guild_id": 1, "name": {"contains": "o", "mode": "insensitive"}}), vec![2, 3]),
        (json!({"guild_id": 1, "name": {"starts_with": "c"}}), vec![]),
        (json!({"guild_id": 1, "name": {"starts_with": "C"}}), vec![3]),
        (json!({"guild_id": 1, "name": {"equals": "ALICE", "mode": "insensitive"}}), vec![1]),
        (json!({"guild_id": 1, "user_id": {"in": [1, 3, 7]}}), vec![1, 3]),
        (json!({"guild_id": 1, "xp": {"gte": 20, "not": 30}}), vec![3]),
        (json!({"guild_id": 1, "OR": [{"xp": 10}, {"name": "Carol"}]}), vec![2, 3]),
        (json!({"guild_id": 1, "NOT": {"xp": {"lt": 20}}}), vec![1, 3]),
        (json!({"guild_id": 1, "joined": {"gt": "2026-01-01T12:00:00+00:00"}}), vec![2, 3]),
        (json!({"guild_id": 1, "note": null}), vec![1, 2, 3]),
        (json!({"guild_id": 1, "note": {"not": "x"}}), vec![]),
        (json!({"name": "dave"}), vec![1]),
        (json!({"guild_id": {"in": [1, 2]}, "xp": {"lte": 5}}), vec![1]),
    ];
    for (filter, expected) in cases {
        let rows = ok(&db, with("find_many", json!({"where": filter}))).await;
        assert_eq!(users(&rows), expected, "{filter}");
    }
    assert_eq!(ok(&db, with("count", json!({"where": {"guild_id": 1}}))).await, 3);
    assert_eq!(ok(&db, with("count", json!({"where": {"guild_id": 1, "xp": {"gt": 15}}}))).await, 2);
    assert_eq!(ok(&db, without_arguments("count")).await, 4);

    let bumped = ok(&db, with("update", json!({"where": {"guild_id": 1, "user_id": 2}, "data": {"xp": {"increment": 5}, "note": "hi", "ratio": {"multiply": 3}}}))).await;
    assert_eq!(
        (bumped["xp"].as_i64(), bumped["note"].as_str(), bumped["ratio"].as_f64()),
        (Some(15), Some("hi"), Some(1.5))
    );
    let missing = run(&db, with("update", json!({"where": {"guild_id": 1, "user_id": 9}, "data": {"xp": 1}}))).await;
    assert!(matches!(missing, Err(DbError::NotFound { .. })), "{missing:?}");
    let pk_change =
        run(&db, with("update", json!({"where": {"guild_id": 1, "user_id": 2}, "data": {"user_id": 5}}))).await;
    assert!(matches!(pk_change, Err(DbError::Query(_))));

    let blob = json!({"where": {"guild_id": 1, "user_id": 3}, "data": {"avatar": "AAEC/w==", "uid": "67e55044-10b1-426f-9247-bb680e5fe0c8"}});
    let updated = ok(&db, with("update", blob)).await;
    assert_eq!(
        (updated["avatar"].as_str(), updated["uid"].as_str()),
        (Some("AAEC/w=="), Some("67e55044-10b1-426f-9247-bb680e5fe0c8"))
    );

    assert_eq!(
        ok(
            &db,
            with("update_many", json!({"where": {"guild_id": 1, "xp": {"lt": 25}}, "data": {"xp": {"decrement": 1}}}))
        )
        .await,
        2
    );
    let after = ok(&db, with("find_many", json!({"where": {"guild_id": 1}, "order_by": {"user_id": "asc"}}))).await;
    assert_eq!(
        after.as_array().unwrap().iter().map(|row| row["xp"].as_i64().unwrap()).collect::<Vec<_>>(),
        [30, 14, 19]
    );

    let created = ok(&db, with("upsert", json!({"where": {"guild_id": 3, "user_id": 1}, "create": member(3, 1, "erin", 1), "update": {"xp": {"increment": 1}}}))).await;
    assert_eq!(created["xp"], 1);
    let updated = ok(&db, with("upsert", json!({"where": {"guild_id": 3, "user_id": 1}, "create": member(3, 1, "erin", 1), "update": {"xp": {"increment": 1}}}))).await;
    assert_eq!(updated["xp"], 2);
    let mismatch = run(
        &db,
        with("upsert", json!({"where": {"guild_id": 3, "user_id": 2}, "create": member(3, 1, "x", 0), "update": {}})),
    )
    .await;
    assert!(matches!(mismatch, Err(DbError::Query(_))));

    let deleted = ok(&db, with("delete", json!({"where": {"guild_id": 3, "user_id": 1}}))).await;
    assert_eq!(deleted["name"], "erin");
    assert!(matches!(
        run(&db, with("delete", json!({"where": {"guild_id": 3, "user_id": 1}}))).await,
        Err(DbError::NotFound { .. })
    ));
    assert_eq!(ok(&db, with("delete_many", json!({"where": {"guild_id": 1, "xp": {"lt": 20}}}))).await, 2);
    assert_eq!(ok(&db, without_arguments("count")).await, 2);

    let many = json!({"data": [member(4, 1, "a", 0), member(4, 2, "b", 0)]});
    assert_eq!(ok(&db, with("create_many", many)).await, 2);
    let partial = json!({"data": [member(4, 2, "b", 0), member(4, 3, "c", 0)]});
    assert!(matches!(run(&db, with("create_many", partial.clone())).await, Err(DbError::UniqueViolation { .. })));
    assert_eq!(
        ok(&db, with("count", json!({"where": {"guild_id": 4}}))).await,
        2,
        "a failed create_many writes nothing"
    );
    let mut skipping = partial;
    skipping["skip_duplicates"] = json!(true);
    assert_eq!(ok(&db, with("create_many", skipping)).await, 1);

    db.close().await.unwrap();

    // A field added later is filled with its default on existing rows.
    let db = Database::connect(url, schema(&[member_model(&prefix, true)])).await.unwrap();
    let pushed = db.push().await.unwrap();
    if !matches!(db.backend(), "memory" | "json") {
        assert_eq!(pushed, vec![format!("added column {prefix}_members.rank")]);
    }
    if db.backend() != "memory" {
        let row =
            ok(&db, json!({"model": "Member", "op": "find_unique", "where": {"guild_id": 1, "user_id": 1}})).await;
        assert_eq!(row["rank"], "member");
    }
    db.close().await.unwrap();
}

use super::support::*;
use nyx_engine::{Database, DbError, Schema};
use serde_json::{Value, json};

fn relation_models(prefix: &str) -> Vec<Value> {
    let int = |name: &str| json!({"name": name, "column": name, "kind": "int"});
    let text = |name: &str| json!({"name": name, "column": name, "kind": "text"});
    vec![
        json!({
            "name": "Server", "table": format!("{prefix}_servers"), "primary_key": ["id"],
            "fields": [int("id"), text("name")],
            "relations": [
                relation("members", "Member", &["id"], &["guild_id"], true),
                relation("settings", "Settings", &["id"], &["guild_id"], false),
            ],
        }),
        json!({
            "name": "Member", "table": format!("{prefix}_rmembers"), "primary_key": ["guild_id", "user_id"],
            "fields": [int("guild_id"), int("user_id"), text("name"), int("xp")],
            "relations": [
                relation("server", "Server", &["guild_id"], &["id"], false),
                relation("warnings", "Warn", &["guild_id", "user_id"], &["guild_id", "user_id"], true),
            ],
        }),
        json!({
            "name": "Warn", "table": format!("{prefix}_rwarns"), "primary_key": ["guild_id", "user_id", "n"],
            "fields": [int("guild_id"), int("user_id"), int("n"), text("reason")],
            "relations": [relation("member", "Member", &["guild_id", "user_id"], &["guild_id", "user_id"], false)],
        }),
        json!({
            "name": "Settings", "table": format!("{prefix}_settings"), "primary_key": ["guild_id"],
            "fields": [int("guild_id"), text("prefix")],
        }),
    ]
}

/// `include` loads related records in batches and attaches them per record.
pub async fn check(url: &str) {
    let prefix = prefix();
    let db = Database::connect(url, schema(&relation_models(&prefix))).await.unwrap();
    db.push().await.unwrap();
    let create = |model: &str, data: Value| json!({"model": model, "op": "create", "data": data});
    for (id, name) in [(1, "one"), (2, "two"), (3, "empty")] {
        ok(&db, create("Server", json!({"id": id, "name": name, "members": [{"ignored": true}]}))).await;
    }
    ok(&db, create("Settings", json!({"guild_id": 1, "prefix": "?"}))).await;
    for (guild, user, name, xp) in [(1, 1, "ann", 30), (1, 2, "ben", 10), (1, 3, "cat", 20), (2, 1, "ann", 5)] {
        ok(&db, create("Member", json!({"guild_id": guild, "user_id": user, "name": name, "xp": xp}))).await;
    }
    for (guild, user, number, reason) in [(1, 1, 1, "spam"), (1, 1, 2, "caps"), (2, 1, 1, "spam")] {
        ok(&db, create("Warn", json!({"guild_id": guild, "user_id": user, "n": number, "reason": reason}))).await;
    }

    let servers = ok(
        &db,
        json!({
            "model": "Server", "op": "find_many", "order_by": {"id": "asc"},
            "include": [
                "settings",
                {"relation": "members", "order_by": {"xp": "desc"}, "take": 2, "include": ["warnings"]},
            ],
        }),
    )
    .await;
    let servers = servers.as_array().unwrap();
    assert_eq!(servers.len(), 3);
    assert_eq!(servers[0]["settings"]["prefix"], "?");
    assert_eq!(servers[1]["settings"], Value::Null);
    let names: Vec<&str> =
        servers[0]["members"].as_array().unwrap().iter().map(|member| member["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["ann", "cat"], "ordered and limited per server");
    assert_eq!(servers[0]["members"][0]["warnings"].as_array().unwrap().len(), 2);
    assert_eq!(servers[1]["members"][0]["warnings"][0]["reason"], "spam");
    assert_eq!(servers[2]["members"], json!([]));

    let member = ok(
        &db,
        json!({
            "model": "Member", "op": "find_unique", "where": {"guild_id": 1, "user_id": 1},
            "include": ["server", {"relation": "warnings", "where": {"reason": "caps"}}],
        }),
    )
    .await;
    assert_eq!(member["server"]["name"], "one");
    assert_eq!(member["warnings"].as_array().unwrap().len(), 1);

    let warn = ok(&db, json!({"model": "Warn", "op": "find_first", "where": {"reason": "caps"}, "include": [{"relation": "member", "include": ["server"]}]})).await;
    assert_eq!(warn["member"]["server"]["id"], 1);

    let bad = run(&db, json!({"model": "Server", "op": "find_many", "include": ["nope"]})).await;
    assert!(matches!(bad, Err(DbError::Query(_))), "{bad:?}");
    db.close().await.unwrap();

    let mut models = relation_models("x");
    models.pop();
    let err = Schema::from_json(&serde_json::to_vec(&json!({ "models": models })).unwrap()).unwrap_err();
    assert!(matches!(err, DbError::Schema(ref message) if message.contains("Settings")), "{err:?}");
}

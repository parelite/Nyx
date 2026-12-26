use std::sync::atomic::{AtomicU32, Ordering};

use nyx_engine::{Database, DbError, Schema};
use serde_json::{Value, json};

static RUN: AtomicU32 = AtomicU32::new(0);

pub fn prefix() -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos();
    format!("t{}_{}", nanos % 1_000_000, RUN.fetch_add(1, Ordering::Relaxed))
}

pub fn schema(models: &[Value]) -> Schema {
    Schema::from_json(&serde_json::to_vec(&json!({ "models": models })).unwrap()).unwrap()
}

pub async fn run(db: &Database, request: Value) -> Result<Value, DbError> {
    let response = db.run(&serde_json::to_vec(&request).unwrap()).await?;
    Ok(serde_json::from_slice(&response).unwrap())
}

pub async fn ok(db: &Database, request: Value) -> Value {
    run(db, request.clone()).await.unwrap_or_else(|error| panic!("{request}: {error}"))
}

pub fn relation(name: &str, target: &str, local: &[&str], remote: &[&str], many: bool) -> Value {
    json!({"name": name, "column": name, "target": target, "local": local, "remote": remote, "many": many})
}

pub fn request(model: &str, operation: &str, args: Value) -> Value {
    let Value::Object(args) = args else { panic!("request arguments are a mapping, got {args}") };
    let mut request = json!({"model": model, "op": operation});
    request.as_object_mut().unwrap().extend(args);
    request
}

pub fn temp_path(name: &str) -> String {
    let dir = std::env::temp_dir().join(format!("nyx-{}", prefix()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name).to_string_lossy().replace('\\', "/")
}

/// The URL of a server backend, or `None` to skip it. In CI (`NYX_REQUIRE_SERVERS=1`) a
/// missing URL fails instead, so a broken service never turns into a silently green run.
pub fn server_url(var: &str) -> Option<String> {
    match std::env::var(var) {
        Ok(url) if !url.is_empty() => Some(url),
        _ if std::env::var("NYX_REQUIRE_SERVERS").is_ok_and(|value| value == "1") => {
            panic!("{var} is required when NYX_REQUIRE_SERVERS=1")
        }
        _ => {
            eprintln!("skipped: set {var} to run this backend");
            None
        }
    }
}

pub fn warn_model(prefix: &str) -> Value {
    json!({
        "name": "Warn", "table": format!("{prefix}_warns"), "primary_key": ["id"],
        "unique": [["guild_id", "case"]],
        "fields": [
            {"name": "id", "column": "id", "kind": "int", "auto": true},
            {"name": "guild_id", "column": "guild_id", "kind": "int"},
            {"name": "case", "column": "case", "kind": "int"},
            {"name": "reason", "column": "reason", "kind": "text", "nullable": true},
        ],
    })
}

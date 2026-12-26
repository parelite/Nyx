use super::support::*;
use nyx_engine::{Database, DbError};
use serde_json::{Value, json};

fn edge_model(prefix: &str) -> Value {
    let field = |name: &str, kind: &str| json!({"name": name, "column": name, "kind": kind, "nullable": name != "id" && name != "name"});
    json!({
        "name": "Edge", "table": format!("{prefix}_edges"), "primary_key": ["id"],
        "fields": [field("id", "int"), field("name", "text"), field("note", "text"), field("n", "int"), field("x", "float"),
                   field("at", "timestamp"), field("data", "json"), field("blob", "bytes"), field("flag", "bool")],
    })
}

fn edge(operation: &str, args: Value) -> Value {
    request("Edge", operation, args)
}

pub fn ids(rows: &Value) -> Vec<i64> {
    rows.as_array().unwrap().iter().map(|row| row["id"].as_i64().unwrap()).collect()
}

async fn reset(db: &Database) {
    ok(db, edge("delete_many", json!({}))).await;
}

async fn create_edge(db: &Database, data: Value) -> Value {
    ok(db, edge("create", json!({ "data": data }))).await
}

async fn get_edge(db: &Database, id: i64) -> Value {
    ok(db, edge("find_unique", json!({"where": {"id": id}}))).await
}

async fn update_edge(db: &Database, id: i64, data: Value) -> Result<Value, DbError> {
    run(db, edge("update", json!({"where": {"id": id}, "data": data}))).await
}

/// Runs each filter with `find_many` and `count` and compares the ids, in primary key order.
async fn expect_ids(db: &Database, cases: Vec<(Value, Vec<i64>)>) {
    for (filter, expected) in cases {
        let rows = ok(db, edge("find_many", json!({"where": filter}))).await;
        assert_eq!(ids(&rows), expected, "{} {filter}", db.backend());
        let count = ok(db, edge("count", json!({"where": filter}))).await;
        assert_eq!(count, expected.len(), "count {} {filter}", db.backend());
    }
}

fn is_query_error(result: &Result<Value, DbError>) -> bool {
    matches!(result, Err(DbError::Query(_)))
}

pub async fn check(url: &str) {
    let db = Database::connect(url, schema(&[edge_model(&prefix())])).await.unwrap();
    db.push().await.unwrap();
    nulls(&db).await;
    text(&db).await;
    integers(&db).await;
    floats(&db).await;
    timestamps(&db).await;
    bytes_and_bools(&db).await;
    query_corners(&db).await;
    db.close().await.unwrap();
}

/// A field left out, an explicit null and an empty value are three different things.
async fn nulls(db: &Database) {
    reset(db).await;
    let created = create_edge(db, json!({"id": 1, "name": "a"})).await;
    for col in ["note", "n", "x", "at", "data", "blob", "flag"] {
        assert_eq!(created[col], Value::Null, "{col}");
    }
    assert_eq!(get_edge(db, 1).await, created, "a left-out optional field reads back as null");
    assert!(
        is_query_error(&run(db, edge("create", json!({"data": {"id": 2}}))).await),
        "a required field without a default"
    );
    assert!(is_query_error(&run(db, edge("create", json!({"data": {"id": 2, "name": null}}))).await));

    let empty = json!({"id": 2, "name": "", "note": "", "n": 0, "x": 0.0, "blob": "", "flag": false, "data": {}});
    let mut expected = empty.clone();
    expected["at"] = Value::Null;
    assert_eq!(create_edge(db, empty).await, expected, "empty values are not null");
    assert_eq!(get_edge(db, 2).await, expected);
    create_edge(db, json!({"id": 3, "name": "c", "note": "x", "n": 5, "data": [null], "flag": true})).await;

    expect_ids(
        db,
        vec![
            (json!({"note": null}), vec![1]),
            (json!({"note": {"equals": null}}), vec![1]),
            (json!({"note": {"not": null}}), vec![2, 3]),
            (json!({"note": ""}), vec![2]),
            (json!({"note": {"not": "x"}}), vec![2]),
            (json!({"n": {"not_in": [5]}}), vec![2]),
            (json!({"n": {"not_in": []}}), vec![2, 3]),
            (json!({"n": {"in": []}}), vec![]),
            (json!({"n": {"not": {"gt": 1}}}), vec![2]),
            (json!({"NOT": {"n": 5}}), vec![2]),
            (json!({"NOT": [{"n": 5}, {"note": "x"}]}), vec![2]),
            (json!({"OR": [{"n": 5}, {"note": null}]}), vec![1, 3]),
            (json!({"OR": []}), vec![]),
            (json!({"NOT": {"OR": []}}), vec![1, 2, 3]),
            (json!({"AND": []}), vec![1, 2, 3]),
            (json!({"data": null}), vec![1]),
            (json!({"data": {"not": null}}), vec![2, 3]),
            (json!({"blob": null}), vec![1, 3]),
            (json!({"flag": false}), vec![2]),
            (json!({"flag": {"not": true}}), vec![2]),
        ],
    )
    .await;
    assert!(is_query_error(&run(db, edge("find_many", json!({"where": {"n": {"in": [null]}}}))).await));
    assert!(is_query_error(&run(db, edge("find_many", json!({"where": {"n": {"gt": null}}}))).await));
    assert!(is_query_error(&run(db, edge("find_many", json!({"where": {"data": {"a": 1}}}))).await));

    let bumped = update_edge(db, 1, json!({"n": {"increment": 1}, "x": {"multiply": 2}})).await.unwrap();
    assert_eq!((&bumped["n"], &bumped["x"]), (&Value::Null, &Value::Null), "arithmetic on null stays null");
    let cleared = update_edge(db, 3, json!({"note": null, "data": null, "flag": null})).await.unwrap();
    assert_eq!((&cleared["note"], &cleared["data"], &cleared["flag"]), (&Value::Null, &Value::Null, &Value::Null));
    assert_eq!(get_edge(db, 3).await, cleared);
    expect_ids(db, vec![(json!({"note": null}), vec![1, 3])]).await;
}

const NAMES: [&str; 22] = [
    "Émile",
    "émile",
    "ÉMILE",
    "zoë",
    "Zoë",
    "ΟΔΟΣ",
    "οδο\u{3c2}",
    "日本語",
    "😀 emoji",
    "a\nb",
    "quote's \"x\"",
    "back\\slash",
    "100% _x_",
    "[glob]*?",
    "Ab",
    "aB",
    "b",
    "B",
    "ı",
    "I",
    "straße",
    "STRASSE",
];

fn ids_of(names: &[&str]) -> Vec<i64> {
    names.iter().map(|name| i64::try_from(NAMES.iter().position(|known| known == name).unwrap()).unwrap() + 1).collect()
}

/// Text is compared and sorted by code point and matched case-insensitively by Unicode simple
/// case folding everywhere, whatever the server's locale. Wildcards in patterns are literal.
async fn text(db: &Database) {
    reset(db).await;
    for (index, name) in NAMES.iter().enumerate() {
        create_edge(db, json!({"id": index + 1, "name": name})).await;
    }
    let stored = ok(db, edge("find_many", json!({}))).await;
    let names: Vec<&str> = stored.as_array().unwrap().iter().map(|row| row["name"].as_str().unwrap()).collect();
    assert_eq!(names, NAMES, "text round-trips exactly");

    let mut sorted = NAMES.to_vec();
    sorted.sort_unstable();
    let by_name = ok(db, edge("find_many", json!({"order_by": {"name": "asc"}}))).await;
    assert_eq!(ids(&by_name), ids_of(&sorted), "{}: code point order, not the locale's", db.backend());
    let below_a: Vec<&str> = NAMES.iter().copied().filter(|name| *name < "a").collect();
    let from_z: Vec<&str> = NAMES.iter().copied().filter(|name| *name >= "Z").collect();

    let insensitive = |operation: &str, value: &str| json!({"name": {operation: value, "mode": "insensitive"}});
    expect_ids(
        db,
        vec![
            (json!({"name": {"lt": "a"}}), ids_of(&below_a)),
            (json!({"name": {"gte": "Z"}}), ids_of(&from_z)),
            (json!({"name": {"starts_with": "É"}}), ids_of(&["Émile", "ÉMILE"])),
            (json!({"name": {"contains": "ë"}}), ids_of(&["zoë", "Zoë"])),
            (insensitive("equals", "émile"), ids_of(&["Émile", "émile", "ÉMILE"])),
            (insensitive("equals", "ZOË"), ids_of(&["zoë", "Zoë"])),
            (insensitive("ends_with", "ος"), ids_of(&["ΟΔΟΣ", "οδο\u{3c2}"])),
            (insensitive("starts_with", "ab"), ids_of(&["Ab", "aB"])),
            (insensitive("equals", "i"), ids_of(&["I"])),
            (insensitive("equals", "ı"), ids_of(&["ı"])),
            (insensitive("equals", "strasse"), ids_of(&["STRASSE"])),
            (insensitive("equals", "日本語"), ids_of(&["日本語"])),
            (insensitive("contains", "😀"), ids_of(&["😀 emoji"])),
            (json!({"name": {"contains": "%"}}), ids_of(&["100% _x_"])),
            (json!({"name": {"contains": "_"}}), ids_of(&["100% _x_"])),
            (json!({"name": {"contains": "\\"}}), ids_of(&["back\\slash"])),
            (json!({"name": {"contains": "*"}}), ids_of(&["[glob]*?"])),
            (json!({"name": {"starts_with": "["}}), ids_of(&["[glob]*?"])),
            (json!({"name": {"ends_with": "?"}}), ids_of(&["[glob]*?"])),
            (json!({"name": {"contains": "'s \""}}), ids_of(&["quote's \"x\""])),
            (json!({"name": {"contains": "\n"}}), ids_of(&["a\nb"])),
            (insensitive("contains", "% _X_"), ids_of(&["100% _x_"])),
            (insensitive("contains", "[GLOB]*?"), ids_of(&["[glob]*?"])),
            (insensitive("ends_with", "\\SLASH"), ids_of(&["back\\slash"])),
            (insensitive("contains", "."), vec![]),
            (insensitive("contains", ""), (1..=22).collect()),
        ],
    )
    .await;

    assert!(
        is_query_error(&run(db, edge("create", json!({"data": {"id": 99, "name": "a\u{0}b"}}))).await),
        "NUL is refused"
    );
    assert!(is_query_error(
        &run(db, edge("create", json!({"data": {"id": 99, "name": "a", "data": {"k": "\u{0}"}}}))).await
    ));
    assert!(is_query_error(&run(db, edge("find_many", json!({"where": {"name": {"contains": "\u{0}"}}}))).await));

    // A megabyte of mixed-width text, and a large JSON document.
    let big = "ab😀ü".repeat(100_000);
    let doc: Vec<Value> = (0..5_000).map(|index| json!({"index": index, "s": "x".repeat(20)})).collect();
    create_edge(db, json!({"id": 100, "name": big, "data": doc})).await;
    let row = get_edge(db, 100).await;
    assert_eq!(row["name"], big.as_str());
    assert_eq!(row["data"], Value::Array(doc));
    expect_ids(db, vec![(insensitive("contains", "😀ÜAB😀"), vec![100])]).await;
}

/// Every i64 round-trips exactly, including snowflakes past 2**53; anything outside fails the
/// same way everywhere instead of wrapping, saturating or turning into a float.
async fn integers(db: &Database) {
    reset(db).await;
    let snowflake = 1_234_567_890_123_456_789_i64;
    let values = [i64::MIN, -1, 0, 1, (1 << 53) + 1, snowflake, i64::MAX];
    for (index, number) in values.iter().enumerate() {
        create_edge(db, json!({"id": index + 1, "name": "n", "n": number})).await;
    }
    let rows = ok(db, edge("find_many", json!({"order_by": {"n": "desc"}}))).await;
    let read: Vec<i64> = rows.as_array().unwrap().iter().map(|row| row["n"].as_i64().unwrap()).collect();
    assert_eq!(read, values.iter().rev().copied().collect::<Vec<_>>());
    expect_ids(
        db,
        vec![
            (json!({"n": (1_i64 << 53) + 1}), vec![5]),
            (json!({"n": 1_i64 << 53}), vec![]),
            (json!({"n": {"gt": 1_i64 << 53}}), vec![5, 6, 7]),
            (json!({"n": {"in": [i64::MIN, i64::MAX]}}), vec![1, 7]),
            (json!({"id": i64::MAX}), vec![]),
        ],
    )
    .await;

    for too_big in [json!(u64::MAX), json!(9_223_372_036_854_775_808_u64), json!(1e20), json!(1.5)] {
        assert!(
            is_query_error(&run(db, edge("create", json!({"data": {"id": 50, "name": "x", "n": too_big}}))).await),
            "{too_big}"
        );
        assert!(is_query_error(&run(db, edge("find_many", json!({"where": {"n": too_big}}))).await), "{too_big}");
    }

    for (id, change) in [
        (7, json!({"n": {"increment": 1}})),
        (1, json!({"n": {"decrement": 1}})),
        (6, json!({"n": {"multiply": 10}})),
        (1, json!({"n": {"divide": -1}})),
        (1, json!({"n": {"multiply": -1}})),
    ] {
        let before = get_edge(db, id).await;
        assert!(is_query_error(&update_edge(db, id, change.clone()).await), "{}: {change} must overflow", db.backend());
        assert_eq!(get_edge(db, id).await, before, "a failed update changes nothing");
    }
    // Scylla updates matching records one by one, so only the others promise all or nothing.
    let all =
        run(db, edge("update_many", json!({"where": {"n": {"gte": 0}}, "data": {"n": {"increment": i64::MAX}}}))).await;
    assert!(is_query_error(&all), "{all:?}");
    if db.backend() != "scylla" {
        assert_eq!(get_edge(db, 3).await["n"], 0, "update_many is all or nothing");
    }

    create_edge(db, json!({"id": 20, "name": "div", "n": -7})).await;
    assert_eq!(
        update_edge(db, 20, json!({"n": {"divide": 2}})).await.unwrap()["n"],
        -3,
        "integer division truncates toward zero"
    );
    assert!(is_query_error(&update_edge(db, 20, json!({"n": {"divide": 0}})).await));

    let numbers =
        json!({"u": u64::MAX, "i": i64::MIN, "f": 0.1, "big": 1e300, "tiny": 5e-324, "nested": [[1, 2.5, -0.5]]});
    create_edge(db, json!({"id": 21, "name": "json", "data": numbers})).await;
    assert_eq!(get_edge(db, 21).await["data"], numbers, "numbers inside JSON round-trip");
}

async fn floats(db: &Database) {
    reset(db).await;
    let values = [-f64::MAX, -2.5, -0.0, 5e-324, 1e-300, 0.1, 1.0, f64::MAX];
    for (index, float) in values.iter().enumerate() {
        create_edge(db, json!({"id": index + 1, "name": "x", "x": float})).await;
    }
    for (id, float) in (1..).zip(values) {
        let read = get_edge(db, id).await["x"].as_f64().unwrap();
        assert_eq!(
            read.to_bits(),
            (float + 0.0).to_bits(),
            "{}: {float} (a negative zero is stored as zero)",
            db.backend()
        );
    }
    let rows = ok(db, edge("find_many", json!({"order_by": {"x": "desc"}}))).await;
    assert_eq!(ids(&rows), [8, 7, 6, 5, 4, 3, 2, 1]);
    expect_ids(
        db,
        vec![(json!({"x": {"gt": 0}}), vec![4, 5, 6, 7, 8]), (json!({"x": 0}), vec![3]), (json!({"x": 1}), vec![7])],
    )
    .await;

    assert_eq!(
        update_edge(db, 6, json!({"x": {"increment": 0.2}})).await.unwrap()["x"],
        0.1 + 0.2,
        "IEEE doubles everywhere"
    );
    let zero = update_edge(db, 3, json!({"x": {"multiply": -1}})).await.unwrap()["x"].as_f64().unwrap();
    assert_eq!(zero.to_bits(), 0.0_f64.to_bits(), "{}: arithmetic never stores a negative zero", db.backend());
    assert_eq!(get_edge(db, 3).await["x"].as_f64().unwrap().to_bits(), 0.0_f64.to_bits());
    for (id, change) in [
        (8, json!({"x": {"multiply": 2}})),
        (1, json!({"x": {"decrement": f64::MAX}})),
        (8, json!({"x": {"divide": 1e-300}})),
    ] {
        let before = get_edge(db, id).await;
        assert!(is_query_error(&update_edge(db, id, change.clone()).await), "{}: {change} must overflow", db.backend());
        assert_eq!(get_edge(db, id).await, before);
    }
    assert!(is_query_error(&update_edge(db, 7, json!({"x": {"divide": 0.0}})).await));
}

/// Offsets are normalized to UTC and precision stops at microseconds (milliseconds on Scylla),
/// whatever the server's time zone.
async fn timestamps(db: &Database) {
    reset(db).await;
    let scylla = db.backend() == "scylla";
    let precise = |text: &str| -> String {
        if !scylla {
            return text.to_owned();
        }
        let (head, fraction) = text.split_once('.').unwrap();
        format!("{head}.{}000Z", &fraction[..3])
    };
    let cases = [
        ("2026-03-01T12:00:00+05:45", "2026-03-01T06:15:00.000000Z"),
        ("2026-03-01T12:00:00", "2026-03-01T12:00:00.000000Z"),
        ("2026-03-01T12:00:00.123456Z", "2026-03-01T12:00:00.123456Z"),
        ("2026-03-01T12:00:00.123456789Z", "2026-03-01T12:00:00.123456Z"),
        ("1969-12-31T23:59:59.999999Z", "1969-12-31T23:59:59.999999Z"),
        ("0001-01-01T00:00:00Z", "0001-01-01T00:00:00.000000Z"),
        ("9999-12-31T23:59:59.999999Z", "9999-12-31T23:59:59.999999Z"),
        ("2026-03-29T01:30:00-01:00", "2026-03-29T02:30:00.000000Z"),
    ];
    for (id, (input, expected)) in (1..).zip(cases) {
        let created = create_edge(db, json!({"id": id, "name": "t", "at": input})).await;
        assert_eq!(created["at"], precise(expected), "{}: create returns what is stored", db.backend());
        assert_eq!(get_edge(db, id).await["at"], precise(expected), "{}: {input}", db.backend());
    }
    let mut chronological: Vec<(String, i64)> =
        (1..).zip(cases).map(|(id, (_, expected))| (precise(expected), id)).collect();
    chronological.sort();
    let rows = ok(db, edge("find_many", json!({"order_by": [{"at": "asc"}, {"id": "asc"}]}))).await;
    assert_eq!(ids(&rows), chronological.iter().map(|(_, id)| *id).collect::<Vec<_>>());
    expect_ids(
        db,
        vec![
            (json!({"at": "2026-03-01T12:00:00.123456Z"}), vec![3, 4]),
            (json!({"at": "2026-03-01T12:00:00.123456999Z"}), vec![3, 4]),
            (json!({"at": "2026-03-01T17:45:00+05:45"}), vec![2]),
            (json!({"at": {"gt": "2026-03-01T12:00:00+05:45"}}), vec![2, 3, 4, 7, 8]),
            (json!({"at": {"lt": "1970-01-01T00:00:00Z"}}), vec![5, 6]),
            (json!({"at": {"in": ["2026-03-01T06:15:00Z", "2026-03-29T02:30:00Z"]}}), vec![1, 8]),
        ],
    )
    .await;
    let moved = update_edge(db, 1, json!({"at": "2026-03-01T00:00:00.000001-12:00"})).await.unwrap();
    assert_eq!(moved["at"], precise("2026-03-01T12:00:00.000001Z"));
    for bad in ["2026-13-01T00:00:00Z", "yesterday", "2026-03-01", "+10000-01-01T00:00:00Z"] {
        assert!(
            is_query_error(&run(db, edge("create", json!({"data": {"id": 50, "name": "t", "at": bad}}))).await),
            "{bad}"
        );
    }
}

async fn bytes_and_bools(db: &Database) {
    reset(db).await;
    // Bytes sort by value, unsigned.
    for (id, blob, flag) in [
        (1, "/w==", json!(true)),
        (2, "AP8=", json!(false)),
        (3, "", json!(null)),
        (4, "AAA=", json!(true)),
        (5, "AA==", json!(false)),
    ] {
        create_edge(db, json!({"id": id, "name": "b", "blob": blob, "flag": flag})).await;
    }
    let by_blob = ok(db, edge("find_many", json!({"order_by": {"blob": "asc"}}))).await;
    assert_eq!(ids(&by_blob), [3, 5, 4, 2, 1]);
    let by_flag = ok(db, edge("find_many", json!({"order_by": [{"flag": "desc"}, {"id": "desc"}]}))).await;
    assert_eq!(ids(&by_flag), [3, 4, 1, 5, 2], "nulls first when descending");
    let by_flag = ok(db, edge("find_many", json!({"order_by": {"flag": "asc"}}))).await;
    assert_eq!(ids(&by_flag), [2, 5, 1, 4, 3], "nulls last when ascending");
    expect_ids(
        db,
        vec![
            (json!({"blob": "AA=="}), vec![5]),
            (json!({"blob": {"in": ["", "/w=="]}}), vec![1, 3]),
            (json!({"flag": {"gt": false}}), vec![1, 4]),
        ],
    )
    .await;
    assert!(is_query_error(
        &run(db, edge("create", json!({"data": {"id": 9, "name": "b", "blob": "not base64!"}}))).await
    ));
}

/// Paging, ordering and operator corners of `query.rs` and `eval.rs`.
async fn query_corners(db: &Database) {
    reset(db).await;
    for id in 1..=10 {
        let number = if id == 10 { Value::Null } else { json!(id % 3) };
        create_edge(db, json!({"id": id, "name": format!("r{id}"), "n": number})).await;
    }
    let find = |args: Value| edge("find_many", args);
    assert_eq!(ok(db, find(json!({"take": 0}))).await, json!([]));
    assert_eq!(ok(db, find(json!({"skip": 100}))).await, json!([]));
    assert_eq!(ok(db, find(json!({"skip": u64::MAX, "take": 1}))).await, json!([]));
    assert_eq!(ids(&ok(db, find(json!({"take": u64::MAX}))).await).len(), 10);
    let ordered = ok(db, find(json!({"order_by": [{"n": "desc"}, {"id": "desc"}]}))).await;
    assert_eq!(ids(&ordered), [10, 8, 5, 2, 7, 4, 1, 9, 6, 3]);
    let first_wins = ok(db, find(json!({"order_by": [{"n": "asc"}, {"n": "desc"}], "skip": 2, "take": 3}))).await;
    assert_eq!(ids(&first_wins), [9, 1, 4]);
    let first = ok(db, edge("find_first", json!({"order_by": {"n": "asc"}, "skip": 3}))).await;
    assert_eq!(first["id"], 1);

    let many: Vec<i64> = (-200..200).collect();
    expect_ids(
        db,
        vec![
            (json!({"id": {"in": many}}), (1..=10).collect()),
            (json!({"id": {"in": [2, 2, 3, 2]}}), vec![2, 3]),
            (json!({"id": {"not_in": many}}), vec![]),
            (json!({"n": {"lte": 1, "gte": 1}}), vec![1, 4, 7]),
            (json!({"n": {"not": {"in": [0, 1]}}}), vec![2, 5, 8]),
            (json!({"OR": [{"n": 0}, {"AND": [{"id": {"gt": 8}}, {"NOT": {"n": 0}}]}]}), vec![3, 6, 9]),
            (json!({"id": {"gt": 3}, "AND": {"id": {"lt": 6}}}), vec![4, 5]),
            (json!({"name": {"in": ["r1", "R1", "r10"]}}), vec![1, 10]),
        ],
    )
    .await;

    assert_eq!(
        ok(db, edge("update_many", json!({"where": {"n": 0}, "data": {}}))).await,
        3,
        "no changes counts the matches"
    );
    assert_eq!(ok(db, edge("delete_many", json!({"where": {"id": 99}}))).await, 0);
    assert_eq!(update_edge(db, 1, json!({"n": {"set": 42}})).await.unwrap()["n"], 42);
    assert_eq!(
        ok(db, edge("find_unique", json!({"where": {"id": 1, "n": 41}}))).await,
        Value::Null,
        "extra conditions still apply"
    );
    let mismatch = run(db, edge("update", json!({"where": {"id": 1, "n": 41}, "data": {"note": "x"}}))).await;
    assert!(matches!(mismatch, Err(DbError::NotFound { .. })), "{mismatch:?}");
    assert_eq!(ok(db, edge("delete", json!({"where": {"id": 2}}))).await["name"], "r2");
    for bad in [
        edge("find_many", json!({"where": {"nope": 1}})),
        edge("find_many", json!({"where": {"n": {"like": 1}}})),
        edge("find_many", json!({"where": {"n": {"contains": "1"}}})),
        edge("find_many", json!({"where": {"name": {"equals": "a", "mode": "loud"}}})),
        edge("find_many", json!({"order_by": {"data": "asc"}})),
        edge("find_many", json!({"order_by": {"n": "up"}})),
        edge("update", json!({"where": {"id": 1}, "data": {"nope": 1}})),
        edge("update", json!({"where": {"id": 1}, "data": {"n": {"increment": 1, "decrement": 1}}})),
        edge("update", json!({"where": {"id": 1}, "data": {"name": {"increment": 1}}})),
        edge("create", json!({"data": {"id": 11, "name": "x", "nope": 1}})),
    ] {
        assert!(is_query_error(&run(db, bad.clone()).await), "{bad}");
    }
}

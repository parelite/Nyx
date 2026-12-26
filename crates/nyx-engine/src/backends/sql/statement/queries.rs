use super::builder::{Builder, Dialect, Statement};
use crate::query::{Change, Filter, Find};
use crate::record::Row;
use crate::schema::Model;
use crate::store::Output;

pub fn select(dialect: Dialect, model: &Model, find: &Find) -> Statement {
    let mut builder = Builder::new(dialect, model);
    let sql = format!("SELECT {} FROM {}", builder.all_columns(), builder.table());

    builder.push(&sql);
    builder.push_where(&find.filter);
    builder.push_order(&find.full_order(model));

    let largest_count = i64::MAX.unsigned_abs();

    match find.take {
        Some(take) => builder.push(&format!(" LIMIT {}", take.min(largest_count))),
        // SQLite has no OFFSET without a LIMIT.
        None if dialect == Dialect::Sqlite && find.skip > 0 => builder.push(" LIMIT -1"),
        None => {}
    }

    if find.skip > 0 {
        builder.push(&format!(" OFFSET {}", find.skip.min(largest_count)));
    }

    builder.finish()
}

pub fn count(dialect: Dialect, model: &Model, filter: &Filter) -> Statement {
    let mut builder = Builder::new(dialect, model);
    let sql = format!("SELECT COUNT(*) FROM {}", builder.table());

    builder.push(&sql);
    builder.push_where(filter);
    builder.finish()
}

/// Rows that leave the auto field to the database are kept apart from rows that set it, since
/// the two have different column lists. Large groups take several statements.
pub fn insert(dialect: Dialect, model: &Model, rows: &[Row], skip_duplicates: bool) -> Vec<Statement> {
    let (without_id, complete): (Vec<&Row>, Vec<&Row>) =
        rows.iter().partition(|row| model.auto_field().is_some_and(|auto| row[auto].is_null()));

    [complete, without_id]
        .iter()
        .filter(|group| !group.is_empty())
        .flat_map(|group| {
            let fields = inserted_fields(model, group[0]);
            // Both servers accept more parameters, but this stays well under either limit.
            let rows_per_statement = (30_000 / fields.len().max(1)).clamp(1, 1000);

            group
                .chunks(rows_per_statement)
                .map(|chunk| insert_chunk(dialect, model, &fields, chunk, skip_duplicates))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn insert_chunk(dialect: Dialect, model: &Model, fields: &[usize], rows: &[&Row], skip_duplicates: bool) -> Statement {
    let mut builder = start_insert(dialect, model, fields, rows);

    if skip_duplicates {
        builder.push(" ON CONFLICT DO NOTHING");
    }

    builder.push_returning();
    builder.finish()
}

fn start_insert<'model>(dialect: Dialect, model: &'model Model, fields: &[usize], rows: &[&Row]) -> Builder<'model> {
    let mut builder = Builder::new(dialect, model);
    let sql = format!("INSERT INTO {} ({}) VALUES ", builder.table(), model.quoted_columns(fields));

    builder.push(&sql);
    builder.push_values(fields, rows);
    builder
}

/// Every field, except an auto field the database should assign.
fn inserted_fields(model: &Model, row: &Row) -> Vec<usize> {
    (0..model.fields.len()).filter(|&field| !(model.fields[field].auto && row[field].is_null())).collect()
}

pub fn update(dialect: Dialect, model: &Model, filter: &Filter, changes: &[Change], output: Output) -> Statement {
    let mut builder = Builder::new(dialect, model);
    let sql = format!("UPDATE {} SET ", builder.table());

    builder.push(&sql);
    builder.push_assignments(changes, false);
    builder.push_where(filter);

    if output == Output::Rows {
        builder.push_returning();
    }

    builder.finish()
}

pub fn delete(dialect: Dialect, model: &Model, filter: &Filter, output: Output) -> Statement {
    let mut builder = Builder::new(dialect, model);
    let sql = format!("DELETE FROM {}", builder.table());

    builder.push(&sql);
    builder.push_where(filter);

    if output == Output::Rows {
        builder.push_returning();
    }

    builder.finish()
}

pub fn upsert(dialect: Dialect, model: &Model, key_index: usize, create: &Row, changes: &[Change]) -> Statement {
    let key = &model.keys[key_index];
    let mut builder = start_insert(dialect, model, &inserted_fields(model, create), &[create]);
    let sql = format!(" ON CONFLICT ({}) DO UPDATE SET ", model.quoted_columns(key));

    builder.push(&sql);

    if changes.is_empty() {
        // A no-op assignment, so RETURNING still yields the existing row.
        let key_column = builder.column(key[0]);
        builder.push(&format!("{key_column} = excluded.{key_column}"));
    } else {
        builder.push_assignments(changes, true);
    }

    builder.push_returning();
    builder.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::Value;
    use crate::schema::Schema;
    use serde_json::{Value as Json, json};

    fn schema() -> Schema {
        Schema::from_json(
            br#"{"models":[{"name":"Warn","table":"warns","primary_key":["id"],"unique":[["guild_id","case"]],"fields":[
                {"name":"id","column":"id","kind":"int","auto":true},
                {"name":"guild_id","column":"guild_id","kind":"int"},
                {"name":"case","column":"case","kind":"int"},
                {"name":"user_id","column":"user_id","kind":"int"},
                {"name":"reason","column":"reason","kind":"text","nullable":true}]}]}"#,
        )
        .unwrap()
    }

    fn filter(model: &Model, json: &Json) -> Filter {
        Filter::parse(model, Some(json)).unwrap()
    }

    #[test]
    fn builds_postgres_select() {
        let schema = schema();
        let model = schema.model("Warn").unwrap();
        let find = Find {
            filter: filter(model, &json!({"guild_id": 1, "reason": {"contains": "Ab 5%", "mode": "insensitive"}})),
            order: Find::parse_order(model, Some(&json!({"case": "desc", "reason": "asc"}))).unwrap(),
            skip: 5,
            take: Some(10),
        };
        let statement = select(Dialect::Postgres, model, &find);
        assert_eq!(
            statement.sql,
            r#"SELECT "id", "guild_id", "case", "user_id", "reason" FROM "warns" WHERE ("guild_id" = $1 AND "reason" ~ $2) ORDER BY "case" DESC NULLS FIRST, "reason" COLLATE "C" ASC NULLS LAST, "id" ASC NULLS LAST LIMIT 10 OFFSET 5"#
        );
        assert_eq!(statement.parameters[1].0, Value::Text(r"[Aa][Bb]\ 5\%".into()));
    }

    #[test]
    fn postgres_like_escapes_wildcards() {
        let schema = schema();
        let model = schema.model("Warn").unwrap();

        let prefix = filter(model, &json!({"reason": {"starts_with": r"50%_\"}, "case": {"gt": 1}}));
        let statement = count(Dialect::Postgres, model, &prefix);
        assert_eq!(
            statement.sql,
            r#"SELECT COUNT(*) FROM "warns" WHERE ("case" > $1 AND "reason" LIKE $2 ESCAPE '\')"#
        );
        assert_eq!(statement.parameters[1].0, Value::Text(r"50\%\_\\%".into()));

        let ordered = filter(model, &json!({"reason": {"lt": "b"}}));
        assert_eq!(
            count(Dialect::Postgres, model, &ordered).sql,
            r#"SELECT COUNT(*) FROM "warns" WHERE "reason" COLLATE "C" < $1"#
        );
    }

    #[test]
    fn sqlite_uses_glob_for_case_sensitive_matching() {
        let schema = schema();
        let model = schema.model("Warn").unwrap();
        let prefix = filter(model, &json!({"reason": {"starts_with": "a*"}}));
        let statement = select(Dialect::Sqlite, model, &Find { filter: prefix, skip: 2, ..Find::default() });
        assert!(statement.sql.contains(r#""reason" GLOB ?"#), "{}", statement.sql);
        assert!(statement.sql.ends_with("LIMIT -1 OFFSET 2"));
        assert_eq!(statement.parameters[0].0, Value::Text("a[*]*".into()));
    }

    #[test]
    fn insensitive_matching_spells_out_case_variants() {
        let schema = schema();
        let model = schema.model("Warn").unwrap();
        let equals = filter(model, &json!({"reason": {"equals": "Spé*", "mode": "insensitive"}}));

        let postgres = count(Dialect::Postgres, model, &equals);
        assert_eq!(postgres.sql, r#"SELECT COUNT(*) FROM "warns" WHERE "reason" ~ $1"#);
        // The long s folds to s, as in Unicode case folding.
        assert_eq!(postgres.parameters[0].0, Value::Text(r"^[Ssſ][Pp][Éé]\*$".into()));

        let sqlite = count(Dialect::Sqlite, model, &equals);
        assert_eq!(sqlite.sql, r#"SELECT COUNT(*) FROM "warns" WHERE "reason" GLOB ?"#);
        assert_eq!(sqlite.parameters[0].0, Value::Text("[Ssſ][Pp][Éé][*]".into()));
    }

    #[test]
    fn sqlite_arithmetic_fails_instead_of_overflowing_into_a_float() {
        let schema = schema();
        let model = schema.model("Warn").unwrap();
        let changes = Change::parse_all(model, &json!({"user_id": {"increment": 1}})).unwrap();

        let sqlite = update(Dialect::Sqlite, model, &Filter::All, &changes, Output::Count);
        assert_eq!(
            sqlite.sql,
            r#"UPDATE "warns" SET "user_id" = CASE WHEN typeof("user_id" + ?) IN ('integer', 'null') THEN "user_id" + ? ELSE abs(("user_id" IS NOT NULL) - 9223372036854775807 - 2) END"#
        );
        assert_eq!(sqlite.parameters.len(), 2);

        let postgres = update(Dialect::Postgres, model, &Filter::All, &changes, Output::Count);
        assert_eq!(postgres.sql, r#"UPDATE "warns" SET "user_id" = "user_id" + $1"#);
    }

    #[test]
    fn builds_upsert_with_arithmetic() {
        let schema = schema();
        let model = schema.model("Warn").unwrap();
        let row = vec![Value::Null, Value::Int(1), Value::Int(7), Value::Int(9), Value::Null];
        let changes = Change::parse_all(model, &json!({"user_id": {"increment": 1}})).unwrap();
        let statement = upsert(Dialect::Postgres, model, 1, &row, &changes);
        assert_eq!(
            statement.sql,
            r#"INSERT INTO "warns" ("guild_id", "case", "user_id", "reason") VALUES ($1, $2, $3, $4) ON CONFLICT ("guild_id", "case") DO UPDATE SET "user_id" = "warns"."user_id" + $5 RETURNING "id", "guild_id", "case", "user_id", "reason""#
        );
    }
}

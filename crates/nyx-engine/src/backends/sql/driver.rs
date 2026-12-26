use async_trait::async_trait;

use super::statement::{Dialect, Statement};
use crate::error::{DbError, Result};
use crate::record::Row;
use crate::schema::Model;

pub type Connection<D> = <<D as Driver>::Db as sqlx::Database>::Connection;

/// What differs between the SQL servers beyond the text of a statement.
#[async_trait]
pub trait Driver: Sized + Send + Sync + 'static {
    type Db: sqlx::Database;
    const DIALECT: Dialect;
    const NAME: &'static str;

    async fn fetch(connection: &mut Connection<Self>, statement: &Statement, model: &Model) -> Result<Vec<Row>>;

    async fn fetch_count(connection: &mut Connection<Self>, statement: &Statement) -> Result<u64>;

    /// Returns the driver's error, so a caller that knows the model can map it with
    /// [`Self::map_error`].
    async fn execute(connection: &mut Connection<Self>, statement: &Statement) -> Result<u64, sqlx::Error>;

    /// Runs fixed SQL without parameters; may hold several statements.
    async fn execute_raw(connection: &mut Connection<Self>, sql: &'static str) -> Result<()>;

    async fn column_names(connection: &mut Connection<Self>, table: &str) -> Result<Vec<String>>;

    async fn index_names(connection: &mut Connection<Self>, table: &str) -> Result<Vec<String>>;

    async fn begin(pool: &sqlx::Pool<Self::Db>) -> Result<sqlx::Transaction<'static, Self::Db>>;

    /// Called after rows were inserted with explicit values for the auto field.
    async fn after_explicit_ids(_connection: &mut Connection<Self>, _model: &Model) -> Result<()> {
        Ok(())
    }

    fn map_error(model: &Model, error: sqlx::Error) -> DbError {
        let sqlx::Error::Database(database_error) = &error else { return error.into() };

        if database_error.is_unique_violation() {
            return unique_violation(model, database_error.constraint(), database_error.message());
        }

        // Postgres's numeric_value_out_of_range, and SQLite's from the guard in `guarded_arithmetic`.
        if database_error.code().as_deref() == Some("22003") || database_error.message() == "integer overflow" {
            return DbError::query(format!("{}: an arithmetic update does not fit in a 64-bit number", model.name));
        }

        error.into()
    }
}

/// Postgres names the constraint; `SQLite` lists the columns in its message.
fn unique_violation(model: &Model, constraint: Option<&str>, message: &str) -> DbError {
    let fields = constraint
        .and_then(|constraint| key_by_constraint(model, constraint))
        .or_else(|| key_by_columns(model, message))
        .map(|key| model.field_names(key))
        .unwrap_or_default();

    DbError::UniqueViolation { model: model.name.clone(), fields }
}

fn key_by_constraint<'model>(model: &'model Model, constraint: &str) -> Option<&'model [usize]> {
    if constraint == format!("{}_pkey", model.table) {
        return Some(model.primary_key());
    }

    model.keys.iter().find(|key| model.index_name(key, "key") == constraint).map(Vec::as_slice)
}

fn key_by_columns<'model>(model: &'model Model, message: &str) -> Option<&'model [usize]> {
    let (_, listed_columns) = message.split_once("failed: ")?;
    let columns: Vec<&str> = listed_columns
        .split(", ")
        .map(|column| column.rsplit_once('.').map_or(column, |(_, name)| name).trim())
        .collect();
    let is_listed = |&field_index: &usize| columns.contains(&model.fields[field_index].column.as_str());

    model.keys.iter().find(|key| key.len() == columns.len() && key.iter().all(is_listed)).map(Vec::as_slice)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::Schema;

    #[test]
    fn maps_unique_violations_to_fields() {
        let schema = Schema::from_json(
            br#"{"models":[{"name":"Warn","table":"warns","primary_key":["id"],"unique":[["guild_id","case"]],"fields":[
                {"name":"id","column":"id","kind":"int","auto":true},
                {"name":"guild_id","column":"guild_id","kind":"int"},
                {"name":"case","column":"case","kind":"int"}]}]}"#,
        )
        .unwrap();
        let model = schema.model("Warn").unwrap();

        for violation in [
            unique_violation(model, None, "UNIQUE constraint failed: warns.guild_id, warns.case"),
            unique_violation(model, Some("warns_guild_id_case_key"), ""),
        ] {
            assert!(
                matches!(violation, DbError::UniqueViolation { ref fields, .. } if fields == &["guild_id", "case"])
            );
        }
    }
}

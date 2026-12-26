use std::str::FromStr as _;
use std::time::Duration;

use async_trait::async_trait;
use sqlx::sqlite::{
    SqliteArguments, SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqlitePoolOptions, SqliteRow,
};
use sqlx::{Arguments as _, AssertSqlSafe, Row as _, Sqlite as SqliteDb};
use uuid::Uuid;

use super::driver::Driver;
use super::statement::{Dialect, Statement};
use super::store::SqlStore;
use crate::error::{DbError, Result};
use crate::record::{Row, Value, format_timestamp, parse_timestamp};
use crate::schema::{Field, Kind, Model};

#[derive(Debug)]
pub struct Sqlite;

pub async fn connect(url: &str) -> Result<SqlStore<Sqlite>> {
    let options = SqliteConnectOptions::from_str(url)
        .map_err(DbError::connect)?
        .create_if_missing(true)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(10));
    let is_in_memory = url.contains(":memory:") || url.contains("mode=memory");

    let connecting = if is_in_memory {
        // Every connection to :memory: is a separate database, so keep exactly one, forever.
        SqlitePoolOptions::new()
            .max_connections(1)
            .min_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(options)
    } else {
        SqlitePoolOptions::new().connect_with(options.journal_mode(SqliteJournalMode::Wal))
    };

    Ok(SqlStore::new(connecting.await.map_err(DbError::connect)?))
}

/// `SQLite` has no native timestamp, UUID or JSON type, so they are stored as text.
fn bind(arguments: &mut SqliteArguments, value: &Value) -> Result<()> {
    let bound = match value {
        Value::Null => arguments.add(None::<i64>),
        Value::Int(number) => arguments.add(*number),
        Value::Float(number) => arguments.add(*number),
        Value::Bool(flag) => arguments.add(*flag),
        Value::Text(text) => arguments.add(text.clone()),
        Value::Bytes(bytes) => arguments.add(bytes.clone()),
        Value::Json(document) => arguments.add(document.to_string()),
        Value::Timestamp(timestamp) => arguments.add(format_timestamp(timestamp)),
        Value::Uuid(uuid) => arguments.add(uuid.to_string()),
    };

    bound.map_err(DbError::query)
}

fn bind_all(statement: &Statement) -> Result<SqliteArguments> {
    let mut arguments = SqliteArguments::default();

    for (value, _) in &statement.parameters {
        bind(&mut arguments, value)?;
    }

    Ok(arguments)
}

fn decode(model: &Model, row: &SqliteRow) -> Result<Row> {
    let columns = model.fields.iter().enumerate();

    columns
        .map(|(column, field)| {
            decode_column(row, column, field)
                .map_err(|error| DbError::backend(format!("{}.{}: {error}", model.name, field.name)))
        })
        .collect()
}

/// Unchecked: `SQLite` columns are dynamically typed, and REAL affinity may hold integers.
fn decode_column(row: &SqliteRow, column: usize, field: &Field) -> Result<Value, sqlx::Error> {
    let value = match field.kind {
        Kind::Int => row.try_get_unchecked::<Option<i64>, _>(column)?.map(Value::Int),
        Kind::Float => row.try_get_unchecked::<Option<f64>, _>(column)?.map(Value::Float),
        Kind::Bool => row.try_get_unchecked::<Option<bool>, _>(column)?.map(Value::Bool),
        Kind::Text => row.try_get_unchecked::<Option<String>, _>(column)?.map(Value::Text),
        Kind::Bytes => row.try_get_unchecked::<Option<Vec<u8>>, _>(column)?.map(Value::Bytes),
        Kind::Json | Kind::Timestamp | Kind::Uuid => row
            .try_get_unchecked::<Option<String>, _>(column)?
            .map(|text| {
                parse_text(field.kind, &text)
                    .ok_or_else(|| sqlx::Error::Decode("the stored value does not match the model".into()))
            })
            .transpose()?,
    };

    Ok(value.unwrap_or(Value::Null))
}

fn parse_text(kind: Kind, text: &str) -> Option<Value> {
    match kind {
        Kind::Json => serde_json::from_str(text).ok().map(Value::Json),
        Kind::Timestamp => parse_timestamp(text).map(Value::Timestamp),
        Kind::Uuid => Uuid::parse_str(text).ok().map(Value::Uuid),
        _ => None,
    }
}

async fn fetch_names(connection: &mut SqliteConnection, sql: &'static str, table: &str) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(sql).bind(table.to_owned()).fetch_all(connection).await?)
}

#[async_trait]
impl Driver for Sqlite {
    type Db = SqliteDb;
    const DIALECT: Dialect = Dialect::Sqlite;
    const NAME: &'static str = "sqlite";

    async fn fetch(connection: &mut SqliteConnection, statement: &Statement, model: &Model) -> Result<Vec<Row>> {
        let rows = sqlx::query_with(AssertSqlSafe(statement.sql.as_str()), bind_all(statement)?)
            .fetch_all(connection)
            .await
            .map_err(|error| Self::map_error(model, error))?;

        rows.iter().map(|row| decode(model, row)).collect()
    }

    async fn fetch_count(connection: &mut SqliteConnection, statement: &Statement) -> Result<u64> {
        let count: i64 = sqlx::query_scalar_with(AssertSqlSafe(statement.sql.as_str()), bind_all(statement)?)
            .fetch_one(connection)
            .await?;

        Ok(count.unsigned_abs())
    }

    async fn execute(connection: &mut SqliteConnection, statement: &Statement) -> Result<u64, sqlx::Error> {
        let arguments = bind_all(statement).map_err(|error| sqlx::Error::Encode(error.into()))?;
        let done = sqlx::query_with(AssertSqlSafe(statement.sql.as_str()), arguments).execute(connection).await?;

        Ok(done.rows_affected())
    }

    async fn execute_raw(connection: &mut SqliteConnection, sql: &'static str) -> Result<()> {
        sqlx::raw_sql(sql).execute(connection).await?;
        Ok(())
    }

    async fn column_names(connection: &mut SqliteConnection, table: &str) -> Result<Vec<String>> {
        fetch_names(connection, "SELECT name FROM pragma_table_info(?)", table).await
    }

    async fn index_names(connection: &mut SqliteConnection, table: &str) -> Result<Vec<String>> {
        fetch_names(connection, "SELECT name FROM pragma_index_list(?)", table).await
    }

    /// IMMEDIATE takes the write lock up front. A deferred transaction that reads and then
    /// writes can fail with `SQLITE_BUSY` when another connection wrote in between.
    async fn begin(pool: &sqlx::SqlitePool) -> Result<sqlx::Transaction<'static, SqliteDb>> {
        Ok(pool.begin_with("BEGIN IMMEDIATE").await?)
    }
}

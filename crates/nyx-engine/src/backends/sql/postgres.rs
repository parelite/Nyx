use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::postgres::{PgArguments, PgConnection, PgPoolOptions, PgRow};
use sqlx::{Arguments as _, AssertSqlSafe, Postgres as PostgresDb, Row as _};
use uuid::Uuid;

use super::driver::Driver;
use super::statement::{Dialect, Statement};
use super::store::SqlStore;
use crate::error::{DbError, Result};
use crate::record::{Row, Value};
use crate::schema::{Field, Kind, Model, quote};

#[derive(Debug)]
pub struct Postgres;

pub async fn connect(url: &str) -> Result<SqlStore<Postgres>> {
    let pool = PgPoolOptions::new().connect(url).await.map_err(DbError::connect)?;

    Ok(SqlStore::new(pool))
}

/// Nulls are bound with the column's type, since Postgres does not infer it.
fn bind(arguments: &mut PgArguments, value: &Value, kind: Kind) -> Result<()> {
    let bound = match value {
        Value::Null => match kind {
            Kind::Int => arguments.add(None::<i64>),
            Kind::Float => arguments.add(None::<f64>),
            Kind::Bool => arguments.add(None::<bool>),
            Kind::Text => arguments.add(None::<String>),
            Kind::Bytes => arguments.add(None::<Vec<u8>>),
            Kind::Json => arguments.add(None::<serde_json::Value>),
            Kind::Timestamp => arguments.add(None::<DateTime<Utc>>),
            Kind::Uuid => arguments.add(None::<Uuid>),
        },
        Value::Int(number) => arguments.add(*number),
        Value::Float(number) => arguments.add(*number),
        Value::Bool(flag) => arguments.add(*flag),
        Value::Text(text) => arguments.add(text.as_str()),
        Value::Bytes(bytes) => arguments.add(bytes.as_slice()),
        Value::Json(document) => arguments.add(sqlx::types::Json(document)),
        Value::Timestamp(timestamp) => arguments.add(*timestamp),
        Value::Uuid(uuid) => arguments.add(*uuid),
    };

    bound.map_err(DbError::query)
}

fn bind_all(statement: &Statement) -> Result<PgArguments> {
    let mut arguments = PgArguments::default();

    for (value, kind) in &statement.parameters {
        bind(&mut arguments, value, *kind)?;
    }

    Ok(arguments)
}

fn decode(model: &Model, row: &PgRow) -> Result<Row> {
    let columns = model.fields.iter().enumerate();

    columns.map(|(column, field)| decode_column(row, column, field)).collect::<Result<_, _>>().map_err(|error| {
        DbError::backend(format!("{}: {error}; the table may not match the model, run push()", model.name))
    })
}

fn decode_column(row: &PgRow, column: usize, field: &Field) -> Result<Value, sqlx::Error> {
    let value = match field.kind {
        Kind::Int => row.try_get::<Option<i64>, _>(column)?.map(Value::Int),
        Kind::Float => row.try_get::<Option<f64>, _>(column)?.map(Value::Float),
        Kind::Bool => row.try_get::<Option<bool>, _>(column)?.map(Value::Bool),
        Kind::Text => row.try_get::<Option<String>, _>(column)?.map(Value::Text),
        Kind::Bytes => row.try_get::<Option<Vec<u8>>, _>(column)?.map(Value::Bytes),
        Kind::Json => row.try_get::<Option<serde_json::Value>, _>(column)?.map(Value::Json),
        Kind::Timestamp => row.try_get::<Option<DateTime<Utc>>, _>(column)?.map(Value::Timestamp),
        Kind::Uuid => row.try_get::<Option<Uuid>, _>(column)?.map(Value::Uuid),
    };

    Ok(value.unwrap_or(Value::Null))
}

async fn fetch_names(connection: &mut PgConnection, sql: &'static str, table: &str) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(sql).bind(table).fetch_all(connection).await?)
}

#[async_trait]
impl Driver for Postgres {
    type Db = PostgresDb;
    const DIALECT: Dialect = Dialect::Postgres;
    const NAME: &'static str = "postgres";

    async fn fetch(connection: &mut PgConnection, statement: &Statement, model: &Model) -> Result<Vec<Row>> {
        let rows = sqlx::query_with(AssertSqlSafe(statement.sql.as_str()), bind_all(statement)?)
            .fetch_all(connection)
            .await
            .map_err(|error| Self::map_error(model, error))?;

        rows.iter().map(|row| decode(model, row)).collect()
    }

    async fn fetch_count(connection: &mut PgConnection, statement: &Statement) -> Result<u64> {
        let count: i64 = sqlx::query_scalar_with(AssertSqlSafe(statement.sql.as_str()), bind_all(statement)?)
            .fetch_one(connection)
            .await?;

        Ok(count.unsigned_abs())
    }

    async fn execute(connection: &mut PgConnection, statement: &Statement) -> Result<u64, sqlx::Error> {
        let arguments = bind_all(statement).map_err(|error| sqlx::Error::Encode(error.into()))?;
        let done = sqlx::query_with(AssertSqlSafe(statement.sql.as_str()), arguments).execute(connection).await?;

        Ok(done.rows_affected())
    }

    async fn execute_raw(connection: &mut PgConnection, sql: &'static str) -> Result<()> {
        sqlx::raw_sql(sql).execute(connection).await?;
        Ok(())
    }

    async fn column_names(connection: &mut PgConnection, table: &str) -> Result<Vec<String>> {
        let sql = "SELECT column_name::text FROM information_schema.columns WHERE table_schema = current_schema() AND table_name = $1";

        fetch_names(connection, sql, table).await
    }

    async fn index_names(connection: &mut PgConnection, table: &str) -> Result<Vec<String>> {
        let sql = "SELECT indexname::text FROM pg_indexes WHERE schemaname = current_schema() AND tablename = $1";

        fetch_names(connection, sql, table).await
    }

    async fn begin(pool: &sqlx::PgPool) -> Result<sqlx::Transaction<'static, PostgresDb>> {
        Ok(pool.begin().await?)
    }

    /// Identity sequences do not move when a row sets the id itself; catch the sequence up so
    /// the next generated id does not collide. It never moves backwards.
    async fn after_explicit_ids(connection: &mut PgConnection, model: &Model) -> Result<()> {
        let Some(auto) = model.auto_field() else { return Ok(()) };

        let column = &model.fields[auto].column;
        let quoted_table = quote(&model.table);
        let sql = format!(
            "SELECT setval(ids.sequence::regclass, GREATEST(ids.highest, COALESCE(pg_sequence_last_value(ids.sequence::regclass), 1))) \
             FROM (SELECT pg_get_serial_sequence('{quoted_table}', '{column}') AS sequence, MAX({}) AS highest FROM {quoted_table}) ids \
             WHERE ids.highest IS NOT NULL AND ids.sequence IS NOT NULL",
            quote(column),
        );
        sqlx::query(AssertSqlSafe(sql)).execute(connection).await?;

        Ok(())
    }
}

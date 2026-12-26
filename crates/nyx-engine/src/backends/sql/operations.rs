//! The write operations on one connection, shared by the store and its transactions.

use super::driver::{Connection, Driver};
use super::statement::{self, Statement};
use crate::error::{DbError, Result};
use crate::query::{Change, Filter};
use crate::record::Row;
use crate::schema::Model;
use crate::store::{Affected, Output};

pub async fn insert<D: Driver>(
    connection: &mut Connection<D>,
    model: &Model,
    rows: &[Row],
    skip_duplicates: bool,
) -> Result<Vec<Row>> {
    let mut inserted = Vec::with_capacity(rows.len());

    for statement in statement::insert(D::DIALECT, model, rows, skip_duplicates) {
        inserted.extend(D::fetch(connection, &statement, model).await?);
    }

    if rows.iter().any(|row| has_explicit_id(model, row)) {
        D::after_explicit_ids(connection, model).await?;
    }

    Ok(inserted)
}

pub async fn update<D: Driver>(
    connection: &mut Connection<D>,
    model: &Model,
    filter: &Filter,
    changes: &[Change],
    output: Output,
) -> Result<Affected> {
    let statement = statement::update(D::DIALECT, model, filter, changes, output);

    write::<D>(connection, model, &statement, output).await
}

pub async fn delete<D: Driver>(
    connection: &mut Connection<D>,
    model: &Model,
    filter: &Filter,
    output: Output,
) -> Result<Affected> {
    let statement = statement::delete(D::DIALECT, model, filter, output);

    write::<D>(connection, model, &statement, output).await
}

pub async fn upsert<D: Driver>(
    connection: &mut Connection<D>,
    model: &Model,
    key_index: usize,
    create: &Row,
    changes: &[Change],
) -> Result<Row> {
    let statement = statement::upsert(D::DIALECT, model, key_index, create, changes);
    let stored = D::fetch(connection, &statement, model)
        .await?
        .pop()
        .ok_or_else(|| DbError::backend("the upsert returned no record"))?;

    if has_explicit_id(model, create) {
        D::after_explicit_ids(connection, model).await?;
    }

    Ok(stored)
}

async fn write<D: Driver>(
    connection: &mut Connection<D>,
    model: &Model,
    statement: &Statement,
    output: Output,
) -> Result<Affected> {
    if output == Output::Rows {
        let rows = D::fetch(connection, statement, model).await?;

        return Ok(Affected { count: rows.len() as u64, rows });
    }

    let count = D::execute(connection, statement).await.map_err(|error| D::map_error(model, error))?;

    Ok(Affected { count, rows: Vec::new() })
}

fn has_explicit_id(model: &Model, row: &Row) -> bool {
    model.auto_field().is_some_and(|auto| !row[auto].is_null())
}

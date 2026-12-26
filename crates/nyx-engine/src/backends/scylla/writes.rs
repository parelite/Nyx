use std::collections::HashSet;

use scylla::value::{CqlValue, Row as CqlRow};

use super::store::{ScyllaStore, key_violation};
use super::values::{may_be_unset, to_cql};
use crate::error::{DbError, Result};
use crate::query::{Change, apply};
use crate::record::{KeyPart, Row};
use crate::schema::{Model, quote};

/// Compare-and-set attempts before a write under contention gives up.
const MAX_ATTEMPTS: usize = 16;

impl ScyllaStore {
    /// Runs a lightweight transaction and reports whether it was applied.
    async fn execute_conditional(&self, cql: String, values: Vec<Option<CqlValue>>) -> Result<bool> {
        let rows = self
            .session
            .execute_unpaged(cql, values)
            .await
            .map_err(DbError::backend)?
            .into_rows_result()
            .map_err(DbError::backend)?;
        let first_row = rows.maybe_first_row::<CqlRow>().map_err(DbError::backend)?;
        let applied = first_row.and_then(|row| row.columns.into_iter().next().flatten());

        Ok(applied == Some(CqlValue::Boolean(true)))
    }

    pub(super) async fn check_keys_are_free(&self, model: &Model, rows: &[Row]) -> Result<()> {
        let mut seen = HashSet::new();

        for row in rows {
            let is_repeated = !seen.insert(KeyPart::from_row(row, model.primary_key()));

            if is_repeated || self.get(model, row).await?.is_some() {
                return Err(key_violation(model));
            }
        }

        Ok(())
    }

    /// Nulls are left out rather than written, so an insert creates no tombstones.
    pub(super) async fn insert_if_absent(&self, model: &Model, row: &Row) -> Result<bool> {
        let present = || model.fields.iter().zip(row).filter(|(_, value)| !value.is_null());
        let columns: Vec<String> = present().map(|(field, _)| quote(&field.column)).collect();
        let values: Vec<Option<CqlValue>> = present().map(|(_, value)| to_cql(value)).collect();

        let cql = format!(
            "INSERT INTO {} ({}) VALUES ({}) IF NOT EXISTS",
            self.table(model),
            columns.join(", "),
            vec!["?"; columns.len()].join(", ")
        );

        self.execute_conditional(cql, values).await
    }

    pub(super) async fn delete_row(&self, model: &Model, row: &Row) -> Result<bool> {
        let cql = format!("DELETE FROM {} WHERE {} IF EXISTS", self.table(model), key_clause(model));

        self.execute_conditional(cql, key_values(model, row).collect()).await
    }

    /// Returns the changed row, or `None` if the record was deleted meanwhile.
    pub(super) async fn update_row(&self, model: &Model, row: Row, changes: &[Change]) -> Result<Option<Row>> {
        let mut current = row;

        for _ in 0..MAX_ATTEMPTS {
            if let Some(changed) = self.write_changes(model, &current, changes).await? {
                return Ok(Some(changed));
            }

            let Some(latest) = self.get(model, &current).await? else { return Ok(None) };
            current = latest;
        }

        Err(contention(model))
    }

    pub(super) async fn upsert_row(&self, model: &Model, create: Row, changes: &[Change]) -> Result<Row> {
        for _ in 0..MAX_ATTEMPTS {
            let Some(current) = self.get(model, &create).await? else {
                if self.insert_if_absent(model, &create).await? {
                    return Ok(create);
                }

                continue;
            };

            if changes.is_empty() {
                return Ok(current);
            }

            if let Some(changed) = self.write_changes(model, &current, changes).await? {
                return Ok(changed);
            }
        }

        Err(contention(model))
    }

    /// Writes `changes` over `current` if the record still holds the values arithmetic was
    /// computed from. Returns the new row, or `None` if the record changed or disappeared.
    async fn write_changes(&self, model: &Model, current: &Row, changes: &[Change]) -> Result<Option<Row>> {
        let updated = apply(model, current, changes)?;
        let calculated: Vec<usize> =
            changes.iter().filter(|change| change.is_arithmetic()).map(Change::field).collect();

        let assignments: Vec<String> =
            changes.iter().map(|change| format!("{} = ?", quote(&model.fields[change.field()].column))).collect();
        let conditions: Vec<String> = calculated.iter().map(|&field| unchanged(model, field, current)).collect();
        let condition = if conditions.is_empty() { "EXISTS".to_owned() } else { conditions.join(" AND ") };

        let cql = format!(
            "UPDATE {} SET {} WHERE {} IF {condition}",
            self.table(model),
            assignments.join(", "),
            key_clause(model)
        );
        let values = changes
            .iter()
            .map(|change| to_cql(&updated[change.field()]))
            .chain(key_values(model, current))
            .chain(calculated.iter().map(|&field| to_cql(&current[field])))
            .collect();

        Ok(self.execute_conditional(cql, values).await?.then_some(updated))
    }
}

/// A default read from an unset column is stored as null, which `= ?` never matches.
fn unchanged(model: &Model, field: usize, current: &Row) -> String {
    let column = quote(&model.fields[field].column);

    if may_be_unset(model, field, &current[field]) {
        return format!("{column} IN (?, null)");
    }

    format!("{column} = ?")
}

fn key_clause(model: &Model) -> String {
    let conditions: Vec<String> =
        model.primary_key().iter().map(|&field| format!("{} = ?", quote(&model.fields[field].column))).collect();

    conditions.join(" AND ")
}

fn key_values(model: &Model, row: &Row) -> impl Iterator<Item = Option<CqlValue>> {
    model.primary_key().iter().map(|&field| to_cql(&row[field]))
}

fn contention(model: &Model) -> DbError {
    DbError::Conflict(format!("{}: the record kept changing during the write", model.name))
}

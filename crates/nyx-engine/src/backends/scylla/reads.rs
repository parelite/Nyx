use futures_util::StreamExt as _;
use scylla::value::Row as CqlRow;

use super::plan::{Plan, split_indexed_list, split_partitions};
use super::store::ScyllaStore;
use super::values::from_cql;
use crate::error::{DbError, Result};
use crate::query::{Filter, matches};
use crate::record::Row;
use crate::schema::{Model, quote};

impl ScyllaStore {
    /// Streams the rows the plan selects and keeps those the whole filter matches. Stops early
    /// once `limit` rows matched, which callers only pass when the order needs no sorting.
    pub(super) async fn scan(&self, model: &Model, filter: &Filter, limit: Option<usize>) -> Result<Vec<Row>> {
        let plan = Plan::new(model, filter);
        let is_full_scan = plan.clause.is_empty();

        let split = split_partitions(model, filter)
            .or_else(|| is_full_scan.then(|| split_indexed_list(model, filter)).flatten());

        if let Some(filters) = split {
            return self.scan_each(model, &filters).await;
        }

        let columns: Vec<String> = model.fields.iter().map(|field| quote(&field.column)).collect();
        let cql = format!("SELECT {} FROM {}{}", columns.join(", "), self.table(model), plan.clause);
        let mut rows = self
            .session
            .execute_iter(cql, plan.values)
            .await
            .map_err(DbError::backend)?
            .rows_stream::<CqlRow>()
            .map_err(DbError::backend)?;

        let mut matching = Vec::new();

        while let Some(row) = rows.next().await {
            let row = decode(model, row.map_err(DbError::backend)?)?;

            if matches(filter, &row) {
                matching.push(row);
            }

            if limit.is_some_and(|limit| matching.len() >= limit) {
                break;
            }
        }

        Ok(matching)
    }

    async fn scan_each(&self, model: &Model, filters: &[Filter]) -> Result<Vec<Row>> {
        let mut matching = Vec::new();

        for filter in filters {
            matching.extend(Box::pin(self.scan(model, filter, None)).await?);
        }

        Ok(matching)
    }

    /// The stored record with the same primary key as `row`.
    pub(super) async fn get(&self, model: &Model, row: &Row) -> Result<Option<Row>> {
        let filter = Filter::for_key(model.primary_key(), row);

        Ok(self.scan(model, &filter, Some(1)).await?.pop())
    }

    pub(super) async fn count_rows(&self, model: &Model, filter: &Filter) -> Result<u64> {
        let plan = Plan::new(model, filter);

        if !plan.is_complete || split_partitions(model, filter).is_some() {
            return Ok(self.scan(model, filter, None).await?.len() as u64);
        }

        let cql = format!("SELECT COUNT(*) FROM {}{}", self.table(model), plan.clause);
        let (count,) = self
            .session
            .execute_unpaged(cql, plan.values)
            .await
            .map_err(DbError::backend)?
            .into_rows_result()
            .map_err(DbError::backend)?
            .single_row::<(i64,)>()
            .map_err(DbError::backend)?;

        Ok(count.unsigned_abs())
    }
}

fn decode(model: &Model, row: CqlRow) -> Result<Row> {
    row.columns.into_iter().enumerate().map(|(field_index, cell)| from_cql(model, field_index, cell)).collect()
}

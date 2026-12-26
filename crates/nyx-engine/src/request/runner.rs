use serde_json::Value as Json;

use super::include::{Include, load_includes};
use super::operation::{Operation, Request, Selection};
use crate::error::{DbError, Result};
use crate::query::{Change, Filter, Find};
use crate::record::{Row, decode, encode};
use crate::schema::{Model, Schema};
use crate::store::{Executor, Output};

/// Runs one JSON request and returns the JSON result: a record or `null`, a list of records,
/// or a count.
pub async fn run(executor: &dyn Executor, schema: &Schema, request: &[u8]) -> Result<Vec<u8>> {
    let request: Request = serde_json::from_slice(request).map_err(DbError::query)?;
    let runner = Runner { executor, schema, model: schema.model(&request.model)? };
    let response = runner.run(request.operation).await?;

    serde_json::to_vec(&response).map_err(DbError::backend)
}

struct Runner<'request> {
    executor: &'request dyn Executor,
    schema: &'request Schema,
    model: &'request Model,
}

impl Runner<'_> {
    async fn run(&self, operation: Operation) -> Result<Json> {
        match operation {
            Operation::FindUnique { filter, include } => {
                let (filter, _) = parse_unique(self.model, &filter)?;

                Ok(first(self.find(Find::one(filter), include.as_ref()).await?))
            }
            Operation::FindFirst(selection) => {
                Ok(first(self.find_many(Selection { take: Some(1), ..selection }).await?))
            }
            Operation::FindMany(selection) => Ok(Json::Array(self.find_many(selection).await?)),
            Operation::Count { filter } => {
                let filter = Filter::parse(self.model, filter.as_ref())?;

                Ok(Json::from(self.executor.count(self.model, &filter).await?))
            }
            Operation::Create { data } => self.create(&data).await,
            Operation::CreateMany { data, skip_duplicates } => self.create_many(&data, skip_duplicates).await,
            Operation::Update { filter, data } => self.update(&filter, &data).await,
            Operation::UpdateMany { filter, data } => self.update_many(filter.as_ref(), &data).await,
            Operation::Upsert { filter, create, update } => self.upsert(&filter, &create, &update).await,
            Operation::Delete { filter } => {
                let (filter, _) = parse_unique(self.model, &filter)?;
                let mut deleted = self.executor.delete(self.model, &filter, Output::Rows).await?;

                self.encode_found(deleted.rows.pop())
            }
            Operation::DeleteMany { filter } => {
                let filter = Filter::parse(self.model, filter.as_ref())?;

                Ok(Json::from(self.executor.delete(self.model, &filter, Output::Count).await?.count))
            }
        }
    }

    async fn find_many(&self, selection: Selection) -> Result<Vec<Json>> {
        let find = Find {
            filter: Filter::parse(self.model, selection.filter.as_ref())?,
            order: Find::parse_order(self.model, selection.order_by.as_ref())?,
            skip: selection.skip,
            take: selection.take,
        };

        self.find(find, selection.include.as_ref()).await
    }

    async fn find(&self, find: Find, include: Option<&Json>) -> Result<Vec<Json>> {
        let includes = Include::parse_all(self.schema, self.model, include)?;
        let rows = self.executor.find(self.model, &find).await?;

        load_includes(self.executor, self.model, &rows, &includes).await
    }

    async fn create(&self, data: &Json) -> Result<Json> {
        let row = decode(self.model, data)?;
        let created = self.executor.insert(self.model, vec![row], false).await?.pop();

        created.map(|row| encode(self.model, &row)).ok_or_else(|| DbError::backend("the insert returned no record"))
    }

    async fn create_many(&self, data: &[Json], skip_duplicates: bool) -> Result<Json> {
        if data.is_empty() {
            return Ok(Json::from(0));
        }

        let rows = data.iter().map(|record| decode(self.model, record)).collect::<Result<_>>()?;
        let created = self.executor.insert(self.model, rows, skip_duplicates).await?;

        Ok(Json::from(created.len()))
    }

    async fn update(&self, filter: &Json, data: &Json) -> Result<Json> {
        let (filter, _) = parse_unique(self.model, filter)?;
        let changes = Change::parse_all(self.model, data)?;

        if changes.is_empty() {
            let current = self.executor.find(self.model, &Find::one(filter)).await?.pop();

            return self.encode_found(current);
        }

        let mut updated = self.executor.update(self.model, &filter, &changes, Output::Rows).await?;

        self.encode_found(updated.rows.pop())
    }

    async fn update_many(&self, filter: Option<&Json>, data: &Json) -> Result<Json> {
        let filter = Filter::parse(self.model, filter)?;
        let changes = Change::parse_all(self.model, data)?;

        if changes.is_empty() {
            return Ok(Json::from(self.executor.count(self.model, &filter).await?));
        }

        Ok(Json::from(self.executor.update(self.model, &filter, &changes, Output::Count).await?.count))
    }

    async fn upsert(&self, filter: &Json, create: &Json, update: &Json) -> Result<Json> {
        let (filter, key_index) = parse_unique(self.model, filter)?;

        if filter.conjuncts().len() != self.model.keys[key_index].len() {
            return Err(DbError::query("upsert's where may only name the fields of one unique key"));
        }

        let row = self.decode_with_key(create, &filter)?;
        let changes = Change::parse_all(self.model, update)?;
        let stored = self.executor.upsert(self.model, key_index, row, &changes).await?;

        Ok(encode(self.model, &stored))
    }

    /// The record to create, which must have the key that `filter` selects.
    fn decode_with_key(&self, create: &Json, filter: &Filter) -> Result<Row> {
        let mut row = decode(self.model, create)?;

        for (field_index, value) in filter.equalities() {
            let field = &self.model.fields[field_index];

            if field.auto && row[field_index].is_null() {
                row[field_index] = value.clone();
            }

            if row[field_index] != *value {
                return Err(DbError::query(format!(
                    "upsert: create has {} = {}, but where selects {}",
                    field.name,
                    row[field_index].to_json(),
                    value.to_json()
                )));
            }
        }

        Ok(row)
    }

    fn encode_found(&self, row: Option<Row>) -> Result<Json> {
        row.map(|row| encode(self.model, &row)).ok_or_else(|| DbError::NotFound { model: self.model.name.clone() })
    }
}

fn first(records: Vec<Json>) -> Json {
    records.into_iter().next().unwrap_or(Json::Null)
}

/// Parses a `where` that must pin down at most one record: equality on every field of the
/// primary key or of a unique constraint. Other conditions may be added alongside.
/// Returns the filter with the position of that key in `model.keys`.
fn parse_unique(model: &Model, json: &Json) -> Result<(Filter, usize)> {
    let filter = Filter::parse(model, Some(json))?;
    let equalities = filter.equalities();
    let is_pinned = |field: &usize| equalities.iter().any(|(pinned, _)| pinned == field);

    if let Some(key_index) = model.keys.iter().position(|key| key.iter().all(is_pinned)) {
        return Ok((filter, key_index));
    }

    let keys: Vec<String> = model.keys.iter().map(|key| format!("({})", model.field_names(key).join(", "))).collect();

    Err(DbError::query(format!(
        "where must select one {} by equality on a unique key: {}",
        model.name,
        keys.join(" or ")
    )))
}

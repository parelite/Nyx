use async_trait::async_trait;

use crate::error::Result;
use crate::query::{Change, Filter, Find};
use crate::record::Row;
use crate::schema::{Model, Schema};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    Count,
    Rows,
}

#[derive(Debug, Default)]
pub struct Affected {
    pub count: u64,
    /// Empty unless the operation asked for `Output::Rows`.
    pub rows: Vec<Row>,
}

impl Affected {
    pub fn add(&mut self, row: Row, output: Output) {
        self.count += 1;

        if output == Output::Rows {
            self.rows.push(row);
        }
    }
}

/// The operations every backend implements. Arguments are already validated against the model;
/// `changes` is never empty for `update`.
#[async_trait]
pub trait Executor: Send + Sync {
    async fn find(&self, model: &Model, find: &Find) -> Result<Vec<Row>>;

    async fn count(&self, model: &Model, filter: &Filter) -> Result<u64>;

    /// Rows hold `Value::Null` in the auto field when the database should assign it.
    /// Returns the rows that were written, which with `skip_duplicates` may be fewer.
    async fn insert(&self, model: &Model, rows: Vec<Row>, skip_duplicates: bool) -> Result<Vec<Row>>;

    async fn update(&self, model: &Model, filter: &Filter, changes: &[Change], output: Output) -> Result<Affected>;

    async fn delete(&self, model: &Model, filter: &Filter, output: Output) -> Result<Affected>;

    /// Inserts `create`, or applies `changes` to the record that has the same values for
    /// `model.keys[key_index]`. `changes` may be empty.
    async fn upsert(&self, model: &Model, key_index: usize, create: Row, changes: &[Change]) -> Result<Row>;
}

#[async_trait]
pub trait Store: Executor {
    fn backend(&self) -> &'static str;

    /// Creates missing tables, columns and indexes. Never drops or rewrites anything.
    /// Returns a line per change made.
    async fn push(&self, schema: &Schema) -> Result<Vec<String>>;

    async fn begin(&self) -> Result<Box<dyn Transaction>>;

    async fn close(&self) -> Result<()>;
}

/// Every method fails with `TransactionClosed` after `commit` or `rollback`.
#[async_trait]
pub trait Transaction: Executor {
    async fn commit(&self) -> Result<()>;

    async fn rollback(&self) -> Result<()>;
}

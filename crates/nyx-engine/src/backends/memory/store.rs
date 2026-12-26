use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use parking_lot::RwLock;

use super::file::read_file;
use super::state::{JsonFile, SharedState, State};
use super::table::Table;
use super::transaction::MemoryTransaction;
use crate::error::{DbError, Result};
use crate::query::{Change, Filter, Find};
use crate::record::Row;
use crate::schema::{Model, Schema};
use crate::store::{Affected, Executor, Output, Store, Transaction};

#[derive(Debug)]
pub struct MemoryStore {
    shared: Arc<SharedState>,
}

impl MemoryStore {
    pub fn new(schema: Arc<Schema>) -> Self {
        Self { shared: Arc::new(SharedState { state: RwLock::new(State::default()), schema, file: None }) }
    }

    pub async fn open(path: PathBuf, schema: Arc<Schema>) -> Result<Self> {
        let state = tokio::task::spawn_blocking({
            let path = path.clone();
            let schema = Arc::clone(&schema);

            move || read_file(&path, &schema)
        })
        .await
        .map_err(DbError::backend)??;

        let file = JsonFile { path, written_version: tokio::sync::Mutex::new(0) };

        Ok(Self { shared: Arc::new(SharedState { state: RwLock::new(state), schema, file: Some(file) }) })
    }

    async fn write<R>(&self, model: &Model, operation: impl FnOnce(&mut Table) -> Result<R>) -> Result<R> {
        let outcome = self.shared.write(model, operation)?;
        self.shared.flush().await?;

        Ok(outcome)
    }

    /// A snapshot, so the lock is not held while the query runs.
    fn table(&self, model: &Model) -> Arc<Table> {
        self.shared.state.read().table(model)
    }
}

#[async_trait]
impl Executor for MemoryStore {
    async fn find(&self, model: &Model, find: &Find) -> Result<Vec<Row>> {
        Ok(self.table(model).find(model, find))
    }

    async fn count(&self, model: &Model, filter: &Filter) -> Result<u64> {
        Ok(self.table(model).count(model, filter))
    }

    async fn insert(&self, model: &Model, rows: Vec<Row>, skip_duplicates: bool) -> Result<Vec<Row>> {
        self.write(model, |table| table.insert(model, rows, skip_duplicates)).await
    }

    async fn update(&self, model: &Model, filter: &Filter, changes: &[Change], output: Output) -> Result<Affected> {
        self.write(model, |table| table.update(model, filter, changes, output)).await
    }

    async fn delete(&self, model: &Model, filter: &Filter, output: Output) -> Result<Affected> {
        self.write(model, |table| table.delete(model, filter, output)).await
    }

    async fn upsert(&self, model: &Model, key_index: usize, create: Row, changes: &[Change]) -> Result<Row> {
        self.write(model, |table| table.upsert(model, key_index, create, changes)).await
    }
}

#[async_trait]
impl Store for MemoryStore {
    fn backend(&self) -> &'static str {
        if self.shared.file.is_some() { "json" } else { "memory" }
    }

    async fn push(&self, _schema: &Schema) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    async fn begin(&self) -> Result<Box<dyn Transaction>> {
        Ok(Box::new(MemoryTransaction::new(Arc::clone(&self.shared))))
    }

    async fn close(&self) -> Result<()> {
        self.shared.flush().await
    }
}

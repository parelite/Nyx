use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use parking_lot::Mutex;

use super::state::{SharedState, State};
use super::table::Table;
use crate::error::{DbError, Result};
use crate::query::{Change, Filter, Find};
use crate::record::Row;
use crate::schema::Model;
use crate::store::{Affected, Executor, Output, Transaction};

/// Works on copy-on-write snapshots of the tables it touches. Commit fails if another write
/// changed one of them in the meantime.
#[derive(Debug)]
pub struct MemoryTransaction {
    shared: Arc<SharedState>,
    pending: Mutex<Option<PendingTables>>,
}

/// Tables by model name.
#[derive(Debug, Default)]
struct PendingTables {
    /// Each table this transaction read or wrote. A snapshot keeps the version it started from.
    snapshots: HashMap<String, Arc<Table>>,
    written: HashSet<String>,
}

impl PendingTables {
    fn check_conflicts(&self, state: &State) -> Result<()> {
        for (name, snapshot) in &self.snapshots {
            let current_version = state.tables.get(name).map_or(0, |table| table.version);

            if current_version != snapshot.version {
                return Err(DbError::Conflict(format!("{name} was changed by another write during the transaction")));
            }
        }

        Ok(())
    }
}

impl MemoryTransaction {
    pub fn new(shared: Arc<SharedState>) -> Self {
        Self { shared, pending: Mutex::new(Some(PendingTables::default())) }
    }

    fn read<R>(&self, model: &Model, operation: impl FnOnce(&Table) -> R) -> Result<R> {
        let mut guard = self.pending.lock();
        let pending = guard.as_mut().ok_or(DbError::TransactionClosed)?;

        Ok(operation(self.snapshot(pending, model)))
    }

    fn write<R>(&self, model: &Model, operation: impl FnOnce(&mut Table) -> Result<R>) -> Result<R> {
        let mut guard = self.pending.lock();
        let pending = guard.as_mut().ok_or(DbError::TransactionClosed)?;
        pending.written.insert(model.name.clone());

        operation(Arc::make_mut(self.snapshot(pending, model)))
    }

    fn snapshot<'pending>(&self, pending: &'pending mut PendingTables, model: &Model) -> &'pending mut Arc<Table> {
        pending.snapshots.entry(model.name.clone()).or_insert_with(|| self.shared.state.read().table(model))
    }

    fn take_pending(&self) -> Result<PendingTables> {
        self.pending.lock().take().ok_or(DbError::TransactionClosed)
    }

    fn apply(&self, mut pending: PendingTables) -> Result<()> {
        let mut state = self.shared.state.write();
        pending.check_conflicts(&state)?;

        for name in pending.written {
            if let Some(mut table) = pending.snapshots.remove(&name) {
                Arc::make_mut(&mut table).version += 1;
                state.tables.insert(name, table);
            }
        }

        state.version += 1;
        Ok(())
    }
}

#[async_trait]
impl Executor for MemoryTransaction {
    async fn find(&self, model: &Model, find: &Find) -> Result<Vec<Row>> {
        self.read(model, |table| table.find(model, find))
    }

    async fn count(&self, model: &Model, filter: &Filter) -> Result<u64> {
        self.read(model, |table| table.count(model, filter))
    }

    async fn insert(&self, model: &Model, rows: Vec<Row>, skip_duplicates: bool) -> Result<Vec<Row>> {
        self.write(model, |table| table.insert(model, rows, skip_duplicates))
    }

    async fn update(&self, model: &Model, filter: &Filter, changes: &[Change], output: Output) -> Result<Affected> {
        self.write(model, |table| table.update(model, filter, changes, output))
    }

    async fn delete(&self, model: &Model, filter: &Filter, output: Output) -> Result<Affected> {
        self.write(model, |table| table.delete(model, filter, output))
    }

    async fn upsert(&self, model: &Model, key_index: usize, create: Row, changes: &[Change]) -> Result<Row> {
        self.write(model, |table| table.upsert(model, key_index, create, changes))
    }
}

#[async_trait]
impl Transaction for MemoryTransaction {
    async fn commit(&self) -> Result<()> {
        let pending = self.take_pending()?;

        if pending.written.is_empty() {
            return Ok(());
        }

        self.apply(pending)?;
        self.shared.flush().await
    }

    async fn rollback(&self) -> Result<()> {
        self.take_pending().map(drop)
    }
}

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::RwLock;
use serde_json::{Map, Value as Json};

use super::file::write_file;
use super::table::Table;
use crate::error::{DbError, Result};
use crate::schema::{Model, Schema};

#[derive(Debug, Clone, Default)]
pub struct State {
    /// By model name.
    pub tables: HashMap<String, Arc<Table>>,
    /// Tables in the file that no registered model uses, written back untouched.
    pub foreign_tables: Map<String, Json>,
    pub version: u64,
}

impl State {
    pub fn table(&self, model: &Model) -> Arc<Table> {
        self.tables.get(&model.name).cloned().unwrap_or_else(|| Arc::new(Table::new(model)))
    }
}

#[derive(Debug)]
pub struct JsonFile {
    pub path: PathBuf,
    /// Held while writing, with the state version that is on disk.
    pub written_version: tokio::sync::Mutex<u64>,
}

#[derive(Debug)]
pub struct SharedState {
    pub state: RwLock<State>,
    pub schema: Arc<Schema>,
    pub file: Option<JsonFile>,
}

impl SharedState {
    pub fn write<R>(&self, model: &Model, operation: impl FnOnce(&mut Table) -> Result<R>) -> Result<R> {
        let mut state = self.state.write();

        // Taken out of the map so `make_mut` only copies when a transaction holds a snapshot.
        let mut shared_table = state.tables.remove(&model.name).unwrap_or_else(|| Arc::new(Table::new(model)));
        let table = Arc::make_mut(&mut shared_table);
        let outcome = operation(table);

        if outcome.is_ok() {
            table.version += 1;
            state.version += 1;
        }

        state.tables.insert(model.name.clone(), shared_table);
        outcome
    }

    /// Writes the latest state if it is newer than the file. Concurrent callers coalesce: the
    /// one holding the lock writes everything the others committed.
    pub async fn flush(&self) -> Result<()> {
        let Some(file) = &self.file else { return Ok(()) };

        let mut written_version = file.written_version.lock().await;
        let state = self.state.read().clone();
        let version = state.version;

        if version <= *written_version {
            return Ok(());
        }

        let schema = Arc::clone(&self.schema);
        let path = file.path.clone();
        tokio::task::spawn_blocking(move || write_file(&path, &schema, state)).await.map_err(DbError::backend)??;

        *written_version = version;
        Ok(())
    }
}

use std::fmt::{self, Debug, Formatter};
use std::sync::Arc;

use crate::backends;
use crate::error::Result;
use crate::request;
use crate::schema::Schema;
use crate::store::{Store, Transaction};

/// A connected database and the models registered with it.
#[derive(Clone)]
pub struct Database {
    store: Arc<dyn Store>,
    schema: Arc<Schema>,
}

impl Debug for Database {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Database").field("backend", &self.backend()).finish_non_exhaustive()
    }
}

impl Database {
    pub async fn connect(url: &str, schema: Schema) -> Result<Self> {
        let schema = Arc::new(schema);
        let store = backends::connect(url, &schema).await?;

        Ok(Self { store, schema })
    }

    pub fn backend(&self) -> &'static str {
        self.store.backend()
    }

    /// Runs one JSON request and returns its JSON result.
    pub async fn run(&self, request: &[u8]) -> Result<Vec<u8>> {
        request::run(&*self.store, &self.schema, request).await
    }

    pub async fn push(&self) -> Result<Vec<String>> {
        self.store.push(&self.schema).await
    }

    pub async fn begin(&self) -> Result<Session> {
        let transaction = Arc::from(self.store.begin().await?);

        Ok(Session { transaction, schema: Arc::clone(&self.schema) })
    }

    pub async fn close(&self) -> Result<()> {
        self.store.close().await
    }
}

/// An open transaction. Dropping it without `commit` rolls it back.
#[derive(Clone)]
pub struct Session {
    transaction: Arc<dyn Transaction>,
    schema: Arc<Schema>,
}

impl Debug for Session {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Session").finish_non_exhaustive()
    }
}

impl Session {
    pub async fn run(&self, request: &[u8]) -> Result<Vec<u8>> {
        request::run(&*self.transaction, &self.schema, request).await
    }

    pub async fn commit(&self) -> Result<()> {
        self.transaction.commit().await
    }

    pub async fn rollback(&self) -> Result<()> {
        self.transaction.rollback().await
    }
}

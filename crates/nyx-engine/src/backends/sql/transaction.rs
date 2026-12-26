use std::fmt::{self, Debug, Formatter};

use async_trait::async_trait;
use tokio::sync::Mutex;

use super::driver::{Connection, Driver};
use super::{operations, statement};
use crate::error::{DbError, Result};
use crate::query::{Change, Filter, Find};
use crate::record::Row;
use crate::schema::Model;
use crate::store::{Affected, Executor, Output, Transaction};

pub struct SqlTransaction<D: Driver> {
    open: Mutex<Option<OpenTransaction<D>>>,
}

struct OpenTransaction<D: Driver> {
    transaction: sqlx::Transaction<'static, D::Db>,
    has_savepoint: bool,
}

impl<D: Driver> OpenTransaction<D> {
    /// Releases the previous request's savepoint in the same round trip that sets a new one.
    async fn renew_savepoint(&mut self) -> Result<&mut Connection<D>> {
        let sql = if self.has_savepoint {
            "RELEASE SAVEPOINT nyx_request; SAVEPOINT nyx_request"
        } else {
            "SAVEPOINT nyx_request"
        };

        D::execute_raw(&mut *self.transaction, sql).await?;
        self.has_savepoint = true;

        Ok(&mut *self.transaction)
    }
}

impl<D: Driver> Debug for SqlTransaction<D> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("SqlTransaction").field("backend", &D::NAME).finish_non_exhaustive()
    }
}

impl<D: Driver> SqlTransaction<D> {
    pub fn new(transaction: sqlx::Transaction<'static, D::Db>) -> Self {
        Self { open: Mutex::new(Some(OpenTransaction { transaction, has_savepoint: false })) }
    }

    async fn take_transaction(&self) -> Result<sqlx::Transaction<'static, D::Db>> {
        let open = self.open.lock().await.take().ok_or(DbError::TransactionClosed)?;

        Ok(open.transaction)
    }
}

/// Each request inside a transaction runs under a savepoint, so a failed one undoes only its
/// own writes and the transaction stays usable. Without it a failed statement aborts the whole
/// Postgres transaction, and a `create_many` split into several statements could leave its
/// first rows behind. A macro, because the request borrows the connection across an await.
macro_rules! under_savepoint {
    ($transaction:ident, $connection:ident => $request:expr) => {{
        let mut guard = $transaction.open.lock().await;
        let open = guard.as_mut().ok_or(DbError::TransactionClosed)?;
        let $connection = open.renew_savepoint().await?;
        let outcome = $request.await;

        if outcome.is_err() {
            // The request's own error is the one worth reporting; if this fails as well, the
            // connection is gone and the next request says so.
            let _ = D::execute_raw($connection, "ROLLBACK TO SAVEPOINT nyx_request").await;
        }

        outcome
    }};
}

#[async_trait]
impl<D: Driver> Executor for SqlTransaction<D> {
    async fn find(&self, model: &Model, find: &Find) -> Result<Vec<Row>> {
        let statement = statement::select(D::DIALECT, model, find);

        under_savepoint!(self, connection => D::fetch(connection, &statement, model))
    }

    async fn count(&self, model: &Model, filter: &Filter) -> Result<u64> {
        let statement = statement::count(D::DIALECT, model, filter);

        under_savepoint!(self, connection => D::fetch_count(connection, &statement))
    }

    async fn insert(&self, model: &Model, rows: Vec<Row>, skip_duplicates: bool) -> Result<Vec<Row>> {
        under_savepoint!(self, connection => operations::insert::<D>(connection, model, &rows, skip_duplicates))
    }

    async fn update(&self, model: &Model, filter: &Filter, changes: &[Change], output: Output) -> Result<Affected> {
        under_savepoint!(self, connection => operations::update::<D>(connection, model, filter, changes, output))
    }

    async fn delete(&self, model: &Model, filter: &Filter, output: Output) -> Result<Affected> {
        under_savepoint!(self, connection => operations::delete::<D>(connection, model, filter, output))
    }

    async fn upsert(&self, model: &Model, key_index: usize, create: Row, changes: &[Change]) -> Result<Row> {
        under_savepoint!(self, connection => operations::upsert::<D>(connection, model, key_index, &create, changes))
    }
}

#[async_trait]
impl<D: Driver> Transaction for SqlTransaction<D> {
    async fn commit(&self) -> Result<()> {
        Ok(self.take_transaction().await?.commit().await?)
    }

    async fn rollback(&self) -> Result<()> {
        Ok(self.take_transaction().await?.rollback().await?)
    }
}

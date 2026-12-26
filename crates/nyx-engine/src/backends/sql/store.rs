use std::fmt::{self, Debug, Formatter};

use async_trait::async_trait;
use sqlx::pool::PoolConnection;

use super::driver::Driver;
use super::transaction::SqlTransaction;
use super::{operations, push, statement};
use crate::error::Result;
use crate::query::{Change, Filter, Find};
use crate::record::Row;
use crate::schema::{Model, Schema};
use crate::store::{Affected, Executor, Output, Store, Transaction};

pub struct SqlStore<D: Driver> {
    pool: sqlx::Pool<D::Db>,
}

impl<D: Driver> Debug for SqlStore<D> {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("SqlStore").field("backend", &D::NAME).finish_non_exhaustive()
    }
}

impl<D: Driver> SqlStore<D> {
    pub fn new(pool: sqlx::Pool<D::Db>) -> Self {
        Self { pool }
    }

    async fn acquire(&self) -> Result<PoolConnection<D::Db>> {
        Ok(self.pool.acquire().await?)
    }
}

#[async_trait]
impl<D: Driver> Executor for SqlStore<D> {
    async fn find(&self, model: &Model, find: &Find) -> Result<Vec<Row>> {
        let statement = statement::select(D::DIALECT, model, find);

        D::fetch(&mut *self.acquire().await?, &statement, model).await
    }

    async fn count(&self, model: &Model, filter: &Filter) -> Result<u64> {
        let statement = statement::count(D::DIALECT, model, filter);

        D::fetch_count(&mut *self.acquire().await?, &statement).await
    }

    async fn insert(&self, model: &Model, rows: Vec<Row>, skip_duplicates: bool) -> Result<Vec<Row>> {
        if rows.len() == 1 {
            return operations::insert::<D>(&mut *self.acquire().await?, model, &rows, skip_duplicates).await;
        }

        // Several rows may take several statements, so a failure must undo the earlier ones.
        let mut transaction = D::begin(&self.pool).await?;
        let inserted = operations::insert::<D>(&mut *transaction, model, &rows, skip_duplicates).await?;
        transaction.commit().await?;

        Ok(inserted)
    }

    async fn update(&self, model: &Model, filter: &Filter, changes: &[Change], output: Output) -> Result<Affected> {
        operations::update::<D>(&mut *self.acquire().await?, model, filter, changes, output).await
    }

    async fn delete(&self, model: &Model, filter: &Filter, output: Output) -> Result<Affected> {
        operations::delete::<D>(&mut *self.acquire().await?, model, filter, output).await
    }

    async fn upsert(&self, model: &Model, key_index: usize, create: Row, changes: &[Change]) -> Result<Row> {
        operations::upsert::<D>(&mut *self.acquire().await?, model, key_index, &create, changes).await
    }
}

#[async_trait]
impl<D: Driver> Store for SqlStore<D> {
    fn backend(&self) -> &'static str {
        D::NAME
    }

    async fn push(&self, schema: &Schema) -> Result<Vec<String>> {
        let mut transaction = D::begin(&self.pool).await?;
        let changes = push::push::<D>(&mut *transaction, schema).await?;
        transaction.commit().await?;

        Ok(changes)
    }

    async fn begin(&self) -> Result<Box<dyn Transaction>> {
        Ok(Box::new(SqlTransaction::<D>::new(D::begin(&self.pool).await?)))
    }

    async fn close(&self) -> Result<()> {
        self.pool.close().await;
        Ok(())
    }
}

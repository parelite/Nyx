use std::sync::Arc;

use async_trait::async_trait;
use rustls::crypto::ring;
use rustls::{ClientConfig, RootCertStore};
use scylla::client::caching_session::CachingSession;
use scylla::client::session_builder::SessionBuilder;

use super::plan::Plan;
use super::push::check_schema;
use super::url::ScyllaUrl;
use super::values::{cut_changes, cut_filter, cut_row};
use crate::error::{DbError, Result};
use crate::query::{Change, Filter, Find, paginate};
use crate::record::Row;
use crate::schema::{Model, Schema, quote};
use crate::store::{Affected, Executor, Output, Store, Transaction};

#[derive(Debug)]
pub struct ScyllaStore {
    pub(super) session: CachingSession,
    pub(super) keyspace: String,
    pub(super) replication_factor: u32,
}

impl ScyllaStore {
    pub async fn connect(url: &str, schema: &Schema) -> Result<Self> {
        check_schema(schema)?;

        let url = ScyllaUrl::parse(url)?;
        let mut builder = SessionBuilder::new().known_nodes(&url.hosts);

        if let Some(credentials) = &url.credentials {
            builder = builder.user(&credentials.user, &credentials.password);
        }

        if url.uses_tls {
            builder = builder.tls_context(Some(Arc::new(tls_config()?)));
        }

        let session = builder.build().await.map_err(DbError::connect)?;

        Ok(Self {
            session: CachingSession::from(session, 512),
            keyspace: url.keyspace,
            replication_factor: url.replication_factor,
        })
    }

    pub(super) fn table(&self, model: &Model) -> String {
        format!("{}.{}", quote(&self.keyspace), quote(&model.table))
    }
}

fn tls_config() -> Result<ClientConfig> {
    let roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };

    Ok(ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(DbError::connect)?
        .with_root_certificates(roots)
        .with_no_client_auth())
}

#[async_trait]
impl Executor for ScyllaStore {
    async fn find(&self, model: &Model, find: &Find) -> Result<Vec<Row>> {
        let filter = cut_filter(model, &find.filter);
        let arrives_sorted = find.order.is_empty() && Plan::new(model, &filter).is_single_partition;

        let limit =
            find.take.filter(|_| arrives_sorted).and_then(|take| usize::try_from(take.saturating_add(find.skip)).ok());
        let rows = self.scan(model, &filter, limit).await?;

        Ok(paginate(model, find, rows))
    }

    async fn count(&self, model: &Model, filter: &Filter) -> Result<u64> {
        self.count_rows(model, &cut_filter(model, filter)).await
    }

    /// Without `skip_duplicates`, keys are checked up front so a batch with a duplicate writes
    /// nothing; a key created concurrently after the check still fails that one row.
    async fn insert(&self, model: &Model, rows: Vec<Row>, skip_duplicates: bool) -> Result<Vec<Row>> {
        let rows: Vec<Row> = rows.into_iter().map(|row| cut_row(model, row)).collect();

        if !skip_duplicates && rows.len() > 1 {
            self.check_keys_are_free(model, &rows).await?;
        }

        let mut inserted = Vec::with_capacity(rows.len());

        for row in rows {
            if self.insert_if_absent(model, &row).await? {
                inserted.push(row);
            } else if !skip_duplicates {
                return Err(key_violation(model));
            }
        }

        Ok(inserted)
    }

    async fn update(&self, model: &Model, filter: &Filter, changes: &[Change], output: Output) -> Result<Affected> {
        let changes = cut_changes(model, changes);
        let mut affected = Affected::default();

        for row in self.scan(model, &cut_filter(model, filter), None).await? {
            if let Some(changed) = self.update_row(model, row, &changes).await? {
                affected.add(changed, output);
            }
        }

        Ok(affected)
    }

    async fn delete(&self, model: &Model, filter: &Filter, output: Output) -> Result<Affected> {
        let mut affected = Affected::default();

        for row in self.scan(model, &cut_filter(model, filter), None).await? {
            if self.delete_row(model, &row).await? {
                affected.add(row, output);
            }
        }

        Ok(affected)
    }

    async fn upsert(&self, model: &Model, _key_index: usize, create: Row, changes: &[Change]) -> Result<Row> {
        self.upsert_row(model, cut_row(model, create), &cut_changes(model, changes)).await
    }
}

pub(super) fn key_violation(model: &Model) -> DbError {
    DbError::UniqueViolation { model: model.name.clone(), fields: model.field_names(model.primary_key()) }
}

#[async_trait]
impl Store for ScyllaStore {
    fn backend(&self) -> &'static str {
        "scylla"
    }

    async fn push(&self, schema: &Schema) -> Result<Vec<String>> {
        self.push_schema(schema).await
    }

    async fn begin(&self) -> Result<Box<dyn Transaction>> {
        Err(DbError::Unsupported("a transaction over several statements".into()))
    }

    async fn close(&self) -> Result<()> {
        Ok(())
    }
}

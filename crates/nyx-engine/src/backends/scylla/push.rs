use super::store::ScyllaStore;
use super::values::column_type;
use crate::error::{DbError, Result};
use crate::schema::{Model, Schema, quote};

/// Refuses what Scylla cannot enforce.
pub fn check_schema(schema: &Schema) -> Result<()> {
    for model in &schema.models {
        if model.keys.len() > 1 {
            return Err(DbError::schema(format!(
                "{}: Scylla only enforces uniqueness on the primary key; make the unique fields the primary key or drop the constraint",
                model.name
            )));
        }

        if let Some(auto) = model.auto_field() {
            return Err(DbError::schema(format!(
                "{}.{}: Scylla cannot generate sequential ids; use a UUID or another id of your own as the key",
                model.name, model.fields[auto].name
            )));
        }

        if let Some(index) = model.indexes.iter().find(|index| index.len() > 1) {
            return Err(DbError::schema(format!(
                "{}: Scylla indexes cover one column, not ({})",
                model.name,
                model.field_names(index).join(", ")
            )));
        }
    }

    Ok(())
}

impl ScyllaStore {
    pub(super) async fn push_schema(&self, schema: &Schema) -> Result<Vec<String>> {
        let mut changes = Vec::new();

        if !self.keyspace_exists().await? {
            self.create_keyspace().await?;
            changes.push(format!("created keyspace {}", self.keyspace));
        }

        for model in &schema.models {
            self.push_table(model, &mut changes).await?;
            self.push_indexes(model, &mut changes).await?;
        }

        Ok(changes)
    }

    async fn keyspace_exists(&self) -> Result<bool> {
        let cql = "SELECT keyspace_name FROM system_schema.keyspaces WHERE keyspace_name = ?";
        let rows = self
            .session
            .execute_unpaged(cql, (self.keyspace.as_str(),))
            .await
            .map_err(DbError::backend)?
            .into_rows_result()
            .map_err(DbError::backend)?;

        Ok(rows.rows_num() > 0)
    }

    async fn create_keyspace(&self) -> Result<()> {
        let cql = format!(
            "CREATE KEYSPACE IF NOT EXISTS {} WITH replication = {{'class': 'NetworkTopologyStrategy', 'replication_factor': {}}}",
            quote(&self.keyspace),
            self.replication_factor
        );

        // Scylla 6 puts new keyspaces on tablets, which refuse the lightweight transactions
        // every write here relies on. Cassandra and older Scylla do not know the option.
        if self.define(format!("{cql} AND tablets = {{'enabled': false}}")).await.is_ok() {
            return Ok(());
        }

        self.define(cql).await
    }

    async fn push_table(&self, model: &Model, changes: &mut Vec<String>) -> Result<()> {
        let cql = "SELECT column_name FROM system_schema.columns WHERE keyspace_name = ? AND table_name = ?";
        let existing_columns = self.fetch_names(cql, &model.table).await?;

        if existing_columns.is_empty() {
            self.define(create_table(&self.table(model), model)).await?;
            changes.push(format!("created table {}", model.table));

            return Ok(());
        }

        for (field_index, field) in model.fields.iter().enumerate() {
            if existing_columns.contains(&field.column) {
                continue;
            }

            model.check_new_field(field_index)?;

            let column = format!("{} {}", quote(&field.column), column_type(field.kind));
            self.define(format!("ALTER TABLE {} ADD {column}", self.table(model))).await?;
            changes.push(format!("added column {}.{}", model.table, field.column));
        }

        Ok(())
    }

    async fn push_indexes(&self, model: &Model, changes: &mut Vec<String>) -> Result<()> {
        let cql = "SELECT index_name FROM system_schema.indexes WHERE keyspace_name = ? AND table_name = ?";
        let existing_indexes = self.fetch_names(cql, &model.table).await?;

        for index in &model.indexes {
            let name = model.index_name(index, "idx");

            if existing_indexes.contains(&name) {
                continue;
            }

            let columns = model.quoted_columns(index);
            let cql = format!("CREATE INDEX IF NOT EXISTS {} ON {} ({columns})", quote(&name), self.table(model));
            self.define(cql).await?;
            changes.push(format!("created index {name}"));
        }

        Ok(())
    }

    async fn fetch_names(&self, cql: &'static str, table: &str) -> Result<Vec<String>> {
        let rows = self
            .session
            .execute_unpaged(cql, (self.keyspace.as_str(), table))
            .await
            .map_err(DbError::backend)?
            .into_rows_result()
            .map_err(DbError::backend)?;

        rows.rows::<(String,)>()
            .map_err(DbError::backend)?
            .map(|row| row.map(|(name,)| name).map_err(DbError::backend))
            .collect()
    }

    async fn define(&self, cql: String) -> Result<()> {
        self.session.get_session().query_unpaged(cql, ()).await.map_err(DbError::backend)?;
        Ok(())
    }
}

fn create_table(table: &str, model: &Model) -> String {
    let columns: Vec<String> =
        model.fields.iter().map(|field| format!("{} {}", quote(&field.column), column_type(field.kind))).collect();
    let partition_key = model.quoted_columns(&model.partition);
    let clustering_columns = &model.primary_key()[model.partition.len()..];

    let primary_key = if clustering_columns.is_empty() {
        format!("({partition_key})")
    } else {
        format!("({partition_key}), {}", model.quoted_columns(clustering_columns))
    };

    format!("CREATE TABLE IF NOT EXISTS {table} ({}, PRIMARY KEY ({primary_key}))", columns.join(", "))
}

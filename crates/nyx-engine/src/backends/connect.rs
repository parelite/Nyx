use std::path::PathBuf;
use std::sync::Arc;

use super::memory::MemoryStore;
use super::scylla::ScyllaStore;
use super::sql;
use crate::error::{DbError, Result};
use crate::schema::Schema;
use crate::store::Store;

pub async fn connect(url: &str, schema: &Arc<Schema>) -> Result<Arc<dyn Store>> {
    let (backend, location) = url
        .split_once(':')
        .ok_or_else(|| DbError::connect("the URL needs a scheme such as sqlite:// or postgres://"))?;

    Ok(match backend.to_ascii_lowercase().as_str() {
        "memory" => Arc::new(MemoryStore::new(Arc::clone(schema))),
        "json" => {
            let path = location.strip_prefix("//").unwrap_or(location);

            if path.is_empty() {
                return Err(DbError::connect("json:// needs a file path"));
            }

            Arc::new(MemoryStore::open(PathBuf::from(path), Arc::clone(schema)).await?)
        }
        "sqlite" => Arc::new(sql::sqlite::connect(url).await?),
        "postgres" | "postgresql" => Arc::new(sql::postgres::connect(url).await?),
        "scylla" | "cassandra" => Arc::new(ScyllaStore::connect(url, schema).await?),
        other => return Err(DbError::connect(format!("unsupported database scheme {other:?}"))),
    })
}

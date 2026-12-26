//! Models arrive as a JSON [`Schema`] and queries as JSON requests. Where a backend lacks something,
//! the engine emulates it with the same meaning or refuses with [`DbError::Unsupported`].

mod backends;
mod database;
mod error;
mod query;
mod record;
mod request;
mod schema;
mod store;

pub use database::{Database, Session};
pub use error::{DbError, Result};
pub use schema::Schema;

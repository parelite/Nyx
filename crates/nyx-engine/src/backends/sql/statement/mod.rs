//! SQL text and its parameters, in either dialect.

mod builder;
mod definitions;
mod patterns;
mod queries;

pub use builder::{Dialect, Statement};
pub use definitions::{add_column, create_index, create_table};
pub use queries::{count, delete, insert, select, update, upsert};

//! `scylla://` and `cassandra://`.
//!
//! CQL can only filter by partition key, clustering prefix or a secondary index, so the store
//! sends those conditions to the server and evaluates the full filter on the rows it gets
//! back. A filter with none of them scans the table. Writes are lightweight transactions:
//! `create` fails on an existing key and arithmetic updates compare-and-set, as on the other
//! backends. What Scylla has no equivalent for is refused.

mod plan;
mod push;
mod reads;
mod store;
mod url;
mod values;
mod writes;

pub use store::ScyllaStore;

//! `memory://` and `json://path`: every table lives in memory, and the JSON backend writes
//! the whole file after each committed change.

mod file;
mod state;
mod store;
mod table;
mod transaction;

pub use store::MemoryStore;

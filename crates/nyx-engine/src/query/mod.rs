mod change;
mod evaluate;
mod filter;
mod find;
pub mod letter_case;

pub use change::{Arithmetic, Change};
pub use evaluate::{apply, compare_rows, matches, paginate};
pub use filter::{Comparison, Filter, TextMatch};
pub use find::{Direction, Find};

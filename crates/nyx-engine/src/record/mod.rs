mod codec;
mod key;
mod timestamp;
mod value;

pub use codec::{decode, encode};
pub use key::KeyPart;
pub use timestamp::{format_timestamp, parse_timestamp};
pub use value::{Value, check_text};

/// One record, with its values in the model's field order.
pub type Row = Vec<Value>;

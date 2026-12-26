use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::{Row, Value};

/// One field of a primary or unique key, usable in a map. Key fields are never floats or JSON.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KeyPart {
    Int(i64),
    Bool(bool),
    Text(String),
    Bytes(Vec<u8>),
    Timestamp(DateTime<Utc>),
    Uuid(Uuid),
}

impl KeyPart {
    /// `None` for nulls: like SQL, a unique constraint ignores rows with a null key column.
    pub fn from_value(value: &Value) -> Option<Self> {
        Some(match value {
            Value::Int(number) => Self::Int(*number),
            Value::Bool(flag) => Self::Bool(*flag),
            Value::Text(text) => Self::Text(text.clone()),
            Value::Bytes(bytes) => Self::Bytes(bytes.clone()),
            Value::Timestamp(timestamp) => Self::Timestamp(*timestamp),
            Value::Uuid(uuid) => Self::Uuid(*uuid),
            Value::Null | Value::Float(_) | Value::Json(_) => return None,
        })
    }

    pub fn from_row(row: &Row, field_indexes: &[usize]) -> Option<Vec<Self>> {
        field_indexes.iter().map(|&field_index| Self::from_value(&row[field_index])).collect()
    }
}

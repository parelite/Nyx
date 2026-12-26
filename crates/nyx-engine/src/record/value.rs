use std::cmp::Ordering;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, Utc};
use serde_json::Value as Json;
use uuid::Uuid;

use super::{format_timestamp, parse_timestamp};
use crate::error::{DbError, Result};
use crate::schema::{Field, Kind};

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Int(i64),
    Float(f64),
    Bool(bool),
    Text(String),
    Bytes(Vec<u8>),
    Json(Json),
    Timestamp(DateTime<Utc>),
    Uuid(Uuid),
}

impl Value {
    /// Decodes a value the way msgspec encodes it: bytes as base64, datetimes as RFC 3339.
    pub fn from_json(field: &Field, json: &Json) -> Result<Self> {
        if json.is_null() && (field.nullable || field.auto) {
            return Ok(Self::Null);
        }

        if json.is_null() {
            return Err(DbError::query(format!("{} cannot be None", field.name)));
        }

        let mismatch = || DbError::query(format!("{} expects {}, got {json}", field.name, field.kind.name()));

        Ok(match (field.kind, json) {
            (Kind::Int, Json::Number(number)) => Self::Int(number.as_i64().ok_or_else(|| {
                DbError::query(format!(
                    "{} must be a whole number between -2**63 and 2**63-1, got {number}",
                    field.name
                ))
            })?),
            // SQLite stores -0.0 as 0, so no backend keeps the sign; adding 0.0 clears it.
            (Kind::Float, Json::Number(number)) => Self::Float(number.as_f64().ok_or_else(mismatch)? + 0.0),
            (Kind::Bool, Json::Bool(flag)) => Self::Bool(*flag),
            (Kind::Text, Json::String(text)) => Self::Text(check_text(field, text)?.to_owned()),
            (Kind::Bytes, Json::String(text)) => Self::Bytes(STANDARD.decode(text).map_err(|_| mismatch())?),
            (Kind::Json, document) => {
                check_json(field, document)?;
                Self::Json(document.clone())
            }
            (Kind::Timestamp, Json::String(text)) => Self::Timestamp(parse_timestamp(text).ok_or_else(mismatch)?),
            (Kind::Uuid, Json::String(text)) => Self::Uuid(Uuid::parse_str(text).map_err(|_| mismatch())?),
            _ => return Err(mismatch()),
        })
    }

    pub fn to_json(&self) -> Json {
        match self {
            Self::Null => Json::Null,
            Self::Int(number) => Json::from(*number),
            Self::Float(number) => Json::from(*number),
            Self::Bool(flag) => Json::Bool(*flag),
            Self::Text(text) => Json::String(text.clone()),
            Self::Bytes(bytes) => Json::String(STANDARD.encode(bytes)),
            Self::Json(document) => document.clone(),
            Self::Timestamp(timestamp) => Json::String(format_timestamp(timestamp)),
            Self::Uuid(uuid) => Json::String(uuid.to_string()),
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    /// Ordering between two non-null values of the same kind. Text compares by code point.
    #[expect(clippy::cast_precision_loss, reason = "SQL compares mixed int and float operands as floats too")]
    pub fn compare(&self, other: &Self) -> Option<Ordering> {
        match (self, other) {
            (Self::Int(left), Self::Int(right)) => Some(left.cmp(right)),
            (Self::Float(left), Self::Float(right)) => left.partial_cmp(right),
            (Self::Int(left), Self::Float(right)) => (*left as f64).partial_cmp(right),
            (Self::Float(left), Self::Int(right)) => left.partial_cmp(&(*right as f64)),
            (Self::Bool(left), Self::Bool(right)) => Some(left.cmp(right)),
            (Self::Text(left), Self::Text(right)) => Some(left.cmp(right)),
            (Self::Bytes(left), Self::Bytes(right)) => Some(left.cmp(right)),
            (Self::Timestamp(left), Self::Timestamp(right)) => Some(left.cmp(right)),
            (Self::Uuid(left), Self::Uuid(right)) => Some(left.cmp(right)),
            (Self::Json(left), Self::Json(right)) => (left == right).then_some(Ordering::Equal),
            _ => None,
        }
    }

    /// Total order used for sorting: nulls sort after every value, as Postgres does.
    pub fn compare_for_sort(&self, other: &Self) -> Ordering {
        match (self.is_null(), other.is_null()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => self.compare(other).unwrap_or(Ordering::Equal),
        }
    }
}

/// Postgres cannot store U+0000 in `text` or `jsonb`, so no backend accepts it.
pub fn check_text<'text>(field: &Field, text: &'text str) -> Result<&'text str> {
    if text.contains('\0') {
        return Err(DbError::query(format!("{}: text cannot contain the NUL character (\\u0000)", field.name)));
    }

    Ok(text)
}

fn check_json(field: &Field, json: &Json) -> Result<()> {
    match json {
        Json::String(text) => check_text(field, text).map(drop),
        Json::Array(entries) => entries.iter().try_for_each(|entry| check_json(field, entry)),
        Json::Object(entries) => entries.iter().try_for_each(|(name, entry)| {
            check_text(field, name)?;
            check_json(field, entry)
        }),
        Json::Null | Json::Bool(_) | Json::Number(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn field(kind: Kind, nullable: bool) -> Field {
        Field { name: "f".into(), column: "f".into(), kind, nullable, auto: false, default: None }
    }

    #[test]
    fn round_trips_msgspec_encodings() {
        let timestamp = field(Kind::Timestamp, false);
        let parse = |text: &str| Value::from_json(&timestamp, &json!(text)).unwrap();

        assert_eq!(parse("2026-01-02T03:04:05.5+02:00").to_json(), json!("2026-01-02T01:04:05.500000Z"));
        assert_eq!(parse("2026-01-02T03:04:05").to_json(), json!("2026-01-02T03:04:05.000000Z"));
        assert_eq!(
            parse("2026-01-02T03:04:05.123456789Z"),
            parse("2026-01-02T03:04:05.123456Z"),
            "truncated to microseconds, never rounded up"
        );
        assert_eq!(parse("0001-01-01T00:00:00.9999999Z").to_json(), json!("0001-01-01T00:00:00.999999Z"));

        let bytes = Value::from_json(&field(Kind::Bytes, false), &json!("aGk=")).unwrap();
        assert_eq!(bytes, Value::Bytes(b"hi".to_vec()));
        let zero = Value::from_json(&field(Kind::Float, false), &json!(-0.0)).unwrap();
        assert!(matches!(zero, Value::Float(number) if number.is_sign_positive()));
    }

    #[test]
    fn rejects_nul_in_text_and_json() {
        assert!(Value::from_json(&field(Kind::Text, false), &json!("a\u{0}b")).is_err());
        assert!(Value::from_json(&field(Kind::Json, false), &json!({"k": ["\u{0}"]})).is_err());
        assert!(Value::from_json(&field(Kind::Json, false), &json!({"\u{0}": 1})).is_err());
        assert!(Value::from_json(&field(Kind::Bytes, false), &json!("AA==")).is_ok(), "bytes may hold zeros");
    }

    #[test]
    fn rejects_out_of_range_and_null() {
        let int = field(Kind::Int, false);
        assert!(Value::from_json(&int, &json!(u64::MAX)).is_err());
        assert!(Value::from_json(&int, &Json::Null).is_err());
        assert!(Value::from_json(&int, &json!(1.5)).is_err());
        assert_eq!(Value::from_json(&field(Kind::Int, true), &Json::Null).unwrap(), Value::Null);
    }
}

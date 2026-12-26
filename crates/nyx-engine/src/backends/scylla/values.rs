//! Converting values to and from CQL, and cutting timestamps to the milliseconds CQL stores.

use std::borrow::Cow;

use chrono::DateTime;
use scylla::value::{CqlTimestamp, CqlValue};

use crate::error::{DbError, Result};
use crate::query::{Change, Filter};
use crate::record::{Row, Value};
use crate::schema::{Field, Kind, Model};

pub fn column_type(kind: Kind) -> &'static str {
    match kind {
        Kind::Int => "bigint",
        Kind::Float => "double",
        Kind::Bool => "boolean",
        Kind::Text | Kind::Json => "text",
        Kind::Bytes => "blob",
        Kind::Timestamp => "timestamp",
        Kind::Uuid => "uuid",
    }
}

pub fn to_cql(value: &Value) -> Option<CqlValue> {
    Some(match value {
        Value::Null => return None,
        Value::Int(number) => CqlValue::BigInt(*number),
        Value::Float(number) => CqlValue::Double(*number),
        Value::Bool(flag) => CqlValue::Boolean(*flag),
        Value::Text(text) => CqlValue::Text(text.clone()),
        Value::Bytes(bytes) => CqlValue::Blob(bytes.clone()),
        Value::Json(document) => CqlValue::Text(document.to_string()),
        Value::Timestamp(timestamp) => CqlValue::Timestamp(CqlTimestamp(timestamp.timestamp_millis())),
        Value::Uuid(uuid) => CqlValue::Uuid(*uuid),
    })
}

pub fn from_cql(model: &Model, field_index: usize, cell: Option<CqlValue>) -> Result<Value> {
    let field = &model.fields[field_index];

    if let Some(cell) = cell {
        return decode_cell(field, cell).ok_or_else(|| {
            DbError::backend(format!("{}.{} holds a value that does not match the model", model.name, field.name))
        });
    }

    if field.nullable {
        return Ok(Value::Null);
    }

    // Columns added by push() are null on older rows; those read as the field's default.
    model.defaults[field_index].clone().ok_or_else(|| {
        DbError::backend(format!("{}.{} is null in the database but required by the model", model.name, field.name))
    })
}

fn decode_cell(field: &Field, cell: CqlValue) -> Option<Value> {
    Some(match (field.kind, cell) {
        (Kind::Int, CqlValue::BigInt(number)) => Value::Int(number),
        (Kind::Int, CqlValue::Int(number)) => Value::Int(number.into()),
        (Kind::Int, CqlValue::SmallInt(number)) => Value::Int(number.into()),
        (Kind::Int, CqlValue::TinyInt(number)) => Value::Int(number.into()),
        (Kind::Float, CqlValue::Double(number)) => Value::Float(number),
        (Kind::Float, CqlValue::Float(number)) => Value::Float(number.into()),
        (Kind::Bool, CqlValue::Boolean(flag)) => Value::Bool(flag),
        (Kind::Text, CqlValue::Text(text) | CqlValue::Ascii(text)) => Value::Text(text),
        (Kind::Bytes, CqlValue::Blob(bytes)) => Value::Bytes(bytes),
        (Kind::Json, CqlValue::Text(text)) => Value::Json(serde_json::from_str(&text).ok()?),
        (Kind::Timestamp, CqlValue::Timestamp(CqlTimestamp(milliseconds))) => {
            Value::Timestamp(DateTime::from_timestamp_millis(milliseconds)?)
        }
        (Kind::Uuid, CqlValue::Uuid(uuid)) => Value::Uuid(uuid),
        (Kind::Uuid, CqlValue::Timeuuid(uuid)) => Value::Uuid(*uuid.as_ref()),
        _ => return None,
    })
}

/// Whether a record that reads `value` may hold nothing in the column: required fields added by
/// `push()` are null on older rows, and `from_cql` reads those as the default.
pub fn may_be_unset(model: &Model, field_index: usize, value: &Value) -> bool {
    !model.fields[field_index].nullable && model.defaults[field_index].as_ref() == Some(value)
}

/// CQL timestamps hold milliseconds. Every timestamp is cut to that on the way in, in records,
/// updates and filters alike, so a record written with microseconds is found again by the
/// same value and `create` returns what a later read returns.
fn cut_value(value: &Value) -> Value {
    let Value::Timestamp(timestamp) = value else { return value.clone() };

    DateTime::from_timestamp_millis(timestamp.timestamp_millis()).map_or(Value::Null, Value::Timestamp)
}

fn has_timestamps(model: &Model) -> bool {
    model.fields.iter().any(|field| field.kind == Kind::Timestamp)
}

pub fn cut_row(model: &Model, row: Row) -> Row {
    if !has_timestamps(model) {
        return row;
    }

    row.iter().map(cut_value).collect()
}

pub fn cut_changes<'changes>(model: &Model, changes: &'changes [Change]) -> Cow<'changes, [Change]> {
    if !has_timestamps(model) {
        return Cow::Borrowed(changes);
    }

    let cut_change = |change: &Change| match change {
        Change::Set(field, value) => Change::Set(*field, cut_value(value)),
        Change::Arithmetic(..) => change.clone(),
    };

    changes.iter().map(cut_change).collect()
}

pub fn cut_filter<'filter>(model: &Model, filter: &'filter Filter) -> Cow<'filter, Filter> {
    if !has_timestamps(model) {
        return Cow::Borrowed(filter);
    }

    Cow::Owned(cut_condition(filter))
}

fn cut_condition(filter: &Filter) -> Filter {
    match filter {
        Filter::And(parts) => Filter::And(parts.iter().map(cut_condition).collect()),
        Filter::Or(parts) => Filter::Or(parts.iter().map(cut_condition).collect()),
        Filter::Not(negated) => Filter::Not(Box::new(cut_condition(negated))),
        Filter::Compare { field, comparison, value } => {
            Filter::Compare { field: *field, comparison: *comparison, value: cut_value(value) }
        }
        Filter::In { field, values, negated } => {
            Filter::In { field: *field, values: values.iter().map(cut_value).collect(), negated: *negated }
        }
        Filter::All | Filter::Null { .. } | Filter::Text { .. } => filter.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::Schema;
    use serde_json::json;

    #[test]
    fn timestamps_are_cut_to_milliseconds_in_filters_too() {
        let schema = Schema::from_json(
            br#"{"models":[{"name":"Warn","table":"warns","primary_key":["at"],"fields":[
                {"name":"at","column":"at","kind":"timestamp"}]}]}"#,
        )
        .unwrap();
        let model = schema.model("Warn").unwrap();
        let filter = Filter::parse(model, Some(&json!({"at": {"in": ["2026-01-01T00:00:00.123456Z"]}}))).unwrap();
        let Filter::In { values, .. } = cut_condition(&filter) else { panic!() };
        assert_eq!(values[0].to_json(), json!("2026-01-01T00:00:00.123000Z"));
    }
}

use serde_json::{Map, Value as Json};

use super::{Row, Value};
use crate::error::{DbError, Result};
use crate::schema::{Field, Model};

/// Reads a record sent by the client. An auto field holding `0` becomes null, so the database
/// assigns it.
pub fn decode(model: &Model, json: &Json) -> Result<Row> {
    let Json::Object(record) = json else {
        return Err(DbError::query(format!("{} data must be a record, got {json}", model.name)));
    };

    if let Some(unknown) = record.keys().find(|column| !is_known_column(model, column)) {
        return Err(DbError::query(format!("{} has no column {unknown:?}", model.name)));
    }

    model
        .fields
        .iter()
        .zip(&model.defaults)
        .map(|(field, default)| decode_field(model, field, default.as_ref(), record.get(&field.column)))
        .collect()
}

pub fn encode(model: &Model, row: &Row) -> Json {
    let columns = model.fields.iter().map(|field| field.column.clone());
    let record: Map<String, Json> = columns.zip(row.iter().map(Value::to_json)).collect();

    Json::Object(record)
}

/// Relation fields come along when a loaded record is written back; they are not stored.
fn is_known_column(model: &Model, column: &str) -> bool {
    model.fields.iter().any(|field| field.column == column)
        || model.relations.iter().any(|relation| relation.column == column)
}

fn decode_field(model: &Model, field: &Field, default: Option<&Value>, json: Option<&Json>) -> Result<Value> {
    let value = match json {
        Some(json) => Value::from_json(field, json)?,
        None if field.auto || field.nullable => Value::Null,
        None => {
            default.cloned().ok_or_else(|| DbError::query(format!("{} is missing field {}", model.name, field.name)))?
        }
    };

    if field.auto && value == Value::Int(0) {
        return Ok(Value::Null);
    }

    Ok(value)
}

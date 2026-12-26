use std::fs::{self, File};
use std::io::{ErrorKind, Write as _};
use std::path::Path;
use std::sync::Arc;

use serde_json::{Map, Value as Json, json};

use super::state::State;
use super::table::Table;
use crate::error::{DbError, Result};
use crate::record::{Row, Value, encode};
use crate::schema::{Model, Schema};

const FORMAT: &str = "nyx";
const FORMAT_VERSION: u64 = 1;

pub fn read_file(path: &Path, schema: &Schema) -> Result<State> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(State::default()),
        Err(error) => return Err(DbError::connect(format!("could not read {}: {error}", path.display()))),
    };

    let mut stored_tables = parse_document(path, &bytes)?;
    let mut state = State::default();

    for model in &schema.models {
        if let Some(stored) = stored_tables.remove(&model.table) {
            state.tables.insert(model.name.clone(), Arc::new(read_table(model, &stored)?));
        }
    }

    state.foreign_tables = stored_tables;
    Ok(state)
}

fn parse_document(path: &Path, bytes: &[u8]) -> Result<Map<String, Json>> {
    let invalid = |message: String| DbError::connect(format!("{} is not a Nyx database: {message}", path.display()));
    let mut document: Map<String, Json> = serde_json::from_slice(bytes).map_err(|error| invalid(error.to_string()))?;

    if document.get("format").and_then(Json::as_str) != Some(FORMAT) {
        return Err(invalid(format!("missing \"format\": \"{FORMAT}\"")));
    }

    let version = document.get("version").and_then(Json::as_u64);

    if version != Some(FORMAT_VERSION) {
        return Err(invalid(format!("unsupported version {version:?}")));
    }

    match document.remove("tables") {
        Some(Json::Object(tables)) => Ok(tables),
        _ => Err(invalid("missing \"tables\"".into())),
    }
}

fn read_table(model: &Model, stored: &Json) -> Result<Table> {
    let Some(Json::Array(records)) = stored.get("rows") else {
        return Err(DbError::connect(format!("table {} has no rows list", model.table)));
    };

    let rows = records.iter().map(|record| read_row(model, record)).collect::<Result<_>>()?;
    let mut table = Table::new(model);

    table.insert(model, rows, false).map_err(|error| match error {
        // A unique key added to the model after the rows were written; the SQL backends
        // refuse the same change in push().
        DbError::UniqueViolation { fields, .. } => DbError::schema(format!(
            "{}: existing rows already break the unique constraint on ({})",
            model.table,
            fields.join(", ")
        )),
        other => DbError::connect(format!("table {}: {other}", model.table)),
    })?;

    let stored_next_id = stored.get("next_id").and_then(Json::as_i64).unwrap_or(1);
    table.next_id = table.next_id.max(stored_next_id);

    Ok(table)
}

/// Columns added to the model since the row was written take the field's default.
fn read_row(model: &Model, record: &Json) -> Result<Row> {
    let Json::Object(record) = record else {
        return Err(DbError::connect(format!("table {}: a row is not an object", model.table)));
    };

    let columns = model.fields.iter().zip(&model.defaults).enumerate();

    columns
        .map(|(field_index, (field, default))| {
            if let Some(json) = record.get(&field.column) {
                return Value::from_json(field, json);
            }

            model.check_new_field(field_index)?;

            if field.nullable {
                return Ok(Value::Null);
            }

            Ok(default.clone().unwrap_or(Value::Null))
        })
        .collect()
}

pub fn write_file(path: &Path, schema: &Schema, state: State) -> Result<()> {
    let mut stored_tables = state.foreign_tables;

    for model in &schema.models {
        if let Some(table) = state.tables.get(&model.name) {
            stored_tables.insert(model.table.clone(), encode_table(model, table));
        }
    }

    let document = json!({ "format": FORMAT, "version": FORMAT_VERSION, "tables": stored_tables });
    let bytes = serde_json::to_vec_pretty(&document).map_err(DbError::backend)?;

    replace_file(path, &bytes).map_err(|error| DbError::backend(format!("could not write {}: {error}", path.display())))
}

fn encode_table(model: &Model, table: &Table) -> Json {
    let rows: Vec<Json> = table.rows.values().map(|row| encode(model, row)).collect();

    if model.auto_field().is_none() {
        return json!({ "rows": rows });
    }

    json!({ "next_id": table.next_id, "rows": rows })
}

/// Writes beside the target and renames over it, so a crash never leaves half a file.
fn replace_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(directory) = path.parent().filter(|directory| !directory.as_os_str().is_empty()) {
        fs::create_dir_all(directory)?;
    }

    let temporary_path = path.with_extension("json.tmp");
    let mut file = File::create(&temporary_path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    // Windows cannot rename a file that is still open.
    drop(file);

    fs::rename(&temporary_path, path)
}

use super::driver::{Connection, Driver};
use super::statement::{Statement, add_column, create_index, create_table};
use crate::error::{DbError, Result};
use crate::schema::{Model, Schema};

pub async fn push<D: Driver>(connection: &mut Connection<D>, schema: &Schema) -> Result<Vec<String>> {
    let mut changes = Vec::new();

    for model in &schema.models {
        push_table::<D>(connection, model, &mut changes).await?;
        push_indexes::<D>(connection, model, &mut changes).await?;
    }

    Ok(changes)
}

async fn push_table<D: Driver>(connection: &mut Connection<D>, model: &Model, changes: &mut Vec<String>) -> Result<()> {
    let existing_columns = D::column_names(connection, &model.table).await?;

    if existing_columns.is_empty() {
        D::execute(connection, &Statement::from(create_table(D::DIALECT, model))).await?;
        changes.push(format!("created table {}", model.table));

        return Ok(());
    }

    for (field_index, field) in model.fields.iter().enumerate() {
        if existing_columns.contains(&field.column) {
            continue;
        }

        model.check_new_field(field_index)?;

        if field.auto {
            return Err(DbError::schema(format!(
                "{}.{}: an auto field cannot be added to an existing table",
                model.name, field.name
            )));
        }

        D::execute(connection, &Statement::from(add_column(D::DIALECT, model, field_index))).await?;
        changes.push(format!("added column {}.{}", model.table, field.column));
    }

    Ok(())
}

async fn push_indexes<D: Driver>(
    connection: &mut Connection<D>,
    model: &Model,
    changes: &mut Vec<String>,
) -> Result<()> {
    let existing_indexes = D::index_names(connection, &model.table).await?;
    let unique_keys = model.unique_keys().map(|(_, fields)| (fields, true));
    let plain_indexes = model.indexes.iter().map(|fields| (fields, false));

    for (fields, is_unique) in unique_keys.chain(plain_indexes) {
        let name = model.index_name(fields, if is_unique { "key" } else { "idx" });

        if existing_indexes.contains(&name) {
            continue;
        }

        let statement = Statement::from(create_index(model, &name, fields, is_unique));

        D::execute(connection, &statement).await.map_err(|error| match D::map_error(model, error) {
            DbError::UniqueViolation { .. } => {
                DbError::schema(format!("{name}: existing rows already break this unique constraint"))
            }
            other => other,
        })?;

        changes.push(format!("created {}index {name}", if is_unique { "unique " } else { "" }));
    }

    Ok(())
}

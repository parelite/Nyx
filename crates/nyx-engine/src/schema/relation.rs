use std::collections::HashMap;

use serde::Deserialize;

use super::Model;
use crate::error::{DbError, Result};

#[derive(Debug, Deserialize)]
pub struct RelationSpec {
    name: String,
    column: String,
    target: String,
    local: Vec<String>,
    remote: Vec<String>,
    many: bool,
}

/// A link to another model: records of `target` whose `remote` fields equal this record's
/// `local` fields. `has_many` and `has_one` point at the other model's foreign key,
/// `belongs_to` holds the foreign key itself; all three are this one shape.
#[derive(Debug)]
pub struct Relation {
    /// The Python attribute; relation fields are never stored.
    pub name: String,
    /// The key in encoded records.
    pub column: String,
    pub target: usize,
    pub local: Vec<usize>,
    pub remote: Vec<usize>,
    pub many: bool,
}

impl RelationSpec {
    pub fn resolve(self, owner: &Model, models: &[Model], model_indexes: &HashMap<String, usize>) -> Result<Relation> {
        let invalid = |message: String| DbError::schema(format!("{}.{}: {message}", owner.name, self.name));

        let &target_index = model_indexes
            .get(&self.target)
            .ok_or_else(|| invalid(format!("{} is not registered with this database", self.target)))?;
        let target = &models[target_index];

        if owner.fields.iter().any(|field| field.name == self.name || field.column == self.column) {
            return Err(invalid("the name is also a stored field".into()));
        }

        let local = owner.resolve(&self.local, "relation key").map_err(|error| invalid(error.to_string()))?;
        let remote = target.resolve(&self.remote, "relation key").map_err(|error| invalid(error.to_string()))?;

        if local.len() != remote.len() {
            return Err(invalid(format!(
                "{} key fields on this side, {} on {}",
                local.len(),
                remote.len(),
                self.target
            )));
        }

        for (&local_index, &remote_index) in local.iter().zip(&remote) {
            let local_field = &owner.fields[local_index];
            let remote_field = &target.fields[remote_index];

            if local_field.kind != remote_field.kind || !local_field.kind.can_be_key() {
                return Err(invalid(format!(
                    "{} ({}) cannot be matched with {}.{} ({})",
                    local_field.name,
                    local_field.kind.name(),
                    self.target,
                    remote_field.name,
                    remote_field.kind.name()
                )));
            }
        }

        Ok(Relation { name: self.name, column: self.column, target: target_index, local, remote, many: self.many })
    }
}

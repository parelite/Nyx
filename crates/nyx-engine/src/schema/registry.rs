use std::collections::HashMap;

use serde::Deserialize;

use super::Model;
use super::model::ModelSpec;
use crate::error::{DbError, Result};

#[derive(Debug, Deserialize)]
struct SchemaSpec {
    models: Vec<ModelSpec>,
}

#[derive(Debug)]
pub struct Schema {
    pub(crate) models: Vec<Model>,
    model_indexes: HashMap<String, usize>,
}

impl Schema {
    pub fn from_json(json: &[u8]) -> Result<Self> {
        let spec: SchemaSpec = serde_json::from_slice(json).map_err(DbError::schema)?;

        let mut models: Vec<Model> = Vec::with_capacity(spec.models.len());
        let mut relation_specs = Vec::with_capacity(spec.models.len());
        let mut model_indexes = HashMap::new();
        let mut table_owners: HashMap<String, String> = HashMap::new();

        for (model_index, mut model_spec) in spec.models.into_iter().enumerate() {
            relation_specs.push(std::mem::take(&mut model_spec.relations));
            let model = Model::build(model_spec)?;

            if model_indexes.insert(model.name.clone(), model_index).is_some() {
                return Err(DbError::schema(format!("model {} is registered twice", model.name)));
            }

            if let Some(owner) = table_owners.insert(model.table.to_ascii_lowercase(), model.name.clone()) {
                return Err(DbError::schema(format!("{} and {owner} both use table {:?}", model.name, model.table)));
            }

            models.push(model);
        }

        for (model_index, specs) in relation_specs.into_iter().enumerate() {
            let relations = specs
                .into_iter()
                .map(|relation| relation.resolve(&models[model_index], &models, &model_indexes))
                .collect::<Result<_>>()?;

            models[model_index].relations = relations;
        }

        Ok(Self { models, model_indexes })
    }

    pub(crate) fn model(&self, name: &str) -> Result<&Model> {
        self.model_indexes
            .get(name)
            .map(|&model_index| &self.models[model_index])
            .ok_or_else(|| DbError::query(format!("model {name} is not registered with this database")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema(json: &str) -> Result<Schema> {
        Schema::from_json(json.as_bytes())
    }

    #[test]
    fn rejects_unsafe_identifiers() {
        let rejected = schema(
            r#"{"models":[{"name":"G","table":"g\"; drop table x","fields":[{"name":"id","column":"id","kind":"int"}],"primary_key":["id"]}]}"#,
        );
        assert!(matches!(rejected, Err(DbError::Schema(_))));
    }

    #[test]
    fn auto_must_be_the_whole_primary_key() {
        let rejected = schema(
            r#"{"models":[{"name":"G","table":"g","fields":[{"name":"id","column":"id","kind":"int","auto":true},{"name":"x","column":"x","kind":"int"}],"primary_key":["id","x"]}]}"#,
        );
        assert!(matches!(rejected, Err(DbError::Schema(_))));
    }

    #[test]
    fn primary_key_comes_first_among_keys() {
        let schema = schema(r#"{"models":[{"name":"G","table":"g","fields":[{"name":"id","column":"id","kind":"int"},{"name":"slug","column":"slug","kind":"text"}],"primary_key":["id"],"unique":[["slug"],["id"]]}]}"#).unwrap();
        let model = schema.model("G").unwrap();
        assert_eq!(model.keys, vec![vec![0], vec![1]]);
        assert_eq!(model.partition, vec![0]);
    }
}

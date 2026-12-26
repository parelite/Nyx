use std::collections::{HashMap, HashSet};

use serde::Deserialize;

use super::identifier::{check_identifier, quote};
use super::relation::{Relation, RelationSpec};
use super::{Field, Kind};
use crate::error::{DbError, Result};
use crate::record::Value;

#[derive(Debug, Deserialize)]
pub struct ModelSpec {
    name: String,
    table: String,
    fields: Vec<Field>,
    primary_key: Vec<String>,
    #[serde(default)]
    unique: Vec<Vec<String>>,
    #[serde(default)]
    indexes: Vec<Vec<String>>,
    #[serde(default)]
    partition_key: Vec<String>,
    #[serde(default)]
    pub relations: Vec<RelationSpec>,
}

#[derive(Debug)]
pub struct Model {
    pub name: String,
    pub table: String,
    pub fields: Vec<Field>,
    /// Unique keys by field index. The primary key is always the first.
    pub keys: Vec<Vec<usize>>,
    pub indexes: Vec<Vec<usize>>,
    /// Scylla partition key; the rest of the primary key are clustering columns.
    pub partition: Vec<usize>,
    pub defaults: Vec<Option<Value>>,
    pub relations: Vec<Relation>,
    field_indexes: HashMap<String, usize>,
}

impl Model {
    /// Relations are left out, since they can only be resolved once every model exists.
    pub fn build(spec: ModelSpec) -> Result<Self> {
        check_identifier(&spec.table, "table")?;

        let mut model = Self {
            field_indexes: index_fields(&spec)?,
            defaults: parse_defaults(&spec)?,
            name: spec.name,
            table: spec.table,
            fields: spec.fields,
            keys: Vec::new(),
            indexes: Vec::new(),
            partition: Vec::new(),
            relations: Vec::new(),
        };

        let primary_key = model.resolve_primary_key(&spec.primary_key)?;
        model.partition = model.resolve_partition(&spec.partition_key, &primary_key)?;
        model.keys.push(primary_key);

        for names in &spec.unique {
            let key = model.resolve_unique(names)?;

            if !model.keys.contains(&key) {
                model.keys.push(key);
            }
        }

        for names in &spec.indexes {
            let index = model.resolve(names, "index")?;

            if !model.indexes.contains(&index) {
                model.indexes.push(index);
            }
        }

        Ok(model)
    }

    pub fn primary_key(&self) -> &[usize] {
        &self.keys[0]
    }

    /// The unique keys after the primary one, with their position in `keys`.
    pub fn unique_keys(&self) -> impl Iterator<Item = (usize, &Vec<usize>)> {
        self.keys.iter().enumerate().skip(1)
    }

    pub fn field_index(&self, name: &str) -> Result<usize> {
        self.field_indexes.get(name).copied().ok_or_else(|| {
            let known: Vec<&str> = self.fields.iter().map(|field| field.name.as_str()).collect();

            DbError::query(format!("{} has no field {name:?} (fields: {})", self.name, known.join(", ")))
        })
    }

    pub fn relation(&self, name: &str) -> Result<&Relation> {
        self.relations.iter().find(|relation| relation.name == name).ok_or_else(|| {
            let known: Vec<&str> = self.relations.iter().map(|relation| relation.name.as_str()).collect();

            DbError::query(format!("{} has no relation {name:?} (relations: {})", self.name, known.join(", ")))
        })
    }

    pub fn auto_field(&self) -> Option<usize> {
        self.fields.iter().position(|field| field.auto)
    }

    pub fn field_names(&self, field_indexes: &[usize]) -> Vec<String> {
        field_indexes.iter().map(|&field_index| self.fields[field_index].name.clone()).collect()
    }

    /// The columns as a comma-separated list, for SQL and CQL alike.
    pub fn quoted_columns(&self, field_indexes: &[usize]) -> String {
        let columns: Vec<String> =
            field_indexes.iter().map(|&field_index| quote(&self.fields[field_index].column)).collect();

        columns.join(", ")
    }

    /// A deterministic index name. Postgres truncates identifiers at 63 bytes, so long names
    /// keep a hash of the full name to stay distinct.
    pub fn index_name(&self, field_indexes: &[usize], suffix: &str) -> String {
        let columns: Vec<&str> =
            field_indexes.iter().map(|&field_index| self.fields[field_index].column.as_str()).collect();
        let name = format!("{}_{}_{suffix}", self.table, columns.join("_"));

        if name.len() <= 63 {
            return name;
        }

        // FNV-1a: std's hasher may change between Rust versions, and these names must not.
        let hash = name
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3));

        format!("{}_{hash:016x}", &name[..46])
    }

    /// Fails if a column that `push` is about to add would leave existing rows without a value.
    pub fn check_new_field(&self, field_index: usize) -> Result<()> {
        let field = &self.fields[field_index];

        if !field.nullable && self.defaults[field_index].is_none() {
            return Err(DbError::schema(format!(
                "{}.{} is new and required: give it a default or make it optional so existing rows have a value",
                self.name, field.name
            )));
        }

        Ok(())
    }

    pub(super) fn resolve(&self, names: &[String], role: &str) -> Result<Vec<usize>> {
        if names.is_empty() {
            return Err(DbError::schema(format!("{}: an empty {role}", self.name)));
        }

        let mut field_indexes = Vec::with_capacity(names.len());

        for name in names {
            let field_index = self
                .field_index(name)
                .map_err(|_| DbError::schema(format!("{}: {role} names unknown field {name:?}", self.name)))?;

            if field_indexes.contains(&field_index) {
                return Err(DbError::schema(format!("{}: {role} lists {name:?} twice", self.name)));
            }

            field_indexes.push(field_index);
        }

        Ok(field_indexes)
    }

    fn resolve_primary_key(&self, names: &[String]) -> Result<Vec<usize>> {
        if names.is_empty() {
            return Err(DbError::schema(format!("{} has no primary key; mark a field with PrimaryKey", self.name)));
        }

        let primary_key = self.resolve(names, "primary key")?;

        for &field_index in &primary_key {
            let field = &self.fields[field_index];

            if field.nullable {
                return Err(DbError::schema(format!(
                    "{}: primary key field {:?} cannot be optional",
                    self.name, field.name
                )));
            }

            if !field.kind.can_be_key() {
                return Err(DbError::schema(format!(
                    "{}: a {} field cannot be part of a key",
                    self.name,
                    field.kind.name()
                )));
            }
        }

        let is_valid_auto = |auto: usize| primary_key == [auto] && self.fields[auto].kind == Kind::Int;

        if !(0..self.fields.len()).filter(|&field_index| self.fields[field_index].auto).all(is_valid_auto) {
            return Err(DbError::schema(format!(
                "{}: AutoId is only allowed on an int field that is the whole primary key",
                self.name
            )));
        }

        Ok(primary_key)
    }

    fn resolve_partition(&self, names: &[String], primary_key: &[usize]) -> Result<Vec<usize>> {
        if names.is_empty() {
            return Ok(vec![primary_key[0]]);
        }

        let partition = self.resolve(names, "partition key")?;

        if !primary_key.starts_with(&partition) {
            return Err(DbError::schema(format!(
                "{}: the partition key must be a prefix of the primary key",
                self.name
            )));
        }

        Ok(partition)
    }

    fn resolve_unique(&self, names: &[String]) -> Result<Vec<usize>> {
        let key = self.resolve(names, "unique constraint")?;

        for &field_index in &key {
            let kind = self.fields[field_index].kind;

            if !kind.can_be_key() {
                return Err(DbError::schema(format!("{}: a {} field cannot be unique", self.name, kind.name())));
            }
        }

        Ok(key)
    }
}

fn index_fields(spec: &ModelSpec) -> Result<HashMap<String, usize>> {
    let mut field_indexes = HashMap::with_capacity(spec.fields.len());
    let mut columns = HashSet::with_capacity(spec.fields.len());

    for (field_index, field) in spec.fields.iter().enumerate() {
        check_identifier(&field.column, "column")?;

        let is_new_name = field_indexes.insert(field.name.clone(), field_index).is_none();
        let is_new_column = columns.insert(field.column.to_ascii_lowercase());

        if !is_new_name || !is_new_column {
            return Err(DbError::schema(format!("{}: field {:?} is defined twice", spec.name, field.name)));
        }
    }

    Ok(field_indexes)
}

fn parse_defaults(spec: &ModelSpec) -> Result<Vec<Option<Value>>> {
    spec.fields
        .iter()
        .map(|field| field.default.as_ref().map(|default| Value::from_json(field, default)).transpose())
        .collect::<Result<_>>()
        .map_err(|error| DbError::schema(format!("{}: bad default: {error}", spec.name)))
}

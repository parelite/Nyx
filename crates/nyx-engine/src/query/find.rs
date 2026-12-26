use serde_json::{Map, Value as Json};

use super::Filter;
use crate::error::{DbError, Result};
use crate::schema::{Kind, Model};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Ascending,
    Descending,
}

#[derive(Debug, Clone, Default)]
pub struct Find {
    pub filter: Filter,
    pub order: Vec<(usize, Direction)>,
    pub skip: u64,
    pub take: Option<u64>,
}

impl Find {
    pub fn one(filter: Filter) -> Self {
        Self { filter, take: Some(1), ..Self::default() }
    }

    pub fn parse_order(model: &Model, json: Option<&Json>) -> Result<Vec<(usize, Direction)>> {
        let mappings: Vec<&Map<String, Json>> = match json {
            None | Some(Json::Null) => Vec::new(),
            Some(Json::Object(mapping)) => vec![mapping],
            Some(Json::Array(entries)) => entries
                .iter()
                .map(|entry| entry.as_object().ok_or_else(|| DbError::query("order_by entries must be mappings")))
                .collect::<Result<_>>()?,
            Some(other) => {
                return Err(DbError::query(format!("order_by must be a mapping or a list of mappings, got {other}")));
            }
        };

        let mut order: Vec<(usize, Direction)> = Vec::new();

        for (name, direction) in mappings.into_iter().flatten() {
            let (field, direction) = parse_sort(model, name, direction)?;

            if !order.iter().any(|(sorted, _)| *sorted == field) {
                order.push((field, direction));
            }
        }

        Ok(order)
    }

    /// The requested order, then the primary key, so `skip` and `take` pages are stable.
    pub fn full_order(&self, model: &Model) -> Vec<(usize, Direction)> {
        let mut order = self.order.clone();

        for &field in model.primary_key() {
            if !order.iter().any(|(sorted, _)| *sorted == field) {
                order.push((field, Direction::Ascending));
            }
        }

        order
    }
}

fn parse_sort(model: &Model, name: &str, direction: &Json) -> Result<(usize, Direction)> {
    let index = model.field_index(name)?;
    let kind = model.fields[index].kind;

    if kind == Kind::Json {
        return Err(DbError::query(format!("{name}: json fields cannot be sorted")));
    }

    match direction.as_str() {
        Some("asc") => Ok((index, Direction::Ascending)),
        Some("desc") => Ok((index, Direction::Descending)),
        _ => Err(DbError::query(format!("{name}: sort order must be \"asc\" or \"desc\", got {direction}"))),
    }
}

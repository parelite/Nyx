//! Which part of a filter CQL can evaluate, and splitting `IN` lists the server would refuse.

use scylla::value::CqlValue;

use super::values::{may_be_unset, to_cql};
use crate::query::{Comparison, Filter};
use crate::record::Value;
use crate::schema::{Model, quote};

/// The conditions of a filter the server evaluates. The rest is up to the engine.
#[derive(Debug)]
pub struct Plan {
    pub clause: String,
    pub values: Vec<Option<CqlValue>>,
    /// Every partition key column is fixed to one value, so rows arrive in primary key order.
    pub is_single_partition: bool,
    /// The clause is the whole filter, so the server can count on its own.
    pub is_complete: bool,
}

impl Plan {
    pub fn new(model: &Model, filter: &Filter) -> Self {
        let conditions = filter.conjuncts();
        let partition = partition_conditions(model, conditions);
        let is_single_partition = partition.as_ref().is_some_and(|used| used.iter().all(|used| is_equality(used)));

        let used = match partition {
            Some(mut used) => {
                used.extend(clustering_conditions(model, conditions));
                used
            }
            None => index_condition(model, conditions).into_iter().collect(),
        };

        let mut plan = Self {
            clause: String::new(),
            values: Vec::new(),
            is_single_partition,
            is_complete: used.len() == conditions.len(),
        };

        for condition in used {
            plan.push(model, condition);
        }

        plan
    }

    fn push(&mut self, model: &Model, condition: &Filter) {
        self.clause.push_str(if self.clause.is_empty() { " WHERE " } else { " AND " });

        match condition {
            Filter::Compare { field, value, .. } => {
                self.clause += &quote(&model.fields[*field].column);
                self.clause += " = ?";
                self.values.push(to_cql(value));
            }
            Filter::In { field, values, .. } => {
                let placeholders = vec!["?"; values.len()].join(", ");
                self.clause += &quote(&model.fields[*field].column);
                self.clause += &[" IN (", &placeholders, ")"].concat();
                self.values.extend(values.iter().map(to_cql));
            }
            _ => unreachable!("only equalities and IN are planned"),
        }
    }
}

fn is_equality(condition: &Filter) -> bool {
    matches!(condition, Filter::Compare { comparison: Comparison::Equal, .. })
}

fn find_equality(conditions: &[Filter], field_index: usize) -> Option<&Filter> {
    conditions.iter().find(|condition| {
        matches!(condition, Filter::Compare { field, comparison: Comparison::Equal, .. } if *field == field_index)
    })
}

fn find_list(conditions: &[Filter], field_index: usize) -> Option<&Filter> {
    conditions.iter().find(|condition| {
        matches!(condition, Filter::In { field, values, negated: false } if *field == field_index && !values.is_empty())
    })
}

/// One condition per partition key column, or `None` when a column has none: CQL needs them all.
fn partition_conditions<'filter>(model: &Model, conditions: &'filter [Filter]) -> Option<Vec<&'filter Filter>> {
    model
        .partition
        .iter()
        .map(|&field| find_equality(conditions, field).or_else(|| find_list(conditions, field)))
        .collect()
}

/// Equalities on the clustering columns, up to the first column without one.
fn clustering_conditions<'filter>(
    model: &Model,
    conditions: &'filter [Filter],
) -> impl Iterator<Item = &'filter Filter> {
    model.primary_key()[model.partition.len()..].iter().map_while(|&field| find_equality(conditions, field))
}

/// One equality on a secondary index. Not for a field's default, though: rows written before
/// `push()` added the column hold null there, read as the default, and are missing from the index.
fn index_condition<'filter>(model: &Model, conditions: &'filter [Filter]) -> Option<&'filter Filter> {
    let is_indexed = |condition: &&Filter| match condition {
        Filter::Compare { field, value, .. } => !may_be_unset(model, *field, value),
        _ => false,
    };

    model.indexes.iter().find_map(|index| find_equality(conditions, index[0]).filter(is_indexed))
}

/// Scylla's default `max_partition_key_restrictions_per_query`: a query naming more partitions
/// than this is refused.
const MAX_PARTITIONS: usize = 100;

/// Splits the longest `IN` on a partition key column, when the plan would name more than
/// [`MAX_PARTITIONS`], into filters that each stay under the limit and select different rows.
pub fn split_partitions(model: &Model, filter: &Filter) -> Option<Vec<Filter>> {
    let partition = partition_conditions(model, filter.conjuncts())?;
    let partition_count =
        partition.iter().fold(1_usize, |count, condition| count.saturating_mul(value_count(condition)));

    if partition_count <= MAX_PARTITIONS {
        return None;
    }

    let longest = partition.into_iter().max_by_key(|condition| value_count(condition))?;
    let Filter::In { field, values, .. } = longest else { return None };
    let partitions_per_value = partition_count / values.len();
    let values_per_query = (MAX_PARTITIONS / partitions_per_value).max(1);

    let split = distinct(values)
        .chunks(values_per_query)
        .map(|chunk| Filter::In { field: *field, values: chunk.to_vec(), negated: false })
        .map(|chunk| replace_condition(filter, longest, chunk))
        .collect();

    Some(split)
}

/// CQL cannot send `IN` on a secondary index, but one indexed lookup per value can. The filters
/// select different rows.
pub fn split_indexed_list(model: &Model, filter: &Filter) -> Option<Vec<Filter>> {
    let list = model.indexes.iter().find_map(|index| find_list(filter.conjuncts(), index[0]))?;
    let Filter::In { field, values, .. } = list else { return None };

    let split = distinct(values)
        .into_iter()
        .map(|value| replace_condition(filter, list, Filter::equal(*field, value)))
        .collect();

    Some(split)
}

fn value_count(condition: &Filter) -> usize {
    match condition {
        Filter::In { values, .. } => values.len(),
        _ => 1,
    }
}

fn distinct(values: &[Value]) -> Vec<Value> {
    let mut distinct: Vec<Value> = Vec::with_capacity(values.len());

    for value in values {
        if !distinct.contains(value) {
            distinct.push(value.clone());
        }
    }

    distinct
}

fn replace_condition(filter: &Filter, replaced: &Filter, replacement: Filter) -> Filter {
    let kept = filter.conjuncts().iter().filter(|condition| !std::ptr::eq(*condition, replaced)).cloned();

    Filter::and(std::iter::once(replacement).chain(kept).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::Schema;
    use serde_json::{Value as Json, json};

    fn schema() -> Schema {
        Schema::from_json(
            br#"{"models":[{"name":"Warn","table":"warns","primary_key":["guild_id","user_id","at"],"indexes":[["moderator"]],"fields":[
                {"name":"guild_id","column":"guild_id","kind":"int"},
                {"name":"user_id","column":"user_id","kind":"int"},
                {"name":"at","column":"at","kind":"timestamp"},
                {"name":"moderator","column":"moderator","kind":"int"},
                {"name":"reason","column":"reason","kind":"text"}]}]}"#,
        )
        .unwrap()
    }

    fn filter(model: &Model, json: &Json) -> Filter {
        Filter::parse(model, Some(json)).unwrap()
    }

    #[test]
    fn plans_partition_and_clustering_prefix() {
        let schema = schema();
        let model = schema.model("Warn").unwrap();
        let filter = filter(model, &json!({"guild_id": 1, "user_id": 2, "reason": {"contains": "x"}}));
        let plan = Plan::new(model, &filter);
        assert_eq!(plan.clause, r#" WHERE "guild_id" = ? AND "user_id" = ?"#);
        assert!(plan.is_single_partition && !plan.is_complete);
    }

    #[test]
    fn falls_back_to_an_index_then_a_scan() {
        let schema = schema();
        let model = schema.model("Warn").unwrap();

        let indexed = Plan::new(model, &filter(model, &json!({"moderator": 5})));
        assert_eq!(indexed.clause, r#" WHERE "moderator" = ?"#);
        assert!(!indexed.is_single_partition && indexed.is_complete);

        let scan = Plan::new(model, &filter(model, &json!({"user_id": 2})));
        assert!(scan.clause.is_empty() && !scan.is_complete);

        let listed = Plan::new(model, &filter(model, &json!({"guild_id": {"in": [1, 2]}})));
        assert_eq!(listed.clause, r#" WHERE "guild_id" IN (?, ?)"#);
        assert!(!listed.is_single_partition);
    }

    #[test]
    fn splits_partition_key_lists_over_the_server_limit() {
        let schema = schema();
        let model = schema.model("Warn").unwrap();
        let few = filter(model, &json!({"guild_id": {"in": (0..100).collect::<Vec<_>>()}}));
        assert!(split_partitions(model, &few).is_none());

        let ids: Vec<i64> = (0..250).chain(0..10).collect();
        let many = filter(model, &json!({"guild_id": {"in": ids}, "reason": "x"}));
        let split = split_partitions(model, &many).unwrap();
        let sizes: Vec<usize> = split.iter().map(|filter| value_count(&filter.conjuncts()[0])).collect();
        assert_eq!(sizes, [100, 100, 50], "duplicates dropped");
        assert!(split.iter().all(|filter| filter.conjuncts().len() == 2), "other conditions kept");

        let unplanned = filter(model, &json!({"user_id": {"in": (0..500).collect::<Vec<_>>()}}));
        assert!(split_partitions(model, &unplanned).is_none(), "only lists the plan would send");
    }

    #[test]
    fn a_default_is_not_looked_up_in_the_index() {
        let schema = Schema::from_json(
            br#"{"models":[{"name":"P","table":"p","primary_key":["id"],"indexes":[["level"]],"fields":[
                {"name":"id","column":"id","kind":"int"},
                {"name":"level","column":"level","kind":"int","default":1}]}]}"#,
        )
        .unwrap();
        let model = schema.model("P").unwrap();
        let other = Plan::new(model, &filter(model, &json!({"level": 5})));
        assert_eq!(other.clause, r#" WHERE "level" = ?"#);
        let default = Plan::new(model, &filter(model, &json!({"level": 1})));
        assert!(default.clause.is_empty() && !default.is_complete, "rows from before push() hold null, not 1");
    }
}

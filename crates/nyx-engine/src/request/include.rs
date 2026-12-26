use std::collections::{HashMap, HashSet};
use std::pin::Pin;

use serde_json::{Map, Value as Json};

use crate::error::{DbError, Result};
use crate::query::{Direction, Filter, Find, compare_rows};
use crate::record::{KeyPart, Row, encode};
use crate::schema::{Model, Relation, Schema};
use crate::store::Executor;

/// Keys per query when loading a relation, to stay inside every backend's parameter limit.
const KEYS_PER_QUERY: usize = 500;

type LoadedRecords<'load> = Pin<Box<dyn Future<Output = Result<Vec<Json>>> + Send + 'load>>;

/// One relation to load: which records, in what order, how many per parent, and what to load
/// on them in turn.
pub struct Include<'schema> {
    relation: &'schema Relation,
    target: &'schema Model,
    filter: Filter,
    order: Vec<(usize, Direction)>,
    skip: usize,
    take: Option<usize>,
    children: Vec<Include<'schema>>,
}

impl<'schema> Include<'schema> {
    pub fn parse_all(schema: &'schema Schema, model: &'schema Model, json: Option<&Json>) -> Result<Vec<Self>> {
        match json {
            None | Some(Json::Null) => Ok(Vec::new()),
            Some(Json::Array(entries)) => entries.iter().map(|entry| Self::parse(schema, model, entry)).collect(),
            Some(other) => Err(DbError::query(format!("include must be a list, got {other}"))),
        }
    }

    fn parse(schema: &'schema Schema, model: &'schema Model, json: &Json) -> Result<Self> {
        let no_options = Map::new();
        let options = json.as_object().unwrap_or(&no_options);

        // A relation without options can be given as just its name.
        let Some(Json::String(name)) = options.get("relation").or(Some(json)) else {
            return Err(DbError::query(format!("an include needs a \"relation\" name, got {json}")));
        };

        let relation = model.relation(name)?;
        let target = &schema.models[relation.target];

        Ok(Self {
            relation,
            target,
            filter: Filter::parse(target, options.get("where"))?,
            order: Find::parse_order(target, options.get("order_by"))?,
            skip: parse_count(options, "skip")?.unwrap_or(0),
            take: if relation.many { parse_count(options, "take")? } else { Some(1) },
            children: Self::parse_all(schema, target, options.get("include"))?,
        })
    }

    /// Every related record of `parents`, with one query per batch of distinct keys.
    async fn fetch(&self, executor: &dyn Executor, parents: &[Row]) -> Result<Vec<Row>> {
        let mut seen = HashSet::new();
        let keys: Vec<&Row> = parents
            .iter()
            .filter(|parent| KeyPart::from_row(parent, &self.relation.local).is_some_and(|key| seen.insert(key)))
            .collect();

        let mut related = Vec::new();

        for batch in keys.chunks(KEYS_PER_QUERY) {
            related.extend(executor.find(self.target, &self.find_for(batch)).await?);
        }

        if keys.len() > KEYS_PER_QUERY {
            let order = self.find_for(&[]).full_order(self.target);
            related.sort_by(|left, right| compare_rows(&order, left, right));
        }

        Ok(related)
    }

    fn find_for(&self, parents: &[&Row]) -> Find {
        let by_key = match (self.relation.local.as_slice(), self.relation.remote.as_slice()) {
            (&[local], &[remote]) => {
                let values = parents.iter().map(|parent| parent[local].clone()).collect();

                Filter::In { field: remote, values, negated: false }
            }
            _ => Filter::Or(parents.iter().map(|parent| self.matching(parent)).collect()),
        };

        Find { filter: Filter::and(vec![by_key, self.filter.clone()]), order: self.order.clone(), ..Find::default() }
    }

    fn matching(&self, parent: &Row) -> Filter {
        let key_fields = self.relation.local.iter().zip(&self.relation.remote);

        Filter::and(key_fields.map(|(&local, &remote)| Filter::equal(remote, parent[local].clone())).collect())
    }

    /// Hands every parent its related records. `related` and `encoded` are the same records.
    fn assign(&self, parents: &[Row], records: &mut [Json], related: &[Row], encoded: &[Json]) {
        let mut related_by_key: HashMap<Vec<KeyPart>, Vec<&Json>> = HashMap::new();

        for (row, record) in related.iter().zip(encoded) {
            if let Some(key) = KeyPart::from_row(row, &self.relation.remote) {
                related_by_key.entry(key).or_default().push(record);
            }
        }

        for (parent, record) in parents.iter().zip(records) {
            let children = KeyPart::from_row(parent, &self.relation.local)
                .and_then(|key| related_by_key.get(&key))
                .map_or(&[][..], Vec::as_slice);

            record[&self.relation.column] = self.select(children);
        }
    }

    fn select(&self, children: &[&Json]) -> Json {
        let take = self.take.unwrap_or(usize::MAX);
        let mut selected = children.iter().skip(self.skip).take(take).map(|&child| child.clone());

        if self.relation.many { Json::Array(selected.collect()) } else { selected.next().unwrap_or(Json::Null) }
    }
}

fn parse_count(options: &Map<String, Json>, name: &str) -> Result<Option<usize>> {
    let Some(count) = options.get(name).filter(|count| !count.is_null()) else { return Ok(None) };

    count
        .as_u64()
        .and_then(|count| usize::try_from(count).ok())
        .map(Some)
        .ok_or_else(|| DbError::query(format!("{name} must be a count")))
}

/// Encodes `rows` with their included relations. Boxed because includes nest.
pub fn load_includes<'load>(
    executor: &'load dyn Executor,
    model: &'load Model,
    rows: &'load [Row],
    includes: &'load [Include<'load>],
) -> LoadedRecords<'load> {
    Box::pin(async move {
        let mut records: Vec<Json> = rows.iter().map(|row| encode(model, row)).collect();

        for include in includes {
            let related = include.fetch(executor, rows).await?;
            let encoded = load_includes(executor, include.target, &related, &include.children).await?;

            include.assign(rows, &mut records, &related, &encoded);
        }

        Ok(records)
    })
}

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::error::{DbError, Result};
use crate::query::{Change, Filter, Find, apply, matches, paginate};
use crate::record::{KeyPart, Row, Value};
use crate::schema::Model;
use crate::store::{Affected, Output};

type Key = Vec<KeyPart>;

/// Methods validate before they change anything, so an error leaves the table as it was.
#[derive(Debug, Clone)]
pub struct Table {
    pub rows: BTreeMap<Key, Row>,
    /// From the values of each key in `model.keys` to the primary key of the row that holds them.
    /// The first map, for the primary key itself, stays empty.
    owners: Vec<HashMap<Key, Key>>,
    pub next_id: i64,
    pub version: u64,
}

impl Table {
    pub fn new(model: &Model) -> Self {
        Self { rows: BTreeMap::new(), owners: vec![HashMap::new(); model.keys.len()], next_id: 1, version: 0 }
    }

    pub fn find(&self, model: &Model, find: &Find) -> Vec<Row> {
        paginate(model, find, self.matching(model, &find.filter).into_iter().cloned().collect())
    }

    pub fn count(&self, model: &Model, filter: &Filter) -> u64 {
        self.matching(model, filter).len() as u64
    }

    /// All or nothing, unless `skip_duplicates` leaves the conflicting rows out.
    pub fn insert(&mut self, model: &Model, rows: Vec<Row>, skip_duplicates: bool) -> Result<Vec<Row>> {
        let mut next_id = self.next_id;
        let mut claimed: Vec<HashSet<Key>> = vec![HashSet::new(); model.keys.len()];
        let mut accepted = Vec::with_capacity(rows.len());

        for mut row in rows {
            assign_id(model, &mut row, &mut next_id);

            match self.claim_keys(model, &row, &mut claimed) {
                Ok(()) => accepted.push((primary_key(model, &row)?, row)),
                Err(_) if skip_duplicates => {}
                Err(violation) => return Err(violation),
            }
        }

        self.next_id = next_id;

        for (key, row) in &accepted {
            self.store(model, key, row);
        }

        Ok(accepted.into_iter().map(|(_, row)| row).collect())
    }

    pub fn update(&mut self, model: &Model, filter: &Filter, changes: &[Change], output: Output) -> Result<Affected> {
        let keys = self.matching_keys(model, filter)?;
        let updated: Vec<Row> = keys.iter().map(|key| apply(model, &self.rows[key], changes)).collect::<Result<_>>()?;

        self.replace(model, &keys, &updated)?;

        Ok(Affected { count: keys.len() as u64, rows: if output == Output::Rows { updated } else { Vec::new() } })
    }

    pub fn delete(&mut self, model: &Model, filter: &Filter, output: Output) -> Result<Affected> {
        let keys = self.matching_keys(model, filter)?;
        let deleted: Vec<Row> = keys.iter().filter_map(|key| self.remove(model, key)).collect();

        Ok(Affected { count: keys.len() as u64, rows: if output == Output::Rows { deleted } else { Vec::new() } })
    }

    pub fn upsert(&mut self, model: &Model, key_index: usize, create: Row, changes: &[Change]) -> Result<Row> {
        let filter = Filter::for_key(&model.keys[key_index], &create);

        if let Some(key) = self.matching_keys(model, &filter)?.pop() {
            let updated = apply(model, &self.rows[&key], changes)?;
            self.replace(model, &[key], std::slice::from_ref(&updated))?;

            return Ok(updated);
        }

        self.insert(model, vec![create], false)?.pop().ok_or_else(|| DbError::backend("the insert returned no record"))
    }

    /// Rows the filter matches, looked up by a primary or unique key when it pins one down.
    fn matching(&self, model: &Model, filter: &Filter) -> Vec<&Row> {
        let Some((key_index, values)) = pinned_key(model, filter) else {
            return self.rows.values().filter(|row| matches(filter, row)).collect();
        };

        self.owner(key_index, &values)
            .and_then(|key| self.rows.get(key))
            .filter(|row| matches(filter, row))
            .into_iter()
            .collect()
    }

    fn matching_keys(&self, model: &Model, filter: &Filter) -> Result<Vec<Key>> {
        self.matching(model, filter).into_iter().map(|row| primary_key(model, row)).collect()
    }

    /// The primary key of the row that holds these values for `model.keys[key_index]`.
    fn owner<'key>(&'key self, key_index: usize, values: &'key Key) -> Option<&'key Key> {
        if key_index == 0 {
            return self.rows.contains_key(values).then_some(values);
        }

        self.owners[key_index].get(values)
    }

    fn claim_keys(&self, model: &Model, row: &Row, claimed: &mut [HashSet<Key>]) -> Result<()> {
        for (key_index, fields) in model.keys.iter().enumerate() {
            let Some(values) = KeyPart::from_row(row, fields) else { continue };

            if self.owner(key_index, &values).is_some() || !claimed[key_index].insert(values) {
                return Err(violation(model, key_index));
            }
        }

        Ok(())
    }

    /// Unique keys are checked before anything changes. Primary keys never change.
    fn replace(&mut self, model: &Model, keys: &[Key], changed: &[Row]) -> Result<()> {
        let replaced: HashSet<&Key> = keys.iter().collect();

        for (key_index, fields) in model.unique_keys() {
            let mut claimed = HashSet::new();

            for values in changed.iter().filter_map(|row| KeyPart::from_row(row, fields)) {
                let is_held_elsewhere = self.owner(key_index, &values).is_some_and(|owner| !replaced.contains(owner));

                if is_held_elsewhere || !claimed.insert(values) {
                    return Err(violation(model, key_index));
                }
            }
        }

        // Every old row goes first, so rows may swap unique values with each other.
        for key in keys {
            self.remove(model, key);
        }

        for (key, row) in keys.iter().zip(changed) {
            self.store(model, key, row);
        }

        Ok(())
    }

    fn store(&mut self, model: &Model, key: &Key, row: &Row) {
        for (key_index, fields) in model.unique_keys() {
            if let Some(values) = KeyPart::from_row(row, fields) {
                self.owners[key_index].insert(values, key.clone());
            }
        }

        self.rows.insert(key.clone(), row.clone());
    }

    fn remove(&mut self, model: &Model, key: &Key) -> Option<Row> {
        let removed = self.rows.remove(key)?;

        for (key_index, fields) in model.unique_keys() {
            if let Some(values) = KeyPart::from_row(&removed, fields) {
                self.owners[key_index].remove(&values);
            }
        }

        Some(removed)
    }
}

fn assign_id(model: &Model, row: &mut Row, next_id: &mut i64) {
    let Some(auto) = model.auto_field() else { return };

    if row[auto].is_null() {
        row[auto] = Value::Int(*next_id);
    }

    if let Value::Int(id) = row[auto] {
        *next_id = (*next_id).max(id.saturating_add(1));
    }
}

fn primary_key(model: &Model, row: &Row) -> Result<Key> {
    KeyPart::from_row(row, model.primary_key())
        .ok_or_else(|| DbError::query(format!("{}: the primary key cannot be None", model.name)))
}

fn violation(model: &Model, key_index: usize) -> DbError {
    DbError::UniqueViolation { model: model.name.clone(), fields: model.field_names(&model.keys[key_index]) }
}

/// The first key whose every field the filter sets to a value, with those values.
fn pinned_key(model: &Model, filter: &Filter) -> Option<(usize, Key)> {
    let equalities = filter.equalities();
    let pinned_value = |field: &usize| {
        let (_, value) = equalities.iter().find(|(pinned, _)| pinned == field)?;

        KeyPart::from_value(value)
    };

    model
        .keys
        .iter()
        .enumerate()
        .find_map(|(key_index, fields)| Some((key_index, fields.iter().map(pinned_value).collect::<Option<Key>>()?)))
}

//! Filters, sorting and updates evaluated in Rust: the whole engine for the JSON and memory
//! backends, and the part of a Scylla query that CQL cannot express.

use std::cmp::Ordering;

use super::letter_case::fold_text;
use super::{Arithmetic, Change, Comparison, Direction, Filter, Find, TextMatch};
use crate::error::{DbError, Result};
use crate::record::{Row, Value};
use crate::schema::Model;

pub fn matches(filter: &Filter, row: &Row) -> bool {
    evaluate(filter, row) == Some(true)
}

/// SQL's three-valued result: `None` is unknown and does not match.
fn evaluate(filter: &Filter, row: &Row) -> Option<bool> {
    match filter {
        Filter::All => Some(true),
        Filter::And(parts) => combine(parts, row, false),
        Filter::Or(parts) => combine(parts, row, true),
        Filter::Not(negated) => evaluate(negated, row).map(|is_match| !is_match),
        Filter::Null { field, negated } => Some(row[*field].is_null() != *negated),
        Filter::Compare { field, comparison, value } => {
            let ordering = row[*field].compare(value)?;

            Some(match comparison {
                Comparison::Equal => ordering.is_eq(),
                Comparison::Less => ordering.is_lt(),
                Comparison::LessOrEqual => ordering.is_le(),
                Comparison::Greater => ordering.is_gt(),
                Comparison::GreaterOrEqual => ordering.is_ge(),
            })
        }
        Filter::In { field, .. } if row[*field].is_null() => None,
        Filter::In { field, values, negated } => {
            let is_listed = values.iter().any(|value| row[*field].compare(value) == Some(Ordering::Equal));

            Some(is_listed != *negated)
        }
        Filter::Text { field, text_match, text, ignore_case } => {
            let Value::Text(cell) = &row[*field] else { return None };

            if *ignore_case {
                return Some(matches_text(&fold_text(cell), *text_match, &fold_text(text)));
            }

            Some(matches_text(cell, *text_match, text))
        }
    }
}

/// `deciding` is the result that settles the group on its own: false for AND, true for OR.
fn combine(parts: &[Filter], row: &Row, deciding: bool) -> Option<bool> {
    let mut has_unknown = false;

    for part in parts {
        match evaluate(part, row) {
            Some(is_match) if is_match == deciding => return Some(deciding),
            Some(_) => {}
            None => has_unknown = true,
        }
    }

    (!has_unknown).then_some(!deciding)
}

fn matches_text(cell: &str, text_match: TextMatch, text: &str) -> bool {
    match text_match {
        TextMatch::Equals => cell == text,
        TextMatch::Contains => cell.contains(text),
        TextMatch::StartsWith => cell.starts_with(text),
        TextMatch::EndsWith => cell.ends_with(text),
    }
}

pub fn compare_rows(order: &[(usize, Direction)], left: &Row, right: &Row) -> Ordering {
    order
        .iter()
        .map(|&(field, direction)| {
            let ordering = left[field].compare_for_sort(&right[field]);

            if direction == Direction::Descending { ordering.reverse() } else { ordering }
        })
        .find(|ordering| ordering.is_ne())
        .unwrap_or(Ordering::Equal)
}

/// Sorts the matching rows and applies `skip` and `take`.
pub fn paginate(model: &Model, find: &Find, mut rows: Vec<Row>) -> Vec<Row> {
    let order = find.full_order(model);
    rows.sort_by(|left, right| compare_rows(&order, left, right));

    let skip = usize::try_from(find.skip).unwrap_or(usize::MAX);
    let take = find.take.and_then(|take| usize::try_from(take).ok()).unwrap_or(usize::MAX);

    rows.into_iter().skip(skip).take(take).collect()
}

/// Applies `changes` to a copy of `row`. Arithmetic on a null column leaves it null, as SQL does.
pub fn apply(model: &Model, row: &Row, changes: &[Change]) -> Result<Row> {
    let mut updated = row.clone();

    for change in changes {
        match change {
            Change::Set(field, value) => updated[*field] = value.clone(),
            Change::Arithmetic(field, arithmetic, operand) => {
                updated[*field] = calculate(&model.fields[*field].name, &row[*field], *arithmetic, operand)?;
            }
        }
    }

    Ok(updated)
}

fn calculate(name: &str, current: &Value, arithmetic: Arithmetic, operand: &Value) -> Result<Value> {
    match (current, operand) {
        (Value::Null, _) => Ok(Value::Null),
        (Value::Int(current), Value::Int(operand)) => calculate_int(*current, arithmetic, *operand)
            .map(Value::Int)
            .ok_or_else(|| DbError::query(format!("{name}: the result does not fit in a 64-bit integer"))),
        (Value::Float(current), Value::Float(operand)) => calculate_float(*current, arithmetic, *operand)
            .map(Value::Float)
            .ok_or_else(|| DbError::query(format!("{name}: the result does not fit in a 64-bit float"))),
        _ => Err(DbError::query(format!("{name}: arithmetic needs a number"))),
    }
}

fn calculate_int(current: i64, arithmetic: Arithmetic, operand: i64) -> Option<i64> {
    match arithmetic {
        Arithmetic::Increment => current.checked_add(operand),
        Arithmetic::Decrement => current.checked_sub(operand),
        Arithmetic::Multiply => current.checked_mul(operand),
        Arithmetic::Divide => current.checked_div(operand),
    }
}

/// Postgres refuses an infinite float, and JSON cannot carry one back.
fn calculate_float(current: f64, arithmetic: Arithmetic, operand: f64) -> Option<f64> {
    let changed = match arithmetic {
        Arithmetic::Increment => current + operand,
        Arithmetic::Decrement => current - operand,
        Arithmetic::Multiply => current * operand,
        Arithmetic::Divide => current / operand,
    };

    // Adding 0.0 clears a negative zero, as in `Value::from_json`.
    changed.is_finite().then_some(changed + 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_three_valued_logic() {
        let row = vec![Value::Null, Value::Int(5)];
        let unknown = Filter::equal(0, Value::Int(1));
        let is_five = Filter::equal(1, Value::Int(5));

        assert_eq!(evaluate(&unknown, &row), None);
        assert_eq!(evaluate(&Filter::Not(Box::new(unknown.clone())), &row), None);
        assert_eq!(evaluate(&Filter::Or(vec![unknown.clone(), is_five.clone()]), &row), Some(true));
        assert_eq!(evaluate(&Filter::And(vec![unknown, is_five]), &row), None);
    }

    #[test]
    fn sorts_nulls_last_ascending() {
        let order = [(0, Direction::Ascending)];
        let mut rows = vec![vec![Value::Null], vec![Value::Int(2)], vec![Value::Int(1)]];
        rows.sort_by(|left, right| compare_rows(&order, left, right));
        assert_eq!(rows, vec![vec![Value::Int(1)], vec![Value::Int(2)], vec![Value::Null]]);
    }
}

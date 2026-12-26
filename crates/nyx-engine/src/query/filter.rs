use serde_json::{Map, Value as Json};

use crate::error::{DbError, Result};
use crate::record::{Row, Value, check_text};
use crate::schema::{Field, Kind, Model};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comparison {
    Equal,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextMatch {
    Equals,
    Contains,
    StartsWith,
    EndsWith,
}

/// Filters follow SQL's three-valued logic on every backend: a comparison against a null
/// column is unknown, and `NOT unknown` is still unknown, so the row does not match.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Filter {
    #[default]
    All,
    And(Vec<Filter>),
    Or(Vec<Filter>),
    Not(Box<Filter>),
    Compare {
        field: usize,
        comparison: Comparison,
        value: Value,
    },
    In {
        field: usize,
        values: Vec<Value>,
        negated: bool,
    },
    Null {
        field: usize,
        negated: bool,
    },
    /// Case-sensitive equality is a plain `Compare`.
    Text {
        field: usize,
        text_match: TextMatch,
        text: String,
        ignore_case: bool,
    },
}

impl Filter {
    pub fn parse(model: &Model, json: Option<&Json>) -> Result<Self> {
        match json {
            None | Some(Json::Null) => Ok(Self::All),
            Some(Json::Object(conditions)) => parse_conditions(model, conditions),
            Some(other) => Err(DbError::query(format!("where must be a mapping, got {other}"))),
        }
    }

    pub fn and(filters: Vec<Self>) -> Self {
        let mut flattened = Vec::with_capacity(filters.len());

        for filter in filters {
            match filter {
                Self::All => {}
                Self::And(parts) => flattened.extend(parts),
                other => flattened.push(other),
            }
        }

        if flattened.len() > 1 {
            return Self::And(flattened);
        }

        flattened.pop().unwrap_or(Self::All)
    }

    pub fn equal(field: usize, value: Value) -> Self {
        Self::Compare { field, comparison: Comparison::Equal, value }
    }

    /// Equality on every field of a key, with the values `row` holds.
    pub fn for_key(field_indexes: &[usize], row: &Row) -> Self {
        Self::and(field_indexes.iter().map(|&field| Self::equal(field, row[field].clone())).collect())
    }

    /// The parts that must all hold, or the filter itself when it is a single condition.
    pub fn conjuncts(&self) -> &[Self] {
        match self {
            Self::All => &[],
            Self::And(parts) => parts,
            other => std::slice::from_ref(other),
        }
    }

    /// The top-level `field = value` conjuncts, used to recognise unique keys and partitions.
    pub fn equalities(&self) -> Vec<(usize, &Value)> {
        match self {
            Self::Compare { field, comparison: Comparison::Equal, value } => vec![(*field, value)],
            Self::And(parts) => parts.iter().flat_map(Self::equalities).collect(),
            _ => Vec::new(),
        }
    }
}

fn parse_conditions(model: &Model, conditions: &Map<String, Json>) -> Result<Filter> {
    let parts: Vec<Filter> =
        conditions.iter().map(|(name, json)| parse_condition(model, name, json)).collect::<Result<_>>()?;

    Ok(Filter::and(parts))
}

fn parse_condition(model: &Model, name: &str, json: &Json) -> Result<Filter> {
    match name {
        "AND" => Ok(Filter::and(parse_group(model, name, json)?)),
        "OR" if json.is_array() => Ok(Filter::Or(parse_group(model, name, json)?)),
        "OR" => Err(DbError::query("OR takes a list of filters")),
        "NOT" => Ok(Filter::Not(Box::new(Filter::and(parse_group(model, name, json)?)))),
        _ => FieldParser::new(model, name)?.parse(json),
    }
}

fn parse_group(model: &Model, operator: &str, json: &Json) -> Result<Vec<Filter>> {
    let parse_entry = |entry: &Json| match entry {
        Json::Object(conditions) => parse_conditions(model, conditions),
        other => Err(DbError::query(format!("{operator} entries must be mappings, got {other}"))),
    };

    match json {
        Json::Object(conditions) => Ok(vec![parse_conditions(model, conditions)?]),
        Json::Array(entries) => entries.iter().map(parse_entry).collect(),
        other => Err(DbError::query(format!("{operator} takes a filter or a list of filters, got {other}"))),
    }
}

/// Parses the conditions on one field.
struct FieldParser<'model> {
    index: usize,
    field: &'model Field,
}

impl<'model> FieldParser<'model> {
    fn new(model: &'model Model, name: &str) -> Result<Self> {
        let index = model.field_index(name)?;

        Ok(Self { index, field: &model.fields[index] })
    }

    fn error(&self, message: &str) -> DbError {
        DbError::query(format!("{}: {message}", self.field.name))
    }

    fn parse(&self, json: &Json) -> Result<Filter> {
        match json {
            Json::Object(operators) => self.parse_operators(operators),
            _ => self.parse_equals(json, false),
        }
    }

    fn parse_operators(&self, operators: &Map<String, Json>) -> Result<Filter> {
        let ignore_case = self.parse_mode(operators.get("mode"))?;

        let parts: Vec<Filter> = operators
            .iter()
            .filter(|(operator, _)| *operator != "mode")
            .map(|(operator, operand)| self.parse_operator(operator, operand, ignore_case))
            .collect::<Result<_>>()?;

        Ok(Filter::and(parts))
    }

    fn parse_mode(&self, mode: Option<&Json>) -> Result<bool> {
        let Some(mode) = mode else { return Ok(false) };

        match mode.as_str() {
            Some("default") => Ok(false),
            Some("insensitive") if self.field.kind == Kind::Text => Ok(true),
            Some("insensitive") => Err(self.error("ignore_case only applies to str fields")),
            _ => Err(DbError::query(format!("mode must be \"default\" or \"insensitive\", got {mode}"))),
        }
    }

    fn parse_operator(&self, operator: &str, operand: &Json, ignore_case: bool) -> Result<Filter> {
        match operator {
            "equals" => self.parse_equals(operand, ignore_case),
            "not" => self.parse_not(operand, ignore_case),
            "in" => self.parse_in(operator, operand, false),
            "not_in" => self.parse_in(operator, operand, true),
            "lt" => self.parse_ordered(operator, operand, Comparison::Less),
            "lte" => self.parse_ordered(operator, operand, Comparison::LessOrEqual),
            "gt" => self.parse_ordered(operator, operand, Comparison::Greater),
            "gte" => self.parse_ordered(operator, operand, Comparison::GreaterOrEqual),
            "contains" => self.parse_text(operand, TextMatch::Contains, ignore_case),
            "starts_with" => self.parse_text(operand, TextMatch::StartsWith, ignore_case),
            "ends_with" => self.parse_text(operand, TextMatch::EndsWith, ignore_case),
            other => Err(self.error(&format!(
                "unknown operator {other:?} (operators: equals, not, in, not_in, lt, lte, gt, gte, contains, starts_with, ends_with, mode)"
            ))),
        }
    }

    fn parse_equals(&self, operand: &Json, ignore_case: bool) -> Result<Filter> {
        if operand.is_null() {
            return Ok(Filter::Null { field: self.index, negated: false });
        }

        if self.field.kind == Kind::Json {
            return Err(self.error("a field stored as JSON can only be compared with None"));
        }

        Ok(match self.parse_operand(operand)? {
            Value::Text(text) if ignore_case => {
                Filter::Text { field: self.index, text_match: TextMatch::Equals, text, ignore_case }
            }
            value => Filter::equal(self.index, value),
        })
    }

    fn parse_not(&self, operand: &Json, ignore_case: bool) -> Result<Filter> {
        let negated = match operand {
            Json::Null => return Ok(Filter::Null { field: self.index, negated: true }),
            Json::Object(operators) => self.parse_operators(operators)?,
            _ => self.parse_equals(operand, ignore_case)?,
        };

        Ok(Filter::Not(Box::new(negated)))
    }

    fn parse_in(&self, operator: &str, operand: &Json, negated: bool) -> Result<Filter> {
        let Json::Array(entries) = operand else {
            return Err(self.error(&format!("{operator} takes a list")));
        };

        if self.field.kind == Kind::Json {
            return Err(self.error(&format!("JSON fields cannot be used with {operator}")));
        }

        let values = entries.iter().map(|entry| self.parse_operand(entry)).collect::<Result<_>>()?;

        Ok(Filter::In { field: self.index, values, negated })
    }

    fn parse_ordered(&self, operator: &str, operand: &Json, comparison: Comparison) -> Result<Filter> {
        if !self.field.kind.is_ordered() {
            return Err(self.error(&format!("{} fields cannot be compared with {operator}", self.field.kind.name())));
        }

        Ok(Filter::Compare { field: self.index, comparison, value: self.parse_operand(operand)? })
    }

    fn parse_text(&self, operand: &Json, text_match: TextMatch, ignore_case: bool) -> Result<Filter> {
        if self.field.kind != Kind::Text {
            return Err(self.error("text can only be searched in str fields"));
        }

        let Json::String(text) = operand else {
            return Err(self.error("a text search takes a string"));
        };
        let text = check_text(self.field, text)?.to_owned();

        Ok(Filter::Text { field: self.index, text_match, text, ignore_case })
    }

    fn parse_operand(&self, operand: &Json) -> Result<Value> {
        if operand.is_null() {
            return Err(self.error("only equals and not accept None"));
        }

        Value::from_json(self.field, operand)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::Schema;
    use serde_json::json;

    fn schema() -> Schema {
        Schema::from_json(
            br#"{"models":[{"name":"M","table":"m","primary_key":["id"],"fields":[
                {"name":"id","column":"id","kind":"int"},
                {"name":"name","column":"name","kind":"text","nullable":true},
                {"name":"tags","column":"tags","kind":"json"}]}]}"#,
        )
        .unwrap()
    }

    #[test]
    fn parses_operators_and_groups() {
        let schema = schema();
        let model = schema.model("M").unwrap();

        let filter = Filter::parse(model, Some(&json!({"id": {"gte": 3, "not": 9}, "name": null}))).unwrap();
        assert_eq!(
            filter,
            Filter::And(vec![
                Filter::Compare { field: 0, comparison: Comparison::GreaterOrEqual, value: Value::Int(3) },
                Filter::Not(Box::new(Filter::equal(0, Value::Int(9)))),
                Filter::Null { field: 1, negated: false },
            ])
        );

        let either = json!({"OR": [{"name": {"contains": "a", "mode": "insensitive"}}, {"id": 1}]});
        let filter = Filter::parse(model, Some(&either)).unwrap();
        assert!(matches!(filter, Filter::Or(ref parts) if parts.len() == 2));
    }

    #[test]
    fn rejects_bad_filters() {
        let schema = schema();
        let model = schema.model("M").unwrap();

        for bad in [
            json!({"nope": 1}),
            json!({"id": {"like": 1}}),
            json!({"id": {"contains": "1"}}),
            json!({"tags": ["a"]}),
            json!({"id": {"lt": null}}),
        ] {
            assert!(Filter::parse(model, Some(&bad)).is_err(), "{bad}");
        }
    }
}

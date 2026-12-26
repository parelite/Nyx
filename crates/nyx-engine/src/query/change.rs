use serde_json::{Map, Value as Json};

use crate::error::{DbError, Result};
use crate::record::Value;
use crate::schema::{Field, Kind, Model};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arithmetic {
    Increment,
    Decrement,
    Multiply,
    Divide,
}

/// A new value for one field, given by its index in the model.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Set(usize, Value),
    Arithmetic(usize, Arithmetic, Value),
}

impl Change {
    pub fn field(&self) -> usize {
        match self {
            Self::Set(field, _) | Self::Arithmetic(field, _, _) => *field,
        }
    }

    pub fn is_arithmetic(&self) -> bool {
        matches!(self, Self::Arithmetic(..))
    }

    pub fn parse_all(model: &Model, json: &Json) -> Result<Vec<Self>> {
        let Json::Object(changes) = json else {
            return Err(DbError::query(format!("update data must be a mapping, got {json}")));
        };

        changes.iter().map(|(name, change)| Self::parse(model, name, change)).collect()
    }

    fn parse(model: &Model, name: &str, json: &Json) -> Result<Self> {
        let index = model.field_index(name)?;
        let field = &model.fields[index];

        if model.primary_key().contains(&index) {
            return Err(DbError::query(format!(
                "{name} is part of the primary key and cannot be updated; delete the record and create a new one"
            )));
        }

        match json {
            Json::Object(operators) if field.kind != Kind::Json => Self::parse_operator(index, field, operators),
            _ => Ok(Self::Set(index, Value::from_json(field, json)?)),
        }
    }

    fn parse_operator(index: usize, field: &Field, operators: &Map<String, Json>) -> Result<Self> {
        let name = &field.name;
        let mut operators = operators.iter();

        let (Some((operator, operand)), None) = (operators.next(), operators.next()) else {
            return Err(DbError::query(format!(
                "{name}: give exactly one of set, increment, decrement, multiply, divide"
            )));
        };

        let arithmetic = match operator.as_str() {
            "set" => return Ok(Self::Set(index, Value::from_json(field, operand)?)),
            "increment" => Arithmetic::Increment,
            "decrement" => Arithmetic::Decrement,
            "multiply" => Arithmetic::Multiply,
            "divide" => Arithmetic::Divide,
            other => return Err(DbError::query(format!("{name}: unknown update operator {other:?}"))),
        };

        if !field.kind.is_numeric() {
            return Err(DbError::query(format!("{name}: {operator} only applies to int and float fields")));
        }

        if operand.is_null() {
            return Err(DbError::query(format!("{name}: arithmetic needs a number")));
        }

        let operand = Value::from_json(field, operand)?;

        if arithmetic == Arithmetic::Divide && matches!(operand, Value::Int(0) | Value::Float(0.0)) {
            return Err(DbError::query(format!("{name}: division by zero")));
        }

        Ok(Self::Arithmetic(index, arithmetic, operand))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::Schema;
    use serde_json::json;

    #[test]
    fn parses_updates() {
        let schema = Schema::from_json(
            br#"{"models":[{"name":"M","table":"m","primary_key":["id"],"fields":[
                {"name":"id","column":"id","kind":"int"},
                {"name":"name","column":"name","kind":"text","nullable":true},
                {"name":"tags","column":"tags","kind":"json"}]}]}"#,
        )
        .unwrap();
        let model = schema.model("M").unwrap();

        assert!(Change::parse_all(model, &json!({"id": 2})).is_err());
        assert!(Change::parse_all(model, &json!({"name": {"increment": 1}})).is_err());
        let changes = Change::parse_all(model, &json!({"tags": {"increment": 1}})).unwrap();
        assert_eq!(changes, vec![Change::Set(2, Value::Json(json!({"increment": 1})))]);
    }
}

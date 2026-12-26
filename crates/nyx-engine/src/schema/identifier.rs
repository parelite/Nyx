use crate::error::{DbError, Result};

/// Names are quoted when used, and also restricted to plain identifiers, so a model definition
/// can never smuggle SQL or CQL into a statement. 48 is Scylla's table name limit.
pub fn check_identifier(name: &str, role: &str) -> Result<()> {
    let has_valid_start = name.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_');
    let has_valid_characters = name.chars().all(|character| character.is_ascii_alphanumeric() || character == '_');

    if has_valid_start && has_valid_characters && name.len() <= 48 {
        return Ok(());
    }

    Err(DbError::schema(format!(
        "{role} name {name:?} must start with a letter or underscore, contain only letters, digits and underscores, and be at most 48 characters"
    )))
}

pub fn quote(name: &str) -> String {
    format!("\"{name}\"")
}

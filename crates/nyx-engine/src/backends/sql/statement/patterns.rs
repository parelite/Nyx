//! User text as LIKE, GLOB and regular expression patterns that match it literally.

use crate::query::letter_case::variants;

pub fn escape_like(text: &str) -> String {
    text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

pub fn escape_glob(text: &str) -> String {
    text.chars().map(escape_glob_character).collect()
}

fn escape_glob_character(character: char) -> String {
    if matches!(character, '*' | '?' | '[') {
        return format!("[{character}]");
    }

    character.to_string()
}

/// `text` as a GLOB in which each character also matches its other cases.
pub fn glob_ignoring_case(text: &str) -> String {
    text.chars()
        .map(|character| match variants(character).as_slice() {
            [only] => escape_glob_character(*only),
            // Case variants are letters and signs, never `]`, `^` or `-`, so no escaping inside.
            cases => format!("[{}]", cases.iter().collect::<String>()),
        })
        .collect()
}

/// `text` as a Postgres regular expression in which each character also matches its other cases.
pub fn regex_ignoring_case(text: &str) -> String {
    text.chars()
        .map(|character| match variants(character).as_slice() {
            [only] => escape_regex_character(*only),
            cases => format!("[{}]", cases.iter().copied().map(escape_regex_character).collect::<String>()),
        })
        .collect()
}

/// Only ASCII punctuation is escaped: nothing else is special, and a backslash before a letter
/// or digit can be an escape of its own, such as `\d`.
fn escape_regex_character(character: char) -> String {
    if character.is_ascii() && !character.is_ascii_alphanumeric() {
        return format!("\\{character}");
    }

    character.to_string()
}

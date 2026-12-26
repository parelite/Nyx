//! Case-insensitive text matching that gives the same answer on every backend.
//!
//! `SQLite` only folds ASCII and Postgres follows the database locale, so the engine decides
//! instead: two characters match when they fold to the same character, and SQL backends receive
//! that as explicit character classes (`[eE]`) rather than as a case rule.
//!
//! Mappings that change the length, such as `ß` to `SS`, are left out, because a class can only
//! stand for one character.

use std::collections::HashMap;
use std::sync::LazyLock;

/// Every character, grouped by its fold, for the groups with more than one member. Built once,
/// on the first case-insensitive query; it scans every code point, which takes milliseconds.
static GROUPS: LazyLock<HashMap<char, Vec<char>>> = LazyLock::new(|| {
    let mut groups: HashMap<char, Vec<char>> = HashMap::new();

    for character in '\0'..=char::MAX {
        let folded = fold(character);

        if folded != character {
            groups.entry(folded).or_default().push(character);
        }
    }

    for (&folded, members) in &mut groups {
        if fold(folded) == folded {
            members.push(folded);
        }

        members.sort_unstable();
    }

    groups.retain(|_, members| members.len() > 1);
    groups
});

/// Lowercase of the uppercase, so `ς`, `σ` and `Σ`, or `K` and the Kelvin sign, agree. This is
/// Unicode's simple case folding, dotless `ı` included, which Unicode keeps apart from `i`.
fn fold(character: char) -> char {
    if character == 'ı' {
        return character;
    }

    let upper = only_character(character.to_uppercase()).unwrap_or(character);

    only_character(upper.to_lowercase()).unwrap_or(upper)
}

fn only_character(mut characters: impl Iterator<Item = char>) -> Option<char> {
    let first = characters.next()?;

    characters.next().is_none().then_some(first)
}

pub fn fold_text(text: &str) -> String {
    text.chars().map(fold).collect()
}

/// The characters that match `character` ignoring case, itself included, in code point order.
pub fn variants(character: char) -> Vec<char> {
    GROUPS.get(&fold(character)).cloned().unwrap_or_else(|| vec![character])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_beyond_ascii() {
        assert_eq!(variants('e'), ['E', 'e']);
        assert_eq!(variants('É'), ['É', 'é']);
        assert_eq!(variants('σ'), ['Σ', 'ς', 'σ'], "final sigma folds with sigma");
        assert_eq!(variants('k'), ['K', 'k', '\u{212A}'], "the Kelvin sign is a K");
        assert_eq!(variants('1'), ['1']);
        assert_eq!(variants('ß'), ['ß', 'ẞ'], "no length-changing mapping to SS");
        assert_eq!(fold_text("ΟΔΟΣ"), fold_text("οδος"));
        assert_eq!(variants('ı'), ['ı'], "dotless i stays apart, as in Unicode case folding");
        assert_eq!(variants('i'), ['I', 'i']);
    }

    /// The SQL classes and the in-memory comparison must be the same relation.
    #[test]
    fn variants_are_exactly_the_characters_with_the_same_fold() {
        for character in '\0'..=char::MAX {
            let folded = fold(character);
            let matching = variants(character);
            assert!(matching.contains(&character), "{character:?}");
            assert!(matching.iter().all(|&variant| fold(variant) == folded), "{character:?}: {matching:?}");
        }
        for (folded, group) in GROUPS.iter() {
            assert!(group.iter().all(|&member| fold(member) == *folded));
        }
    }
}

//! String-id lookup shared by the registries: validates ids and resolves ids and aliases to
//! dense runtime ids.

use std::collections::HashMap;

#[derive(Debug, thiserror::Error)]
pub enum NameError {
    #[error("invalid id `{0}`: use lowercase letters, digits and `_`")]
    Invalid(String),
    #[error("duplicate id or alias `{0}`")]
    Duplicate(String),
}

#[derive(Debug)]
pub(crate) struct NameTable<I> {
    map: HashMap<String, I>,
}

impl<I> Default for NameTable<I> {
    fn default() -> Self {
        Self { map: HashMap::new() }
    }
}

impl<I: Copy> NameTable<I> {
    /// Registers `id` and its aliases for `value`. Nothing is inserted if any name is invalid
    /// or already taken.
    pub fn insert(&mut self, id: &str, aliases: &[String], value: I) -> Result<(), NameError> {
        let names = || std::iter::once(id).chain(aliases.iter().map(String::as_str));
        for (i, name) in names().enumerate() {
            if !is_valid_id(name) {
                return Err(NameError::Invalid(name.to_owned()));
            }
            if self.map.contains_key(name) || names().take(i).any(|n| n == name) {
                return Err(NameError::Duplicate(name.to_owned()));
            }
        }
        for name in names() {
            self.map.insert(name.to_owned(), value);
        }
        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<I> {
        self.map.get(name).copied()
    }
}

pub(crate) fn is_valid_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_is_all_or_nothing() {
        let mut t = NameTable::default();
        t.insert("a", &[], 1).unwrap();
        assert!(matches!(t.insert("b", &["a".into()], 2), Err(NameError::Duplicate(_))));
        assert_eq!(t.get("b"), None, "failed insert leaves no trace");
        assert!(matches!(t.insert("c", &["c".into()], 3), Err(NameError::Duplicate(_))));
        assert!(matches!(t.insert("Bad", &[], 4), Err(NameError::Invalid(_))));
        t.insert("d", &["old_d".into()], 5).unwrap();
        assert_eq!(t.get("old_d"), Some(5));
    }
}

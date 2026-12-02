use serde::{Deserialize, Deserializer, Serialize};
use thiserror::Error;

use crate::read_session::TableSort;

pub const MAX_SORT_KEYS: usize = 3;

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum SortKeysError {
    #[error("Sorting supports at most 3 columns. Remove one before adding another.")]
    TooMany,
    #[error("A column can appear only once in a sort.")]
    Duplicate,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
pub struct SortKeys(Vec<TableSort>);

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredSort {
    Many(Vec<TableSort>),
    One(TableSort),
}

impl<'de> Deserialize<'de> for SortKeys {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let keys = match StoredSort::deserialize(deserializer)? {
            StoredSort::Many(keys) => keys,
            StoredSort::One(key) => vec![key],
        };
        Self::new(keys).map_err(serde::de::Error::custom)
    }
}

impl SortKeys {
    pub fn new(keys: Vec<TableSort>) -> Result<Self, SortKeysError> {
        if keys.len() > MAX_SORT_KEYS {
            return Err(SortKeysError::TooMany);
        }
        let repeated = keys
            .iter()
            .enumerate()
            .any(|(index, key)| keys[..index].iter().any(|earlier| earlier.column == key.column));
        if repeated {
            return Err(SortKeysError::Duplicate);
        }
        Ok(Self(keys))
    }

    pub fn single(column: impl Into<String>, ascending: bool) -> Self {
        Self(vec![TableSort {
            column: column.into(),
            ascending,
        }])
    }

    pub fn keys(&self) -> &[TableSort] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn primary(&self) -> Option<&TableSort> {
        self.0.first()
    }

    pub fn ascending_for(&self, column: &str) -> Option<bool> {
        self.0.iter().find(|key| key.column == column).map(|key| key.ascending)
    }

    pub fn position(&self, column: &str) -> Option<usize> {
        self.0.iter().position(|key| key.column == column)
    }

    pub fn cycled(&self, column: &str) -> Result<Self, SortKeysError> {
        let mut keys = self.0.clone();
        match keys.iter().position(|key| key.column == column) {
            None => keys.push(TableSort {
                column: column.to_owned(),
                ascending: true,
            }),
            Some(index) if keys[index].ascending => keys[index].ascending = false,
            Some(index) => {
                keys.remove(index);
            }
        }
        Self::new(keys)
    }

    pub fn replaced_by(column: &str, ascending: Option<bool>) -> Self {
        ascending.map_or_else(Self::default, |ascending| Self::single(column, ascending))
    }

    pub fn without(&self, column: &str) -> Self {
        Self(self.0.iter().filter(|key| key.column != column).cloned().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(column: &str, ascending: bool) -> TableSort {
        TableSort {
            column: column.into(),
            ascending,
        }
    }

    #[test]
    fn cycling_adds_ascending_then_descending_then_removes_in_place() {
        let keys = SortKeys::single("a", true).cycled("b").unwrap();
        assert_eq!(keys.keys(), [key("a", true), key("b", true)]);
        let keys = keys.cycled("a").unwrap();
        assert_eq!(keys.keys(), [key("a", false), key("b", true)]);
        let keys = keys.cycled("a").unwrap();
        assert_eq!(keys.keys(), [key("b", true)]);
    }

    #[test]
    fn a_fourth_key_is_refused_and_the_old_sort_is_untouched() {
        let keys = SortKeys::new(vec![key("a", true), key("b", true), key("c", true)]).unwrap();
        assert_eq!(keys.cycled("d"), Err(SortKeysError::TooMany));
        assert_eq!(keys.cycled("c").unwrap().len(), 3);
        assert_eq!(SortKeys::new(vec![key("a", true); 4]), Err(SortKeysError::TooMany));
    }

    #[test]
    fn duplicate_columns_are_refused() {
        assert_eq!(
            SortKeys::new(vec![key("a", true), key("a", false)]),
            Err(SortKeysError::Duplicate)
        );
    }

    #[test]
    fn a_plain_click_replaces_every_key() {
        assert_eq!(SortKeys::replaced_by("a", Some(false)), SortKeys::single("a", false));
        assert!(SortKeys::replaced_by("a", None).is_empty());
    }

    #[test]
    fn removing_a_column_keeps_the_order_of_the_rest() {
        let keys = SortKeys::new(vec![key("a", true), key("b", false), key("c", true)]).unwrap();
        assert_eq!(keys.without("b").keys(), [key("a", true), key("c", true)]);
        assert_eq!(keys.position("c"), Some(2));
        assert_eq!(keys.ascending_for("b"), Some(false));
    }

    #[test]
    fn a_persisted_single_key_value_still_loads() {
        let stored: SortKeys = serde_json::from_str(r#"{"column":"name","ascending":false}"#).unwrap();
        assert_eq!(stored, SortKeys::single("name", false));
    }

    #[test]
    fn a_list_round_trips_and_an_oversized_list_is_refused() {
        let keys = SortKeys::new(vec![key("a", true), key("b", false)]).unwrap();
        let text = serde_json::to_string(&keys).unwrap();
        assert_eq!(serde_json::from_str::<SortKeys>(&text).unwrap(), keys);
        let oversized = r#"[{"column":"a","ascending":true},{"column":"b","ascending":true},{"column":"c","ascending":true},{"column":"d","ascending":true}]"#;
        assert!(serde_json::from_str::<SortKeys>(oversized).is_err());
    }
}

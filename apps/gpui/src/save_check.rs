use std::collections::HashMap;

use bookie_results::value_exact::exact_equal;

use crate::model::{Cell, ColumnMeta};
use crate::source::ResultSource;

#[derive(Debug, Clone, PartialEq)]
pub struct CellCheck {
    pub key: Vec<Cell>,
    pub column: usize,
    pub value: Cell,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SaveCheck {
    pub matched: usize,
    pub differ: usize,
    pub unseen: usize,
}

pub fn key_columns(columns: &[ColumnMeta]) -> Vec<usize> {
    columns
        .iter()
        .enumerate()
        .filter(|(_, column)| column.primary_key)
        .map(|(at, _)| at)
        .collect()
}

pub fn cell_checks<'a>(
    keys: &[usize],
    edits: impl IntoIterator<Item = (&'a [Cell], usize, &'a Cell)>,
) -> Vec<CellCheck> {
    if keys.is_empty() {
        return Vec::new();
    }
    edits
        .into_iter()
        .map(|(row, column, value)| CellCheck {
            key: keys
                .iter()
                .map(|at| row.get(*at).cloned().unwrap_or(Cell::Null))
                .collect(),
            column,
            value: value.clone(),
        })
        .collect()
}

fn fingerprint<'a>(cells: impl Iterator<Item = &'a Cell>) -> String {
    format!("{:?}", cells.collect::<Vec<_>>())
}

fn read_back_equal(read: &Cell, written: &Cell) -> bool {
    exact_equal(read, written)
        || matches!((read, written), (Cell::Decimal(r), Cell::Decimal(w)) if r == w && r.scale() >= w.scale())
}

pub fn verify(source: &dyn ResultSource, keys: &[usize], checks: &[CellCheck]) -> SaveCheck {
    let mut wanted: HashMap<String, Vec<&CellCheck>> = HashMap::new();
    for check in checks {
        wanted.entry(fingerprint(check.key.iter())).or_default().push(check);
    }
    let mut result = SaveCheck::default();
    for index in 0..source.total() {
        if wanted.is_empty() {
            break;
        }
        let owned;
        let row = match source.row_ref(index) {
            Some(row) => row,
            None => {
                owned = source.row(index);
                &owned[..]
            }
        };
        let Some(found) = wanted.remove(&fingerprint(keys.iter().filter_map(|at| row.get(*at)))) else {
            continue;
        };
        for check in found {
            if row
                .get(check.column)
                .is_some_and(|read| read_back_equal(read, &check.value))
            {
                result.matched += 1;
            } else {
                result.differ += 1;
            }
        }
    }
    result.unseen = wanted.values().map(Vec::len).sum();
    result
}

impl SaveCheck {
    pub fn warning(&self) -> Option<String> {
        if self.differ > 0 {
            return Some(format!(
                "{} read back with a different value; the database changed {} (a trigger, default or rounding). Check those rows before editing again.",
                crate::counts::count_noun(self.differ as u64, "saved cell", "saved cells"),
                if self.differ == 1 { "it" } else { "them" }
            ));
        }
        (self.unseen > 0).then(|| {
            format!(
                "{} not in the reloaded rows, so {} not checked",
                crate::counts::count_noun(self.unseen as u64, "saved row is", "saved rows are"),
                if self.unseen == 1 { "it was" } else { "they were" }
            )
        })
    }
}

#[cfg(test)]
#[path = "save_check_tests.rs"]
mod tests;

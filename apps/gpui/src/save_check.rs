use std::collections::HashMap;

use bookie_app_services::save_readback::read_back_equal;
pub use bookie_app_services::save_readback::{CellCheck, SaveCheck};

use crate::model::{Cell, ColumnMeta};
use crate::source::ResultSource;

fn key_columns(columns: &[ColumnMeta]) -> Vec<(usize, &str)> {
    let mut keys = columns
        .iter()
        .enumerate()
        .filter(|(_, column)| column.primary_key)
        .map(|(index, column)| (index, column.name.as_str()))
        .collect::<Vec<_>>();
    keys.sort_unstable_by_key(|(_, name)| *name);
    keys
}

pub fn cell_checks<'a>(
    columns: &[ColumnMeta],
    edits: impl IntoIterator<Item = (&'a [Cell], usize, &'a Cell)>,
) -> Vec<CellCheck> {
    let keys = key_columns(columns);
    if keys.is_empty() {
        return Vec::new();
    }
    edits
        .into_iter()
        .filter_map(|(row, column, value)| {
            Some(CellCheck {
                key: keys
                    .iter()
                    .map(|&(index, name)| Some((name.to_owned(), row.get(index)?.clone())))
                    .collect::<Option<_>>()?,
                column: columns.get(column)?.name.clone(),
                value: value.clone(),
            })
        })
        .collect()
}

fn fingerprint<'a>(cells: impl Iterator<Item = &'a Cell>) -> String {
    format!("{:?}", cells.collect::<Vec<_>>())
}

pub fn verify(source: &dyn ResultSource, checks: &[CellCheck]) -> SaveCheck {
    let columns = source.columns();
    let positions: HashMap<_, _> = columns
        .iter()
        .enumerate()
        .map(|(index, column)| (column.name.as_str(), index))
        .collect();
    let keys = key_columns(columns);
    let mut result = SaveCheck {
        unseen: checks.len(),
        ..SaveCheck::default()
    };
    if keys.is_empty() || positions.len() != columns.len() {
        return result;
    }

    let mut wanted: HashMap<String, Vec<(usize, &Cell)>> = HashMap::new();
    for check in checks {
        if check.key.len() == keys.len()
            && check
                .key
                .iter()
                .zip(&keys)
                .all(|((expected, _), (_, actual))| expected == actual)
            && let Some(&column) = positions.get(check.column.as_str())
        {
            wanted
                .entry(fingerprint(check.key.iter().map(|(_, value)| value)))
                .or_default()
                .push((column, &check.value));
        }
    }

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
        let Some(found) = wanted.remove(&fingerprint(keys.iter().filter_map(|(at, _)| row.get(*at)))) else {
            continue;
        };
        result.unseen -= found.len();
        for (column, expected) in found {
            if row.get(column).is_some_and(|read| read_back_equal(read, expected)) {
                result.matched += 1;
            } else {
                result.differ += 1;
            }
        }
    }
    result
}

pub fn warning(check: &SaveCheck) -> Option<String> {
    let mismatch = (check.differ > 0).then(|| {
        format!(
            "{} read back with a different value. Check the affected rows before editing again",
            crate::counts::count_noun(check.differ as u64, "saved cell", "saved cells"),
        )
    });
    let unseen = (check.unseen > 0).then(|| {
        format!(
            "{} could not be matched in the read-back, so {} not checked",
            crate::counts::count_noun(check.unseen as u64, "saved cell", "saved cells"),
            if check.unseen == 1 { "it was" } else { "they were" },
        )
    });
    match (mismatch, unseen) {
        (Some(mismatch), Some(unseen)) => Some(format!("{mismatch}. {unseen}")),
        (Some(message), None) | (None, Some(message)) => Some(message),
        (None, None) => None,
    }
}

#[cfg(test)]
#[path = "save_check_tests.rs"]
mod tests;

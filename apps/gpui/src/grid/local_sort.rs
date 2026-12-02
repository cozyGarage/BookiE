use std::cmp::Ordering;

use bookie_app_services::sort_keys::SortKeys;
use bookie_core::{Value, ValueSortKind};
use bookie_gpui::model::ColumnMeta;
use bookie_gpui::source::ResultSource;
use tokio_util::sync::CancellationToken;

pub(crate) const MAX_LOCAL_SORT_ROWS: u64 = 100_000;

pub(crate) fn resolve_keys(
    columns: &[ColumnMeta],
    keys: &SortKeys,
    hint: Option<usize>,
) -> Result<Vec<(usize, bool)>, String> {
    keys.keys()
        .iter()
        .map(|key| {
            let mut matching = columns
                .iter()
                .enumerate()
                .filter(|(_, column)| column.name == key.column)
                .map(|(index, _)| index);
            let index = match (matching.next(), matching.next()) {
                (Some(_), Some(_)) => hint.filter(|hint| columns.get(*hint).is_some_and(|c| c.name == key.column)),
                (found, _) => found,
            };
            index
                .map(|index| (index, key.ascending))
                .ok_or_else(|| format!("the result has no unambiguous column {}", key.column))
        })
        .collect()
}

pub(crate) fn resort_loaded(
    source: &dyn ResultSource,
    sort: &SortKeys,
    cancel: &CancellationToken,
) -> Option<Vec<u32>> {
    let keys = resolve_keys(source.columns(), sort, None).ok()?;
    if source.is_partial() || source.total() > MAX_LOCAL_SORT_ROWS {
        return None;
    }
    let indices = (0..source.total() as u32).collect();
    sorted_source_indices(source, indices, &keys, cancel).ok()
}

pub(crate) fn sorted_source_indices(
    source: &dyn ResultSource,
    source_indices: Vec<u32>,
    keys: &[(usize, bool)],
    cancel: &CancellationToken,
) -> Result<Vec<u32>, &'static str> {
    let mut kinds = vec![None; keys.len()];
    let mut values: Vec<(u32, Vec<&Value>)> = Vec::with_capacity(source_indices.len());
    for index in source_indices {
        if cancel.is_cancelled() {
            return Err("canceled the operation");
        }
        let row = source
            .row_ref(u64::from(index))
            .ok_or("this result does not expose sortable row values")?;
        let mut row_keys = Vec::with_capacity(keys.len());
        for (&(column, _), kind) in keys.iter().zip(&mut kinds) {
            let value = row
                .get(column)
                .ok_or("this result does not expose sortable row values")?;
            check_sortable(value, kind)?;
            row_keys.push(value);
        }
        values.push((index, row_keys));
    }
    values.sort_by(|(_, left), (_, right)| compare_rows(left, right, keys));
    if cancel.is_cancelled() {
        return Err("canceled the operation");
    }
    Ok(values.into_iter().map(|(index, _)| index).collect())
}

fn check_sortable(value: &Value, kind: &mut Option<ValueSortKind>) -> Result<(), &'static str> {
    if matches!(value, Value::Float(value) if !value.is_finite()) {
        return Err("this column contains non-finite numbers that cannot be sorted safely");
    }
    if matches!(value, Value::Null) {
        return Ok(());
    }
    let Some(current_kind) = value.sort_kind() else {
        return Err("this column contains values that cannot be sorted safely");
    };
    if kind.is_some_and(|previous| previous != current_kind) {
        return Err("this column contains mixed value types and cannot be sorted safely");
    }
    *kind = Some(current_kind);
    Ok(())
}

fn compare_rows(left: &[&Value], right: &[&Value], keys: &[(usize, bool)]) -> Ordering {
    keys.iter()
        .zip(left.iter().zip(right))
        .map(|(&(_, ascending), (left, right))| compare_values(left, right, ascending))
        .find(|ordering| ordering.is_ne())
        .unwrap_or(Ordering::Equal)
}

fn compare_values(left: &Value, right: &Value, ascending: bool) -> Ordering {
    left.compare_for_sort(right, ascending).unwrap_or(Ordering::Equal)
}

#[cfg(test)]
mod tests {
    use super::{SortKeys, resolve_keys, sorted_source_indices};
    use bookie_core::Value;
    use bookie_gpui::model::{ColumnMeta, Diff, FindResult, Predicate};
    use bookie_gpui::source::ResultSource;
    use rust_decimal::Decimal;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio_util::sync::CancellationToken;

    struct Rows(Vec<Vec<Value>>, AtomicUsize);

    impl ResultSource for Rows {
        fn columns(&self) -> &[ColumnMeta] {
            &[]
        }

        fn total(&self) -> u64 {
            self.0.len() as u64
        }

        fn row(&self, index: u64) -> Vec<Value> {
            self.0.get(index as usize).cloned().unwrap_or_default()
        }

        fn row_ref(&self, index: u64) -> Option<&[Value]> {
            self.1.fetch_add(1, Ordering::Relaxed);
            self.0.get(index as usize).map(Vec::as_slice)
        }

        fn find(&self, _: &str, _: usize, _: &CancellationToken) -> Result<FindResult, &'static str> {
            Err("not used by sort tests")
        }

        fn filter(&self, _: &Predicate, _: &CancellationToken) -> Result<Vec<u32>, &'static str> {
            Err("not used by sort tests")
        }

        fn compare(&self, _: bool, _: &CancellationToken) -> Result<Diff, &'static str> {
            Err("not used by sort tests")
        }
    }

    fn rows(values: Vec<Value>) -> Rows {
        Rows(
            values.into_iter().map(|value| vec![value]).collect(),
            AtomicUsize::new(0),
        )
    }

    #[test]
    fn text_sort_is_stable_null_last_and_reads_values_without_loading_rows() {
        let source = rows(vec![
            Value::Text("pear".into()),
            Value::Null,
            Value::Text("apple".into()),
            Value::Text("apple".into()),
        ]);
        let order = sorted_source_indices(&source, vec![0, 1, 2, 3], &[(0, true)], &CancellationToken::new()).unwrap();
        assert_eq!(order, vec![2, 3, 0, 1]);
        assert_eq!(source.1.load(Ordering::Relaxed), 4);
    }

    #[test]
    fn numeric_sort_is_descending_with_null_last() {
        let source = rows(vec![Value::Int(3), Value::Null, Value::Int(-1), Value::Int(10)]);
        let order = sorted_source_indices(&source, vec![0, 1, 2, 3], &[(0, false)], &CancellationToken::new()).unwrap();
        assert_eq!(order, vec![3, 0, 2, 1]);
    }

    #[test]
    fn decimal_sort_keeps_native_precision() {
        let low = Decimal::from_str_exact("1.0000000000000000001").unwrap();
        let high = Decimal::from_str_exact("1.0000000000000000002").unwrap();
        let source = rows(vec![Value::Decimal(high), Value::Decimal(low)]);
        let order = sorted_source_indices(&source, vec![0, 1], &[(0, true)], &CancellationToken::new()).unwrap();
        assert_eq!(order, vec![1, 0]);
    }

    #[test]
    fn float_sort_uses_the_shared_total_order_for_signed_zero() {
        let source = rows(vec![Value::Float(0.0), Value::Float(-0.0), Value::Float(1.0)]);
        let order = sorted_source_indices(&source, vec![0, 1, 2], &[(0, true)], &CancellationToken::new()).unwrap();
        assert_eq!(order, vec![1, 0, 2]);
    }

    #[test]
    fn float_sort_refuses_non_finite_values_with_engine_specific_ordering() {
        for value in [
            Value::Float(f64::NAN),
            Value::Float(f64::INFINITY),
            Value::Float(f64::NEG_INFINITY),
        ] {
            let source = rows(vec![Value::Float(1.0), value]);
            assert!(sorted_source_indices(&source, vec![0, 1], &[(0, true)], &CancellationToken::new()).is_err());
        }
    }

    #[test]
    fn unsupported_and_mixed_types_are_refused_without_lossy_string_ordering() {
        let mixed = rows(vec![Value::Int(1), Value::Text("2".into())]);
        assert!(sorted_source_indices(&mixed, vec![0, 1], &[(0, true)], &CancellationToken::new()).is_err());
        let json = rows(vec![Value::Json(Box::new(serde_json::json!({"a": 1})))]);
        assert!(sorted_source_indices(&json, vec![0], &[(0, true)], &CancellationToken::new()).is_err());
    }

    fn pairs(values: Vec<(Value, Value)>) -> Rows {
        Rows(
            values.into_iter().map(|(a, b)| vec![a, b]).collect(),
            AtomicUsize::new(0),
        )
    }

    #[test]
    fn two_keys_break_ties_with_the_second_key_in_its_own_direction() {
        let source = pairs(vec![
            (Value::Text("b".into()), Value::Int(1)),
            (Value::Text("a".into()), Value::Int(1)),
            (Value::Text("a".into()), Value::Int(2)),
            (Value::Text("b".into()), Value::Int(2)),
            (Value::Text("a".into()), Value::Null),
        ]);
        let cancel = CancellationToken::new();
        let order = sorted_source_indices(&source, vec![0, 1, 2, 3, 4], &[(0, true), (1, false)], &cancel).unwrap();
        assert_eq!(order, vec![2, 1, 4, 3, 0]);
        let order = sorted_source_indices(&source, vec![0, 1, 2, 3, 4], &[(0, false), (1, true)], &cancel).unwrap();
        assert_eq!(order, vec![0, 3, 1, 2, 4]);
    }

    #[test]
    fn rows_equal_on_every_key_keep_their_source_order() {
        let source = pairs(vec![
            (Value::Int(1), Value::Int(1)),
            (Value::Int(1), Value::Int(1)),
            (Value::Int(0), Value::Int(9)),
        ]);
        let order = sorted_source_indices(
            &source,
            vec![0, 1, 2],
            &[(0, true), (1, true)],
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(order, vec![2, 0, 1]);
    }

    #[test]
    fn a_later_key_with_mixed_types_refuses_the_whole_sort() {
        let source = pairs(vec![
            (Value::Int(1), Value::Int(1)),
            (Value::Int(2), Value::Text("x".into())),
        ]);
        assert!(
            sorted_source_indices(&source, vec![0, 1], &[(0, true), (1, true)], &CancellationToken::new()).is_err()
        );
    }

    #[test]
    fn key_names_resolve_to_columns_and_a_duplicate_name_needs_the_clicked_index() {
        let columns = |names: &[&str]| -> Vec<ColumnMeta> {
            names
                .iter()
                .map(|name| ColumnMeta {
                    name: (*name).into(),
                    width: 80.0,
                    numeric: false,
                    data_type: "text".into(),
                    primary_key: false,
                })
                .collect()
        };
        let keys = SortKeys::new(vec![
            bookie_app_services::read_session::TableSort {
                column: "b".into(),
                ascending: false,
            },
            bookie_app_services::read_session::TableSort {
                column: "a".into(),
                ascending: true,
            },
        ])
        .unwrap();
        assert_eq!(
            resolve_keys(&columns(&["a", "b"]), &keys, None).unwrap(),
            vec![(1, false), (0, true)]
        );
        assert!(resolve_keys(&columns(&["a", "a", "b"]), &keys, None).is_err());
        assert_eq!(
            resolve_keys(&columns(&["a", "a", "b"]), &keys, Some(1)).unwrap(),
            vec![(2, false), (1, true)]
        );
        assert!(resolve_keys(&columns(&["a"]), &keys, None).is_err());
    }

    #[test]
    fn cancelled_sort_and_missing_cells_are_reported() {
        let source = rows(vec![Value::Int(1)]);
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert_eq!(
            sorted_source_indices(&source, vec![0], &[(0, true)], &cancel),
            Err("canceled the operation")
        );
        assert!(sorted_source_indices(&source, vec![0], &[(1, true)], &CancellationToken::new()).is_err());
    }
}

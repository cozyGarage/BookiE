use std::collections::HashSet;

use bookie_core::{ColumnInfo, Connection, OperationControl, QueryResultBatch, TableInfo, Value};
use bookie_results::value_exact::exact_equal;

use crate::browse_query::BrowseTarget;
use crate::read_session_store::{ReadSessionStore, SessionId};

#[derive(Debug, Clone, PartialEq)]
pub struct CellCheck {
    pub key: Vec<(String, Value)>,
    pub column: String,
    pub value: Value,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SaveCheck {
    pub matched: usize,
    pub differ: usize,
    pub unseen: usize,
}

pub fn read_back_equal(read: &Value, written: &Value) -> bool {
    !matches!(read, Value::Undecodable(_))
        && !matches!(written, Value::Undecodable(_))
        && (exact_equal(read, written)
            || matches!((read, written), (Value::Decimal(r), Value::Decimal(w)) if r == w && r.scale() >= w.scale()))
}

impl ReadSessionStore {
    pub fn verify_saved_cells_in_background(
        &self,
        id: SessionId,
        table: &TableInfo,
        checks: &[CellCheck],
        timeout: std::time::Duration,
    ) -> SaveCheck {
        let control = OperationControl::with_timeout(timeout);
        crate::service_runtime::block_on(async {
            Ok::<_, String>(self.verify_saved_cells(id, table, checks, &control).await)
        })
        .unwrap_or(SaveCheck {
            unseen: checks.len(),
            ..SaveCheck::default()
        })
    }

    async fn verify_saved_cells(
        &self,
        id: SessionId,
        table: &TableInfo,
        checks: &[CellCheck],
        control: &OperationControl,
    ) -> SaveCheck {
        let mut result = SaveCheck {
            unseen: checks.len(),
            ..SaveCheck::default()
        };
        if checks.is_empty() {
            return result;
        }
        let Some(session) = self.get(id) else { return result };
        let Ok(guard) = session.guard() else { return result };
        let Ok(columns) = session.read_columns(table, control).await else {
            return result;
        };
        if columns.iter().map(|column| &column.name).collect::<HashSet<_>>().len() != columns.len() {
            return result;
        }
        let keys: Vec<_> = columns.iter().filter(|column| column.primary_key).collect();
        let target = BrowseTarget {
            driver_id: &session.driver_id,
            schema: table.schema.as_deref(),
            table: &table.name,
            columns: &columns,
            filter: &bookie_core::FilterSet::default(),
            hidden_columns: None,
            long_text_preview: false,
            supports_reverse_keyset: false,
        };
        for check in checks {
            if bookie_core::check_pre_dispatch(control).is_err() {
                break;
            }
            if let Some(matches) = verify_cell(&guard, &target, &keys, check, control).await {
                result.unseen -= 1;
                if matches {
                    result.matched += 1;
                } else {
                    result.differ += 1;
                }
            }
        }
        result
    }
}

async fn verify_cell(
    guard: &bookie_policy::PolicyGuard,
    target: &BrowseTarget<'_>,
    keys: &[&ColumnInfo],
    check: &CellCheck,
    control: &OperationControl,
) -> Option<bool> {
    if keys.is_empty() || keys.len() != check.key.len() {
        return None;
    }
    let values: Vec<_> = keys
        .iter()
        .map(|key| {
            let (_, value) = check.key.iter().find(|(name, _)| name == &key.name)?;
            (!matches!(value, Value::Null | Value::Undecodable(_))).then(|| value.clone())
        })
        .collect::<Option<_>>()?;
    let column = target.columns.iter().position(|column| column.name == check.column)?;
    let (sql, params) = verification_query(target, column, keys, &values)?;
    let batch = guard
        .query_result_sets_bounded_controlled(&sql, &params, 2, bookie_core::MAX_QUERY_RESULT_BYTES, control)
        .await
        .ok()?;
    let result = single_complete_result(&batch)?;
    let value = match target.driver_id {
        "mongodb" => document_value(result, check, &target.columns[column])?,
        "redis" => {
            if result.columns.len() != 1 || result.columns[0].name != check.column {
                return None;
            }
            let [value] = result.rows.get(0)? else { return None };
            value
        }
        _ => relational_value(result, check, keys, &values)?,
    };
    (!matches!(value, Value::Undecodable(_))).then(|| read_back_equal(value, &check.value))
}

fn verification_query(
    target: &BrowseTarget<'_>,
    column: usize,
    keys: &[&ColumnInfo],
    values: &[Value],
) -> Option<(String, Vec<Value>)> {
    use bookie_core::sql_dialect::{build_keyed_value_readback, qualified_table};

    match target.driver_id {
        "mongodb" => {
            let [key] = keys else { return None };
            if key.name != "_id" {
                return None;
            }
            let table = qualified_table(target.driver_id, target.schema, target.table);
            Some((
                format!("SELECT * FROM {table} WHERE \"_id\" = ? LIMIT 2 OFFSET 0"),
                values.to_vec(),
            ))
        }
        "redis" => {
            let query = target.value_query(column, values).ok()?;
            Some((query.sql, query.params))
        }
        _ => build_keyed_value_readback(
            target.driver_id,
            target.schema,
            target.table,
            target.columns,
            column,
            values,
        )
        .ok(),
    }
}

fn document_value<'a>(
    result: &'a bookie_core::QueryResult,
    check: &CellCheck,
    column: &ColumnInfo,
) -> Option<&'a Value> {
    if column.data_type == "mixed" {
        return None;
    }
    let [(_, expected_id)] = check.key.as_slice() else {
        return None;
    };
    let row = result.rows.get(0)?;
    let id = result.columns.iter().position(|column| column.name == "_id")?;
    if !exact_equal(row.get(id)?, expected_id) {
        return None;
    }
    let value = result.columns.iter().position(|column| column.name == check.column)?;
    row.get(value)
}

fn relational_value<'a>(
    result: &'a bookie_core::QueryResult,
    check: &CellCheck,
    keys: &[&ColumnInfo],
    values: &[Value],
) -> Option<&'a Value> {
    let names = result.columns.iter().map(|column| column.name.as_str());
    let expected_names = std::iter::once(check.column.as_str()).chain(keys.iter().map(|key| key.name.as_str()));
    if !names.eq(expected_names) {
        return None;
    }
    let (value, returned_keys) = result.rows.get(0)?.split_first()?;
    (returned_keys.len() == values.len()
        && returned_keys
            .iter()
            .zip(values)
            .all(|(actual, expected)| exact_equal(actual, expected)))
    .then_some(value)
}

fn single_complete_result(batch: &QueryResultBatch) -> Option<&bookie_core::QueryResult> {
    let [result] = batch.result_sets.as_slice() else {
        return None;
    };
    if batch.truncated || result.truncated || result.rows.len() != 1 {
        return None;
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bookie_core::QueryResult;

    fn column(name: &str, primary_key: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: "text".into(),
            nullable: false,
            primary_key,
            is_auto_increment: false,
            default_value: None,
            is_generated: false,
            comment: None,
            collation: None,
            ddl_data_type: None,
            enum_type: None,
            domain_type: None,
        }
    }

    #[test]
    fn readback_rejects_a_collation_equivalent_key_with_different_bytes() {
        let key = column("id", true);
        let value = Value::Text("edited".into());
        let expected_key = Value::Text("Id".into());
        let check = CellCheck {
            key: vec![(key.name.clone(), expected_key.clone())],
            column: "name".into(),
            value: value.clone(),
        };
        let mut result = QueryResult {
            columns: vec![column("name", false), key.clone()],
            rows: vec![vec![value.clone(), Value::Text("id".into())]].into(),
            truncated: false,
        };
        assert_eq!(
            relational_value(&result, &check, &[&key], std::slice::from_ref(&expected_key)),
            None
        );
        result.rows = vec![vec![value.clone(), expected_key.clone()]].into();
        assert_eq!(
            relational_value(&result, &check, &[&key], &[expected_key]),
            Some(&value)
        );
    }

    #[test]
    fn readback_refuses_ambiguous_or_incomplete_rows() {
        let mut batch = QueryResultBatch::single(QueryResult {
            columns: vec![column("name", false)],
            rows: vec![vec![Value::Text("one".into())], vec![Value::Text("two".into())]].into(),
            truncated: false,
        });
        assert!(single_complete_result(&batch).is_none());
        batch.result_sets[0].rows = vec![vec![Value::Text("one".into())]].into();
        assert!(single_complete_result(&batch).is_some());
        batch.truncated = true;
        assert!(single_complete_result(&batch).is_none());
    }
}

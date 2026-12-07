use bookie_core::{ColumnInfo, Value};

use crate::change_tracker::{EditStatement, MaterializeError, RowKey, TabChangeTracker, checked_write_indexes};
use crate::edit_preview::preview_text;
use crate::value_input::{
    ParseHooks, ValueInputError, parse_bit_string, parse_input_for_column, preserves_temporal_text,
};

#[derive(Debug, Clone, Copy)]
pub struct SaveTarget<'a> {
    pub driver_id: &'a str,
    pub schema: Option<&'a str>,
    pub table: &'a str,
    pub columns: &'a [ColumnInfo],
}

#[derive(Debug, Clone, PartialEq)]
pub struct CellChange {
    pub original_row: Vec<Value>,
    pub column: usize,
    pub new_value: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CellSavePlan {
    pub statements: Vec<EditStatement>,
    pub expect_one: Vec<usize>,
    pub preview: String,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum CellSaveError {
    #[error("this table has no primary key, so a row cannot be identified for saving")]
    NoPrimaryKey,
    #[error("a row's key value could not be read, so that row cannot be saved")]
    UnreadableKey,
    #[error("column {0} is not a column of this table")]
    UnknownColumn(usize),
    #[error("{0} is part of the primary key, which identifies the row and cannot be edited here")]
    KeyColumnEdit(String),
    #[error("this table has no column named {0}")]
    UnknownColumnName(String),
    #[error("enter a value for at least one column")]
    NothingToInsert,
    #[error("{column}: {reason}")]
    InvalidValue { column: String, reason: String },
    #[error("{0}")]
    Build(String),
}

pub fn plan_cell_saves(
    target: SaveTarget<'_>,
    grid_columns: &[String],
    changes: &[CellChange],
) -> Result<CellSavePlan, CellSaveError> {
    let key_positions = key_positions(target.columns, grid_columns)?;
    let mut tracker = TabChangeTracker::new();
    for change in changes {
        let column_name = grid_columns
            .get(change.column)
            .ok_or(CellSaveError::UnknownColumn(change.column))?;
        let table_column = target
            .columns
            .iter()
            .position(|column| &column.name == column_name)
            .ok_or(CellSaveError::UnknownColumn(change.column))?;
        if target.columns[table_column].primary_key {
            return Err(CellSaveError::KeyColumnEdit(column_name.clone()));
        }
        let key_values: Vec<Value> = key_positions
            .iter()
            .map(|position| change.original_row.get(*position).cloned().unwrap_or(Value::Null))
            .collect();
        let row_key = RowKey::from_pk_values(&key_values).ok_or(CellSaveError::UnreadableKey)?;
        let original = change.original_row.get(change.column).cloned().unwrap_or(Value::Null);
        if bookie_results::value_exact::exact_equal(&original, &change.new_value) {
            continue;
        }
        let column = &target.columns[table_column];
        if matches!(change.new_value, Value::Null) && !column.nullable {
            return Err(CellSaveError::InvalidValue {
                column: column.name.clone(),
                reason: "this column does not accept NULL".into(),
            });
        }
        tracker.track_cell_edit(row_key, table_column, original, change.new_value.clone());
    }
    finish_plan(&tracker, target)
}

pub fn plan_row_insert_named(
    target: SaveTarget<'_>,
    named: &[(String, Option<String>)],
    hooks: &ParseHooks,
) -> Result<CellSavePlan, CellSaveError> {
    let mut values = Vec::with_capacity(named.len());
    for (name, text) in named {
        let at = target
            .columns
            .iter()
            .position(|column| &column.name == name)
            .ok_or_else(|| CellSaveError::UnknownColumnName(name.clone()))?;
        values.push((at, text.as_deref()));
    }
    plan_row_insert_fields(target, values, hooks)
}

pub fn plan_row_insert(
    target: SaveTarget<'_>,
    values: &[(usize, String)],
    hooks: &ParseHooks,
) -> Result<CellSavePlan, CellSaveError> {
    plan_row_insert_fields(
        target,
        values.iter().map(|(index, text)| (*index, Some(text.as_str()))),
        hooks,
    )
}

fn plan_row_insert_fields<'a>(
    target: SaveTarget<'_>,
    values: impl IntoIterator<Item = (usize, Option<&'a str>)>,
    hooks: &ParseHooks,
) -> Result<CellSavePlan, CellSaveError> {
    let mut tracker = TabChangeTracker::new();
    let draft = tracker.track_insert(vec![Value::Null; target.columns.len()]);
    let RowKey::Draft(draft_id) = draft else {
        return Err(CellSaveError::Build("a new row could not be started".into()));
    };
    let mut touched = 0;
    for (column, text) in values {
        if text == Some("") {
            continue;
        }
        let info = target.columns.get(column).ok_or(CellSaveError::UnknownColumn(column))?;
        let Some(text) = text else {
            if !info.nullable {
                return Err(CellSaveError::InvalidValue {
                    column: info.name.clone(),
                    reason: "this column does not accept NULL".into(),
                });
            }
            tracker.track_draft_cell_edit(draft_id, column, Value::Null);
            touched += 1;
            continue;
        };
        let parsed = if preserves_temporal_text(Some(info), hooks) {
            Ok(Value::Text(text.into()))
        } else if hooks.capabilities.bit_string_input && info.data_type.trim().eq_ignore_ascii_case("bit") {
            parse_bit_string(text.trim())
        } else {
            parse_input_for_column(text, Some(info))
        };
        let value = parsed.map_err(|error| CellSaveError::InvalidValue {
            column: info.name.clone(),
            reason: readable(&error),
        })?;
        tracker.track_draft_cell_edit(draft_id, column, value);
        touched += 1;
    }
    if touched == 0 {
        return Err(CellSaveError::NothingToInsert);
    }
    finish_plan(&tracker, target)
}

fn readable(error: &ValueInputError) -> String {
    let name = format!("{error:?}");
    let name = name.split(['(', '{', ' ']).next().unwrap_or("");
    let mut words = String::new();
    for (index, character) in name.chars().enumerate() {
        if character.is_uppercase() && index > 0 {
            words.push(' ');
        }
        words.extend(character.to_lowercase());
    }
    words
}

pub fn plan_row_deletes(
    target: SaveTarget<'_>,
    grid_columns: &[String],
    rows: &[Vec<Value>],
) -> Result<CellSavePlan, CellSaveError> {
    let key_positions = key_positions(target.columns, grid_columns)?;
    let mut tracker = TabChangeTracker::new();
    for row in rows {
        let key_values: Vec<Value> = key_positions
            .iter()
            .map(|position| row.get(*position).cloned().unwrap_or(Value::Null))
            .collect();
        let row_key = RowKey::from_pk_values(&key_values).ok_or(CellSaveError::UnreadableKey)?;
        let original: Vec<Value> = target
            .columns
            .iter()
            .map(|column| {
                grid_columns
                    .iter()
                    .position(|name| name == &column.name)
                    .and_then(|position| row.get(position).cloned())
                    .unwrap_or(Value::Null)
            })
            .collect();
        tracker.track_delete(row_key, original);
    }
    finish_plan(&tracker, target)
}

fn finish_plan(tracker: &TabChangeTracker, target: SaveTarget<'_>) -> Result<CellSavePlan, CellSaveError> {
    let (statements, sources) = tracker
        .materialize(target.driver_id, target.schema, target.table, target.columns)
        .map_err(|error| match error {
            MaterializeError::UnreadableRowKey => CellSaveError::UnreadableKey,
            other => CellSaveError::Build(other.to_string()),
        })?;
    let expect_one = checked_write_indexes(Some(target.driver_id), &sources);
    let preview = preview_text(target.driver_id, &statements);
    Ok(CellSavePlan {
        statements,
        expect_one,
        preview,
    })
}

fn key_positions(columns: &[ColumnInfo], grid_columns: &[String]) -> Result<Vec<usize>, CellSaveError> {
    let positions: Vec<usize> = columns
        .iter()
        .filter(|column| column.primary_key)
        .filter_map(|key| grid_columns.iter().position(|name| name == &key.name))
        .collect();
    let key_count = columns.iter().filter(|column| column.primary_key).count();
    if key_count == 0 {
        return Err(CellSaveError::NoPrimaryKey);
    }
    if positions.len() != key_count {
        return Err(CellSaveError::UnreadableKey);
    }
    Ok(positions)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, primary_key: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: "TEXT".into(),
            nullable: true,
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

    fn orders() -> Vec<ColumnInfo> {
        vec![column("id", true), column("customer", false), column("total", false)]
    }

    fn names() -> Vec<String> {
        ["id", "customer", "total"].map(String::from).to_vec()
    }

    fn row(id: i64, customer: &str, total: f64) -> Vec<Value> {
        vec![Value::Int(id), Value::Text(customer.into()), Value::Float(total)]
    }

    fn target(columns: &[ColumnInfo]) -> SaveTarget<'_> {
        SaveTarget {
            driver_id: "sqlite",
            schema: None,
            table: "orders",
            columns,
        }
    }

    #[test]
    fn an_edited_cell_becomes_one_keyed_update_that_must_touch_one_row() {
        let columns = orders();
        let plan = plan_cell_saves(
            target(&columns),
            &names(),
            &[CellChange {
                original_row: row(2, "bob", 2.5),
                column: 1,
                new_value: Value::Text("robert".into()),
            }],
        )
        .unwrap();

        assert_eq!(plan.statements.len(), 1);
        let (sql, values) = &plan.statements[0];
        assert!(sql.starts_with("UPDATE"), "{sql}");
        assert!(values.contains(&Value::Text("robert".into())));
        assert!(
            values.contains(&Value::Int(2)),
            "the key identifies the row: {values:?}"
        );
        assert_eq!(plan.expect_one, vec![0]);
        assert!(plan.preview.contains("UPDATE"), "{}", plan.preview);
    }

    #[test]
    fn a_cell_edit_cannot_set_a_not_null_column_to_sql_null() {
        let mut columns = orders();
        columns[1].nullable = false;
        let result = plan_cell_saves(
            target(&columns),
            &names(),
            &[CellChange {
                original_row: row(2, "bob", 2.5),
                column: 1,
                new_value: Value::Null,
            }],
        );

        assert_eq!(
            result,
            Err(CellSaveError::InvalidValue {
                column: "customer".into(),
                reason: "this column does not accept NULL".into(),
            })
        );
    }

    #[test]
    fn a_cell_edit_can_set_a_nullable_column_to_sql_null() {
        let columns = orders();
        let plan = plan_cell_saves(
            target(&columns),
            &names(),
            &[CellChange {
                original_row: row(2, "bob", 2.5),
                column: 1,
                new_value: Value::Null,
            }],
        )
        .expect("nullable columns accept SQL NULL");

        assert_eq!(plan.statements.len(), 1);
        assert!(plan.statements[0].1.contains(&Value::Null));
    }

    #[test]
    fn two_edits_in_one_row_make_one_update_and_two_rows_make_two() {
        let columns = orders();
        let same_row = plan_cell_saves(
            target(&columns),
            &names(),
            &[
                CellChange {
                    original_row: row(1, "ada", 1.5),
                    column: 1,
                    new_value: Value::Text("ada l".into()),
                },
                CellChange {
                    original_row: row(1, "ada", 1.5),
                    column: 2,
                    new_value: Value::Float(9.0),
                },
            ],
        )
        .unwrap();
        assert_eq!(same_row.statements.len(), 1);

        let two_rows = plan_cell_saves(
            target(&columns),
            &names(),
            &[
                CellChange {
                    original_row: row(1, "ada", 1.5),
                    column: 1,
                    new_value: Value::Text("x".into()),
                },
                CellChange {
                    original_row: row(2, "bob", 2.5),
                    column: 1,
                    new_value: Value::Text("y".into()),
                },
            ],
        )
        .unwrap();
        assert_eq!(two_rows.statements.len(), 2);
        assert_eq!(two_rows.expect_one, vec![0, 1]);
    }

    #[test]
    fn a_value_set_back_to_what_it_was_makes_no_statement() {
        let columns = orders();
        let plan = plan_cell_saves(
            target(&columns),
            &names(),
            &[CellChange {
                original_row: row(1, "ada", 1.5),
                column: 1,
                new_value: Value::Text("ada".into()),
            }],
        )
        .unwrap();
        assert!(plan.statements.is_empty());
    }

    #[test]
    fn an_unchanged_value_makes_no_statement_and_a_numerically_equal_change_is_saved() {
        let columns = orders();
        let change = |total: f64, new_value: Value| CellChange {
            original_row: row(1, "ada", total),
            column: 2,
            new_value,
        };
        let unchanged =
            plan_cell_saves(target(&columns), &names(), &[change(f64::NAN, Value::Float(f64::NAN))]).unwrap();
        assert!(unchanged.statements.is_empty());
        let signed = plan_cell_saves(target(&columns), &names(), &[change(0.0, Value::Float(-0.0))]).unwrap();
        assert_eq!(signed.statements.len(), 1);
        let scaled = plan_cell_saves(
            target(&columns),
            &names(),
            &[CellChange {
                original_row: vec![
                    Value::Int(1),
                    Value::Text("ada".into()),
                    Value::Decimal("1.5".parse().unwrap()),
                ],
                column: 2,
                new_value: Value::Decimal("1.50".parse().unwrap()),
            }],
        )
        .unwrap();
        assert_eq!(scaled.statements.len(), 1);
    }

    #[test]
    fn a_table_without_a_primary_key_cannot_be_saved() {
        let columns = vec![column("customer", false), column("total", false)];
        let result = plan_cell_saves(
            target(&columns),
            &["customer".to_string(), "total".to_string()],
            &[CellChange {
                original_row: vec![Value::Text("ada".into()), Value::Float(1.5)],
                column: 0,
                new_value: Value::Text("x".into()),
            }],
        );
        assert_eq!(result, Err(CellSaveError::NoPrimaryKey));
    }

    #[test]
    fn a_primary_key_column_cannot_be_edited() {
        let columns = orders();
        let result = plan_cell_saves(
            target(&columns),
            &names(),
            &[CellChange {
                original_row: row(1, "ada", 1.5),
                column: 0,
                new_value: Value::Int(99),
            }],
        );
        assert_eq!(result, Err(CellSaveError::KeyColumnEdit("id".into())));
    }

    #[test]
    fn a_key_column_that_the_grid_does_not_show_cannot_be_saved() {
        let columns = orders();
        let result = plan_cell_saves(
            target(&columns),
            &["customer".to_string(), "total".to_string()],
            &[CellChange {
                original_row: vec![Value::Text("ada".into()), Value::Float(1.5)],
                column: 0,
                new_value: Value::Text("x".into()),
            }],
        );
        assert_eq!(result, Err(CellSaveError::UnreadableKey));
    }

    #[test]
    fn selected_rows_become_keyed_deletes_that_must_each_touch_one_row() {
        let columns = orders();
        let plan = plan_row_deletes(target(&columns), &names(), &[row(1, "ada", 1.5), row(3, "cy", 3.5)]).unwrap();

        assert_eq!(plan.statements.len(), 2);
        for (sql, _) in &plan.statements {
            assert!(sql.starts_with("DELETE"), "{sql}");
        }
        let keys: Vec<&Value> = plan
            .statements
            .iter()
            .filter_map(|(_, values)| values.first())
            .collect();
        assert!(
            keys.contains(&&Value::Int(1)) && keys.contains(&&Value::Int(3)),
            "{keys:?}"
        );
        assert_eq!(plan.expect_one, vec![0, 1]);
        assert!(plan.preview.contains("DELETE"), "{}", plan.preview);
    }

    #[test]
    fn the_same_row_selected_twice_is_deleted_once_and_a_keyless_table_cannot_delete() {
        let columns = orders();
        let twice = plan_row_deletes(target(&columns), &names(), &[row(2, "bob", 2.5), row(2, "bob", 2.5)]).unwrap();
        assert_eq!(twice.statements.len(), 1);

        let keyless = vec![column("customer", false), column("total", false)];
        let result = plan_row_deletes(
            target(&keyless),
            &["customer".to_string(), "total".to_string()],
            &[vec![Value::Text("ada".into()), Value::Float(1.5)]],
        );
        assert_eq!(result, Err(CellSaveError::NoPrimaryKey));
    }

    fn insertable() -> Vec<ColumnInfo> {
        let mut id = column("id", true);
        id.data_type = "INTEGER".into();
        id.nullable = false;
        id.is_auto_increment = true;
        let mut customer = column("customer", false);
        customer.data_type = "TEXT".into();
        let mut total = column("total", false);
        total.data_type = "REAL".into();
        vec![id, customer, total]
    }

    fn hooks(bit_string_input: bool) -> ParseHooks {
        ParseHooks::new(
            bookie_core::EnumInputStyle::RawValue,
            bookie_core::DriverValueInputCapabilities {
                bit_string_input,
                ..Default::default()
            },
        )
    }

    #[test]
    fn a_new_row_inserts_only_the_columns_that_were_filled_in() {
        let columns = insertable();
        let plan = plan_row_insert(
            target(&columns),
            &[(0, String::new()), (1, "zed".into()), (2, "4.5".into())],
            &hooks(false),
        )
        .unwrap();

        assert_eq!(plan.statements.len(), 1);
        let (sql, values) = &plan.statements[0];
        assert!(sql.starts_with("INSERT"), "{sql}");
        assert!(
            !sql.contains("\"id\""),
            "the empty key column is left to the database: {sql}"
        );
        assert_eq!(values, &vec![Value::Text("zed".into()), Value::Float(4.5)]);
        assert!(plan.expect_one.is_empty(), "an insert has no existing row to check");
    }

    #[test]
    fn duckdb_insert_keeps_bit_strings_as_text() {
        let mut columns = insertable();
        columns[1].data_type = "BIT".into();
        let target = SaveTarget {
            driver_id: "duckdb",
            ..target(&columns)
        };
        let plan = plan_row_insert(target, &[(1, "0".into())], &hooks(true)).unwrap();
        assert_eq!(plan.statements[0].1[0], Value::Text("0".into()));
        assert!(plan_row_insert(target, &[(1, "2".into())], &hooks(true)).is_err());
        let mssql = SaveTarget {
            driver_id: "mssql",
            ..target
        };
        let plan = plan_row_insert(mssql, &[(1, "0".into())], &hooks(false)).unwrap();
        assert_eq!(plan.statements[0].1[0], Value::Bool(false));
    }

    #[test]
    fn sqlite_insert_keeps_the_entered_temporal_text() {
        let mut columns = insertable();
        columns[1].data_type = "TIME".into();
        let hooks = ParseHooks::new(
            bookie_core::EnumInputStyle::RawValue,
            bookie_core::DriverValueInputCapabilities {
                preserve_temporal_text: true,
                ..Default::default()
            },
        );

        let plan = plan_row_insert(target(&columns), &[(1, "00:00:00.5".into())], &hooks).unwrap();

        assert_eq!(plan.statements[0].1[0], Value::Text("00:00:00.5".into()));
    }

    #[test]
    fn sqlite_insert_rejects_non_numeric_text_for_a_numeric_column() {
        let columns = insertable();
        let hooks = ParseHooks::new(
            bookie_core::EnumInputStyle::RawValue,
            bookie_core::DriverValueInputCapabilities {
                numeric_affinity_input: true,
                ..Default::default()
            },
        );

        assert!(matches!(
            plan_row_insert(target(&columns), &[(2, "not a number".into())], &hooks),
            Err(CellSaveError::InvalidValue { column, .. }) if column == "total"
        ));
    }

    #[test]
    fn a_value_that_does_not_fit_its_column_names_the_column_and_nothing_is_planned() {
        let columns = insertable();
        let result = plan_row_insert(target(&columns), &[(2, "abc".into())], &hooks(false));
        match result {
            Err(CellSaveError::InvalidValue { column, reason }) => {
                assert_eq!(column, "total");
                assert!(!reason.is_empty());
            }
            other => panic!("expected an invalid value, got {other:?}"),
        }
    }

    #[test]
    fn a_row_with_no_values_is_refused() {
        let columns = insertable();
        let result = plan_row_insert(
            target(&columns),
            &[(1, String::new()), (2, String::new())],
            &hooks(false),
        );
        assert_eq!(result, Err(CellSaveError::NothingToInsert));
    }

    #[test]
    fn a_field_for_a_column_the_table_no_longer_has_is_an_error_not_a_dropped_value() {
        let columns = insertable();
        let result = plan_row_insert_named(
            target(&columns),
            &[
                ("customer".into(), Some("zed".into())),
                ("gone".into(), Some("x".into())),
            ],
            &hooks(false),
        );
        assert_eq!(result, Err(CellSaveError::UnknownColumnName("gone".into())));

        let named =
            plan_row_insert_named(target(&columns), &[("total".into(), Some("2".into()))], &hooks(false)).unwrap();
        assert_eq!(named.statements.len(), 1);
    }

    #[test]
    fn explicit_null_and_text_null_bind_distinct_values_on_a_defaulted_column() {
        let mut columns = insertable();
        columns[1].nullable = true;
        columns[1].default_value = Some("'anonymous'".into());
        columns[2].default_value = Some("0".into());
        for (input, expected) in [(None, Value::Null), (Some("NULL".into()), Value::Text("NULL".into()))] {
            let plan = plan_row_insert_named(target(&columns), &[("customer".into(), input)], &hooks(false)).unwrap();
            assert_eq!(plan.statements[0].1, vec![expected]);
        }
    }

    #[test]
    fn explicit_null_cannot_override_a_not_null_column_with_a_default() {
        let mut columns = insertable();
        columns[1].nullable = false;
        columns[1].default_value = Some("'anonymous'".into());
        let result = plan_row_insert_named(target(&columns), &[("customer".into(), None)], &hooks(false));
        assert!(matches!(result, Err(CellSaveError::InvalidValue { column, .. }) if column == "customer"));
    }

    #[test]
    fn an_empty_field_leaves_a_column_with_a_default_out_of_the_statement() {
        let mut columns = insertable();
        columns[1].default_value = Some("'anonymous'".into());
        let plan = plan_row_insert(
            target(&columns),
            &[(1, String::new()), (2, "9.5".into())],
            &hooks(false),
        )
        .unwrap();
        let (sql, values) = &plan.statements[0];
        assert!(
            !sql.contains("\"customer\""),
            "the column with a default is left to the database: {sql}"
        );
        assert_eq!(values, &vec![Value::Float(9.5)]);
    }
}

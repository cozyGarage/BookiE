use thiserror::Error;

use crate::{ColumnInfo, Value};

#[cfg(test)]
#[path = "sql_dialect/postgres_enum_tests.rs"]
mod postgres_enum_tests;

mod error;
mod inserts;
mod write_validation;
pub(crate) use write_validation::{is_clickhouse_date_type, validate_write_value};
mod pg_native_text;
#[path = "sql_dialect/updates.rs"]
mod updates;
pub(crate) use pg_native_text::{
    postgres_array_cast_type, postgres_native_text_cast_type, postgres_temporal_cast_type, text_cast_placeholder,
};

pub use error::BuildSqlError;
pub use inserts::{build_insert_from_draft, build_insert_from_draft_touched};
pub use updates::{
    ColumnReset, build_keyed_column_reset, build_keyed_update, build_keyed_value_readback, build_keyed_value_select,
    build_mongodb_keyed_delete, build_mongodb_keyed_update, build_optimistic_keyed_update,
};

pub const MAX_IDENT_BYTES: usize = 256;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum IdentError {
    #[error("identifier is empty")]
    Empty,

    #[error("identifier is longer than {MAX_IDENT_BYTES} bytes")]
    TooLong,

    #[error("identifier contains a control character")]
    ControlCharacter,
}

pub fn validate_ident(name: &str) -> Result<(), IdentError> {
    if name.trim().is_empty() {
        return Err(IdentError::Empty);
    }
    if name.len() > MAX_IDENT_BYTES {
        return Err(IdentError::TooLong);
    }
    if name
        .chars()
        .any(|character| character.is_control() || character == '\u{2028}' || character == '\u{2029}')
    {
        return Err(IdentError::ControlCharacter);
    }
    Ok(())
}

pub fn quote_ident(driver_id: &str, name: &str) -> String {
    match driver_id {
        // ClickHouse backtick-quoted identifiers treat a backslash as an
        // escape character, exactly like its string literals (sql_literal.rs);
        // a table named `evil\` would otherwise consume the closing backtick.
        "clickhouse" => format!("`{}`", name.replace('\\', "\\\\").replace('`', "``")),
        "mysql" => format!("`{}`", name.replace('`', "``")),
        "mssql" => format!("[{}]", name.replace(']', "]]")),
        _ => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

pub fn count_all_expression(driver_id: &str) -> &'static str {
    match driver_id {
        "mssql" => "COUNT_BIG(*)",
        _ => "COUNT(*)",
    }
}

pub fn set_schema_statement(driver_id: &str, schema: &str) -> Option<String> {
    let quoted = quote_ident(driver_id, schema);
    match driver_id {
        "postgres" => Some(format!("SET search_path TO {quoted}")),
        "mysql" => Some(format!("USE {quoted}")),
        _ => None,
    }
}

pub fn alters_foreign_keys(driver_id: &str) -> bool {
    matches!(driver_id, "postgres" | "mysql" | "mssql")
}

pub fn placeholder_for(driver_id: &str, index: usize) -> String {
    match driver_id {
        "postgres" => format!("${}", index + 1),
        "mssql" => format!("@P{}", index + 1),
        _ => "?".to_string(),
    }
}

fn postgres_text_cast_type(column: &ColumnInfo, value: &Value) -> Option<String> {
    if let Some(domain_type) = &column.domain_type
        && matches!(value, Value::Text(_) | Value::Null)
    {
        return Some(format!(
            "{}.{}",
            quote_ident("postgres", &domain_type.schema),
            quote_ident("postgres", &domain_type.name)
        ));
    }
    if let Some(enum_type) = &column.enum_type
        && matches!(value, Value::Text(_) | Value::Null)
    {
        let array_suffix = if column.data_type.trim().ends_with("[]") {
            "[]"
        } else {
            ""
        };
        return Some(format!(
            "{}.{}{}",
            quote_ident("postgres", &enum_type.schema),
            quote_ident("postgres", &enum_type.name),
            array_suffix
        ));
    }
    if !matches!(value, Value::Text(_)) {
        return None;
    }
    postgres_array_cast_type(&column.data_type)
        .or_else(|| postgres_temporal_cast_type(&column.data_type))
        .or_else(|| postgres_numeric_cast_type(&column.data_type))
        .map(str::to_owned)
        .or_else(|| postgres_native_text_cast_type(&column.data_type))
}

pub fn explain_statement(driver_id: &str, sql: &str) -> Option<String> {
    let prefix = match driver_id {
        "postgres" | "mysql" | "clickhouse" | "duckdb" => "EXPLAIN ",
        "sqlite" => "EXPLAIN QUERY PLAN ",
        _ => return None,
    };
    let trimmed = sql.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(format!("{prefix}{trimmed}"))
}

/// Render an `UPDATE`. ClickHouse only accepted standard `UPDATE`
/// syntax from 25.7; the spelling that works across every supported
/// release is `ALTER TABLE … UPDATE`, which the server applies as a
/// mutation. `qualified_table`, `set_clause` and `where_clause` are
/// pre-built SQL, not identifiers.
pub fn build_update(driver_id: &str, qualified_table: &str, set_clause: &str, where_clause: &str) -> String {
    match driver_id {
        "clickhouse" => format!("ALTER TABLE {qualified_table} UPDATE {set_clause} WHERE {where_clause}"),
        _ => format!("UPDATE {qualified_table} SET {set_clause} WHERE {where_clause}"),
    }
}

/// Render the `ORDER BY` and row-window tail of a paged `SELECT`,
/// including the leading space. The two clauses are built together
/// because SQL Server couples them: `OFFSET … FETCH` is defined as a
/// suffix of `ORDER BY`, so a paged query with no user sort still
/// needs one. `(SELECT NULL)` is the no-op ordering that satisfies the
/// parser without imposing a sort the user did not ask for.
///
/// `order_by` is pre-quoted SQL (`"name" ASC, "id" DESC`), not an
/// identifier.
pub fn build_order_and_pagination(driver_id: &str, order_by: Option<&str>, limit: u64, offset: u64) -> String {
    let order_by = order_by.map(str::trim).filter(|o| !o.is_empty());
    if driver_id == "mssql" {
        let order = order_by.unwrap_or("(SELECT NULL)");
        return format!(" ORDER BY {order} OFFSET {offset} ROWS FETCH NEXT {limit} ROWS ONLY");
    }
    if driver_id == "cassandra" && offset == 0 && order_by.is_none() {
        return format!(" LIMIT {limit}");
    }
    if driver_id == "oracle" {
        let order = order_by.map(|order| format!(" ORDER BY {order}")).unwrap_or_default();
        return format!("{order} OFFSET {offset} ROWS FETCH NEXT {limit} ROWS ONLY");
    }
    match order_by {
        Some(order) => format!(" ORDER BY {order} LIMIT {limit} OFFSET {offset}"),
        None => format!(" LIMIT {limit} OFFSET {offset}"),
    }
}

pub fn build_single_cell_update(
    driver_id: &str,
    table: &str,
    columns: &[ColumnInfo],
    original_row: &[Value],
    col_index: usize,
    new_value: Value,
) -> Result<(String, Vec<Value>), BuildSqlError> {
    let pk_indexes = collect_pk_indexes(columns);
    if pk_indexes.is_empty() {
        return Err(BuildSqlError::NoPrimaryKey);
    }
    if original_row.len() != columns.len() {
        return Err(BuildSqlError::LengthMismatch {
            expected: columns.len(),
            got: original_row.len(),
        });
    }
    if col_index >= columns.len() {
        return Err(BuildSqlError::StaleColumns);
    }
    validate_write_value(driver_id, &columns[col_index], &new_value)?;

    let mut params: Vec<Value> = Vec::with_capacity(1 + pk_indexes.len());
    let mut placeholder_idx = 0;

    let set_clause = format!(
        "{} = {}",
        quote_ident(driver_id, &columns[col_index].name),
        placeholder_for(driver_id, placeholder_idx)
    );
    placeholder_idx += 1;
    params.push(new_value);

    let where_clause = build_where_clause(
        driver_id,
        columns,
        &pk_indexes,
        original_row,
        &mut placeholder_idx,
        &mut params,
    );

    let sql = build_update(driver_id, &quote_ident(driver_id, table), &set_clause, &where_clause);
    Ok((sql, params))
}

pub fn build_full_row_update(
    driver_id: &str,
    table: &str,
    columns: &[ColumnInfo],
    original_row: &[Value],
    new_values: &[Value],
) -> Result<(String, Vec<Value>), BuildSqlError> {
    let pk_indexes = collect_pk_indexes(columns);
    if pk_indexes.is_empty() {
        return Err(BuildSqlError::NoPrimaryKey);
    }
    if new_values.len() != columns.len() {
        return Err(BuildSqlError::LengthMismatch {
            expected: columns.len(),
            got: new_values.len(),
        });
    }
    if original_row.len() != columns.len() {
        return Err(BuildSqlError::LengthMismatch {
            expected: columns.len(),
            got: original_row.len(),
        });
    }

    let mut params: Vec<Value> = Vec::new();
    let mut placeholder_idx = 0;

    let mut set_clauses = Vec::new();
    for (i, col) in columns.iter().enumerate() {
        if col.primary_key {
            continue;
        }
        validate_write_value(driver_id, col, &new_values[i])?;
        set_clauses.push(format!(
            "{} = {}",
            quote_ident(driver_id, &col.name),
            placeholder_for(driver_id, placeholder_idx)
        ));
        placeholder_idx += 1;
        params.push(new_values[i].clone());
    }
    if set_clauses.is_empty() {
        return Err(BuildSqlError::NothingToUpdate);
    }

    let where_clause = build_where_clause(
        driver_id,
        columns,
        &pk_indexes,
        original_row,
        &mut placeholder_idx,
        &mut params,
    );

    let sql = build_update(
        driver_id,
        &quote_ident(driver_id, table),
        &set_clauses.join(", "),
        &where_clause,
    );
    Ok((sql, params))
}

pub(crate) fn postgres_numeric_cast_type(data_type: &str) -> Option<&'static str> {
    if data_type.len() > 64 {
        return None;
    }
    let lowered = data_type.trim().to_ascii_lowercase();
    let (base, modifier) = match lowered.split_once('(') {
        Some((base, modifier)) => (base.trim(), Some(modifier.strip_suffix(')')?)),
        None => (lowered.as_str(), None),
    };
    if !matches!(base, "numeric" | "decimal") {
        return None;
    }
    if let Some(modifier) = modifier {
        let values: Vec<_> = modifier.split(',').map(str::trim).collect();
        if !matches!(values.len(), 1 | 2) || values.iter().any(|value| value.parse::<i32>().is_err()) {
            return None;
        }
    }
    Some("pg_catalog.numeric")
}

pub fn build_keyed_delete(
    driver_id: &str,
    schema: Option<&str>,
    table: &str,
    columns: &[ColumnInfo],
    pk_values: &[Value],
) -> Result<(String, Vec<Value>), BuildSqlError> {
    let pk_indexes = checked_pk_indexes(columns, pk_values)?;
    let mut params: Vec<Value> = Vec::with_capacity(pk_values.len());
    let where_clause = keyed_where_clause(driver_id, columns, &pk_indexes, pk_values, &mut params);
    let qualified = qualified_table(driver_id, schema, table);
    Ok((format!("DELETE FROM {qualified} WHERE {where_clause}"), params))
}

pub(super) fn checked_pk_indexes(columns: &[ColumnInfo], pk_values: &[Value]) -> Result<Vec<usize>, BuildSqlError> {
    let pk_indexes = collect_pk_indexes(columns);
    if pk_indexes.is_empty() {
        return Err(BuildSqlError::NoPrimaryKey);
    }
    if pk_values.len() != pk_indexes.len() {
        return Err(BuildSqlError::StaleColumns);
    }
    Ok(pk_indexes)
}

pub(super) fn keyed_where_clause(
    driver_id: &str,
    columns: &[ColumnInfo],
    pk_indexes: &[usize],
    pk_values: &[Value],
    params: &mut Vec<Value>,
) -> String {
    let clauses: Vec<String> = pk_indexes
        .iter()
        .zip(pk_values)
        .map(|(&col_idx, value)| {
            let ident = quote_ident(driver_id, &columns[col_idx].name);
            if matches!(value, Value::Null) {
                return format!("{ident} IS NULL");
            }
            let placeholder = placeholder_for(driver_id, params.len());
            let value_sql = if driver_id == "postgres" {
                text_cast_placeholder(&columns[col_idx], value, placeholder)
            } else {
                placeholder
            };
            params.push(value.clone());
            format!("{ident} = {value_sql}")
        })
        .collect();
    clauses.join(" AND ")
}

pub fn rows_page_sql(driver_id: &str, schema: Option<&str>, table: &str, offset: u64, limit: u64) -> String {
    let qualified = qualified_table(driver_id, schema, table);
    match driver_id {
        "postgres" => format!("SELECT * FROM {qualified} OFFSET {offset} LIMIT {limit}"),
        _ => format!("SELECT * FROM {qualified} LIMIT {limit} OFFSET {offset}"),
    }
}

pub fn qualified_table(driver_id: &str, schema: Option<&str>, table: &str) -> String {
    match schema.filter(|schema| !schema.is_empty()) {
        Some(s) => format!("{}.{}", quote_ident(driver_id, s), quote_ident(driver_id, table)),
        None => quote_ident(driver_id, table),
    }
}

fn collect_pk_indexes(columns: &[ColumnInfo]) -> Vec<usize> {
    columns
        .iter()
        .enumerate()
        .filter(|(_, c)| c.primary_key)
        .map(|(i, _)| i)
        .collect()
}

fn build_where_clause(
    driver_id: &str,
    columns: &[ColumnInfo],
    pk_indexes: &[usize],
    original_row: &[Value],
    placeholder_idx: &mut usize,
    params: &mut Vec<Value>,
) -> String {
    let mut clauses = Vec::with_capacity(pk_indexes.len());
    for pk_col in pk_indexes {
        let ident = quote_ident(driver_id, &columns[*pk_col].name);
        // SQL three-valued logic: `col = NULL` is never true. A nullable
        // PK component holding NULL must use `IS NULL` or the UPDATE /
        // DELETE silently matches zero rows.
        if matches!(original_row[*pk_col], Value::Null) {
            clauses.push(format!("{ident} IS NULL"));
        } else {
            clauses.push(format!("{ident} = {}", placeholder_for(driver_id, *placeholder_idx)));
            *placeholder_idx += 1;
            params.push(original_row[*pk_col].clone());
        }
    }
    clauses.join(" AND ")
}

pub fn inline_simple_params(driver_id: &str, sql: &str, params: &[Value]) -> Option<String> {
    let literals: Vec<String> = params
        .iter()
        .map(|value| simple_literal(driver_id, value))
        .collect::<Option<_>>()?;
    let numbered_prefix = match placeholder_for(driver_id, 0).as_str() {
        "?" => None,
        first => Some(first.trim_end_matches(char::is_numeric).to_string()),
    };
    let mut out = String::with_capacity(sql.len());
    let mut rest = sql;
    let mut positional = 0usize;
    let mut used = vec![false; literals.len()];
    while let Some(ch) = rest.chars().next() {
        let skip = if driver_id == "postgres" && (ch == '$' || rest.starts_with("E'") || rest.starts_with("e'")) {
            crate::sql_lex::skip_span_at(sql, sql.len() - rest.len(), driver_id).unwrap_or(0)
        } else if matches!(ch, '\'' | '"' | '`') {
            quoted_len(rest, ch)
        } else if ch == '[' && driver_id == "mssql" {
            bracket_len(rest)
        } else if rest.starts_with("--") {
            rest.find('\n').unwrap_or(rest.len())
        } else if rest.starts_with("/*") {
            rest.find("*/").map_or(rest.len(), |at| at + 2)
        } else {
            0
        };
        if skip > 0 {
            out.push_str(&rest[..skip]);
            rest = &rest[skip..];
            continue;
        }
        match &numbered_prefix {
            None if ch == '?' => {
                out.push_str(literals.get(positional)?);
                positional += 1;
                rest = &rest[1..];
            }
            Some(prefix) if rest.starts_with(prefix.as_str()) => {
                let digits = rest[prefix.len()..].chars().take_while(char::is_ascii_digit).count();
                if digits == 0 {
                    out.push(ch);
                    rest = &rest[ch.len_utf8()..];
                    continue;
                }
                let number: usize = rest[prefix.len()..prefix.len() + digits].parse().ok()?;
                let index = number.checked_sub(1)?;
                out.push_str(literals.get(index)?);
                used[index] = true;
                rest = &rest[prefix.len() + digits..];
            }
            _ => {
                out.push(ch);
                rest = &rest[ch.len_utf8()..];
            }
        }
    }
    let all_bound = if numbered_prefix.is_some() {
        used.iter().all(|seen| *seen)
    } else {
        positional == literals.len()
    };
    all_bound.then_some(out)
}

fn bracket_len(text: &str) -> usize {
    let mut chars = text.char_indices().skip(1).peekable();
    while let Some((at, ch)) = chars.next() {
        if ch == ']' {
            if chars.peek().is_some_and(|(_, next)| *next == ']') {
                chars.next();
            } else {
                return at + 1;
            }
        }
    }
    text.len()
}

fn quoted_len(text: &str, quote: char) -> usize {
    let mut chars = text.char_indices().skip(1).peekable();
    while let Some((at, ch)) = chars.next() {
        if ch == quote {
            if chars.peek().is_some_and(|(_, next)| *next == quote) {
                chars.next();
            } else {
                return at + ch.len_utf8();
            }
        }
    }
    text.len()
}

fn simple_literal(driver_id: &str, value: &Value) -> Option<String> {
    let signed = |text: String| {
        if text.starts_with('-') {
            format!("({text})")
        } else {
            text
        }
    };
    match value {
        Value::Null => Some("NULL".to_string()),
        Value::Bool(flag) if driver_id == "mssql" => Some(if *flag { "1" } else { "0" }.to_string()),
        Value::Bool(flag) => Some(if *flag { "TRUE" } else { "FALSE" }.to_string()),
        Value::Int(number) => Some(signed(number.to_string())),
        Value::Float(number) if number.is_finite() => Some(signed(format!("{number:?}"))),
        Value::Text(text) if !text.chars().any(|ch| ch == '\\' || ch.is_control()) => {
            let unicode = if driver_id == "mssql" && !text.is_ascii() {
                "N"
            } else {
                ""
            };
            Some(format!("{unicode}'{}'", text.replace('\'', "''")))
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "sql_dialect_tests.rs"]
mod tests;

use crate::query::{ColumnInfo, Value};
use crate::sql_dialect::{BuildSqlError, qualified_table, quote_ident};
use chrono::{Datelike, Timelike};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum LiteralError {
    #[error("the value could not be decoded")]
    Undecodable,
    #[error("non-finite numbers cannot be exported as SQL literals")]
    NonFinite,
    #[error("this engine does not support this SQL literal")]
    Unsupported,
}

/// Select the coarsest `DateTime64` scale that represents a timestamp exactly
/// and fits ClickHouse's Int64 tick storage and calendar bounds.
pub fn clickhouse_datetime64_precision(stamp: chrono::NaiveDateTime) -> Option<u32> {
    (0..=9).find(|precision| clickhouse_datetime64_fits_precision(stamp, *precision))
}

/// Render a timestamp as a precision-preserving ClickHouse DateTime64 literal.
/// An optional timezone is included in the native expression.
pub fn clickhouse_datetime64_literal(stamp: chrono::NaiveDateTime, timezone: Option<&str>) -> Option<String> {
    let precision = clickhouse_datetime64_precision(stamp)?;
    let value = if precision == 0 {
        stamp.format("%Y-%m-%d %H:%M:%S").to_string()
    } else {
        let divisor = 10_u32.pow(9 - precision);
        let fractional = stamp.nanosecond() / divisor;
        format!(
            "{}.{fractional:0width$}",
            stamp.format("%Y-%m-%d %H:%M:%S"),
            width = precision as usize
        )
    };
    match timezone {
        Some(zone) => Some(format!("toDateTime64('{value}', {precision}, '{zone}')")),
        None => Some(format!("toDateTime64('{value}', {precision})")),
    }
}

fn clickhouse_datetime_literal(stamp: chrono::DateTime<chrono::Utc>) -> Option<String> {
    if stamp.timestamp_subsec_nanos() != 0 || !(0..=i64::from(u32::MAX)).contains(&stamp.timestamp()) {
        return None;
    }
    Some(format!("toDateTime('{}', 'UTC')", stamp.format("%Y-%m-%d %H:%M:%S")))
}

fn clickhouse_datetime64_fits_precision(stamp: chrono::NaiveDateTime, precision: u32) -> bool {
    let Some(minimum) = chrono::NaiveDate::from_ymd_opt(1900, 1, 1).and_then(|date| date.and_hms_opt(0, 0, 0)) else {
        return false;
    };
    let Some(maximum) =
        chrono::NaiveDate::from_ymd_opt(2299, 12, 31).and_then(|date| date.and_hms_nano_opt(23, 59, 59, 999_999_999))
    else {
        return false;
    };
    if !(minimum..=maximum).contains(&stamp) || precision > 9 {
        return false;
    }
    let fraction_divisor = 10_u32.pow(9 - precision);
    if !stamp.nanosecond().is_multiple_of(fraction_divisor) {
        return false;
    }
    let scale = 10_i128.pow(precision);
    let ticks = i128::from(stamp.and_utc().timestamp()) * scale + i128::from(stamp.nanosecond() / fraction_divisor);
    (i128::from(i64::MIN)..=i128::from(i64::MAX)).contains(&ticks)
}

fn is_negative_zero(value: f64) -> bool {
    value == 0.0 && value.is_sign_negative()
}

/// Render `value` as a SQL literal for `driver_id`.
///
/// Escaping is dialect-specific and getting it wrong is not cosmetic.
/// MySQL and ClickHouse treat a backslash as an escape character inside
/// a string literal, so a value ending in one would consume the closing
/// quote and let the rest of the value parse as SQL. PostgreSQL's regular
/// string behavior depends on `standard_conforming_strings`; backslash-bearing
/// literals use explicit `E''` syntax so their value is independent of session
/// settings. SQLite and SQL Server treat backslash as an ordinary character.
///
/// Row values come from the database, which the project treats as
/// untrusted input.
pub fn render_sql_literal(driver_id: &str, value: &Value) -> Result<String, LiteralError> {
    if !crate::export::supports_sql_literals(driver_id) {
        return Err(LiteralError::Unsupported);
    }
    if driver_id == "postgres"
        && let Some(text) = postgres_extended_temporal_text(value)
    {
        return Ok(string_literal(driver_id, &text));
    }
    Ok(match value {
        Value::Null => "NULL".into(),
        Value::Bool(value) if driver_id == "mssql" => u8::from(*value).to_string(),
        Value::Bool(value) => value.to_string(),
        Value::Int(value) => value.to_string(),
        Value::Float(value) if !value.is_finite() => return Err(LiteralError::NonFinite),
        Value::Float(value) if driver_id == "sqlite" && is_negative_zero(*value) => {
            return Err(LiteralError::Unsupported);
        }
        Value::Float(value) if driver_id == "postgres" && is_negative_zero(*value) => "'-0'::float8".into(),
        Value::Float(value) => format!("{value:e}"),
        Value::Decimal(value) if driver_id == "duckdb" => {
            let precision = value
                .mantissa()
                .unsigned_abs()
                .to_string()
                .len()
                .max(value.scale() as usize)
                .max(1);
            format!("CAST({value} AS DECIMAL({precision}, {}))", value.scale())
        }
        Value::Decimal(value) if driver_id == "clickhouse" => format!("toDecimal128('{value}', {})", value.scale()),
        Value::Decimal(value) => value.to_string(),
        Value::Text(text) if driver_id == "mysql" && text.is_empty() => "SPACE(0)".to_owned(),
        Value::Text(text) => string_literal(driver_id, text),
        Value::Bytes(bytes) => binary_literal(driver_id, bytes)?,
        Value::TextBytes(bytes) if driver_id == "sqlite" => {
            format!("CAST(X'{}' AS TEXT)", crate::export::hex_encode(bytes))
        }
        Value::TextBytes(_) => return Err(LiteralError::Unsupported),
        Value::Date(date) => string_literal(driver_id, &date.format("%Y-%m-%d").to_string()),
        Value::Time(time) => string_literal(driver_id, &time_text(*time)),
        Value::DateTime(stamp) if driver_id == "clickhouse" => {
            clickhouse_datetime64_literal(*stamp, None).ok_or(LiteralError::Unsupported)?
        }
        Value::DateTime(stamp) if driver_id == "mssql" => {
            let stamp = sql_server_increments(*stamp);
            let text = format!("{} {}", stamp.date().format("%Y-%m-%d"), time_text(stamp.time()));
            format!("CAST({} AS datetime2)", string_literal(driver_id, &text))
        }
        Value::TimestampTz(stamp) if driver_id == "clickhouse" => {
            clickhouse_datetime64_literal(stamp.naive_utc(), Some("UTC")).ok_or(LiteralError::Unsupported)?
        }
        Value::DateTime(stamp) => string_literal(driver_id, &stamp.to_string()),
        Value::TimestampTz(stamp) => string_literal(driver_id, &stamp.to_rfc3339()),
        Value::Uuid(id) => string_literal(driver_id, &id.to_string()),
        Value::Json(_) if driver_id == "clickhouse" => return Err(LiteralError::Unsupported),
        Value::Json(json) => string_literal(driver_id, &json.to_string()),
        Value::JsonText(json) => string_literal(driver_id, json),
        Value::Undecodable(_) => return Err(LiteralError::Undecodable),
    })
}

fn sql_server_increments(stamp: chrono::NaiveDateTime) -> chrono::NaiveDateTime {
    let below = i64::from(stamp.nanosecond() % 100);
    let rounded = if below >= 50 { 100 - below } else { -below };
    stamp + chrono::Duration::nanoseconds(rounded)
}

pub fn time_text(time: chrono::NaiveTime) -> String {
    let clock = time.format("%H:%M:%S");
    let nanos = time.nanosecond() % 1_000_000_000;
    if nanos == 0 {
        return clock.to_string();
    }
    let fraction = format!("{nanos:09}");
    format!("{clock}.{}", fraction.trim_end_matches('0'))
}

pub fn postgres_extended_temporal_text(value: &Value) -> Option<String> {
    let date = match value {
        Value::Date(date) => *date,
        Value::DateTime(stamp) => stamp.date(),
        Value::TimestampTz(stamp) => stamp.date_naive(),
        _ => return None,
    };
    if (1..=9999).contains(&date.year()) {
        return None;
    }
    postgres_temporal_text(value)
}

pub fn postgres_temporal_text(value: &Value) -> Option<String> {
    let (date, time, zone) = match value {
        Value::Date(date) => (*date, None, ""),
        Value::DateTime(stamp) => (stamp.date(), Some(stamp.time()), ""),
        Value::TimestampTz(stamp) => (stamp.date_naive(), Some(stamp.time()), "+00:00"),
        _ => return None,
    };
    let (common_era, year) = date.year_ce();
    let mut text = format!("{year:04}-{:02}-{:02}", date.month(), date.day());
    if let Some(time) = time {
        text.push_str(&format!(" {time}{zone}"));
    }
    if !common_era {
        text.push_str(" BC");
    }
    Some(text)
}

pub(crate) fn string_literal(driver_id: &str, text: &str) -> String {
    // MySQL reads a backslash as an escape unless sql_mode has NO_BACKSLASH_ESCAPES, and a
    // generated INSERT cannot know the mode of the server it will run on. A charset-tagged
    // hex literal means the same text in both modes, where any quoted form breaks one of them.
    if driver_id == "mysql" && text.contains(['\\', '\0']) {
        return format!("_utf8mb4 X'{}'", crate::export::hex_encode(text.as_bytes()));
    }
    if driver_id == "sqlite" && text.contains('\0') {
        return format!("CAST(X'{}' AS TEXT)", crate::export::hex_encode(text.as_bytes()));
    }
    if driver_id == "postgres" && text.contains('\\') {
        let escaped = text.replace('\\', "\\\\").replace('\'', "''");
        return format!("E'{escaped}'");
    }
    quote_literal(driver_id, text)
}

fn binary_literal(driver_id: &str, bytes: &[u8]) -> Result<String, LiteralError> {
    let hex = crate::export::hex_encode(bytes);
    match driver_id {
        "postgres" => Ok(format!("decode('{hex}', 'hex')")),
        "mysql" | "sqlite" => Ok(format!("X'{hex}'")),
        "mssql" => Ok(format!("0x{hex}")),
        "clickhouse" => Ok(format!("unhex('{hex}')")),
        "duckdb" => Ok(format!("from_hex('{hex}')")),
        _ => Err(LiteralError::Unsupported),
    }
}

pub(crate) fn quote_literal(driver_id: &str, text: &str) -> String {
    let escaped = match driver_id {
        "mysql" | "clickhouse" => text.replace('\\', "\\\\").replace('\'', "''"),
        _ => text.replace('\'', "''"),
    };
    let prefix = if driver_id == "mssql" { "N" } else { "" };
    format!("{prefix}'{escaped}'")
}

/// Render a complete `INSERT` for one result row, for the user to paste
/// and run.
///
/// Generated columns are left out because the database computes them.
/// PostgreSQL and SQL Server identities are also left out so the target
/// database assigns a fresh key; MySQL's explicit auto-increment copy stays.
pub fn build_insert_literal(
    driver_id: &str,
    schema: Option<&str>,
    table: &str,
    columns: &[ColumnInfo],
    row: &[Value],
) -> Result<String, BuildSqlError> {
    if columns.len() != row.len() {
        return Err(BuildSqlError::LengthMismatch {
            expected: columns.len(),
            got: row.len(),
        });
    }
    let insertable = columns.iter().zip(row).filter(|(column, _)| {
        !(column.is_generated || (column.is_auto_increment && matches!(driver_id, "postgres" | "mssql")))
    });
    let qualified = qualified_table(driver_id, schema, table);
    match insert_literal_body(driver_id, &qualified, insertable, false)? {
        Some(body) => Ok(format!("{body};")),
        None if matches!(driver_id, "postgres" | "mssql") => Ok(format!("INSERT INTO {qualified} DEFAULT VALUES;")),
        None => Err(BuildSqlError::NothingToUpdate),
    }
}

fn insert_literal_body<'a>(
    driver_id: &str,
    qualified: &str,
    fields: impl Iterator<Item = (&'a ColumnInfo, &'a Value)>,
    preserve_identity: bool,
) -> Result<Option<String>, BuildSqlError> {
    let mut names = Vec::new();
    let mut values = Vec::new();
    for (column, value) in fields {
        names.push(quote_ident(driver_id, &column.name));
        values.push(column_literal(driver_id, column, value)?);
    }
    let override_clause = if preserve_identity {
        " OVERRIDING SYSTEM VALUE"
    } else {
        ""
    };
    Ok((!names.is_empty()).then(|| {
        format!(
            "INSERT INTO {qualified} ({}){override_clause} VALUES ({})",
            names.join(", "),
            values.join(", ")
        )
    }))
}

#[derive(Debug, thiserror::Error)]
pub enum UpsertLiteralError {
    #[error("Copy as upsert is available for PostgreSQL and SQLite")]
    UnsupportedDriver,
    #[error("column {0} cannot be preserved by this upsert")]
    UnsupportedColumn(String),
    #[error(transparent)]
    Build(#[from] BuildSqlError),
}

pub fn primary_key_is_unique(driver_id: &str) -> bool {
    driver_id != "clickhouse"
}

pub fn supports_keyed_upsert(driver_id: &str) -> bool {
    matches!(driver_id, "postgres" | "sqlite")
}

pub fn build_upsert_literal(
    driver_id: &str,
    schema: Option<&str>,
    table: &str,
    columns: &[ColumnInfo],
    row: &[Value],
) -> Result<String, UpsertLiteralError> {
    if !supports_keyed_upsert(driver_id) {
        return Err(UpsertLiteralError::UnsupportedDriver);
    }
    primary_key_predicate(driver_id, columns, row)?;
    let preserve_identity = driver_id == "postgres" && columns.iter().any(|column| column.is_auto_increment);
    if let Some(column) = columns.iter().find(|column| {
        (column.primary_key && column.is_generated)
            || (driver_id == "postgres" && column.is_auto_increment && !column.primary_key)
    }) {
        return Err(UpsertLiteralError::UnsupportedColumn(column.name.clone()));
    }
    let mut qualified = qualified_table(driver_id, schema, table);
    let shadows_excluded = if driver_id == "sqlite" {
        table.eq_ignore_ascii_case("excluded")
    } else {
        table == "excluded"
    };
    if shadows_excluded {
        qualified.push_str(r#" AS "bookie_target""#);
    }
    let insertable = columns.iter().zip(row).filter(|(column, _)| !column.is_generated);
    let insert = insert_literal_body(driver_id, &qualified, insertable, preserve_identity)?
        .ok_or(BuildSqlError::NothingToUpdate)?;
    let keys = columns
        .iter()
        .filter(|column| column.primary_key)
        .map(|column| quote_ident(driver_id, &column.name))
        .collect::<Vec<_>>();
    let updates = columns
        .iter()
        .filter(|column| !column.primary_key && !column.is_generated)
        .map(|column| {
            let name = quote_ident(driver_id, &column.name);
            format!("{name} = excluded.{name}")
        })
        .collect::<Vec<_>>();
    let action = if updates.is_empty() {
        "DO NOTHING".to_owned()
    } else {
        format!("DO UPDATE SET {}", updates.join(", "))
    };
    Ok(format!("{insert} ON CONFLICT ({}) {action};", keys.join(", ")))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowStatement {
    Insert,
    Update,
    Delete,
    Where,
}

impl RowStatement {
    pub fn build(
        self,
        driver_id: &str,
        schema: Option<&str>,
        table: &str,
        columns: &[ColumnInfo],
        row: &[Value],
    ) -> Result<String, BuildSqlError> {
        match self {
            Self::Insert => build_insert_literal(driver_id, schema, table, columns, row),
            Self::Update => build_update_literal(driver_id, schema, table, columns, row),
            Self::Delete => build_delete_literal(driver_id, schema, table, columns, row),
            Self::Where => primary_key_predicate(driver_id, columns, row),
        }
    }
}

impl RowStatement {
    pub fn build_all(
        self,
        driver_id: &str,
        schema: Option<&str>,
        table: &str,
        columns: &[ColumnInfo],
        rows: &[Vec<Value>],
    ) -> Result<String, BuildSqlError> {
        let statements = rows
            .iter()
            .map(|row| self.build(driver_id, schema, table, columns, row))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(match self {
            Self::Where if statements.len() > 1 => statements
                .iter()
                .map(|predicate| format!("({predicate})"))
                .collect::<Vec<_>>()
                .join("\nOR "),
            _ => statements.join("\n"),
        })
    }
}

fn column_literal(driver_id: &str, column: &ColumnInfo, value: &Value) -> Result<String, BuildSqlError> {
    if driver_id == "clickhouse" && clickhouse_datetime_column(&column.data_type) {
        let literal = match value {
            Value::TimestampTz(stamp) => clickhouse_datetime_literal(*stamp),
            Value::DateTime(stamp) if stamp.nanosecond() == 0 => Some(string_literal(
                driver_id,
                &stamp.format("%Y-%m-%d %H:%M:%S").to_string(),
            )),
            Value::DateTime(_) => None,
            _ => {
                return render_sql_literal(driver_id, value).map_err(|_| BuildSqlError::UnrepresentableValue {
                    column: column.name.clone(),
                });
            }
        };
        return literal.ok_or_else(|| BuildSqlError::UnrepresentableValue {
            column: column.name.clone(),
        });
    }
    render_sql_literal(driver_id, value).map_err(|_| BuildSqlError::UnrepresentableValue {
        column: column.name.clone(),
    })
}

fn clickhouse_datetime_column(data_type: &str) -> bool {
    let mut inner = data_type.trim();
    while let Some(unwrapped) = unwrap_type(inner, "Nullable").or_else(|| unwrap_type(inner, "LowCardinality")) {
        inner = unwrapped;
    }
    inner == "DateTime" || inner.starts_with("DateTime(")
}

fn unwrap_type<'a>(data_type: &'a str, wrapper: &str) -> Option<&'a str> {
    data_type
        .strip_prefix(wrapper)?
        .strip_prefix('(')?
        .strip_suffix(')')
        .map(str::trim)
}

pub fn primary_key_predicate(driver_id: &str, columns: &[ColumnInfo], row: &[Value]) -> Result<String, BuildSqlError> {
    if columns.len() != row.len() {
        return Err(BuildSqlError::LengthMismatch {
            expected: columns.len(),
            got: row.len(),
        });
    }
    let mut terms = Vec::new();
    for (column, value) in columns.iter().zip(row).filter(|(column, _)| column.primary_key) {
        if matches!(value, Value::Null) {
            return Err(BuildSqlError::UnrepresentableValue {
                column: column.name.clone(),
            });
        }
        terms.push(format!(
            "{} = {}",
            quote_ident(driver_id, &column.name),
            column_literal(driver_id, column, value)?
        ));
    }
    if terms.is_empty() {
        return Err(BuildSqlError::NoPrimaryKey);
    }
    Ok(terms.join(" AND "))
}

pub fn build_update_literal(
    driver_id: &str,
    schema: Option<&str>,
    table: &str,
    columns: &[ColumnInfo],
    row: &[Value],
) -> Result<String, BuildSqlError> {
    let predicate = primary_key_predicate(driver_id, columns, row)?;
    let mut assignments = Vec::new();
    for (column, value) in columns.iter().zip(row) {
        if column.primary_key || column.is_generated {
            continue;
        }
        assignments.push(format!(
            "{} = {}",
            quote_ident(driver_id, &column.name),
            column_literal(driver_id, column, value)?
        ));
    }
    if assignments.is_empty() {
        return Err(BuildSqlError::NothingToUpdate);
    }
    Ok(format!(
        "UPDATE {} SET {} WHERE {};",
        qualified_table(driver_id, schema, table),
        assignments.join(", "),
        predicate
    ))
}

pub fn build_delete_literal(
    driver_id: &str,
    schema: Option<&str>,
    table: &str,
    columns: &[ColumnInfo],
    row: &[Value],
) -> Result<String, BuildSqlError> {
    let predicate = primary_key_predicate(driver_id, columns, row)?;
    Ok(format!(
        "DELETE FROM {} WHERE {};",
        qualified_table(driver_id, schema, table),
        predicate
    ))
}

#[cfg(test)]
#[path = "sql_literal_tests.rs"]
mod tests;

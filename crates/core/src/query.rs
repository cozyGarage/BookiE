use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{QueryRows, ServerMessages};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableInfo {
    pub schema: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualifiedTypeName {
    pub schema: String,
    pub name: String,
}

/// Secondary-index metadata for a table. `primary` is set on the
/// auto-PK index returned by the catalog query so the UI can render
/// it as read-only (the PK is owned by the column definition, not
/// by an editable index entry).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexInfo {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
    pub primary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predicate: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constraint: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_expression_key: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub using_clause: Option<String>,
}

/// Foreign-key constraint metadata. `on_delete` / `on_update` carry
/// the referential action as a normalised SQL keyword string
/// ("RESTRICT", "CASCADE", "SET NULL", "SET DEFAULT", "NO ACTION").
/// `None` means the driver returned a value we don't recognise — the
/// UI displays it as a dim-label "—" and the DDL builder omits the
/// clause so the database picks its default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForeignKeyInfo {
    pub name: String,
    pub columns: Vec<String>,
    pub ref_schema: Option<String>,
    pub ref_table: String,
    pub ref_columns: Vec<String>,
    pub on_delete: Option<String>,
    pub on_update: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableSize {
    pub schema: Option<String>,
    pub name: String,
    pub bytes: u64,
    #[serde(default)]
    pub estimated_rows: Option<u64>,
    #[serde(default)]
    pub comment: Option<String>,
}

pub const MAX_TABLE_SIZES: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboundForeignKeyInfo {
    pub name: String,
    pub source_schema: Option<String>,
    pub source_table: String,
    pub source_columns: Vec<String>,
    pub target_columns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub primary_key: bool,
    /// True for `SERIAL` / `BIGSERIAL` / `IDENTITY` (PG), `AUTO_INCREMENT`
    /// (MySQL), `INTEGER PRIMARY KEY` / `AUTOINCREMENT` (SQLite). Used by
    /// the inline-insert UX to skip these columns from the user-facing
    /// draft form (DB assigns the value on commit).
    #[serde(default)]
    pub is_auto_increment: bool,
    /// Server-side default expression as raw text (e.g. `now()`,
    /// `gen_random_uuid()`, `'pending'`). When the user leaves a cell
    /// empty in a draft row and the column has a default, omit the
    /// column from the INSERT so the server applies its default.
    #[serde(default)]
    pub default_value: Option<String>,
    /// True for `GENERATED ALWAYS AS ...` columns. Always read-only;
    /// excluded from INSERT and UPDATE.
    #[serde(default)]
    pub is_generated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collation: Option<String>,
    /// Stable catalog spelling for DDL; separate from display and input classification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ddl_data_type: Option<String>,
    /// The custom PostgreSQL enum type for a scalar enum column, or the
    /// qualified enum/domain element type for an array of custom values.
    #[serde(skip)]
    pub enum_type: Option<QualifiedTypeName>,
    /// The declared PostgreSQL domain type when a column is a domain.
    #[serde(skip)]
    pub domain_type: Option<QualifiedTypeName>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Bytes(Vec<u8>),
    Date(NaiveDate),
    Time(NaiveTime),
    DateTime(NaiveDateTime),
    TimestampTz(DateTime<Utc>),
    Decimal(Decimal),
    Uuid(Uuid),
    Json(Box<serde_json::Value>),
    JsonText(String),
    /// A non-NULL cell the driver could not decode (e.g. a wide NUMERIC
    /// sqlx cannot represent). Carries the driver's column type name so the
    /// UI can explain the gap instead of showing it as an editable NULL.
    Undecodable(String),
    TextBytes(Vec<u8>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueSortKind {
    Bool,
    Int,
    Float,
    Text,
    Bytes,
    TextBytes,
    Date,
    Time,
    DateTime,
    TimestampTz,
    Decimal,
    Uuid,
}

pub fn partial_value(byte_count: u64, prefix: &str) -> Value {
    Value::Undecodable(format!("partial {byte_count} bytes\u{1}{prefix}"))
}

pub fn parse_partial(type_name: &str) -> Option<(u64, &str)> {
    let rest = type_name.strip_prefix("partial ")?;
    let (bytes, prefix) = rest.split_once(" bytes\u{1}")?;
    Some((bytes.parse().ok()?, prefix))
}

impl Value {
    pub const MISSING_FIELD: &'static str = "missing BSON field";

    pub fn sort_kind(&self) -> Option<ValueSortKind> {
        Some(match self {
            Self::Bool(_) => ValueSortKind::Bool,
            Self::Int(_) => ValueSortKind::Int,
            Self::Float(_) => ValueSortKind::Float,
            Self::Text(_) => ValueSortKind::Text,
            Self::Bytes(_) => ValueSortKind::Bytes,
            Self::TextBytes(_) => ValueSortKind::TextBytes,
            Self::Date(_) => ValueSortKind::Date,
            Self::Time(_) => ValueSortKind::Time,
            Self::DateTime(_) => ValueSortKind::DateTime,
            Self::TimestampTz(_) => ValueSortKind::TimestampTz,
            Self::Decimal(_) => ValueSortKind::Decimal,
            Self::Uuid(_) => ValueSortKind::Uuid,
            Self::Null | Self::Json(_) | Self::JsonText(_) | Self::Undecodable(_) => return None,
        })
    }

    pub fn compare_for_sort(&self, other: &Self, ascending: bool) -> Option<std::cmp::Ordering> {
        use std::cmp::Ordering;

        let order = match (self, other) {
            (Self::Null, Self::Null) => Ordering::Equal,
            (Self::Null, _) => Ordering::Greater,
            (_, Self::Null) => Ordering::Less,
            (Self::Bool(left), Self::Bool(right)) => left.cmp(right),
            (Self::Int(left), Self::Int(right)) => left.cmp(right),
            (Self::Float(left), Self::Float(right)) => left.total_cmp(right),
            (Self::Text(left), Self::Text(right)) => left.cmp(right),
            (Self::Bytes(left), Self::Bytes(right)) => left.cmp(right),
            (Self::TextBytes(left), Self::TextBytes(right)) => left.cmp(right),
            (Self::Date(left), Self::Date(right)) => left.cmp(right),
            (Self::Time(left), Self::Time(right)) => left.cmp(right),
            (Self::DateTime(left), Self::DateTime(right)) => left.cmp(right),
            (Self::TimestampTz(left), Self::TimestampTz(right)) => left.cmp(right),
            (Self::Decimal(left), Self::Decimal(right)) => left.cmp(right),
            (Self::Uuid(left), Self::Uuid(right)) => left.cmp(right),
            _ => return None,
        };

        if ascending || matches!((self, other), (Self::Null, _) | (_, Self::Null)) {
            Some(order)
        } else {
            Some(order.reverse())
        }
    }

    pub fn is_missing_field(&self) -> bool {
        matches!(self, Self::Undecodable(kind) if kind == Self::MISSING_FIELD)
    }
}

/// Soft upper bound on rows materialized by an arbitrary SQL `query` call.
/// When a result hits this limit, drivers set `QueryResult::truncated = true`.
/// Browse pagination via `fetch_rows` uses its caller-supplied `limit` and
/// is not capped here. Prefer streaming export ([`crate::export`]) for
/// large result sets instead of raising this further for GUI queries.
pub const MAX_QUERY_ROWS: usize = 1_000_000;
pub const MAX_QUERY_RESULT_CELLS: usize = 10_000_000;
pub const MAX_QUERY_RESULT_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_QUERY_CURSOR_PAGE_ROWS: usize = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct QueryCursorId(uuid::Uuid);

impl QueryCursorId {
    pub fn new() -> Self {
        Self(uuid::Uuid::new_v4())
    }
}

impl Default for QueryCursorId {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone)]
pub struct QueryCursorPage {
    pub result: QueryResult,
    pub has_next_page: bool,
    pub messages: ServerMessages,
}

#[derive(Debug)]
pub struct QueryResultBudget {
    rows: usize,
    cells: usize,
    bytes: usize,
    max_rows: usize,
    max_bytes: usize,
}

impl Default for QueryResultBudget {
    fn default() -> Self {
        Self::with_limits(MAX_QUERY_ROWS, MAX_QUERY_RESULT_BYTES)
    }
}

impl QueryResultBudget {
    pub fn with_limits(max_rows: usize, max_bytes: usize) -> Self {
        Self {
            rows: 0,
            cells: 0,
            bytes: 0,
            max_rows: max_rows.min(MAX_QUERY_ROWS),
            max_bytes: max_bytes.min(MAX_QUERY_RESULT_BYTES),
        }
    }

    pub fn can_admit_row_payload(&self, cell_count: usize, payload_bytes: usize) -> bool {
        self.can_admit(cell_count, row_size_from_parts(cell_count, payload_bytes))
    }

    pub fn admit(&mut self, row: &[Value]) -> bool {
        let row_bytes = row_size(row);
        if !self.can_admit(row.len(), row_bytes) {
            return false;
        }
        self.rows += 1;
        self.cells += row.len();
        self.bytes += row_bytes;
        true
    }

    pub fn decode_and_admit_row<E>(
        &mut self,
        cell_count: usize,
        payload_bytes: usize,
        decode: impl FnOnce() -> Result<Vec<Value>, E>,
    ) -> Result<Option<Vec<Value>>, E> {
        if !self.can_admit_row_payload(cell_count, payload_bytes) {
            return Ok(None);
        }
        let row = decode()?;
        Ok(self.admit(&row).then_some(row))
    }

    pub fn decode_and_admit_row_into<E>(
        &mut self,
        cell_count: usize,
        payload_bytes: usize,
        row: &mut Vec<Value>,
        decode: impl FnOnce(&mut Vec<Value>) -> Result<(), E>,
    ) -> Result<bool, E> {
        if !self.can_admit_row_payload(cell_count, payload_bytes) {
            row.clear();
            return Ok(false);
        }
        row.clear();
        decode(row)?;
        let row_bytes = row_size(row);
        if !self.can_admit(row.len(), row_bytes) {
            row.clear();
            return Ok(false);
        }
        self.rows += 1;
        self.cells += row.len();
        self.bytes += row_bytes;
        Ok(true)
    }

    fn can_admit(&self, cells: usize, row_bytes: usize) -> bool {
        self.rows < self.max_rows
            && self.cells.saturating_add(cells) <= MAX_QUERY_RESULT_CELLS
            && self.bytes.saturating_add(row_bytes) <= self.max_bytes
    }
}

fn value_size(value: &Value) -> usize {
    match value {
        Value::Text(text) | Value::JsonText(text) | Value::Undecodable(text) => text.capacity(),
        Value::Bytes(bytes) | Value::TextBytes(bytes) => bytes.capacity(),
        Value::Json(value) => std::mem::size_of::<serde_json::Value>().saturating_add(json_heap_size(value)),
        _ => 0,
    }
}

pub fn estimated_row_size(row: &[Value]) -> usize {
    row_size(row)
}

fn row_size(row: &[Value]) -> usize {
    let payload_bytes = row
        .iter()
        .fold(0usize, |total, value| total.saturating_add(value_size(value)));
    row_size_from_parts(row.len(), payload_bytes)
}

fn row_size_from_parts(cells: usize, payload_bytes: usize) -> usize {
    cells
        .saturating_mul(std::mem::size_of::<Value>())
        .saturating_add(std::mem::size_of::<usize>())
        .saturating_add(payload_bytes)
}

fn json_heap_size(value: &serde_json::Value) -> usize {
    match value {
        serde_json::Value::String(value) => value.capacity(),
        serde_json::Value::Array(values) => values
            .capacity()
            .saturating_mul(std::mem::size_of::<serde_json::Value>())
            .saturating_add(
                values
                    .iter()
                    .fold(0usize, |total, value| total.saturating_add(json_heap_size(value))),
            ),
        serde_json::Value::Object(values) => values.iter().fold(0usize, |total, (key, value)| {
            total
                .saturating_add(std::mem::size_of::<(String, serde_json::Value)>())
                .saturating_add(key.capacity())
                .saturating_add(json_heap_size(value))
        }),
        _ => 0,
    }
}

#[derive(Debug, Clone)]
pub struct QueryResult {
    pub columns: Vec<ColumnInfo>,
    pub rows: QueryRows,
    pub truncated: bool,
}

impl QueryResult {
    pub fn estimated_row_bytes(&self) -> usize {
        self.rows
            .iter()
            .fold(0usize, |total, row| total.saturating_add(row_size(row)))
    }
}

/// Ordered row sets returned by one query execution. The truncation flag and
/// query budget apply to the whole batch, not independently to each set.
#[derive(Debug, Clone)]
pub struct QueryResultBatch {
    pub result_sets: Vec<QueryResult>,
    pub truncated: bool,
    pub messages: ServerMessages,
    pub rows_affected: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionExecResult {
    pub rows_affected: Vec<u64>,
    pub messages: ServerMessages,
}

impl QueryResultBatch {
    pub fn single(result: QueryResult) -> Self {
        let truncated = result.truncated;
        Self {
            result_sets: vec![result],
            truncated,
            messages: ServerMessages::default(),
            rows_affected: None,
        }
    }

    pub fn with_rows_affected(mut self, rows_affected: Option<u64>) -> Self {
        self.rows_affected = rows_affected;
        self
    }

    pub fn with_messages(mut self, messages: ServerMessages) -> Self {
        self.messages = messages;
        self
    }

    pub fn into_first(self) -> QueryResult {
        let first = self.result_sets.into_iter().next().unwrap_or(QueryResult {
            columns: Vec::new(),
            rows: QueryRows::new(),
            truncated: self.truncated,
        });
        QueryResult {
            truncated: self.truncated || first.truncated,
            ..first
        }
    }

    pub fn retained_rows(&self) -> u64 {
        self.result_sets
            .iter()
            .map(|result_set| result_set.rows.len() as u64)
            .sum()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ExecResult {
    pub rows_affected: u64,
}

#[cfg(test)]
#[path = "query_tests.rs"]
mod tests;

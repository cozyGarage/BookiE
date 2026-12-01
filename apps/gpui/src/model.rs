pub const ALLOWED_ROWS: [u64; 3] = [150_000, 500_000, 1_000_000];
pub const DEFAULT_ROWS: u64 = 1_000_000;
pub const MAX_FIND_MATCHES: usize = 10_000;
pub const MAX_DIFF_ROWS: usize = 200;
pub const PAGE_ROWS: u64 = bookie_results::result_page::DEFAULT_PAGE_ROWS;
pub const PAGE_SIZES: [u64; 4] = bookie_results::result_page::PAGE_SIZES;
pub const TYPED_KINDS: u64 = 13;

pub type Cell = bookie_core::Value;

pub trait CellText {
    fn kind(&self) -> &'static str;
    fn display(&self) -> String;
}

impl CellText for Cell {
    fn kind(&self) -> &'static str {
        match self {
            Cell::Null => "null",
            Cell::Bool(_) => "boolean",
            Cell::Int(_) => "integer",
            Cell::Float(_) => "float",
            Cell::Text(_) => "text",
            Cell::Bytes(_) => "bytes",
            Cell::TextBytes(_) => "text_bytes",
            Cell::Date(_) => "date",
            Cell::Time(_) => "time",
            Cell::DateTime(_) => "datetime",
            Cell::TimestampTz(_) => "timestamptz",
            Cell::Decimal(_) => "decimal",
            Cell::Uuid(_) => "uuid",
            Cell::Json(_) => "json",
            Cell::JsonText(_) => "json_text",
            Cell::Undecodable(_) => "undecodable",
        }
    }

    fn display(&self) -> String {
        match self {
            Cell::Null => "NULL".into(),
            Cell::Bool(value) => value.to_string(),
            Cell::Int(value) => value.to_string(),
            Cell::Float(value) => value.to_string(),
            Cell::Bytes(value) | Cell::TextBytes(value) => {
                let hex: String = value.iter().map(|byte| format!("{byte:02x}")).collect();
                format!("\\x{hex}")
            }
            Cell::Undecodable(type_name) => format!("<undecodable {type_name}>"),
            Cell::Date(value) => value.to_string(),
            Cell::Time(value) => value.to_string(),
            Cell::DateTime(value) => value.to_string(),
            Cell::TimestampTz(value) => value.to_rfc3339(),
            Cell::Decimal(value) => value.to_string(),
            Cell::Uuid(value) => value.to_string(),
            Cell::Json(value) => value.to_string(),
            Cell::JsonText(value) | Cell::Text(value) => value.clone(),
        }
    }
}

fn literal<T: std::str::FromStr>(text: &str, type_name: &str, convert: impl FnOnce(T) -> Cell) -> Cell {
    match text.parse() {
        Ok(value) => convert(value),
        Err(_) => Cell::Undecodable(type_name.into()),
    }
}

pub fn typed_of(index: u64) -> Cell {
    match index % TYPED_KINDS {
        0 => Cell::Float(0.1 + 0.2),
        1 => Cell::Bytes(vec![0xde, 0xad, 0xbe, 0xef]),
        2 => literal("2026-11-04", "date", Cell::Date),
        3 => literal("23:59:59.123456", "time", Cell::Time),
        4 => literal("2026-11-04T23:59:59.123456", "datetime", Cell::DateTime),
        5 => literal("2026-11-04T23:59:59.123456+00:00", "timestamptz", Cell::TimestampTz),
        6 => literal("12345678901234567890.12345678", "decimal", Cell::Decimal),
        7 => literal("67e55044-10b1-426f-9247-bb680e5fe0c8", "uuid", Cell::Uuid),
        8 => Cell::Json(Box::new(
            serde_json::from_str(r#"{"a":[1,{"b":null}]}"#).unwrap_or_default(),
        )),
        9 => Cell::JsonText("{\"raw\":  1,   \"keep\" : 2}".into()),
        10 => Cell::Undecodable("numeric(40,20)".into()),
        11 => Cell::TextBytes(vec![0xff, b'a']),
        _ => Cell::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::{Cell, CellText, literal};

    #[test]
    fn invalid_synthetic_literal_is_displayed_as_undecodable() {
        assert_eq!(literal("invalid", "date", Cell::Date), Cell::Undecodable("date".into()));
    }

    #[test]
    fn sqlite_text_bytes_keep_a_distinct_kind_and_hex_display() {
        let value = Cell::TextBytes(vec![0xff]);
        assert_eq!(value.kind(), "text_bytes");
        assert_eq!(value.display(), "\\xff");
    }
}

pub fn rows_from(value: Option<&str>) -> u64 {
    value
        .and_then(|text| text.parse().ok())
        .filter(|rows| ALLOWED_ROWS.contains(rows))
        .unwrap_or(DEFAULT_ROWS)
}

pub fn value_of(index: u64) -> i64 {
    9_007_199_254_740_993_i64 + index as i64
}

pub fn label_of(index: u64) -> String {
    format!("Sample {index}")
}

pub fn state_of(index: u64) -> Cell {
    if index.is_multiple_of(3) {
        Cell::Null
    } else {
        Cell::Bool(index.is_multiple_of(2))
    }
}

pub fn cells_of(index: u64, label: &str) -> Vec<Cell> {
    vec![
        Cell::Int(value_of(index)),
        Cell::Text(label.to_string()),
        state_of(index),
        typed_of(index),
    ]
}

pub fn row_at(index: u64) -> Vec<Cell> {
    cells_of(index, &label_of(index))
}

pub fn column_text(index: u64, column: usize) -> Option<String> {
    match column {
        0 => Some(value_of(index).to_string()),
        1 => Some(label_of(index)),
        2 => match state_of(index) {
            Cell::Bool(flag) => Some(flag.to_string()),
            _ => None,
        },
        3 => match typed_of(index) {
            Cell::Null => None,
            cell => Some(cell.display()),
        },
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ColumnMeta {
    pub name: String,
    pub width: f32,
    pub numeric: bool,
    pub data_type: String,
    pub primary_key: bool,
}

pub fn synthetic_columns() -> Vec<ColumnMeta> {
    [
        ("value", 240.0, true),
        ("label", 280.0, false),
        ("state", 120.0, false),
        ("typed", 320.0, false),
    ]
    .into_iter()
    .map(|(name, width, numeric)| ColumnMeta {
        name: name.into(),
        width,
        numeric,
        data_type: String::new(),
        primary_key: false,
    })
    .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Contains,
    Equals,
    NotEquals,
}

impl Op {
    pub fn parse(name: &str) -> Option<Op> {
        match name {
            "contains" => Some(Op::Contains),
            "equals" | "=" => Some(Op::Equals),
            "not_equals" | "!=" => Some(Op::NotEquals),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleFilter {
    pub rules: Vec<bookie_results::rule_match::ColumnRule>,
    pub any: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Predicate {
    pub column: usize,
    pub op: Op,
    pub text: String,
    pub rules: Option<RuleFilter>,
}

pub fn parse_predicate(input: &str, columns: &[ColumnMeta]) -> Result<Predicate, String> {
    let first = columns.first().map_or("column", |column| column.name.as_str());
    let example = format!("for example: {first} contains text");
    let input = input.trim();
    let matched = columns
        .iter()
        .enumerate()
        .filter_map(|(index, column)| {
            let name = input.get(..column.name.len())?;
            if !name.eq_ignore_ascii_case(&column.name) {
                return None;
            }
            let rest = input.get(column.name.len()..)?.strip_prefix(' ')?;
            Some((column.name.len(), index, rest))
        })
        .max_by_key(|(length, _, _)| *length);
    let Some((_, column, rest)) = matched else {
        let name = input.split(' ').next().unwrap_or("");
        let names: Vec<&str> = columns.iter().map(|column| column.name.as_str()).collect();
        return Err(format!(
            "There is no column named {name}. Columns: {}",
            names.join(", ")
        ));
    };
    if columns
        .iter()
        .filter(|candidate| candidate.name.eq_ignore_ascii_case(&columns[column].name))
        .count()
        > 1
    {
        return Err(format!(
            "Column {} appears more than once; use unique column aliases before filtering",
            columns[column].name
        ));
    }
    let (operator, text) = rest.split_once(' ').unwrap_or((rest, ""));
    let op = Op::parse(operator).ok_or_else(|| format!("Use contains, = or != after the column, {example}"))?;
    let text = text.trim();
    if text.is_empty() {
        return Err(format!("Add the text to match after the operator, {example}"));
    }
    if text.len() > 256 {
        return Err("The text to match is longer than 256 characters".into());
    }
    Ok(Predicate {
        column,
        op,
        text: text.to_string(),
        rules: None,
    })
}

#[derive(Debug, PartialEq, Eq)]
pub struct FindResult {
    pub matches: Vec<u64>,
    pub capped: bool,
    pub scanned: u64,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct DiffSummary {
    pub keyed: bool,
    pub equal: u64,
    pub added: u64,
    pub removed: u64,
    pub changed: u64,
    pub unknown: u64,
}

#[derive(Debug, PartialEq)]
pub struct DiffRow {
    pub change: &'static str,
    pub cells: Vec<Cell>,
}

#[derive(Debug)]
pub struct Diff {
    pub summary: DiffSummary,
    pub rows: Vec<DiffRow>,
    pub capped: bool,
}

fn right_state(index: u64) -> &'static str {
    match index % 100 {
        1 => "edited",
        2 => "dropped",
        _ => "same",
    }
}

pub fn right_row(index: u64) -> Option<Vec<Cell>> {
    match right_state(index) {
        "dropped" => None,
        "edited" => Some(cells_of(index, &format!("{} (edited)", label_of(index)))),
        _ => Some(row_at(index)),
    }
}

pub use bookie_results::result_page::{MatchCursor, Pager};

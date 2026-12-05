//! Reading a delimited file into rows a governed INSERT can bind.
//!
//! Everything here is pure: no connection, no execution, no I/O beyond
//! reading a file the caller names. The file is untrusted input, so every
//! dimension it controls is bounded before anything is allocated from it.

mod cell;
mod csv_import;
mod custom_detect;
mod document;
mod extended_temporal;
mod infer;
mod integer_type;
mod key_value;
mod plan;
mod text_kind;
mod text_rows;
mod upsert;
mod xlsx_import;
mod year;

pub use cell::{CellError, ColumnKind, CsvFields, CsvRowError, column_kind, parse_cell, row_to_values};
pub use csv_import::{
    CsvFormat, CsvImportEncoding, CsvImportOptions, CsvImportQuote, CsvSheet, ImportError, MAX_COLUMNS,
    MAX_FIELD_BYTES, MAX_FILE_BYTES, MAX_IMPORT_ROWS, MAX_PREVIEW_ROWS, detect_format,
    detect_header_with_custom_delimiter, read_csv, read_csv_file, read_import_file, suggest_mapping,
};
pub use custom_detect::detect_custom_delimiter;
pub use document::{
    DocumentBatchError, DocumentField, DocumentPlan, DocumentPlanError, MAX_DOCUMENT_BATCH_BYTES,
    MAX_DOCUMENT_BATCH_ROWS, validate_document_batch,
};
pub use extended_temporal::duckdb_extended_timestamptz_nanos;
pub use infer::{INFER_SAMPLE_ROWS, infer_columns, supports_table_creation, type_name};
pub use key_value::{KeyValueBatchError, KeyValueItem, KeyValuePlanError, plan_key_values, validate_key_value_batch};
pub use plan::{
    DEFAULT_IMPORT_BATCH_ROWS, ImportTarget, InsertPlan, MAX_REPORTED_ROW_ERRORS, PlanError, build_insert_plan,
};
pub use text_rows::{CsvField, TextRow, TextRows};
pub use upsert::{ConflictKey, MAX_CONFLICT_KEYS, WriteMode, apply_upsert, conflict_key_candidates};
pub use xlsx_import::{is_xlsx, read_xlsx, xlsx_to_csv};
pub use year::is_year_type;

pub(crate) fn is_undecodable_marker(text: &str) -> bool {
    text.strip_prefix("<undecodable ")
        .and_then(|value| value.strip_suffix('>'))
        .is_some()
}

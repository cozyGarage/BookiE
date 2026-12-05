use std::io::{self, Write};

use serde::{Deserialize, Serialize};

use super::error::ExportError;
use super::file::ResultWriter;
use super::value_to_text;
use crate::query::{ColumnInfo, Value};
use crate::query_rows::QueryRowSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CsvDelimiter {
    Comma,
    Semicolon,
    Tab,
    Pipe,
}

impl CsvDelimiter {
    pub const ALL: [Self; 4] = [Self::Comma, Self::Semicolon, Self::Tab, Self::Pipe];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Comma => ",",
            Self::Semicolon => ";",
            Self::Tab => "\t",
            Self::Pipe => "|",
        }
    }
}

pub const MAX_CUSTOM_DELIMITER_CHARS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct CustomDelimiter(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CustomDelimiterError {
    #[error("the delimiter is empty")]
    Empty,
    #[error("the delimiter is longer than {MAX_CUSTOM_DELIMITER_CHARS} characters")]
    TooLong,
    #[error("the delimiter cannot contain a line break")]
    LineBreak,
    #[error("the delimiter cannot contain a quote character")]
    Quote,
}

impl CustomDelimiter {
    pub fn new(text: &str) -> Result<Self, CustomDelimiterError> {
        if text.is_empty() {
            return Err(CustomDelimiterError::Empty);
        }
        if text.chars().count() > MAX_CUSTOM_DELIMITER_CHARS {
            return Err(CustomDelimiterError::TooLong);
        }
        if text.contains(['\n', '\r']) {
            return Err(CustomDelimiterError::LineBreak);
        }
        if text.contains(['"', '\'']) {
            return Err(CustomDelimiterError::Quote);
        }
        Ok(Self(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for CustomDelimiter {
    type Error = CustomDelimiterError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::new(&text)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CsvQuote {
    Always,
    IfNeeded,
    Never,
}

impl CsvQuote {
    pub const ALL: [Self; 3] = [Self::Always, Self::IfNeeded, Self::Never];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CsvLineBreak {
    Lf,
    CrLf,
    Cr,
}

impl CsvLineBreak {
    pub const ALL: [Self; 3] = [Self::Lf, Self::CrLf, Self::Cr];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
            Self::Cr => "\r",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CsvDecimal {
    Period,
    Comma,
}

impl CsvDecimal {
    pub const ALL: [Self; 2] = [Self::Period, Self::Comma];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CsvOptions {
    pub null_to_empty: bool,
    pub null_marker: Option<String>,
    pub line_break_to_space: bool,
    pub header_row: bool,
    pub sanitize_formulas: bool,
    pub spare_plain_numbers: bool,
    /// Encode non-NULL cells with SQLite's storage-class tags when result
    /// metadata is unavailable. Enable only for SQLite result exports.
    pub preserve_sqlite_result_types: bool,
    pub delimiter: CsvDelimiter,
    pub custom_delimiter: Option<CustomDelimiter>,
    pub quote: CsvQuote,
    pub line_break: CsvLineBreak,
    pub decimal: CsvDecimal,
}

impl Default for CsvOptions {
    fn default() -> Self {
        Self {
            null_to_empty: true,
            null_marker: None,
            line_break_to_space: false,
            header_row: true,
            sanitize_formulas: true,
            spare_plain_numbers: false,
            preserve_sqlite_result_types: false,
            delimiter: CsvDelimiter::Comma,
            custom_delimiter: None,
            quote: CsvQuote::IfNeeded,
            line_break: CsvLineBreak::Lf,
            decimal: CsvDecimal::Period,
        }
    }
}

impl CsvOptions {
    fn cell_needs_quotes_for_delimiter(&self, text: &str) -> bool {
        let delimiter = self.delimiter_text();
        text.contains(delimiter)
            || delimiter
                .char_indices()
                .skip(1)
                .any(|(end, _)| text.ends_with(&delimiter[..end]))
    }

    pub fn delimiter_text(&self) -> &str {
        self.custom_delimiter
            .as_ref()
            .map_or(self.delimiter.as_str(), CustomDelimiter::as_str)
    }
}

pub fn render_csv<R: QueryRowSet + ?Sized>(columns: &[ColumnInfo], rows: &R, options: &CsvOptions) -> String {
    let mut output = String::new();
    if options.header_row {
        output.push_str(&csv_header_line(columns, options));
        output.push_str(options.line_break.as_str());
    }
    for index in 0..rows.row_count() {
        if let Some(row) = rows.row(index) {
            output.push_str(&csv_row_line_for_columns(row, columns, options));
        }
        output.push_str(options.line_break.as_str());
    }
    output
}

pub fn unique_csv_null_marker<R: QueryRowSet + ?Sized>(rows: &R) -> String {
    let mut marker = "\\N".to_string();
    while (0..rows.row_count()).any(|index| {
        rows.row(index)
            .into_iter()
            .flatten()
            .any(|value| value_to_text(value).as_deref() == Some(marker.as_str()))
    }) {
        marker.push('N');
    }
    marker
}

pub(crate) fn csv_header_line(columns: &[ColumnInfo], options: &CsvOptions) -> String {
    columns
        .iter()
        .map(|column| escape_csv_field(&column.name, options, false))
        .collect::<Vec<_>>()
        .join(options.delimiter_text())
}

fn csv_row_line_for_columns(row: &[Value], columns: &[ColumnInfo], options: &CsvOptions) -> String {
    let any_columns = columns
        .iter()
        .map(|column| {
            crate::sqlite_any_csv::is_any_type(&column.data_type)
                || (options.preserve_sqlite_result_types
                    && crate::sqlite_any_csv::should_preserve_type(&column.data_type))
        })
        .collect::<Vec<_>>();
    csv_row_line_with_any_columns(row, &any_columns, options)
}

fn csv_row_line_with_any_columns(row: &[Value], any_columns: &[bool], options: &CsvOptions) -> String {
    row.iter()
        .enumerate()
        .map(|(index, value)| {
            if (any_columns.get(index) == Some(&true)
                || matches!(value, Value::TextBytes(_))
                || (options.preserve_sqlite_result_types && crate::sqlite_any_csv::needs_escape(value)))
                && let Some(encoded) = crate::sqlite_any_csv::encode(value)
            {
                return format_csv_cell(&Value::Text(encoded), options);
            }
            format_csv_cell(value, options)
        })
        .collect::<Vec<_>>()
        .join(options.delimiter_text())
}

pub fn render_tsv<R: QueryRowSet + ?Sized>(columns: &[ColumnInfo], rows: &R, with_headers: bool) -> String {
    let mut output = Vec::new();
    if write_tsv(&mut output, columns, rows, with_headers).is_err() {
        return String::new();
    }
    String::from_utf8(output).unwrap_or_default()
}

pub fn write_tsv<R: QueryRowSet + ?Sized>(
    writer: &mut impl Write,
    columns: &[ColumnInfo],
    rows: &R,
    with_headers: bool,
) -> io::Result<()> {
    let marker_lengths: std::collections::HashSet<_> = (0..rows.row_count())
        .filter_map(|index| rows.row(index))
        .flatten()
        .filter_map(|value| tsv_literal_null_marker(value).map(str::len))
        .collect();
    let mut marker = "\\N".to_owned();
    while marker_lengths.contains(&marker.len()) {
        marker.push('N');
    }
    let options = CsvOptions {
        header_row: with_headers,
        null_to_empty: false,
        null_marker: Some(marker),
        delimiter: CsvDelimiter::Tab,
        ..CsvOptions::default()
    };
    if with_headers {
        for (index, column) in columns.iter().enumerate() {
            if index != 0 {
                writer.write_all(b"\t")?;
            }
            write_csv_text_field(writer, &column.name, &options, options.sanitize_formulas, false)?;
        }
    }
    let mut needs_break = with_headers;
    for index in 0..rows.row_count() {
        let Some(row) = rows.row(index) else {
            continue;
        };
        if needs_break {
            writer.write_all(b"\n")?;
        }
        needs_break = true;
        for (index, value) in row.iter().enumerate() {
            if index != 0 {
                writer.write_all(b"\t")?;
            }
            if let Some(marker) = tsv_literal_null_marker(value) {
                writer.write_all(b"\"")?;
                writer.write_all(marker.as_bytes())?;
                writer.write_all(b"\"")?;
            } else {
                write_csv_cell(writer, value, &options)?;
            }
        }
    }
    Ok(())
}

fn tsv_literal_null_marker(value: &Value) -> Option<&str> {
    match value {
        Value::Text(text) | Value::JsonText(text) if is_null_marker_shaped(text) => Some(text),
        _ => None,
    }
}

fn is_null_marker_shaped(text: &str) -> bool {
    text.strip_prefix("\\N")
        .is_some_and(|rest| rest.bytes().all(|byte| byte == b'N'))
}

fn rfc4180_options(header_row: bool) -> CsvOptions {
    CsvOptions {
        header_row,
        sanitize_formulas: false,
        ..CsvOptions::default()
    }
}

/// Escape and write a CSV header line for `columns`.
pub fn write_csv_header(writer: &mut impl Write, columns: &[ColumnInfo]) -> io::Result<()> {
    let options = rfc4180_options(true);
    writeln!(writer, "{}", csv_header_line(columns, &options))
}

pub fn write_csv_header_with_options(
    writer: &mut impl Write,
    columns: &[ColumnInfo],
    options: &CsvOptions,
) -> io::Result<()> {
    writeln!(writer, "{}", csv_header_line(columns, options))
}

/// Escape and write one CSV data row.
pub fn write_csv_row(writer: &mut impl Write, row: &[Value]) -> io::Result<()> {
    let options = rfc4180_options(false);
    write_csv_row_inner(writer, row, &options, |_, _| None)?;
    writer.write_all(b"\n")
}

pub fn write_csv_row_with_options(writer: &mut impl Write, row: &[Value], options: &CsvOptions) -> io::Result<()> {
    write_csv_row_inner(writer, row, options, |_, _| None)?;
    writer.write_all(b"\n")
}

pub fn write_csv_row_with_columns_and_options(
    writer: &mut impl Write,
    columns: &[ColumnInfo],
    row: &[Value],
    options: &CsvOptions,
) -> io::Result<()> {
    write_csv_row_inner(writer, row, options, |index, value| {
        if matches!(value, Value::TextBytes(_))
            || (options.preserve_sqlite_result_types && crate::sqlite_any_csv::needs_escape(value))
        {
            return crate::sqlite_any_csv::encode(value);
        }
        let column = columns.get(index)?;
        let any_type = crate::sqlite_any_csv::is_any_type(&column.data_type)
            || (options.preserve_sqlite_result_types && crate::sqlite_any_csv::should_preserve_type(&column.data_type));
        any_type.then(|| crate::sqlite_any_csv::encode(value)).flatten()
    })?;
    writer.write_all(b"\n")
}

fn write_csv_row_inner<W: Write + ?Sized>(
    writer: &mut W,
    row: &[Value],
    options: &CsvOptions,
    mut encode_any: impl FnMut(usize, &Value) -> Option<String>,
) -> io::Result<()> {
    for (index, value) in row.iter().enumerate() {
        if index > 0 {
            writer.write_all(options.delimiter_text().as_bytes())?;
        }
        if let Some(encoded) = encode_any(index, value) {
            write_csv_text_field(writer, &encoded, options, true, true)?;
        } else {
            write_csv_cell(writer, value, options)?;
        }
    }
    Ok(())
}

fn write_csv_cell<W: Write + ?Sized>(writer: &mut W, value: &Value, options: &CsvOptions) -> io::Result<()> {
    match value {
        Value::Null => match (&options.null_marker, options.null_to_empty) {
            (Some(marker), _) => write_csv_text_field(writer, marker, options, false, false),
            (None, true) => Ok(()),
            (None, false) => write_csv_text_field(writer, "NULL", options, false, false),
        },
        Value::Text(text) => write_csv_text_field(writer, text, options, options.sanitize_formulas, true),
        Value::JsonText(text) => write_csv_text_field(writer, text, options, false, true),
        Value::Bytes(bytes) | Value::TextBytes(bytes) => write_csv_bytes(writer, bytes, options.quote),
        value => match value_to_text(value) {
            Some(text) => write_csv_text_field(writer, &text, options, false, true),
            None => Ok(()),
        },
    }
}

fn write_csv_text_field<W: Write + ?Sized>(
    writer: &mut W,
    text: &str,
    options: &CsvOptions,
    sanitize_formulas: bool,
    transform_value: bool,
) -> io::Result<()> {
    if transform_value && text.is_empty() && options.quote != CsvQuote::Never {
        return writer.write_all(b"\"\"");
    }
    let replace_decimal = transform_value && options.decimal == CsvDecimal::Comma && is_plain_decimal(text);
    let neutralized = sanitize_formulas
        && text.starts_with(['=', '+', '-', '@', '\t', '\r'])
        && !(transform_value && options.line_break_to_space && text.starts_with('\r'))
        && !(options.spare_plain_numbers && !replace_decimal && is_plain_number(text));
    let had_line_breaks = transform_value && text.contains(['\n', '\r']);
    let decimal_delimiter_conflict = replace_decimal && options.delimiter_text().contains(',');
    let quote = match options.quote {
        CsvQuote::Always => true,
        CsvQuote::Never => false,
        CsvQuote::IfNeeded => {
            options.cell_needs_quotes_for_delimiter(text)
                || text.contains(['"', '\n', '\r', '\t'])
                || had_line_breaks
                || decimal_delimiter_conflict
                || neutralized
        }
    };
    if quote {
        writer.write_all(b"\"")?;
    }
    if neutralized {
        writer.write_all(b"'")?;
    }
    write_csv_text_body(
        writer,
        text,
        options,
        had_line_breaks,
        replace_decimal,
        quote,
        transform_value,
    )?;
    if quote {
        writer.write_all(b"\"")?;
    }
    Ok(())
}

fn write_csv_text_body<W: Write + ?Sized>(
    writer: &mut W,
    text: &str,
    options: &CsvOptions,
    had_line_breaks: bool,
    replace_decimal: bool,
    escape_quotes: bool,
    transform_value: bool,
) -> io::Result<()> {
    let replace_breaks = transform_value && options.line_break_to_space && had_line_breaks;
    if !replace_breaks && !replace_decimal && !(escape_quotes && text.contains('"')) {
        return writer.write_all(text.as_bytes());
    }
    let mut start = 0;
    let mut characters = text.char_indices().peekable();
    while let Some((index, character)) = characters.next() {
        let end = index + character.len_utf8();
        let replacement = match character {
            '"' if escape_quotes => Some((b"\"\"".as_slice(), end)),
            '\r' if replace_breaks => {
                let after_pair = characters
                    .peek()
                    .filter(|(_, next)| *next == '\n')
                    .map(|(offset, _)| offset + 1);
                if after_pair.is_some() {
                    characters.next();
                }
                Some((b" ".as_slice(), after_pair.unwrap_or(end)))
            }
            '\n' if replace_breaks => Some((b" ".as_slice(), end)),
            '.' if replace_decimal => Some((b",".as_slice(), end)),
            _ => None,
        };
        if let Some((replacement, next)) = replacement {
            writer.write_all(&text.as_bytes()[start..index])?;
            writer.write_all(replacement)?;
            start = next;
        }
    }
    writer.write_all(&text.as_bytes()[start..])
}

fn write_csv_bytes<W: Write + ?Sized>(writer: &mut W, bytes: &[u8], quote: CsvQuote) -> io::Result<()> {
    if quote == CsvQuote::Always {
        writer.write_all(b"\"")?;
    }
    writer.write_all(b"\\x")?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = [0_u8; 512];
    for chunk in bytes.chunks(encoded.len() / 2) {
        for (index, byte) in chunk.iter().enumerate() {
            encoded[index * 2] = HEX[usize::from(byte >> 4)];
            encoded[index * 2 + 1] = HEX[usize::from(byte & 0x0f)];
        }
        writer.write_all(&encoded[..chunk.len() * 2])?;
    }
    if quote == CsvQuote::Always {
        writer.write_all(b"\"")?;
    }
    Ok(())
}

fn is_plain_number(value: &str) -> bool {
    let unsigned = value.strip_prefix(['+', '-']).unwrap_or(value);
    (!unsigned.is_empty() && unsigned.chars().all(|character| character.is_ascii_digit())) || is_plain_decimal(value)
}

fn is_plain_decimal(value: &str) -> bool {
    let unsigned = match value.strip_prefix(['+', '-']) {
        Some(value) => value,
        None => value,
    };
    let Some((integer, fraction)) = unsigned.split_once('.') else {
        return false;
    };
    !integer.is_empty()
        && !fraction.is_empty()
        && integer.chars().all(|character| character.is_ascii_digit())
        && fraction.chars().all(|character| character.is_ascii_digit())
}

pub(crate) fn quote_field(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

fn escape_csv_field(value: &str, options: &CsvOptions, had_line_breaks: bool) -> String {
    let mut value = value.to_string();
    let neutralized = options.sanitize_formulas
        && value.starts_with(['=', '+', '-', '@', '\t', '\r'])
        && !(options.spare_plain_numbers && is_plain_number(&value));
    if neutralized {
        value.insert(0, '\'');
    }
    match options.quote {
        CsvQuote::Always => quote_field(&value),
        CsvQuote::Never => value,
        CsvQuote::IfNeeded => {
            if options.cell_needs_quotes_for_delimiter(&value)
                || value.contains(['"', '\n', '\r', '\t'])
                || had_line_breaks
                || neutralized
            {
                quote_field(&value)
            } else {
                value
            }
        }
    }
}

fn format_csv_cell(value: &Value, options: &CsvOptions) -> String {
    let mut options = options.clone();
    options.sanitize_formulas &= matches!(value, Value::Text(_));
    let options = &options;
    let Some(mut text) = value_to_text(value) else {
        if let Some(marker) = &options.null_marker {
            return escape_csv_field(marker, options, false);
        }
        if options.null_to_empty {
            return String::new();
        }
        return escape_csv_field("NULL", options, false);
    };
    if text.is_empty() && options.quote != CsvQuote::Never {
        return quote_field(&text);
    }
    let had_line_breaks = text.contains(['\n', '\r']);
    if options.line_break_to_space {
        text = text.replace("\r\n", " ").replace(['\r', '\n'], " ");
    }
    if options.decimal == CsvDecimal::Comma && is_plain_decimal(&text) {
        text = text.replace('.', ",");
    }
    escape_csv_field(&text, options, had_line_breaks)
}

pub(crate) struct CsvWriter {
    header: CsvOptions,
    rows: CsvOptions,
    any_columns: Vec<bool>,
}

impl CsvWriter {
    pub(crate) fn new(options: &CsvOptions) -> Self {
        Self {
            header: options.clone(),
            rows: CsvOptions {
                header_row: false,
                ..options.clone()
            },
            any_columns: Vec::new(),
        }
    }
}

impl ResultWriter for CsvWriter {
    fn begin(&mut self, output: &mut dyn Write, columns: &[ColumnInfo]) -> Result<(), ExportError> {
        self.any_columns = columns
            .iter()
            .map(|column| {
                crate::sqlite_any_csv::is_any_type(&column.data_type)
                    || (self.header.preserve_sqlite_result_types
                        && crate::sqlite_any_csv::should_preserve_type(&column.data_type))
            })
            .collect();
        if !self.header.header_row {
            return Ok(());
        }
        output.write_all(csv_header_line(columns, &self.header).as_bytes())?;
        output.write_all(self.header.line_break.as_str().as_bytes())?;
        Ok(())
    }

    fn write_row(&mut self, output: &mut dyn Write, _index: usize, row: &[Value]) -> Result<(), ExportError> {
        write_csv_row_inner(output, row, &self.rows, |index, value| {
            if self.any_columns.get(index) == Some(&true)
                || matches!(value, Value::TextBytes(_))
                || (self.rows.preserve_sqlite_result_types && crate::sqlite_any_csv::needs_escape(value))
            {
                crate::sqlite_any_csv::encode(value)
            } else {
                None
            }
        })?;
        output.write_all(self.rows.line_break.as_str().as_bytes())?;
        Ok(())
    }

    fn finish(&mut self, _output: &mut (dyn Write + Send)) -> Result<(), ExportError> {
        Ok(())
    }
}

#[cfg(test)]
#[path = "csv_tests.rs"]
mod tests;

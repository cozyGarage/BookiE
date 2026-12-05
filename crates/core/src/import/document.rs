use std::collections::HashSet;

use super::{CsvField, CsvSheet, TextRow};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DocumentPlanError {
    #[error("the import has no rows")]
    Empty,
    #[error("the import has no fields")]
    NoFields,
    #[error("the import exceeds the supported field limit")]
    TooManyFields,
    #[error("the import exceeds the supported row limit")]
    TooManyRows,
    #[error("document field names must be nonempty and contain no NUL")]
    InvalidField,
    #[error("document field names must be unique")]
    DuplicateField,
    #[error("a field holds an export marker for a value that could not be read, not real data")]
    UndecodableMarker,
    #[error("the file has rows wider than its header")]
    ExtraFields,
    #[error("workbook cell presence is not available")]
    WorkbookPresenceUnavailable,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DocumentField<'a> {
    pub name: &'a str,
    pub value: Option<&'a str>,
}

impl std::fmt::Debug for DocumentField<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DocumentField")
            .field("name", &"[redacted]")
            .field("value", &"[redacted]")
            .finish()
    }
}

pub const MAX_DOCUMENT_BATCH_ROWS: usize = 500;
pub const MAX_DOCUMENT_BATCH_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DocumentBatchError {
    #[error("invalid document collection")]
    InvalidCollection,
    #[error("invalid document batch size")]
    InvalidRowCount,
    #[error("too many document fields")]
    TooManyFields,
    #[error("invalid document field")]
    InvalidField,
    #[error("duplicate document field")]
    DuplicateField,
    #[error("document batch is too large")]
    TooLarge,
}

pub fn validate_document_batch(
    collection: &str,
    documents: &[Vec<DocumentField<'_>>],
) -> Result<(), DocumentBatchError> {
    if collection.is_empty() || collection.len() > 255 || collection.contains('\0') {
        return Err(DocumentBatchError::InvalidCollection);
    }
    if documents.is_empty() || documents.len() > MAX_DOCUMENT_BATCH_ROWS {
        return Err(DocumentBatchError::InvalidRowCount);
    }
    let mut total = 0usize;
    for fields in documents {
        if fields.len() > super::MAX_COLUMNS {
            return Err(DocumentBatchError::TooManyFields);
        }
        total = total.saturating_add(5);
        let mut names = HashSet::with_capacity(fields.len());
        for field in fields {
            if field.name.is_empty() || field.name.contains('\0') {
                return Err(DocumentBatchError::InvalidField);
            }
            if !names.insert(field.name) {
                return Err(DocumentBatchError::DuplicateField);
            }
            total = total
                .saturating_add(field.name.len())
                .saturating_add(field.value.map_or(0, str::len))
                .saturating_add(16);
            if total > MAX_DOCUMENT_BATCH_BYTES {
                return Err(DocumentBatchError::TooLarge);
            }
        }
    }
    Ok(())
}

pub struct DocumentPlan<'a> {
    sheet: &'a CsvSheet,
    null_marker: Option<&'a str>,
}

impl<'a> DocumentPlan<'a> {
    pub fn new(sheet: &'a CsvSheet, null_marker: Option<&'a str>) -> Result<Self, DocumentPlanError> {
        if sheet.rows.is_empty() {
            return Err(DocumentPlanError::Empty);
        }
        if sheet.headers.is_empty() {
            return Err(DocumentPlanError::NoFields);
        }
        if sheet.headers.len() > super::MAX_COLUMNS {
            return Err(DocumentPlanError::TooManyFields);
        }
        if sheet.rows.len() > super::MAX_IMPORT_ROWS {
            return Err(DocumentPlanError::TooManyRows);
        }
        let mut names = HashSet::with_capacity(sheet.headers.len());
        for name in &sheet.headers {
            if name.is_empty() || name.contains('\0') {
                return Err(DocumentPlanError::InvalidField);
            }
            if !names.insert(name.as_str()) {
                return Err(DocumentPlanError::DuplicateField);
            }
        }
        for row in sheet.rows.iter() {
            if row.is_workbook() {
                return Err(DocumentPlanError::WorkbookPresenceUnavailable);
            }
            if row.csv_field(sheet.headers.len()) != CsvField::Missing {
                return Err(DocumentPlanError::ExtraFields);
            }
            let marker = (0..sheet.headers.len()).any(
                |index| matches!(row.csv_field(index), CsvField::Present(text) if super::is_undecodable_marker(text)),
            );
            if marker {
                return Err(DocumentPlanError::UndecodableMarker);
            }
        }
        Ok(Self { sheet, null_marker })
    }

    pub fn is_truncated(&self) -> bool {
        self.sheet.truncated
    }

    pub fn rows(&self) -> impl ExactSizeIterator<Item = impl Iterator<Item = DocumentField<'a>> + 'a> + 'a {
        let sheet = self.sheet;
        let null_marker = self.null_marker;
        sheet
            .rows
            .iter()
            .map(move |row| document_fields(sheet, row, null_marker))
    }
}

fn document_fields<'a>(
    sheet: &'a CsvSheet,
    row: TextRow<'a>,
    null_marker: Option<&'a str>,
) -> impl Iterator<Item = DocumentField<'a>> + 'a {
    sheet.headers.iter().enumerate().filter_map(move |(index, name)| {
        let CsvField::Present(text) = row.csv_field(index) else {
            return None;
        };
        Some(DocumentField {
            name,
            value: (Some(text) != null_marker).then_some(text),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::{CsvImportOptions, read_csv};

    #[test]
    fn an_export_marker_for_an_unreadable_value_is_refused_as_document_data() {
        let sheet = read_csv(
            b"a,b\n1,<undecodable missing BSON field>\n",
            &CsvImportOptions::default(),
            None,
        )
        .unwrap();
        assert!(matches!(
            DocumentPlan::new(&sheet, None),
            Err(DocumentPlanError::UndecodableMarker)
        ));
    }

    #[test]
    fn documents_distinguish_missing_empty_and_explicit_null() {
        let sheet = read_csv(b"a,b,c\nvalue,,NULL\nother\n", &CsvImportOptions::default(), None).unwrap();
        let plan = DocumentPlan::new(&sheet, Some("NULL")).unwrap();
        let rows: Vec<Vec<_>> = plan.rows().map(Iterator::collect).collect();
        assert_eq!(
            rows[0],
            vec![
                DocumentField {
                    name: "a",
                    value: Some("value")
                },
                DocumentField {
                    name: "b",
                    value: Some("")
                },
                DocumentField { name: "c", value: None },
            ]
        );
        assert_eq!(
            rows[1],
            vec![DocumentField {
                name: "a",
                value: Some("other")
            }]
        );
    }

    #[test]
    fn refuses_ambiguous_headers_and_rows_without_disclosing_values() {
        for input in ["a,a\nx,y\n", "a,b\nx,y,z\n", ",b\nx,y\n"] {
            let sheet = read_csv(input.as_bytes(), &CsvImportOptions::default(), None).unwrap();
            assert!(DocumentPlan::new(&sheet, None).is_err());
        }
    }

    #[test]
    fn reports_truncation_and_refuses_oversized_header_metadata() {
        let mut sheet = read_csv(b"a\n1\n2\n", &CsvImportOptions::default(), Some(1)).unwrap();
        assert!(DocumentPlan::new(&sheet, None).unwrap().is_truncated());
        sheet.headers = (0..=crate::import::MAX_COLUMNS).map(|i| format!("field{i}")).collect();
        assert!(matches!(
            DocumentPlan::new(&sheet, None),
            Err(DocumentPlanError::TooManyFields)
        ));
    }

    #[test]
    fn debug_output_does_not_expose_document_contents() {
        let field = DocumentField {
            name: "sensitive-name",
            value: Some("sensitive-value"),
        };
        let debug = format!("{field:?}");
        assert!(!debug.contains("sensitive-name"));
        assert!(!debug.contains("sensitive-value"));
    }

    #[test]
    fn document_batches_enforce_target_identity_and_limits() {
        let fields = vec![vec![DocumentField {
            name: "value",
            value: Some("private"),
        }]];
        assert_eq!(
            validate_document_batch("", &fields),
            Err(DocumentBatchError::InvalidCollection)
        );
        assert_eq!(
            validate_document_batch("a\0b", &fields),
            Err(DocumentBatchError::InvalidCollection)
        );
        assert_eq!(
            validate_document_batch("items", &[]),
            Err(DocumentBatchError::InvalidRowCount)
        );
        let many = vec![Vec::new(); MAX_DOCUMENT_BATCH_ROWS + 1];
        assert_eq!(
            validate_document_batch("items", &many),
            Err(DocumentBatchError::InvalidRowCount)
        );
        let duplicate = vec![vec![fields[0][0], fields[0][0]]];
        assert_eq!(
            validate_document_batch("items", &duplicate),
            Err(DocumentBatchError::DuplicateField)
        );
        let too_large = "x".repeat(MAX_DOCUMENT_BATCH_BYTES);
        let large = vec![vec![DocumentField {
            name: "value",
            value: Some(&too_large),
        }]];
        assert_eq!(
            validate_document_batch("items", &large),
            Err(DocumentBatchError::TooLarge)
        );
        assert_eq!(validate_document_batch("items", &fields), Ok(()));
    }

    #[test]
    fn refuses_workbooks_until_presence_is_known() {
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let sheet = workbook.add_worksheet();
        sheet.write_string(0, 0, "a").unwrap();
        sheet.write_string(1, 0, "value").unwrap();
        let bytes = workbook.save_to_buffer().unwrap();
        let sheet = crate::import::read_xlsx(&bytes, 10).unwrap();
        assert!(matches!(
            DocumentPlan::new(&sheet, None),
            Err(DocumentPlanError::WorkbookPresenceUnavailable)
        ));
    }
}

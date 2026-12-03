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
    #[error("the file has rows wider than its header")]
    ExtraFields,
    #[error("workbook cell presence is not available")]
    WorkbookPresenceUnavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocumentField<'a> {
    pub name: &'a str,
    pub value: Option<&'a str>,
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

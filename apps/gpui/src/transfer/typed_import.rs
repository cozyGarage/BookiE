use std::path::Path;

use bookie_app_services::csv_import_plan::ImportChoices;
use bookie_core::DataModel;
use bookie_core::import::{CsvImportOptions, DocumentPlan, detect_format, is_xlsx, read_csv, read_import_file};

#[derive(Debug)]
pub(crate) enum TypedImport {
    Documents {
        database: String,
        collection: String,
        rows: Vec<Vec<(String, Option<String>)>>,
    },
    Redis {
        database: String,
        items: Vec<(Vec<u8>, Vec<u8>)>,
    },
}

impl TypedImport {
    pub(crate) fn rows(&self) -> usize {
        match self {
            Self::Documents { rows, .. } => rows.len(),
            Self::Redis { items, .. } => items.len(),
        }
    }

    pub(crate) fn preview(&self) -> String {
        match self {
            Self::Documents {
                database,
                collection,
                rows,
            } => {
                let mut preview =
                    format!("MongoDB collection {database}.{collection}; text fields and explicit nulls\n");
                for row in rows.iter().take(2) {
                    preview.push('{');
                    for (index, (name, value)) in row.iter().take(20).enumerate() {
                        if index > 0 {
                            preview.push_str(", ");
                        }
                        preview.push_str(&serde_json::to_string(name).unwrap_or_default());
                        preview.push_str(": ");
                        preview.push_str(&value.as_ref().map_or_else(
                            || "null".into(),
                            |value| {
                                let mut characters = value.chars();
                                let shown: String = characters.by_ref().take(200).collect();
                                let text = if characters.next().is_some() {
                                    format!("{shown}…")
                                } else {
                                    shown
                                };
                                serde_json::to_string(&text).unwrap_or_default()
                            },
                        ));
                    }
                    if row.len() > 20 {
                        preview.push_str(", …");
                    }
                    preview.push_str("}\n");
                }
                if rows.len() > 2 {
                    preview.push_str(&format!("… and {} more documents\n", rows.len() - 2));
                }
                preview.push_str("Existing documents are not replaced. MongoDB generates _id when absent; earlier inserts may remain if a later document fails.");
                preview
            }
            Self::Redis { database, items } => {
                let mut preview =
                    format!("Redis {database}; SET NX keeps existing keys and stores CSV text as bytes\n");
                for (key, value) in items.iter().take(2) {
                    preview.push_str(&format!(
                        "key: {}; value: [redacted, {} bytes]\n",
                        key_label(key),
                        value.len()
                    ));
                }
                if items.len() > 2 {
                    preview.push_str(&format!("… and {} more key/value pairs\n", items.len() - 2));
                }
                preview.push_str("Earlier keys may remain if a later key already exists or a write fails.");
                preview
            }
        }
    }
}

fn key_label(bytes: &[u8]) -> String {
    let Ok(key) = std::str::from_utf8(bytes) else {
        return format!("[binary, {} bytes]", bytes.len());
    };
    let mut characters = key.chars();
    let shown: String = characters.by_ref().take(64).collect();
    let text = if characters.next().is_some() {
        format!("{shown}…")
    } else {
        shown
    };
    serde_json::to_string(&text).unwrap_or_default()
}

pub(crate) fn plan(
    path: &Path,
    data_model: DataModel,
    database: &str,
    collection: &str,
    choices: &ImportChoices,
) -> Result<TypedImport, String> {
    let bytes = read_import_file(path).map_err(|error| error.to_string())?;
    if is_xlsx(&bytes) {
        return Err(
            "Redis and MongoDB imports currently require CSV; workbook cell presence cannot be preserved".into(),
        );
    }
    let mut options = CsvImportOptions::from(detect_format(&bytes));
    if let Some(delimiter) = choices.delimiter {
        options.delimiter = delimiter;
    }
    options.null_marker.clone_from(&choices.null_marker);
    if let Some(encoding) = choices.encoding {
        options.encoding = encoding;
    }
    if let Some(quote) = choices.quote {
        options.quote = quote;
    }
    if let Some(has_header) = choices.has_header {
        options.has_header = has_header;
    }
    let sheet = read_csv(&bytes, &options, Some(bookie_core::import::MAX_DOCUMENT_BATCH_ROWS + 1))
        .map_err(|error| error.to_string())?;
    if sheet.truncated || sheet.rows.len() > bookie_core::import::MAX_DOCUMENT_BATCH_ROWS {
        return Err(format!(
            "Imports are limited to {}",
            bookie_gpui::counts::count_noun(
                u64::try_from(bookie_core::import::MAX_DOCUMENT_BATCH_ROWS).unwrap_or(u64::MAX),
                "row",
                "rows"
            )
        ));
    }
    match data_model {
        DataModel::Document => {
            let marker = (!choices.null_marker.is_empty()).then_some(choices.null_marker.as_str());
            let plan = DocumentPlan::new(&sheet, marker).map_err(|error| error.to_string())?;
            let rows: Vec<Vec<(String, Option<String>)>> = plan
                .rows()
                .map(|fields| {
                    fields
                        .map(|field| (field.name.to_owned(), field.value.map(str::to_owned)))
                        .collect()
                })
                .collect();
            let documents = rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|(name, value)| bookie_core::import::DocumentField {
                            name,
                            value: value.as_deref(),
                        })
                        .collect()
                })
                .collect::<Vec<Vec<_>>>();
            bookie_core::import::validate_document_batch(collection, &documents).map_err(|error| error.to_string())?;
            Ok(TypedImport::Documents {
                database: database.into(),
                collection: collection.into(),
                rows,
            })
        }
        DataModel::KeyValue => {
            if !choices.null_marker.is_empty() {
                return Err("Key/value imports cannot use a null marker".into());
            }
            let selected = database.strip_prefix("db").unwrap_or(database);
            let selected = format!("db{selected}");
            let items =
                bookie_core::import::plan_key_values(&selected, &sheet, None).map_err(|error| error.to_string())?;
            let items = items
                .iter()
                .map(|item| (item.key.to_vec(), item.value.to_vec()))
                .collect();
            Ok(TypedImport::Redis {
                database: selected,
                items,
            })
        }
        DataModel::Relational => Err("Typed imports are only available for document and key/value databases".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_import_preserves_missing_empty_and_null_cells() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("documents.csv");
        std::fs::write(&path, "name,empty,explicit_null\none,,NULL\ntwo\n").unwrap();
        let choices = ImportChoices {
            null_marker: "NULL".into(),
            ..Default::default()
        };
        let TypedImport::Documents { rows, .. } = plan(&path, DataModel::Document, "test", "items", &choices).unwrap()
        else {
            panic!("expected document import")
        };
        assert_eq!(
            rows[0],
            vec![
                ("name".into(), Some("one".into())),
                ("empty".into(), Some("".into())),
                ("explicit_null".into(), None)
            ]
        );
        assert_eq!(rows[1], vec![("name".into(), Some("two".into()))]);
    }

    #[test]
    fn redis_import_targets_the_selected_database_and_csv_bytes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("keys.csv");
        std::fs::write(&path, "Key,Value\nname,BookiE\n").unwrap();
        let import = plan(&path, DataModel::KeyValue, "db3", "db3", &ImportChoices::default()).unwrap();
        assert!(import.preview().contains("\"name\""));
        assert!(!import.preview().contains("BookiE"));
        let TypedImport::Redis { database, items } = import else {
            panic!("expected Redis import")
        };
        assert_eq!(database, "db3");
        assert_eq!(items, vec![(b"name".to_vec(), b"BookiE".to_vec())]);
        let choices = ImportChoices {
            null_marker: "NULL".into(),
            ..Default::default()
        };
        assert_eq!(
            plan(&path, DataModel::KeyValue, "db3", "db3", &choices).unwrap_err(),
            "Key/value imports cannot use a null marker"
        );
    }
}

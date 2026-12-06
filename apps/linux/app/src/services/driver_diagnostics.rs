pub(crate) use bookie_app_services::driver_diagnostics::warn_driver_cleanup;

pub(crate) fn warn_export_cleanup(error: &bookie_core::export::ExportError, operation: &'static str) {
    use bookie_core::export::ExportError;

    let error_code = match error {
        ExportError::Write(_) => "write",
        ExportError::Cancelled => "cancelled",
        ExportError::SqlLiteralsUnsupported { .. } => "sql_literals_unsupported",
        ExportError::MissingSqlTarget => "missing_sql_target",
        ExportError::MissingMongoTarget => "missing_mongo_target",
        ExportError::InvalidMongoShellTarget => "invalid_mongo_shell_target",
        ExportError::MongoShellValue { .. } => "mongo_shell_value",
        ExportError::MongoShellEncode => "mongo_shell_encode",
        ExportError::MongoShellDocumentTooLarge { .. } => "mongo_shell_document_too_large",
        ExportError::Statement(_) => "statement",
        ExportError::WorkbookTooLarge { .. } => "workbook_row_limit",
        ExportError::WorkbookColumnLimit { .. } => "workbook_column_limit",
        ExportError::WorkbookEmptyText { .. } => "workbook_empty_text",
        ExportError::XmlCharacter { .. } => "xml_character",
        ExportError::HtmlCharacter { .. } => "html_character",
        ExportError::NullMarkerCollision { .. } => "null_marker_collision",
        ExportError::RowWidthMismatch { .. } => "row_width_mismatch",
        ExportError::Source(_) => "source",
        ExportError::Workbook(_) => "workbook",
    };
    tracing::warn!(error_code, operation, "export source cleanup failed");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);

    impl Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn export_row_width_errors_log_a_stable_code() {
        let capture = Capture::default();
        let writer = capture.clone();
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        warn_export_cleanup(
            &bookie_core::export::ExportError::RowWidthMismatch {
                row: 1,
                expected: 2,
                actual: 3,
            },
            "write",
        );
        let output = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();

        assert!(output.contains("row_width_mismatch"));
        assert!(output.contains("write"));
    }
}

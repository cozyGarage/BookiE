use std::path::Path;

use bookie_core::QueryResult;
use bookie_core::export::{CsvOptions, ResultExport, ResultFormat, SqlTarget, write_result_file};

fn write(result: &QueryResult, path: &Path, format: ResultFormat, sql: Option<SqlTarget<'_>>) {
    let csv = CsvOptions::default();
    let export = ResultExport { format, csv: &csv, sql };
    write_result_file(path, result, &export, || false, |_| {})
        .unwrap_or_else(|error| panic!("{format:?} export to {}: {error:?}", path.display()));
}

pub fn export_text(result: &QueryResult, path: &Path, format: ResultFormat) -> String {
    write(result, path, format, None);
    std::fs::read_to_string(path).unwrap()
}

pub fn export_sql(result: &QueryResult, path: &Path, driver_id: &str, schema: Option<&str>, table: &str) -> String {
    let target = SqlTarget {
        driver_id,
        schema,
        table,
    };
    write(result, path, ResultFormat::Sql, Some(target));
    std::fs::read_to_string(path).unwrap()
}

pub struct Xlsx {
    pub sheet: String,
    pub strings: String,
}

impl Xlsx {
    pub fn assert_text_cell(&self, cell: &str, text: &str, case: &str) {
        assert!(
            crate::xlsx_assertions::has_text_cell(&self.sheet, cell),
            "{case}: {cell} is not text: {}",
            self.sheet
        );
        assert!(
            self.strings.contains(text),
            "{case}: {text} missing from {}",
            self.strings
        );
    }

    pub fn assert_no_formula(&self, case: &str) {
        assert!(!self.sheet.contains("<f>"), "{case}: {}", self.sheet);
    }
}

pub fn export_xlsx(result: &QueryResult, path: &Path) -> Xlsx {
    write(result, path, ResultFormat::Xlsx, None);
    if let Some(artifact) = std::env::var_os("BOOKIEE_XLSX_REIMPORT_ARTIFACT") {
        std::fs::copy(path, artifact).unwrap();
    }
    let mut archive = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let mut sheet = String::new();
    std::io::Read::read_to_string(&mut archive.by_name("xl/worksheets/sheet1.xml").unwrap(), &mut sheet).unwrap();
    let mut strings = String::new();
    crate::xlsx_assertions::append_string_data(&mut archive, &mut strings).unwrap();
    Xlsx { sheet, strings }
}

pub fn csv_import_plan(
    csv: &[u8],
    columns: &[bookie_core::ColumnInfo],
    driver_id: &str,
    schema: Option<&str>,
    table: &str,
) -> bookie_core::import::InsertPlan {
    let options = bookie_core::import::CsvImportOptions::default();
    let sheet = bookie_core::import::read_csv(csv, &options, None).unwrap();
    let mapping = (0..columns.len()).map(Some).collect::<Vec<_>>();
    let target = bookie_core::import::ImportTarget {
        driver_id,
        capabilities: bookie_core::DriverCapabilities::default(),
        schema,
        table,
        columns,
        mapping: &mapping,
    };
    bookie_core::import::build_insert_plan(&target, &sheet, &options)
        .unwrap_or_else(|error| panic!("{table}: CSV import plan: {error:?}"))
}

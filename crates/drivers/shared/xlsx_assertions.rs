use std::io::{Read, Seek};

use zip::ZipArchive;
use zip::result::ZipError;

pub fn append_string_data<R: Read + Seek>(archive: &mut ZipArchive<R>, output: &mut String) -> Result<(), String> {
    for name in ["xl/sharedStrings.xml", "xl/worksheets/sheet1.xml"] {
        let mut part = match archive.by_name(name) {
            Ok(part) => part,
            Err(ZipError::FileNotFound) if name == "xl/sharedStrings.xml" => continue,
            Err(error) => return Err(format!("missing XLSX part {name}: {error}")),
        };
        part.read_to_string(output)
            .map_err(|error| format!("cannot read XLSX part {name}: {error}"))?;
    }
    Ok(())
}

pub fn has_text_cell(sheet: &str, reference: &str) -> bool {
    let token = format!("r=\"{reference}\"");
    let Some(at) = sheet.find(&token) else {
        return false;
    };
    let Some(start) = sheet[..at].rfind("<c ") else {
        return false;
    };
    let Some(relative_end) = sheet[at..].find("</c>") else {
        return false;
    };
    let cell = &sheet[start..at + relative_end + "</c>".len()];
    cell.contains("t=\"s\"") || cell.contains("t=\"inlineStr\"")
}

#[test]
fn text_cells_accept_shared_and_inline_storage() {
    assert!(has_text_cell("<c r=\"A1\" t=\"s\"><v>0</v></c>", "A1"));
    assert!(has_text_cell(
        "<c r=\"A1\" t=\"inlineStr\"><is><t>value</t></is></c>",
        "A1"
    ));
    assert!(!has_text_cell("<c r=\"A1\"><v>1</v></c>", "A1"));
}

use std::io::Read;
use std::path::Path;

use bookie_app_services::snippets::{MAX_IMPORT_BYTES, SnippetStore};
use bookie_gpui::messages::plural;

use crate::*;

impl GridView {
    pub(crate) fn pick_snippet_export(&mut self, cx: &mut Context<Self>) {
        self.status = "Choose where to save the snippets".into();
        cx.spawn(async move |this, cx| {
            let selected = rfd::AsyncFileDialog::new()
                .set_file_name("bookie-snippets.json")
                .add_filter("Snippet file", &["json"])
                .save_file()
                .await
                .map(|file| file.path().to_path_buf());
            let Some(path) = selected else {
                this.update(cx, |this, cx| {
                    this.status = "Canceled the snippet export".into();
                    cx.notify();
                })
                .ok();
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { export_snippets(&path) })
                .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(count) => {
                        this.status = format!("Exported {}", plural(count, "snippet", "snippets"));
                        this.notices
                            .push(this.status.clone(), crate::notifications::NoticeKind::Success);
                    }
                    Err(message) => this.report_failure("export snippets", &message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn pick_snippet_import(&mut self, cx: &mut Context<Self>) {
        self.status = "Choose a snippet file to import".into();
        cx.spawn(async move |this, cx| {
            let selected = rfd::AsyncFileDialog::new()
                .add_filter("Snippet file", &["json", "code-snippets"])
                .pick_file()
                .await
                .map(|file| file.path().to_path_buf());
            let Some(path) = selected else {
                this.update(cx, |this, cx| {
                    this.status = "Canceled the snippet import".into();
                    cx.notify();
                })
                .ok();
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { import_snippets(&path) })
                .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(count) => {
                        this.status = format!("Imported {}", plural(count, "snippet", "snippets"));
                        this.notices
                            .push(this.status.clone(), crate::notifications::NoticeKind::Success);
                        GridView::load_sql_snippets(cx);
                    }
                    Err(message) => this.report_failure("import snippets", &message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

fn store() -> Result<SnippetStore, String> {
    SnippetStore::open().ok_or_else(|| "the snippet file location is not available".to_string())
}

pub(crate) fn export_snippets(path: &Path) -> Result<usize, String> {
    export_from(&store()?, path)
}

fn export_from(store: &SnippetStore, path: &Path) -> Result<usize, String> {
    let (json, count) = store.export_json()?;
    std::fs::write(path, json).map_err(|error| error.to_string())?;
    Ok(count)
}

pub(crate) fn import_snippets(path: &Path) -> Result<usize, String> {
    import_into(&store()?, path)
}

fn import_into(store: &SnippetStore, path: &Path) -> Result<usize, String> {
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let text = read_snippet_import(file)?;
    let count = store.import_json(&text)?;
    store.flush()?;
    Ok(count)
}

fn read_snippet_import(reader: impl Read) -> Result<String, String> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_IMPORT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() > MAX_IMPORT_BYTES {
        return Err(format!(
            "the file is larger than {} MiB",
            MAX_IMPORT_BYTES / (1024 * 1024)
        ));
    }
    String::from_utf8(bytes).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_snippets_leave_the_export_destination_untouched() {
        let directory = tempfile::tempdir().expect("temp dir");
        let source = directory.path().join("store.json");
        let destination = directory.path().join("export.json");
        std::fs::write(&source, b"{broken").expect("write invalid source");
        std::fs::write(&destination, b"existing export").expect("write destination");
        let snippets = SnippetStore::load_at(source.clone());

        assert!(export_from(&snippets, &destination).is_err());
        assert_eq!(std::fs::read(&source).expect("source"), b"{broken");
        assert_eq!(std::fs::read(&destination).expect("destination"), b"existing export");
    }

    #[test]
    fn an_empty_snippet_store_exports_a_valid_empty_bundle() {
        let directory = tempfile::tempdir().expect("temp dir");
        let snippets = SnippetStore::load_at(directory.path().join("store.json"));
        let destination = directory.path().join("export.json");

        assert_eq!(export_from(&snippets, &destination), Ok(0));
        assert_eq!(import_into(&snippets, &destination), Ok(0));
    }

    #[test]
    fn snippet_reader_stops_after_the_size_limit() {
        let bytes = vec![b'x'; MAX_IMPORT_BYTES + 1024];
        let mut reader = std::io::Cursor::new(bytes);
        assert!(read_snippet_import(&mut reader).is_err());
        assert_eq!(reader.position(), (MAX_IMPORT_BYTES + 1) as u64);
    }

    #[test]
    fn an_exported_snippet_file_imports_back_and_a_bad_file_changes_nothing() {
        let directory = tempfile::tempdir().expect("temp dir");
        let snippets = SnippetStore::load_at(directory.path().join("store.json"));
        let name = "transfer".to_string();
        assert!(snippets.save(&name, "SELECT * FROM $0;").is_ok());
        assert!(snippets.flush().is_ok());
        let exported = directory.path().join("snippets.json");

        assert!(export_from(&snippets, &exported).expect("export") >= 1);
        let text = std::fs::read_to_string(&exported).expect("exported file");
        assert!(text.contains(&name), "{text}");

        let bad = directory.path().join("bad.json");
        std::fs::write(&bad, r#"{"version": 1, "snippets": [{"name": "", "body": "x"}]}"#).expect("write");
        let before = snippets.list();
        assert!(import_into(&snippets, &bad).is_err());
        assert_eq!(snippets.list(), before);

        let oversized = directory.path().join("oversized.json");
        std::fs::write(&oversized, vec![b'x'; MAX_IMPORT_BYTES + 1]).expect("write");
        assert!(import_into(&snippets, &oversized).is_err());
        assert_eq!(snippets.list(), before);

        let editor = directory.path().join("editor.code-snippets");
        let imported = format!("{name}-editor");
        std::fs::write(
            &editor,
            format!(r#"{{"{imported}": {{"body": ["SELECT 1", "FROM $0"]}}}}"#),
        )
        .expect("write");
        assert_eq!(import_into(&snippets, &editor), Ok(1));
        assert_eq!(snippets.get(&imported).expect("imported").body, "SELECT 1\nFROM $0");
    }
}

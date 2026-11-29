use bookie_app_services::clipboard_grid::{MAX_ENCODED_GRID_BYTES, decode_grid_metadata, exact_grid_metadata};
use bookie_core::{ColumnInfo, Value};
use gtk4::{gdk, glib, prelude::*};

const GRID_MIME: &str = "application/vnd.bookie.grid+json";

pub(super) fn copy_rows(clipboard: &gdk::Clipboard, columns: &[ColumnInfo], rows: &[Vec<Value>], headers: bool) {
    let text = bookie_core::export::render_tsv(columns, rows, headers);
    if let Some(metadata) = exact_grid_metadata(columns, rows, headers) {
        let provider = gdk::ContentProvider::new_union(&[
            gdk::ContentProvider::for_value(&text.to_value()),
            gdk::ContentProvider::for_bytes(GRID_MIME, &glib::Bytes::from_owned(metadata.into_bytes())),
        ]);
        if clipboard.set_content(Some(&provider)).is_ok() {
            return;
        }
    }
    clipboard.set_text(&text);
}

pub(super) async fn read_exact_rows(clipboard: &gdk::Clipboard) -> Option<Vec<Vec<Option<String>>>> {
    if !clipboard.formats().contain_mime_type(GRID_MIME) {
        return None;
    }
    let (stream, _) = clipboard
        .read_future(&[GRID_MIME], glib::Priority::DEFAULT)
        .await
        .ok()?;
    let buffer = vec![0; MAX_ENCODED_GRID_BYTES + 1];
    let (mut buffer, length, error) = stream.read_all_future(buffer, glib::Priority::DEFAULT).await.ok()?;
    if error.is_some() || length > MAX_ENCODED_GRID_BYTES {
        return None;
    }
    buffer.truncate(length);
    decode_grid_metadata(std::str::from_utf8(&buffer).ok()?)
}

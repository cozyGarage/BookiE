use relm4::adw;
use relm4::adw::prelude::{ActionRowExt, PreferencesRowExt};
use relm4::gtk::{self, prelude::*};

use bookie_core::{ColumnInfo, Value};

use super::grid::value_to_display_text;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InspectorField {
    pub name: String,
    pub data_type: String,
    pub text: String,
    pub is_null: bool,
}

#[cfg(test)]
fn inspector_fields(columns: &[ColumnInfo], cells: &[Value]) -> Vec<InspectorField> {
    columns
        .iter()
        .enumerate()
        .map(|(index, column)| inspector_field(column, cells.get(index)))
        .collect()
}

fn inspector_field(column: &ColumnInfo, value: Option<&Value>) -> InspectorField {
    InspectorField {
        name: column.name.clone(),
        data_type: column.data_type.clone(),
        text: match value {
            None => bookie_app_services::tr!("Not fetched"),
            Some(Value::Undecodable(kind)) if kind == "not fetched" => bookie_app_services::tr!("Not fetched"),
            Some(value) if value.is_missing_field() => bookie_app_services::tr!("Absent from this document"),
            Some(value) => value_to_display_text(value),
        },
        is_null: matches!(value, Some(Value::Null)),
    }
}

pub(crate) fn inspector_fields_for_row(
    columns: &[ColumnInfo],
    row: &crate::ui::row_object::RowObject,
) -> Vec<InspectorField> {
    columns
        .iter()
        .enumerate()
        .map(|(index, column)| {
            if let Some(preview) = row.cell_preview(index) {
                return InspectorField {
                    name: column.name.clone(),
                    data_type: column.data_type.clone(),
                    text: crate::ui::grid::preview_to_display_text(&preview),
                    is_null: false,
                };
            }
            row.with_cell_value(index, |value| inspector_field(column, Some(value)))
                .unwrap_or_else(|| inspector_field(column, None))
        })
        .collect()
}

#[derive(Clone)]
pub(crate) struct RowInspector {
    split: adw::OverlaySplitView,
    list: gtk::ListBox,
    stack: gtk::Stack,
}

impl RowInspector {
    pub(crate) fn new(content: &impl IsA<gtk::Widget>) -> Self {
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        let placeholder = adw::StatusPage::builder()
            .title(bookie_app_services::tr!("No row selected"))
            .description(bookie_app_services::tr!("Select one row to see every column."))
            .icon_name("view-list-symbolic")
            .build();
        let stack = gtk::Stack::new();
        stack.add_named(&placeholder, Some("empty"));
        stack.add_named(
            &gtk::ScrolledWindow::builder().child(&list).vexpand(true).build(),
            Some("fields"),
        );
        stack.set_visible_child_name("empty");
        let split = adw::OverlaySplitView::builder()
            .sidebar_position(gtk::PackType::End)
            .show_sidebar(false)
            .collapsed(false)
            .min_sidebar_width(280.0)
            .max_sidebar_width(520.0)
            .sidebar(&stack)
            .content(content)
            .build();
        Self { split, list, stack }
    }

    pub(crate) fn widget(&self) -> &adw::OverlaySplitView {
        &self.split
    }

    pub(crate) fn set_visible(&self, visible: bool) {
        self.split.set_show_sidebar(visible);
    }

    #[cfg(test)]
    fn is_visible(&self) -> bool {
        self.split.shows_sidebar()
    }

    pub(crate) fn downgrade(&self) -> WeakRowInspector {
        WeakRowInspector {
            list: self.list.downgrade(),
            stack: self.stack.downgrade(),
        }
    }

    #[cfg(test)]
    pub(crate) fn show_row(&self, fields: Option<Vec<InspectorField>>) {
        show_row(&self.list, &self.stack, fields);
    }

    #[cfg(test)]
    fn rows(&self) -> usize {
        let mut count = 0;
        let mut next = self.list.first_child();
        while let Some(child) = next {
            count += 1;
            next = child.next_sibling();
        }
        count
    }

    #[cfg(test)]
    fn showing_placeholder(&self) -> bool {
        self.stack.visible_child_name().as_deref() == Some("empty")
    }
}

pub(crate) struct WeakRowInspector {
    list: gtk::glib::WeakRef<gtk::ListBox>,
    stack: gtk::glib::WeakRef<gtk::Stack>,
}

impl WeakRowInspector {
    pub(crate) fn show_row(&self, fields: Option<Vec<InspectorField>>) {
        let Some(list) = self.list.upgrade() else { return };
        let Some(stack) = self.stack.upgrade() else { return };
        show_row(&list, &stack, fields);
    }
}

fn show_row(list: &gtk::ListBox, stack: &gtk::Stack, fields: Option<Vec<InspectorField>>) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    let Some(fields) = fields else {
        stack.set_visible_child_name("empty");
        return;
    };
    for field in fields {
        list.append(&field_row(&field));
    }
    stack.set_visible_child_name("fields");
}

fn field_row(field: &InspectorField) -> adw::ActionRow {
    let row = adw::ActionRow::new();
    row.set_use_markup(false);
    row.set_title(&format!("{} \u{b7} {}", field.name, field.data_type));
    row.set_subtitle(&field.text);
    row.set_subtitle_lines(0);
    row.set_subtitle_selectable(true);
    row.add_css_class("property");
    if field.is_null {
        row.add_css_class("dim-label");
    }
    if let Some(label) = value_label(row.upcast_ref::<gtk::Widget>(), &field.text) {
        let attributes = relm4::gtk::pango::AttrList::new();
        attributes.insert(relm4::gtk::pango::AttrInt::new_insert_hyphens(false));
        label.set_attributes(Some(&attributes));
    }
    row
}

fn value_label(widget: &gtk::Widget, text: &str) -> Option<gtk::Label> {
    let mut child = widget.first_child();
    while let Some(current) = child {
        if let Some(label) = current.downcast_ref::<gtk::Label>()
            && label.label() == text
        {
            return Some(label.clone());
        }
        if let Some(found) = value_label(&current, text) {
            return Some(found);
        }
        child = current.next_sibling();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, data_type: &str) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: data_type.into(),
            nullable: true,
            primary_key: false,
            is_auto_increment: false,
            default_value: None,
            is_generated: false,
            comment: None,
            collation: None,
            ddl_data_type: None,
            enum_type: None,
            domain_type: None,
        }
    }

    #[test]
    fn the_inspector_says_a_field_the_document_lacks_is_absent() {
        let columns = [column("nested", "mixed")];
        let fields = inspector_fields(&columns, &[Value::Undecodable(Value::MISSING_FIELD.into())]);
        assert_eq!(fields[0].text, "Absent from this document");
        assert!(!fields[0].is_null);
    }

    #[test]
    fn the_inspector_uses_postgres_era_spelling_for_temporal_values() {
        let date = chrono::NaiveDate::from_ymd_opt(-43, 3, 15).unwrap();
        let stamp = chrono::NaiveDate::from_ymd_opt(-4712, 1, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        let columns = [
            column("d", "date"),
            column("t", "time"),
            column("ts", "timestamp"),
            column("tstz", "timestamptz"),
        ];
        let fields = inspector_fields(
            &columns,
            &[
                Value::Date(date),
                Value::Text("24:00:00".into()),
                Value::DateTime(stamp),
                Value::TimestampTz(stamp.and_utc()),
            ],
        );

        assert_eq!(
            fields.iter().map(|field| field.text.as_str()).collect::<Vec<_>>(),
            [
                "0044-03-15 BC",
                "24:00:00",
                "4713-01-01 00:00:00 BC",
                "4713-01-01 00:00:00+00:00 BC",
            ]
        );
    }

    #[test]
    fn every_column_distinguishes_sql_null_from_a_missing_value() {
        let columns = [column("id", "int"), column("name", "text"), column("extra", "text")];
        let fields = inspector_fields(&columns, &[Value::Int(7), Value::Null]);
        assert_eq!(fields.len(), 3);
        assert_eq!((fields[0].name.as_str(), fields[0].text.as_str()), ("id", "7"));
        assert!(fields[1].is_null);
        assert!(!fields[2].is_null);
        assert_eq!(fields[2].text, "Not fetched");
        assert_eq!(fields[1].data_type, "text");
    }

    #[test]
    fn long_value_inspection_shows_the_sample_and_native_byte_count() {
        let columns = [column("id", "int"), column("note", "text")];
        let row = crate::ui::row_object::RowObject::new(vec![Value::Int(7), Value::Text("a".repeat(9000))]);
        row.preview_long_values(&[0]);

        let fields = inspector_fields_for_row(&columns, &row);
        assert!(fields[1].text.starts_with(&"a".repeat(8192)));
        assert!(fields[1].text.ends_with("9000 bytes total)"));
    }

    #[test]
    fn wide_row_fields_preserve_previews_nulls_missing_cells_and_source_values() {
        let columns = [
            column("id", "int"),
            column("text", "text"),
            column("blob", "bytea"),
            column("null", "text"),
            column("missing", "text"),
        ];
        let row = crate::ui::row_object::RowObject::new_projected(
            vec![
                Value::Int(7),
                Value::Text("x".repeat(8 * 1024 * 1024)),
                Value::Bytes(vec![42; 8 * 1024 * 1024]),
                Value::Null,
            ],
            &[0, 1, 2, 3],
            5,
        )
        .unwrap();
        row.preview_long_values(&[0]);
        for _ in 0..8 {
            let fields = inspector_fields_for_row(&columns, &row);
            assert_eq!(fields[0].text, "7");
            for index in [1, 2] {
                assert_eq!(
                    fields[index].text,
                    crate::ui::grid::preview_to_display_text(&row.cell_preview(index).unwrap())
                );
            }
            assert!(fields[3].is_null);
            assert!(!fields[4].is_null);
            assert_eq!(fields[4].text, bookie_app_services::tr!("Not fetched"));
        }
        assert_eq!(
            row.with_cell_value(1, |value| match value {
                Value::Text(text) => text.len(),
                _ => 0,
            }),
            Some(8 * 1024 * 1024)
        );
    }

    #[test]
    #[ignore = "requires an isolated GTK display"]
    fn the_inspector_lists_a_row_and_returns_to_its_placeholder() {
        relm4::adw::init().unwrap();
        let inspector = RowInspector::new(&gtk::Box::new(gtk::Orientation::Vertical, 0));
        assert!(!inspector.is_visible());
        assert!(inspector.showing_placeholder());
        let columns = [column("id", "int"), column("note", "text")];
        inspector.show_row(Some(inspector_fields(
            &columns,
            &[Value::Int(1), Value::Text("hi".into())],
        )));
        assert_eq!(inspector.rows(), 2);
        assert!(!inspector.showing_placeholder());
        inspector.show_row(None);
        assert_eq!(inspector.rows(), 0);
        assert!(inspector.showing_placeholder());
        inspector.set_visible(true);
        assert!(inspector.is_visible());
    }

    #[test]
    #[ignore = "requires an isolated GTK display"]
    fn markup_like_values_and_names_are_shown_as_typed() {
        use relm4::adw::prelude::*;
        relm4::adw::init().unwrap();
        let columns = [column("a<b&c", "date")];
        let fields = inspector_fields(&columns, &[Value::Undecodable("DATE".into())]);

        let row = field_row(&fields[0]);

        assert!(!row.uses_markup());
        assert_eq!(row.subtitle().as_deref(), Some("<undecodable DATE>"));
        assert!(row.title().contains("a<b&c"));
    }

    #[test]
    #[ignore = "requires an isolated GTK display"]
    fn long_values_wrap_without_display_only_hyphens() {
        use relm4::adw::prelude::*;
        relm4::adw::init().unwrap();
        let columns = [column("body", "text")];
        let fields = inspector_fields(&columns, &[Value::Text("y".repeat(9000))]);

        let row = field_row(&fields[0]);

        let label = value_label(row.upcast_ref::<gtk::Widget>(), &fields[0].text).expect("subtitle label");
        let hyphens = label
            .attributes()
            .and_then(|attributes| {
                attributes
                    .attributes()
                    .into_iter()
                    .find(|attribute| attribute.type_() == relm4::gtk::pango::AttrType::InsertHyphens)
            })
            .and_then(|attribute| attribute.downcast::<relm4::gtk::pango::AttrInt>().ok())
            .map(|attribute| attribute.value());
        assert_eq!(hyphens, Some(0));
    }
}
